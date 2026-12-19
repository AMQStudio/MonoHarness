//! Registry-driven gateway wiring: alias routing through `config.apply` / `config.reload`,
//! same-alias route failover, per-purpose aliases, key admin, usage per alias and the alias
//! model list (fake local servers only; no network, no paid calls).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use monoharness_core::{ContextPlan, CoreConfig, MemStore, ModelPurpose, NoopDoors};
use monoharness_gateway::{
    CueRecorder, DailyBudgetTracker, DiagnosticSink, GatewayConfig, GatewayModelExecutor,
    GatewayOptions, GatewayOwner, GatewayRuntime, GatewaySeams, OwnerMode, OwnerParams,
    PluginEnvContext, PluginSupervisor, RestartPolicy, RunLog, SystemClock, build_model_routes,
    build_provider_from_config, parse_config_str,
};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId, Time};
use monoharness_reason::{ProviderSecrets, SecretString};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::fixtures;

type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>, String)>>>;

const CHAT_REPLY: &str = r#"{"model":"m","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":50,"total_tokens":150}}"#;

fn test_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("cat-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target")
}

/// Fake provider server answering any number of requests with `chat` (`status`, body).
fn serve(chat: (u16, &'static str)) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let seen: Seen = Arc::default();
    let seen_bg = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let seen = Arc::clone(&seen_bg);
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
                let (status, reply) = chat;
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
fn registry_text(base: &str, second: Option<&str>) -> String {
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

fn config_text(model: &str, extra: &str) -> String {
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

struct Env {
    rt: GatewayRuntime,
    owner: Arc<GatewayOwner>,
    log: RunLog,
    dir: TempDir,
}

async fn boot(base: &str, text: &str) -> Env {
    boot_with(base, None, text).await
}

async fn boot_with(base: &str, second: Option<&str>, text: &str) -> Env {
    let dir = test_dir();
    std::fs::write(dir.path().join("models.toml"), registry_text(base, second)).unwrap();
    let config_path = dir.path().join("monoharness.toml");
    std::fs::write(&config_path, text).unwrap();
    let cfg = parse_in(dir.path(), text);
    let secrets = ProviderSecrets::default();
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        || Ok(MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        GatewayOptions {
            clock: Arc::new(SystemClock::new()),
            provider: None,
            diagnostics: DiagnosticSink::new(&secrets),
            cues: CueRecorder::new(),
            seams: GatewaySeams::default(),
            plugin_secrets_path: None,
            plugin_config_dir: None,
        },
    )
    .await
    .expect("start gateway");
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
fn models_seen(seen: &Seen) -> Vec<String> {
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
    let listed = env.owner.models_list();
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
    assert_eq!(routes.main_route_names(), vec!["alpha".to_owned()]);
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
        DailyBudgetTracker::new(Time::from_millis(1), 1_000),
        DiagnosticSink::new(&ProviderSecrets::default()),
        CueRecorder::new(),
        Arc::new(SystemClock::new()),
    );
    let store = MemStore::new();
    let plan = ContextPlan::default();
    let classify = exec.prepare_request(ModelPurpose::Classify, &plan, &store);
    let reason = exec.prepare_request(ModelPurpose::Reason, &plan, &store);
    let consolidate = exec.prepare_request(ModelPurpose::Consolidate, &plan, &store);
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
        let _ = exec.execute_prepared(classify).await;
        let _ = exec.execute_prepared(reason).await;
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
    let env = boot(&base, &config_text("alpha", "")).await;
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
