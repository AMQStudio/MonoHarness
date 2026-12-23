//! Shared registry, config and runtime fixtures: the one place that knows the `models.toml`
//! and `[registry]`/`[model]` shapes, the test `GatewayConfig` and how a test gateway starts,
//! so a schema or startup change touches this file only.

use std::sync::{Arc, Mutex};

use monoharness_core::{CoreConfig, MemStore, NoopDoors};
use monoharness_gateway::{
    Clock, CueRecorder, DiagnosticSink, DoorController, DoorsAdapter, GatewayConfig,
    GatewayOptions, GatewayRuntime, GatewaySeams, VirtualClock,
};
use monoharness_protocol::Time;
use monoharness_reason::{
    ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider, ScriptedReply,
};

/// `[providers.<id>]` with every required flag and a no-retry policy.
/// `api_key_env = None` makes the provider keyless.
pub fn provider_toml(
    id: &str,
    dialect: &str,
    base_url: &str,
    api_key_env: Option<&str>,
    extra: &str,
    max_retries: u32,
) -> String {
    let key = api_key_env.map_or_else(
        || "keyless = true".to_owned(),
        |env| format!("api_key_env = \"{env}\""),
    );
    format!(
        "[providers.{id}]\ndialect = \"{dialect}\"\nbase_url = \"{base_url}\"\n{key}\nnested_reasoning = false\nresponse_format = true\nnamed_tool_choice = false\nparallel_tool_calls = false\n{extra}\nretry = {{ max_retries = {max_retries}, backoff_base_ms = 0, honor_x_should_retry = true, honor_retry_after = true }}\n"
    )
}

/// `[models.<alias>]` with ordered `(provider, upstream_model)` routes.
pub fn model_toml(alias: &str, routes: &[(&str, &str)], extra: &str) -> String {
    let routes: Vec<String> = routes
        .iter()
        .map(|(p, m)| format!("{{ provider = \"{p}\", model = \"{m}\" }}"))
        .collect();
    format!(
        "[models.{alias}]\ndisplay_name = \"Name {alias}\"\nfamily = \"{alias}\"\nroutes = [{}]\n{extra}",
        routes.join(", ")
    )
}

/// `monoharness.toml` text selecting `alias` from `models.toml` next to it.
pub fn config_text(alias: &str, extra: &str) -> String {
    format!(
        "version = 1\n[registry]\npath = \"models.toml\"\n[model]\nalias = \"{alias}\"\n{extra}"
    )
}

/// Runtime options with test defaults: fresh diagnostics and cues, default seams, no plugin
/// paths. Override single fields with struct update syntax (`..runtime_options(..)`).
pub fn runtime_options(
    secrets: &ProviderSecrets,
    clock: Arc<dyn Clock>,
    provider: Option<Arc<dyn ModelProvider>>,
) -> GatewayOptions {
    GatewayOptions {
        clock,
        provider,
        diagnostics: DiagnosticSink::new(secrets),
        cues: CueRecorder::new(),
        seams: GatewaySeams::default(),
        plugin_secrets_path: None,
        plugin_config_dir: None,
    }
}

/// Starts a gateway on an in-memory store with the default `CoreConfig`.
pub async fn start_runtime<D: DoorController + 'static>(
    cfg: GatewayConfig,
    secrets: &ProviderSecrets,
    doors: D,
    options: GatewayOptions,
) -> GatewayRuntime {
    GatewayRuntime::start(
        cfg,
        secrets,
        || Ok(MemStore::new()),
        CoreConfig::default(),
        doors,
        options,
    )
    .await
    .expect("start gateway")
}

/// Default config that selects model alias `alias`.
pub fn mock_config(alias: &str) -> GatewayConfig {
    let mut cfg = GatewayConfig::default();
    cfg.model.model = alias.to_owned();
    cfg
}

/// Config with short action, hook and model timeouts for tests that drive mock bodies.
pub fn test_gateway_config() -> GatewayConfig {
    let mut cfg = mock_config("mock-gpt");
    cfg.runtime.action_timeout_ms = 500;
    cfg.runtime.hook_timeout_ms = 500;
    cfg.runtime.model_timeout_ms = 5_000;
    cfg
}

/// Starts [`test_gateway_config`] on a virtual clock with an empty scripted provider and no
/// doors; returns the clock and the diagnostics sink the runtime writes to.
pub async fn start_test_gateway() -> (GatewayRuntime, Arc<VirtualClock>, DiagnosticSink) {
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let diagnostics = DiagnosticSink::new(&secrets);
    let rt = start_runtime(
        test_gateway_config(),
        &secrets,
        DoorsAdapter(NoopDoors),
        GatewayOptions {
            diagnostics: diagnostics.clone(),
            ..runtime_options(
                &secrets,
                clock.clone(),
                Some(Arc::new(ScriptedModelProvider::new())),
            )
        },
    )
    .await;
    (rt, clock, diagnostics)
}

/// Scripted provider that keeps every request it was asked, so a test can check what the model
/// was shown. Answers with no acts once the queued replies are used up.
#[derive(Debug)]
pub struct RecordingProvider {
    inner: ScriptedModelProvider,
    requests: Mutex<Vec<ModelRequest>>,
}

impl RecordingProvider {
    pub fn new() -> Self {
        let mut inner = ScriptedModelProvider::new();
        inner.set_fallback(ScriptedReply::text(r#"{"acts":[]}"#));
        Self {
            inner,
            requests: Mutex::default(),
        }
    }

    pub fn push(&self, reply: ScriptedReply) {
        self.inner.push(reply);
    }

    /// Requests since the last call, as text.
    pub fn take_prompts(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().expect("requests lock"))
            .iter()
            .map(|request| format!("{request:?}"))
            .collect()
    }
}

impl ModelProvider for RecordingProvider {
    fn provider_name(&self) -> &str {
        "recording"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());
        self.inner.invoke(request)
    }
}

/// A model reply with one `act` that calls `capability` at `place`.
pub fn act_reply(capability: &str, place: &str, payload: &str) -> ScriptedReply {
    ScriptedReply::text(
        serde_json::json!({
            "acts": [{
                "act": "act",
                "capability_id": capability,
                "places": [place],
                "people": [],
                "payload": payload.as_bytes(),
                "motivation": 5,
                "confidence_0_20": 20,
                "used_ids": [],
                "expected": null,
                "domain": null
            }]
        })
        .to_string(),
    )
}
