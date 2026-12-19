//! Shared registry/config fixtures: the one place that knows the `models.toml` and
//! `[registry]`/`[model]` shapes, so a schema change touches this file only.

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

use std::sync::Arc;

use monoharness_core::{CoreConfig, MemStore};
use monoharness_gateway::{
    Clock, CueRecorder, DiagnosticSink, DoorController, GatewayConfig, GatewayOptions,
    GatewayRuntime, GatewaySeams,
};
use monoharness_reason::{ModelProvider, ProviderSecrets};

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
