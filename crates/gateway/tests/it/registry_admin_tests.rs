//! Registry-driven gateway wiring: alias routing through `config.apply` / `config.reload`,
//! same-alias route failover, per-purpose aliases, key admin, usage per alias and the alias
//! model list (fake local servers only; no network, no paid calls).

use crate::fixtures::{runtime_options, start_runtime};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use monoharness_core::{ContextPlan, MemStore, ModelPurpose, NoopDoors};
use monoharness_gateway::{
    CueRecorder, DailyBudgetTracker, DiagnosticSink, GatewayConfig, GatewayModelExecutor,
    GatewayOwner, GatewayRuntime, OwnerMode, OwnerParams, PluginEnvContext, PluginSupervisor,
    RestartPolicy, RunLog, SystemClock, build_model_routes, build_provider_from_config,
    parse_config_str,
};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId, Time};
use monoharness_reason::{ProviderSecrets, SecretString};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fixtures;

pub type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>, String)>>>;

pub const CHAT_REPLY: &str = r#"{"model":"m","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":50,"total_tokens":150}}"#;

fn test_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("cat-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target")
}

/// Fake provider server answering any number of requests with `chat` (`status`, body).
fn serve(chat: (u16, &'static str)) -> (String, Seen) {
    serve_with(move |_, _| chat)
}

/// Fake provider server whose answer depends on the request line and body.
pub fn serve_with(
    answer: impl Fn(&str, &str) -> (u16, &'static str) + Send + Sync + 'static,
) -> (String, Seen) {
    let answer = Arc::new(answer);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let seen: Seen = Arc::default();
    let seen_bg = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let seen = Arc::clone(&seen_bg);
            let answer = Arc::clone(&answer);
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut headers = Vec::new();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).expect("hdr");
                    let h = h.trim_end().to_owned();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_owned());
                        if k == "content-length" {
                            len = v.parse().unwrap_or(0);
                        }
                        headers.push((k, v));
                    }
                }
                let mut body = vec![0u8; len];
                reader.read_exact(&mut body).expect("body");
                let line = line.trim().to_owned();
                let (status, reply) = answer(&line, &String::from_utf8_lossy(&body));
                seen.lock().expect("lock").push((
                    line,
                    headers,
                    String::from_utf8_lossy(&body).into_owned(),
                ));
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });
    (format!("http://{addr}"), seen)
}

/// `models.toml` with one keyless provider per fake server (`base` first, optional `second`)
/// and the aliases the tests select. Upstream ids differ from aliases on purpose.
pub(crate) fn registry_text(base: &str, second: Option<&str>) -> String {
    let caps = "context_window = 8192\n[models.CAP.capabilities]\nreasoning = true\n";
    let model = |alias: &str, routes: &[(&str, &str)]| {
        fixtures::model_toml(alias, routes, &caps.replace("CAP", alias))
    };
    let mut out = String::from("schema = 1\n");
    out.push_str(&fixtures::provider_toml(
        "one",
        "openai_chat",
        &format!("{base}/v1"),
        None,
        "",
        0,
    ));
    if let Some(second) = second {
        out.push_str(&fixtures::provider_toml(
            "two",
            "openai_chat",
            &format!("{second}/v1"),
            None,
            "",
            0,
        ));
    }
    for (alias, upstream) in [
        ("alpha", "up-alpha"),
        ("beta", "up-beta"),
        ("big", "up-big"),
        ("small", "up-small"),
        ("model-one", "up-one"),
        ("model-two", "up-two"),
    ] {
        out.push_str(&model(alias, &[("one", upstream)]));
    }
    if second.is_some() {
        out.push_str(&model("twin", &[("one", "up-twin"), ("two", "up-twin-b")]));
    }
    out.push_str(
        "[models.old-model]\ndisplay_name = \"Old\"\nfamily = \"old\"\nretired = true\nretired_message = \"use alpha\"\nroutes = [{ provider = \"one\", model = \"up-old\" }]\n",
    );
    out
}

pub(crate) fn config_text(model: &str, extra: &str) -> String {
    fixtures::config_text(model, extra)
}

fn parse_in(dir: &Path, text: &str) -> GatewayConfig {
    parse_config_str(
        text,
        &dir.join("monoharness.toml"),
        &dir.join("secrets.toml"),
    )
    .expect("config")
}

fn percept(text: &str) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new("per_alice"),
        PlaceId::new("room:main"),
        Audience::new([ActorId::new("per_alice"), ActorId::new("soul")]),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.addressees = vec![ActorId::new("soul")];
    p
}

async fn wait_until<F: FnMut() -> bool>(what: &str, mut cond: F) {
    for _ in 0..600 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

pub struct Env {
    pub rt: GatewayRuntime,
    pub owner: Arc<GatewayOwner>,
    pub log: RunLog,
    pub dir: TempDir,
}

pub(crate) async fn boot(base: &str, text: &str) -> Env {
    boot_with(base, None, text).await
}

async fn boot_with(base: &str, second: Option<&str>, text: &str) -> Env {
    boot_registry(&registry_text(base, second), text).await
}

async fn boot_registry(registry: &str, text: &str) -> Env {
    boot_registry_with(registry, text, None).await
}

async fn boot_registry_with(
    registry: &str,
    text: &str,
    provider: Option<Arc<dyn monoharness_reason::ModelProvider>>,
) -> Env {
    boot_guarded(registry, text, provider, NoopDoors).await
}

/// [`boot`] behind `doors`, with `registry` as `models.toml`.
pub(crate) async fn boot_guarded<D: monoharness_gateway::DoorController + 'static>(
    registry: &str,
    text: &str,
    provider: Option<Arc<dyn monoharness_reason::ModelProvider>>,
    doors: D,
) -> Env {
    let dir = test_dir();
    std::fs::write(dir.path().join("models.toml"), registry).unwrap();
    let config_path = dir.path().join("monoharness.toml");
    std::fs::write(&config_path, text).unwrap();
    let cfg = parse_in(dir.path(), text);
    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        doors,
        runtime_options(&secrets, Arc::new(SystemClock::new()), provider),
    )
    .await;
    let handle = rt.handle();
    let log = RunLog::new(
        Arc::clone(handle.clock()),
        handle.diagnostics().clone(),
        None,
    );
    log.attach_diagnostics(handle.diagnostics());
    let sup = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.path().to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        Arc::new(SystemClock::new()),
        log.clone(),
        RestartPolicy::default(),
        vec![],
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle,
        supervisor: sup,
        runlog: log.clone(),
        mode: OwnerMode::Serve,
        config: cfg,
        config_path,
        secrets_path: dir.path().join("secrets.toml"),
        data_dir: dir.path().to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    }));
    Env {
        rt,
        owner,
        log,
        dir,
    }
}

/// Upstream `model` of every chat request a fake server saw.
pub fn models_seen(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(l, _, _)| l.starts_with("POST"))
        .filter_map(|(_, _, b)| serde_json::from_str::<Value>(b).ok())
        .filter_map(|v| v["model"].as_str().map(str::to_owned))
        .collect()
}

async fn run_turn(env: &Env, text: &str) {
    env.owner
        .handle()
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(percept(text))))
        .await
        .expect("turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn config_apply_switches_the_alias_and_the_upstream_model_follows() {
    let (base, seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("model-one", "")).await;
    let handle = env.owner.handle().clone();

    run_turn(&env, "first").await;
    wait_until("first model request", || !models_seen(&seen).is_empty()).await;
    assert!(
        models_seen(&seen).iter().all(|m| m == "up-one"),
        "{:?}",
        models_seen(&seen)
    );
    wait_until("first call settled", || handle.in_flight_model_calls() == 0).await;
    let before = models_seen(&seen).len();

    let report = env
        .owner
        .config_apply(&json!({ "model": { "alias": "model-two" } }))
        .await
        .expect("apply");
    assert!(report.provider);
    assert!(
        env.log
            .snapshot()
            .iter()
            .any(|e| e.source == "provider" && e.message.contains("model-two"))
    );

    run_turn(&env, "second").await;
    wait_until("second model request", || models_seen(&seen).len() > before).await;
    let after: Vec<String> = models_seen(&seen)[before..].to_vec();
    assert!(after.iter().all(|m| m == "up-two"), "{after:?}");
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn alias_switch_applies_live_to_the_reason_route() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    env.owner
        .config_apply(&json!({ "model": { "alias": "beta" } }))
        .await
        .expect("apply");
    let (_p, model) = env
        .owner
        .handle()
        .live_model()
        .route_for(ModelPurpose::Reason);
    assert_eq!(
        model, "beta",
        "routes carry the alias, never the upstream id"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn reload_registry_atomic() {
    let (base_a, seen_a) = serve((200, CHAT_REPLY));
    let (base_b, seen_b) = serve((200, CHAT_REPLY));
    let env = boot_with(&base_a, Some(&base_b), &config_text("twin", "")).await;
    let registry = env.dir.path().join("models.toml");

    // A broken registry is rejected whole and the previous routes keep serving.
    let good = std::fs::read_to_string(&registry).unwrap();
    std::fs::write(
        &registry,
        good.replace("provider = \"two\"", "provider = \"ghost\""),
    )
    .unwrap();
    let err = env
        .owner
        .config_reload()
        .await
        .expect_err("unknown provider");
    assert!(
        err.message.contains("unknown_provider") || err.message.contains("ghost"),
        "{}",
        err.message
    );
    run_turn(&env, "still old").await;
    wait_until("old route served", || !models_seen(&seen_a).is_empty()).await;
    assert!(models_seen(&seen_b).is_empty());
    wait_until("settled", || {
        env.owner.handle().in_flight_model_calls() == 0
    })
    .await;

    // Swapping the route order takes effect on the next request without restart.
    let swapped = good
        .replace(
            "routes = [{ provider = \"one\", model = \"up-twin\" }, { provider = \"two\", model = \"up-twin-b\" }]",
            "routes = [{ provider = \"two\", model = \"up-twin-b\" }, { provider = \"one\", model = \"up-twin\" }]",
        );
    assert_ne!(swapped, good, "fixture route line changed");
    std::fs::write(&registry, swapped).unwrap();
    let report = env.owner.config_reload().await.expect("reload");
    assert!(report.provider);
    assert!(report.aliases_added.is_empty() && report.aliases_retired.is_empty());
    run_turn(&env, "now new").await;
    wait_until("new route served", || !models_seen(&seen_b).is_empty()).await;
    assert_eq!(models_seen(&seen_b), vec!["up-twin-b".to_owned()]);

    // Adding an alias and retiring another is reported by the reload.
    let current = std::fs::read_to_string(&registry).unwrap();
    let edited = current
        .replace(
            "[models.alpha]\ndisplay_name = \"Name alpha\"\nfamily = \"alpha\"\n",
            "[models.alpha]\ndisplay_name = \"Name alpha\"\nfamily = \"alpha\"\nretired = true\nretired_message = \"gone\"\n",
        )
        + "[models.fresh]\ndisplay_name = \"Fresh\"\nfamily = \"fresh\"\nroutes = [{ provider = \"one\", model = \"up-fresh\" }]\n";
    std::fs::write(&registry, edited).unwrap();
    let report = env
        .owner
        .config_reload()
        .await
        .expect("reload with changes");
    assert_eq!(report.aliases_added, vec!["fresh".to_owned()]);
    assert_eq!(report.aliases_retired, vec!["alpha".to_owned()]);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn route_failover_same_alias_only() {
    let (base_a, seen_a) = serve((503, r#"{"error":{"message":"down"}}"#));
    let (base_b, seen_b) = serve((200, CHAT_REPLY));
    let env = boot_with(
        &base_a,
        Some(&base_b),
        &config_text(
            "twin",
            "[registry.fallback]\nbackoff_base_ms = 0\nmax_retries = 0\n",
        ),
    )
    .await;
    run_turn(&env, "hello").await;
    wait_until("fallback route served", || !models_seen(&seen_b).is_empty()).await;
    assert!(
        !models_seen(&seen_a).is_empty(),
        "primary route tried first"
    );
    // Only routes of the same alias are ever contacted, with their own upstream ids.
    assert_eq!(models_seen(&seen_a)[0], "up-twin");
    assert_eq!(models_seen(&seen_b), vec!["up-twin-b".to_owned()]);
    wait_until("usage recorded", || {
        env.owner.usage_get()["purposes"]
            .as_array()
            .is_some_and(|p| !p.is_empty())
    })
    .await;
    let rows = env.owner.usage_get();
    let row = &rows["purposes"][0];
    assert_eq!(
        row["model"],
        json!("twin"),
        "usage stores the alias, not the route name"
    );
    assert_eq!(
        row["provider"],
        json!("two"),
        "usage records the route actually used"
    );
    assert_eq!(
        row["upstream_model"],
        json!("up-twin-b"),
        "usage records the upstream id of the route actually used"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn route_context_window_comes_from_the_registry() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    assert_eq!(
        env.owner
            .handle()
            .live_model()
            .context_window_for(ModelPurpose::Reason),
        Some(8192)
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn models_list_returns_aliases_and_never_upstream_ids() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let listed = env.owner.models_list().await;
    let rows = listed["models"].as_array().unwrap();
    let alpha = rows.iter().find(|m| m["alias"] == "alpha").expect("alpha");
    assert_eq!(alpha["display_name"], json!("Name alpha"));
    assert_eq!(alpha["current"], json!(true));
    assert_eq!(alpha["retired"], json!(false));
    assert_eq!(alpha["supports_reasoning"], json!(true));
    let old = rows
        .iter()
        .find(|m| m["alias"] == "old-model")
        .expect("old");
    assert_eq!(old["retired"], json!(true));
    assert_eq!(old["retired_message"], json!("use alpha"));
    let text = listed.to_string();
    assert!(
        !text.contains("up-alpha") && !text.contains(&base),
        "{text}"
    );

    let providers = env.owner.providers_list().expect("providers");
    assert_eq!(providers["current"]["provider"], json!("one"));
    assert_eq!(providers["current"]["model"], json!("alpha"));
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn selecting_a_retired_or_unknown_alias_fails_closed_and_keeps_the_old_route() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    for alias in ["old-model", "no-such-alias"] {
        let err = env
            .owner
            .config_apply(&json!({ "model": { "alias": alias } }))
            .await
            .expect_err(alias);
        assert!(err.message.contains(alias), "{}", err.message);
    }
    let (_p, model) = env
        .owner
        .handle()
        .live_model()
        .route_for(ModelPurpose::Reason);
    assert_eq!(model, "alpha");
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn secrets_set_writes_0600_keeps_other_content_and_never_logs_the_key() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let secrets_path = env.dir.path().join("secrets.toml");
    std::fs::write(&secrets_path, "embed_api_key = \"keep-me\"\n").unwrap();

    let r = env
        .owner
        .secrets_set("one", "sk-test-123456")
        .await
        .expect("set");
    assert_eq!(r["ok"], json!(true));
    assert!(
        r.to_string().find("sk-test").is_none(),
        "key must not be echoed"
    );
    let mode = std::fs::metadata(&secrets_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let raw = std::fs::read_to_string(&secrets_path).unwrap();
    assert!(raw.contains("embed_api_key = \"keep-me\""), "{raw}");
    assert!(raw.contains("[providers.one]"), "{raw}");

    let list = env.owner.providers_list().expect("list");
    let row = list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "one")
        .unwrap()
        .clone();
    assert_eq!(row["key_set"], json!(true));
    assert_eq!(row["key_source"], json!("secrets"));
    assert!(!list.to_string().contains("sk-test"));
    assert!(
        !env.log
            .snapshot()
            .iter()
            .any(|e| e.message.contains("sk-test-123456")),
        "key leaked into the run log"
    );

    assert_eq!(
        env.owner.secrets_set("one", "a\nb").await.unwrap_err().code,
        -32602
    );
    assert_eq!(
        env.owner.secrets_set("nope", "k").await.unwrap_err().code,
        -32602,
        "only providers of the registry accept keys"
    );
    env.rt.shutdown().await;
}

#[test]
fn registry_provider_resolves_key_and_endpoint_from_secrets_and_the_registry() {
    let (base, seen) = serve((200, CHAT_REPLY));
    let dir = test_dir();
    std::fs::write(
        dir.path().join("models.toml"),
        registry_text(&base, None).replace(
            "keyless = true\n",
            "api_key_env = \"MONO_TEST_NEVER_SET_KEY\"\n",
        ),
    )
    .unwrap();
    let cfg = parse_in(dir.path(), &config_text("alpha", ""));
    let no_key = build_provider_from_config(&cfg, &ProviderSecrets::default())
        .map(|_| ())
        .expect_err("missing key env fails closed");
    assert!(
        no_key.to_string().contains("MONO_TEST_NEVER_SET_KEY"),
        "{no_key}"
    );

    let secrets = monoharness_gateway::parse_secrets_toml_str(
        "[providers.one]\napi_key = \"per-provider\"\n",
        Path::new("secrets.toml"),
    )
    .expect("secrets");
    let provider = build_provider_from_config(&cfg, &secrets).expect("provider");
    let routes = build_model_routes(&cfg, &secrets, None).expect("routes");
    let exec_check = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        DailyBudgetTracker::new(Time::from_millis(1), Some(1_000)),
        DiagnosticSink::new(&secrets),
        CueRecorder::new(),
        Arc::new(SystemClock::new()),
    );
    assert_eq!(
        exec_check.live_model().route_for(ModelPurpose::Reason).1,
        "alpha"
    );
    let req = monoharness_reason::ModelRequest::text(
        monoharness_protocol::EventId::new(1),
        ModelPurpose::Reason,
        "alpha",
        "sys",
        "usr",
    );
    provider.invoke(&req).expect("invoke");
    let seen = seen.lock().unwrap();
    assert!(
        seen[0].0.starts_with("POST /v1/chat/completions"),
        "{}",
        seen[0].0
    );
    let auth = seen[0]
        .1
        .iter()
        .find(|(k, _)| k == "authorization")
        .map(|(_, v)| v.as_str());
    assert_eq!(auth, Some("Bearer per-provider"));
    assert!(
        seen[0].2.contains("up-alpha"),
        "upstream id comes from the route: {}",
        seen[0].2
    );
}

#[test]
fn purpose_alias_routes_classify_to_its_alias_and_reason_to_the_main_alias() {
    let (base, seen) = serve((200, CHAT_REPLY));
    let dir = test_dir();
    std::fs::write(dir.path().join("models.toml"), registry_text(&base, None)).unwrap();
    let cfg = parse_in(
        dir.path(),
        &config_text("big", "[model.purposes.classify]\nalias = \"small\"\n"),
    );
    assert_eq!(cfg.model.purposes["classify"].model, "small");

    let routes = build_model_routes(&cfg, &ProviderSecrets::default(), None).expect("routes");
    let exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        DailyBudgetTracker::new(Time::from_millis(1), Some(1_000)),
        DiagnosticSink::new(&ProviderSecrets::default()),
        CueRecorder::new(),
        Arc::new(SystemClock::new()),
    );
    let store = MemStore::new();
    let plan = ContextPlan::default();
    let classify = exec
        .prepare_request_for_soul("soul", ModelPurpose::Classify, &plan, &store)
        .expect("classify req");
    let reason = exec
        .prepare_request_for_soul("soul", ModelPurpose::Reason, &plan, &store)
        .expect("reason req");
    let consolidate = exec
        .prepare_request_for_soul("soul", ModelPurpose::Consolidate, &plan, &store)
        .expect("consolidate req");
    assert_eq!(classify.model, "small");
    assert_eq!(reason.model, "big");
    assert_eq!(
        consolidate.model, "big",
        "absent purpose falls back to [model]"
    );
    assert_eq!(
        exec.live_model().route_for(ModelPurpose::Classify).1,
        "small"
    );

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let _ = exec.execute_prepared_cancellable(classify).await;
        let _ = exec.execute_prepared_cancellable(reason).await;
    });
    let mut m = models_seen(&seen);
    m.sort();
    assert_eq!(m, vec!["up-big".to_owned(), "up-small".to_owned()]);
    std::thread::spawn(move || drop(rt)).join().unwrap();
}

#[test]
fn purpose_config_rejects_unknown_purpose_and_missing_alias() {
    for bad in [
        "version = 1\n[model.purposes.titler]\nalias = \"x\"\n",
        "version = 1\n[model.purposes.classify]\n",
        "version = 1\n[model.purposes.classify]\nalias = \"x\"\nprovider = \"nope\"\n",
    ] {
        assert!(
            parse_config_str(bad, Path::new("monoharness.toml"), Path::new(".")).is_err(),
            "{bad}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn usage_counts_per_purpose_and_cost_follows_alias_prices() {
    let (base, seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;

    run_turn(&env, "hello").await;
    wait_until("model call", || !models_seen(&seen).is_empty()).await;
    wait_until("usage recorded", || {
        env.owner.usage_get()["purposes"]
            .as_array()
            .is_some_and(|p| !p.is_empty())
    })
    .await;
    let u = env.owner.usage_get();
    assert!(
        u["cost_usd"].is_null(),
        "no price known: cost hidden, not 0: {u}"
    );
    let rows = u["purposes"].as_array().unwrap();
    assert_eq!(rows[0]["model"], json!("alpha"));
    assert_eq!(rows[0]["input_tokens"], json!(100));
    assert_eq!(rows[0]["output_tokens"], json!(50));
    assert_eq!(u["budget"]["used"], json!(150));
    assert!(env.owner.status()["budget"]["cost_usd"].is_null());

    // User-entered price keyed by alias: $2/M in, $4/M out -> 0.0004 per call.
    env.owner
        .config_apply(&json!({ "model": { "prices": { "alpha": {
            "input_per_mtok": 2.0, "output_per_mtok": 4.0 } } } }))
        .await
        .expect("apply prices");
    let u = env.owner.usage_get();
    let calls = rows
        .iter()
        .map(|r| r["calls"].as_u64().unwrap())
        .sum::<u64>() as f64;
    let cost = u["cost_usd"].as_f64().expect("priced");
    assert!(
        (cost - 0.0004 * calls).abs() < 1e-9,
        "cost {cost} calls {calls}"
    );
    env.rt.shutdown().await;
}

#[test]
fn secret_string_never_prints() {
    assert_eq!(format!("{:?}", SecretString::new("sk-x")), "[REDACTED]");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn rate_limited_turn_records_failure_with_message_and_a_provider_log_entry() {
    const BODY: &str = r#"{"error":{"message":"slow down please"}}"#;
    let (base, _seen) = serve((429, BODY));
    let env = boot(
        &base,
        &config_text("alpha", "[registry.fallback]\nmax_retries = 0\n"),
    )
    .await;
    let handle = env.owner.handle().clone();
    run_turn(&env, "hello").await;
    let mut detail = None;
    for _ in 0..300 {
        let events = handle.read_events().await.unwrap();
        detail = events.iter().find_map(|e| match &e.detail {
            Some(monoharness_core::EventDetail::Failure { detail, .. }) => Some(detail.clone()),
            _ => None,
        });
        if detail.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let detail = detail.expect("failure event");
    assert!(
        detail.contains("rate_limit")
            && detail.contains("429")
            && detail.contains("slow down please"),
        "{detail}"
    );
    assert!(
        env.log
            .snapshot()
            .iter()
            .any(|e| e.source == "provider" && e.message.contains("429")),
        "provider log entry with status 429"
    );
    env.rt.shutdown().await;
}

#[test]
fn provider_presets_valid() {
    let presets = monoharness_gateway::provider_presets::provider_presets();
    let ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        presets.len(),
        27,
        "all catalog presets plus palepale: {ids:?}"
    );
    for required in [
        "openai",
        "anthropic",
        "gemini",
        "openrouter",
        "groq",
        "mistral",
        "xai",
        "deepseek",
        "together",
        "fireworks",
        "cerebras",
        "deepinfra",
        "nvidia",
        "moonshot",
        "zai",
        "minimax",
        "dashscope",
        "huggingface",
        "sambanova",
        "novita",
        "opencode-go",
        "opencode-zen",
        "ollama",
        "lm-studio",
        "llama-cpp",
        "vllm",
        "palepale",
    ] {
        assert!(ids.contains(&required), "missing preset {required}");
    }
    for preset in &presets {
        let mut doc_mut = toml_edit::DocumentMut::new();
        doc_mut.insert("schema", toml_edit::value(1));
        doc_mut.insert(
            "providers",
            toml_edit::Item::Table({
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                t
            }),
        );
        monoharness_gateway::provider_presets::add_preset_to_document(&mut doc_mut, preset)
            .unwrap_or_else(|e| panic!("add preset {}: {e}", preset.id));
        let doc = doc_mut.to_string();
        let registry = monoharness_reason::model::registry::Registry::parse(&doc)
            .unwrap_or_else(|e| panic!("preset {} must parse: {e}", preset.id));
        let def = registry.provider(&preset.id).expect("preset provider");
        assert_eq!(def.base_url, preset.base_url, "preset {}", preset.id);
        assert_eq!(
            def.api_key_env.as_deref(),
            preset.api_key_env.as_deref(),
            "preset {}",
            preset.id
        );
        if preset.keyless() {
            assert!(
                doc.contains("keyless = true"),
                "preset {}: {doc}",
                preset.id
            );
        }
        assert_eq!(def.retry.max_retries, preset.retry.max_retries);
        assert!(def.enabled, "preset {} starts enabled", preset.id);
        if preset.id == "openai" {
            assert_eq!(
                def.output_limit_param.as_deref(),
                Some("max_completion_tokens"),
                "openai preset uses the non-deprecated output limit parameter"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn add_provider_from_preset() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let registry_path = env.dir.path().join("models.toml");
    let raw = std::fs::read_to_string(&registry_path).unwrap();
    std::fs::write(&registry_path, format!("# my registry\n{raw}")).unwrap();

    let presets = env.owner.providers_presets();
    let openrouter = presets["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "openrouter")
        .expect("openrouter preset");
    assert_eq!(openrouter["added"], json!(false));
    assert_eq!(openrouter["display_name"], json!("OpenRouter"));

    let added = env
        .owner
        .provider_add_from_preset("openrouter", Some("sk-preset-test"))
        .await
        .expect("add provider from preset");
    assert_eq!(added["provider"], json!("openrouter"));
    assert!(
        !added.to_string().contains("sk-preset-test"),
        "key never echoed: {added}"
    );

    let after = std::fs::read_to_string(&registry_path).unwrap();
    assert!(
        after.contains("# my registry"),
        "user comment survives:\n{after}"
    );
    assert!(
        after.contains("api_key_env = \"OPENROUTER_API_KEY\""),
        "preset written:\n{after}"
    );
    let secrets = std::fs::read_to_string(env.dir.path().join("secrets.toml")).unwrap();
    assert!(
        secrets.contains("sk-preset-test"),
        "key stored in secrets.toml"
    );

    let providers = env.owner.providers_list().expect("providers");
    let row = providers["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "openrouter")
        .expect("openrouter in providers list");
    assert_eq!(row["key_set"], json!(true), "{row}");
    assert_eq!(row["enabled"], json!(true), "{row}");

    // A second add fails cleanly and writes nothing.
    let err = env
        .owner
        .provider_add_from_preset("openrouter", Some("sk-other"))
        .await
        .expect_err("already exists");
    assert!(err.message.contains("openrouter"), "{}", err.message);
    assert_eq!(std::fs::read_to_string(&registry_path).unwrap(), after);

    let err = env
        .owner
        .provider_add_from_preset("no-such-preset", None)
        .await
        .expect_err("unknown preset");
    assert!(err.message.contains("no-such-preset"), "{}", err.message);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn disabled_provider_not_routed() {
    let (base_a, seen_a) = serve((200, CHAT_REPLY));
    let (base_b, seen_b) = serve((200, CHAT_REPLY));
    let env = boot_with(&base_a, Some(&base_b), &config_text("twin", "")).await;

    let toggled = env
        .owner
        .provider_set_enabled("one", false)
        .await
        .expect("disable provider one");
    assert_eq!(toggled["enabled"], json!(false));
    assert_eq!(
        toggled["current_model_unroutable"],
        json!(false),
        "twin still has the enabled provider two: {toggled}"
    );

    let providers = env.owner.providers_list().expect("providers");
    let rows = providers["providers"].as_array().unwrap();
    let one = rows.iter().find(|p| p["id"] == "one").expect("one");
    let two = rows.iter().find(|p| p["id"] == "two").expect("two");
    assert_eq!(one["enabled"], json!(false), "{one}");
    assert_eq!(two["enabled"], json!(true), "{two}");

    // Aliases served only by the disabled provider leave the picker list;
    // the twin alias keeps its enabled route.
    let listed = env.owner.models_list().await;
    let aliases: Vec<&str> = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["alias"].as_str())
        .collect();
    assert!(aliases.contains(&"twin"), "{aliases:?}");
    assert!(
        !aliases.contains(&"beta"),
        "only-on-one alias hidden: {aliases:?}"
    );
    assert!(
        !aliases.contains(&"alpha"),
        "only-on-one alias hidden: {aliases:?}"
    );

    assert_eq!(
        env.owner
            .handle()
            .live_model()
            .label_for(ModelPurpose::Reason),
        "two",
        "primary route is the enabled provider"
    );
    run_turn(&env, "hello").await;
    wait_until("enabled route served", || !models_seen(&seen_b).is_empty()).await;
    assert!(
        models_seen(&seen_a).is_empty(),
        "disabled provider never contacted: {:?}",
        models_seen(&seen_a)
    );
    assert_eq!(models_seen(&seen_b), vec!["up-twin-b".to_owned()]);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn registry_write_is_atomic() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let registry_path = env.dir.path().join("models.toml");

    env.owner
        .provider_add_from_preset("anthropic", None)
        .await
        .expect("add provider");
    env.owner
        .provider_set_enabled("anthropic", false)
        .await
        .expect("toggle provider");

    let names: Vec<String> = std::fs::read_dir(env.dir.path())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    assert!(
        names.iter().all(|n| !n.ends_with(".tmp")),
        "no temp file left behind: {names:?}"
    );
    let content = std::fs::read_to_string(&registry_path).unwrap();
    assert!(
        content.contains("api_key_env = \"ANTHROPIC_API_KEY\""),
        "complete content:\n{content}"
    );
    let registry = monoharness_reason::model::registry::Registry::parse(&content)
        .expect("registry content is complete and valid");
    assert!(registry.provider("anthropic").is_some());
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn add_provider_with_bad_key_writes_nothing() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let registry_path = env.dir.path().join("models.toml");
    let before = std::fs::read_to_string(&registry_path).unwrap();

    // A key with control characters is rejected before anything is written.
    let err = env
        .owner
        .provider_add_from_preset("openai", Some("sk-bad\nkey"))
        .await
        .expect_err("control-character key");
    assert!(err.message.contains("api_key"), "{}", err.message);
    assert_eq!(std::fs::read_to_string(&registry_path).unwrap(), before);

    // When storing the key fails, the previous registry content is restored.
    let secrets_path = env.dir.path().join("secrets.toml");
    if secrets_path.exists() {
        std::fs::remove_file(&secrets_path).unwrap();
    }
    std::fs::create_dir(&secrets_path).unwrap();
    let err = env
        .owner
        .provider_add_from_preset("openrouter", Some("sk-good"))
        .await
        .expect_err("secrets storage fails");
    assert!(
        !err.message.contains("sk-good"),
        "key never echoed: {}",
        err.message
    );
    let after = std::fs::read_to_string(&registry_path).unwrap();
    assert_eq!(after, before, "registry restored after secrets failure");
    assert!(!after.contains("openrouter"));
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn disabling_current_provider_succeeds_and_reports_unroutable() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;

    // The current alias (alpha) is served only by provider one.
    let result = env
        .owner
        .provider_set_enabled("one", false)
        .await
        .expect("disabling the current provider still succeeds");
    assert_eq!(result["enabled"], json!(false), "{result}");
    assert_eq!(result["current_model_unroutable"], json!(true), "{result}");

    let providers = env.owner.providers_list().expect("providers");
    let row = providers["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "one")
        .expect("provider one");
    assert_eq!(row["enabled"], json!(false), "{row}");
    let listed = env.owner.models_list().await;
    let aliases: Vec<&str> = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["alias"].as_str())
        .collect();
    assert!(
        !aliases.contains(&"alpha"),
        "current alias hidden with no enabled provider: {aliases:?}"
    );
    env.rt.shutdown().await;
}

fn custom_spec(id: &str) -> monoharness_gateway::provider_presets::CustomProvider {
    use monoharness_gateway::provider_presets::CustomProvider;
    CustomProvider {
        id: id.to_owned(),
        display_name: Some("Custom".to_owned()),
        dialect: "openai_chat".to_owned(),
        base_url: "https://my.example/v1".to_owned(),
        api_key_env: Some("CUSTOM_API_KEY".to_owned()),
        api_key: Some("sk-custom".to_owned()),
        nested_reasoning: true,
        response_format: false,
        named_tool_choice: false,
        parallel_tool_calls: false,
        output_limit_param: Some("max_tokens".to_owned()),
        omit_output_limit_for_reasoning: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn add_custom_provider() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let registry_path = env.dir.path().join("models.toml");

    let added = env
        .owner
        .provider_add_custom(&custom_spec("my-cloud"))
        .await
        .expect("add custom provider");
    assert_eq!(added["provider"], json!("my-cloud"), "{added}");
    assert!(!added.to_string().contains("sk-custom"), "{added}");
    let content = std::fs::read_to_string(&registry_path).unwrap();
    assert!(
        content.contains("api_key_env = \"CUSTOM_API_KEY\""),
        "{content}"
    );
    assert!(content.contains("nested_reasoning = true"), "{content}");
    let secrets = std::fs::read_to_string(env.dir.path().join("secrets.toml")).unwrap();
    assert!(secrets.contains("sk-custom"), "key stored in secrets.toml");
    let providers = env.owner.providers_list().expect("providers");
    let row = providers["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "my-cloud")
        .expect("custom provider listed");
    assert_eq!(row["key_set"], json!(true), "{row}");
    assert_eq!(row["enabled"], json!(true), "{row}");

    // A keyless loopback provider over plain http is accepted.
    let mut local = custom_spec("local-box");
    local.base_url = "http://127.0.0.1:9999/v1".to_owned();
    local.api_key_env = None;
    local.api_key = None;
    env.owner
        .provider_add_custom(&local)
        .await
        .expect("loopback keyless custom provider");
    let content = std::fs::read_to_string(&registry_path).unwrap();
    assert!(content.contains("keyless = true"), "{content}");
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn custom_provider_rejects_bad_input() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot(&base, &config_text("alpha", "")).await;
    let registry_path = env.dir.path().join("models.toml");
    let before = std::fs::read_to_string(&registry_path).unwrap();

    let bad_id = custom_spec("Bad_Id!");
    let duplicate = custom_spec("one");
    let mut plain_http = custom_spec("plain-http");
    plain_http.base_url = "http://example.com/v1".to_owned();
    let mut userinfo_http = custom_spec("userinfo-http");
    userinfo_http.base_url = "http://127.0.0.1:80@example.com/v1".to_owned();
    let mut bad_dialect = custom_spec("bad-dialect");
    bad_dialect.dialect = "bogus".to_owned();
    let mut key_without_env = custom_spec("key-no-env");
    key_without_env.api_key_env = None;
    let empty_id = custom_spec("");

    let cases: Vec<(monoharness_gateway::provider_presets::CustomProvider, &str)> = vec![
        (bad_id.clone(), "invalid provider id"),
        (empty_id.clone(), "invalid provider id"),
        (duplicate.clone(), "already exists"),
        (plain_http.clone(), "base_url"),
        (userinfo_http.clone(), "base_url"),
        (bad_dialect.clone(), "dialect"),
        (key_without_env.clone(), "api_key_env"),
    ];
    for (spec, needle) in cases {
        let err = env
            .owner
            .provider_add_custom(&spec)
            .await
            .expect_err("invalid custom provider");
        assert!(err.message.contains(needle), "{needle} in: {}", err.message);
        assert_eq!(
            std::fs::read_to_string(&registry_path).unwrap(),
            before,
            "nothing written for {needle}"
        );
    }
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn models_list_uses_discovery_and_normalizes_efforts_per_family() {
    const MODELS_BODY: &str = r#"{
        "object": "list",
        "data": [
            {
                "id": "deepseek-reasoner",
                "reasoning_efforts": ["none", "minimal", "low", "medium", "high", "xhigh", "max"],
                "capabilities": { "reasoning": true }
            },
            {
                "id": "openai/o3-mini",
                "supported_parameters": ["max_tokens", "reasoning", "tools"]
            }
        ]
    }"#;
    let (base, seen) = serve((200, MODELS_BODY));
    let reg = format!(
        r#"schema = 1

[defaults.provider]
nested_reasoning = false
response_format = true
named_tool_choice = true
parallel_tool_calls = true

[defaults.provider.retry]
max_retries = 0
backoff_base_ms = 1
honor_x_should_retry = false
honor_retry_after = false

[providers.one]
dialect = "openai_chat"
base_url = "{base}"
keyless = true

[models.ds]
display_name = "DeepSeek Reasoner"
[[models.ds.routes]]
provider = "one"
model = "deepseek-reasoner"

[models.o3]
display_name = "OpenAI o3-mini"
[[models.o3.routes]]
provider = "one"
model = "openai/o3-mini"
"#
    );
    let env = boot_registry(&reg, &config_text("ds", "")).await;

    let listed = env.owner.models_list().await;
    let rows = listed["models"].as_array().unwrap();
    let ds = rows.iter().find(|m| m["alias"] == "ds").expect("ds");
    assert_eq!(ds["efforts"], json!(["off", "low", "high", "max"]));
    assert_eq!(ds["supports_reasoning"], json!(true));

    let o3 = rows.iter().find(|m| m["alias"] == "o3").expect("o3");
    assert_eq!(o3["efforts"], json!(["off", "low", "medium", "high"]));
    assert_eq!(o3["supports_reasoning"], json!(true));

    let models_hits = |seen: &Seen| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(line, _, _)| line.starts_with("GET ") && line.contains("/models"))
            .count()
    };
    assert_eq!(
        models_hits(&seen),
        1,
        "discovery is cached after first call"
    );

    // Second call uses cache.
    let _ = env.owner.models_list().await;
    assert_eq!(models_hits(&seen), 1);

    // Reload clears discovery cache; next models_list re-fetches.
    env.owner.config_reload().await.expect("reload");
    let _ = env.owner.models_list().await;
    assert_eq!(models_hits(&seen), 2);

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn provider_folder_toggle_creates_alias_and_updates_lock() {
    const MODELS_BODY: &str = r#"{
        "object": "list",
        "data": [
            {
                "id": "deepseek-reasoner",
                "reasoning_efforts": ["none", "low", "high", "max"],
                "default_max_output_tokens": 12000,
                "max_output_tokens": 65536,
                "capabilities": { "reasoning": true }
            },
            {
                "id": "plain/chat-model",
                "max_output_tokens": 4096
            }
        ]
    }"#;
    let (base, _) = serve((200, MODELS_BODY));
    let reg = format!(
        r#"schema = 1

[defaults.provider]
nested_reasoning = false
response_format = true
named_tool_choice = true
parallel_tool_calls = true

[defaults.provider.retry]
max_retries = 0
backoff_base_ms = 1
honor_x_should_retry = false
honor_retry_after = false

[providers.one]
dialect = "openai_chat"
base_url = "{base}"
keyless = true

[models.ds]
display_name = "DeepSeek Reasoner"
[[models.ds.routes]]
provider = "one"
model = "deepseek-reasoner"
"#
    );
    let env = boot_registry(&reg, &config_text("ds", "")).await;

    let listed = env.owner.provider_models_list("one").await.expect("list");
    let rows = listed["models"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let ds = rows
        .iter()
        .find(|m| m["id"] == "deepseek-reasoner")
        .expect("ds");
    assert_eq!(ds["enabled"], json!(true));
    assert_eq!(ds["alias"], json!("ds"));
    assert_eq!(ds["default_max_output_tokens"], json!(12_000));

    let chat = rows
        .iter()
        .find(|m| m["id"] == "plain/chat-model")
        .expect("chat");
    assert_eq!(chat["enabled"], json!(false));
    assert!(chat["alias"].is_null());

    // Enable discovered model: writes immutable alias to models.toml + updates models.lock.
    let enabled = env
        .owner
        .provider_set_model_enabled("one", "plain/chat-model", true)
        .await
        .expect("enable");
    let new_alias = enabled["alias"].as_str().expect("alias").to_owned();
    assert_eq!(enabled["created"], json!(true));
    assert_eq!(enabled["enabled"], json!(true));

    let reg_path = env.dir.path().join("models.toml");
    let lock_path = env.dir.path().join("models.lock");
    let lock_text = std::fs::read_to_string(&lock_path).expect("models.lock written");
    let lock =
        monoharness_reason::model::registry::RegistryLock::parse(&lock_text).expect("valid lock");
    assert!(lock.aliases.contains_key("ds"));
    assert!(lock.aliases.contains_key(&new_alias));

    let reg_text = std::fs::read_to_string(&reg_path).expect("models.toml");
    let parsed = monoharness_reason::model::registry::Registry::parse(&reg_text).expect("parse");
    parsed.check_lock(&lock).expect("lock matches");
    let added = parsed.model(&new_alias).expect("alias present");
    assert!(!added.retired());

    // Disable retires the alias instead of deleting it so models.lock stays valid.
    let disabled = env
        .owner
        .provider_set_model_enabled("one", "plain/chat-model", false)
        .await
        .expect("disable");
    assert_eq!(disabled["enabled"], json!(false));
    assert_eq!(disabled["alias"], json!(new_alias));

    let reg_text = std::fs::read_to_string(&reg_path).expect("models.toml");
    let parsed = monoharness_reason::model::registry::Registry::parse(&reg_text).expect("parse");
    parsed.check_lock(&lock).expect("lock still matches");
    assert!(parsed.model(&new_alias).expect("alias kept").retired());

    // Re-enable clears retired flag.
    let re_enabled = env
        .owner
        .provider_set_model_enabled("one", "plain/chat-model", true)
        .await
        .expect("re-enable");
    assert_eq!(re_enabled["enabled"], json!(true));
    assert_eq!(re_enabled["created"], json!(false));

    env.rt.shutdown().await;
}

/// A fresh install: an empty registry, no selected alias and no provider.
pub async fn boot_fresh() -> Env {
    boot_registry_with(
        "schema = 1\n",
        "version = 1\n[registry]\npath = \"models.toml\"\n",
        Some(Arc::new(monoharness_reason::ScriptedModelProvider::new())),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn first_provider_and_first_model_succeed_without_a_selected_alias() {
    let (base, _seen) = serve((200, CHAT_REPLY));
    let env = boot_fresh().await;

    env.owner
        .provider_add_custom(
            &serde_json::from_value(json!({
                "id": "mine", "dialect": "openai_chat", "base_url": format!("{base}/v1")
            }))
            .expect("custom provider"),
        )
        .await
        .expect("adding the first provider succeeds");
    let ready = |env: &Env| env.owner.providers_list().expect("list")["current"]["ready"].clone();
    assert_eq!(ready(&env), json!(false), "a provider alone cannot answer");

    let enabled = env
        .owner
        .provider_set_model_enabled("mine", "m", true)
        .await
        .expect("enabling the first model succeeds");
    assert_eq!(
        json!(env.owner.model_settings().model),
        enabled["alias"],
        "the first enabled model is selected"
    );
    assert_eq!(ready(&env), json!(true));
    env.rt.shutdown().await;
}
