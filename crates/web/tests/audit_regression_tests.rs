//! Regression tests for the backend audit findings (HIGH #2/#4/#5):
//! model discovery refresh, structured SSE errors, `web:soul` streaming,
//! and artifact revision numbering. Offline: fake HTTP provider + scripted
//! model provider, no paid calls.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::StatusCode;
use monoharness_core::{CoreConfig, MemStore, NoopDoors};
use monoharness_gateway::{
    CueRecorder, DiagnosticSink, GatewayConfig, GatewayOptions, GatewayOwner, GatewayRuntime,
    GatewaySeams, OwnerMode, OwnerParams, PluginEnvContext, PluginSupervisor, RestartPolicy,
    RunLog, SystemClock, parse_config_str,
};
use monoharness_protocol::ActorId;
use monoharness_reason::{
    ProviderFailureClass, ProviderSecrets, ScriptedModelProvider, ScriptedReply,
};
use monoharness_web::{AppState, AuthState, build_app};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

const MODELS_REPLY: &str = r#"{"data":[{"id":"alpha"}]}"#;
const CHAT_REPLY: &str = r#"{"model":"m","choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;

fn serve_fake() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake provider");
    let addr = listener.local_addr().expect("addr");
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 {
                        break;
                    }
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = reader.read_exact(&mut body);
                let reply = if line.contains("/models") {
                    MODELS_REPLY
                } else {
                    CHAT_REPLY
                };
                let resp = format!(
                    "HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });
    format!("http://{addr}")
}

struct Env {
    rt: GatewayRuntime,
    state: AppState,
    app: Router,
    _dir: TempDir,
    cookie: String,
    csrf: String,
}

async fn finish_boot(
    cfg: GatewayConfig,
    dir: TempDir,
    provider: Option<Arc<dyn monoharness_reason::ModelProvider>>,
) -> Env {
    let config_path = dir.path().join("monoharness.toml");
    let secrets = ProviderSecrets::default();
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        || Ok(MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        GatewayOptions {
            clock: Arc::new(SystemClock::new()),
            provider,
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
        cfg.effective_plugins(),
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle,
        supervisor: sup,
        runlog: log,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path,
        secrets_path: dir.path().join("secrets.toml"),
        data_dir: dir.path().to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    }));
    let auth = Arc::new(AuthState::generate(4173));
    let csrf = auth.csrf_token().to_owned();
    let cookie = format!("mono_session={}", auth.session_id());
    let state = AppState::new(owner, auth, dir.path().to_path_buf(), None);
    let app = build_app(state.clone());
    Env {
        rt,
        state,
        app,
        _dir: dir,
        cookie,
        csrf,
    }
}

fn ollama_config(base: &str) -> String {
    format!(
        "version = 1\n[model]\nprovider = \"ollama\"\nmodel = \"alpha\"\n[model.provider_options]\nbase_url = \"{base}/v1\"\n[providers]\nenabled = [\"ollama\"]\n"
    )
}

async fn boot() -> Env {
    let base = serve_fake();
    let text = ollama_config(&base);
    let dir = tempfile::Builder::new()
        .prefix("web-audit-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    std::fs::write(dir.path().join("monoharness.toml"), &text).unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, Path::new("monoharness.toml"), Path::new("."))
        .expect("parse config");
    finish_boot(cfg, dir, None).await
}

async fn boot_scripted(provider: Arc<ScriptedModelProvider>) -> Env {
    let text = ollama_config("http://127.0.0.1:9");
    let dir = tempfile::Builder::new()
        .prefix("web-audit-scripted-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    std::fs::write(dir.path().join("monoharness.toml"), &text).unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, Path::new("monoharness.toml"), Path::new("."))
        .expect("parse config");
    finish_boot(cfg, dir, Some(provider)).await
}

fn json_req(
    method: &str,
    uri: &str,
    body: &Value,
    env: &Env,
    csrf: bool,
) -> axum::http::Request<Body> {
    let mut b = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("content-type", "application/json");
    if csrf {
        b = b.header("x-mono-csrf", &env.csrf);
    }
    b.body(Body::from(body.to_string())).expect("request")
}

async fn call(app: &Router, r: axum::http::Request<Body>) -> (StatusCode, String) {
    let resp = app.clone().oneshot(r).await.expect("oneshot");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Provider wrapper that sleeps before delegating, modelling real LLM
/// latency (3–10s). Regression guard for the live-SSE flush window: the
/// old hardcoded 2s window dropped/cross-attributed every such reply.
struct DelayedProvider {
    inner: Arc<ScriptedModelProvider>,
    delay: std::time::Duration,
}

impl monoharness_reason::ModelProvider for DelayedProvider {
    fn provider_name(&self) -> &str {
        self.inner.provider_name()
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        std::thread::sleep(self.delay);
        self.inner.invoke(request)
    }

    fn invoke_streaming(
        &self,
        request: &monoharness_reason::ModelRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        std::thread::sleep(self.delay);
        self.inner.invoke_streaming(request, on_text)
    }
}

async fn boot_delayed(provider: Arc<DelayedProvider>) -> Env {
    let text = ollama_config("http://127.0.0.1:9");
    let dir = tempfile::Builder::new()
        .prefix("web-audit-delayed-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    std::fs::write(dir.path().join("monoharness.toml"), &text).unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, Path::new("monoharness.toml"), Path::new("."))
        .expect("parse config");
    finish_boot(cfg, dir, Some(provider)).await
}

fn speak_reply(place: &str, text: &str) -> ScriptedReply {
    ScriptedReply::text(
        json!({
            "acts": [
                {"act": "think", "thought": "x", "motivation": 3, "confidence_0_20": 10, "used_ids": []},
                {"act": "act", "capability_id": "chat.speak", "places": [place], "people": [], "payload": text, "motivation": 4, "confidence_0_20": 10, "used_ids": []}
            ]
        })
        .to_string(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn models_empty_cache_refresh_and_test_warming() {
    // Empty cache: a plain GET must discover live instead of returning [].
    let env = boot().await;
    let r = json_req(
        "GET",
        "/api/providers/ollama/models",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["models"][0]["id"], json!("alpha"), "{body}");
    assert!(v["fetched_at_ms"].as_u64().is_some_and(|n| n > 0), "{body}");

    // Explicit refresh also discovers live.
    let r = json_req(
        "GET",
        "/api/providers/ollama/models?refresh=1",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["models"][0]["id"], json!("alpha"), "{body}");
    assert_eq!(v["cached"], json!(false), "{body}");
    drop(env.rt);

    // Fresh boot: connection test reports model_count and warms the cache,
    // so the next plain GET is served from cache (cached=true).
    let env = boot().await;
    let r = json_req("POST", "/api/providers/ollama/test", &json!({}), &env, true);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["ok"], json!(true), "{body}");
    assert_eq!(v["model_count"], json!(1), "{body}");

    let r = json_req(
        "GET",
        "/api/providers/ollama/models",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["cached"], json!(true), "{body}");
    assert_eq!(v["models"][0]["id"], json!("alpha"), "{body}");

    // Providers list carries configured/current/key_set/logged_in/model_count.
    let r = json_req("GET", "/api/providers", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let row = v["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|p| p["id"] == json!("ollama"))
        .expect("ollama row");
    assert_eq!(row["configured"], json!(true), "{body}");
    assert_eq!(row["current"], json!(true), "{body}");
    assert_eq!(row["logged_in"], json!(true), "{body}");
    assert!(row.get("key_set").is_some(), "{body}");
    assert_eq!(row["model_count"], json!(1), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn artifact_revise_increments_version_to_v2() {
    let env = boot().await;
    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Note", "kind": "markdown", "content": "v1 body" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("json");
    let aid = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["current_version"], json!(1), "{body}");
    assert_eq!(created["versions"][0]["version"], json!(1), "{body}");

    let r = json_req(
        "POST",
        &format!("/api/artifacts/{aid}/versions"),
        &json!({ "content": "v2 body" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let art = if v.get("artifact").is_some() {
        &v["artifact"]
    } else {
        &v
    };
    assert_eq!(art["id"], json!(aid), "{body}");
    assert_eq!(art["content"], json!("v2 body"), "{body}");
    assert_eq!(art["current_version"], json!(2), "{body}");
    let versions = art["versions"].as_array().expect("versions");
    assert_eq!(versions.len(), 2, "{body}");
    assert_eq!(versions[0]["version"], json!(1), "{body}");
    assert_eq!(versions[1]["version"], json!(2), "{body}");
    assert_eq!(versions[1]["content"], json!("v2 body"), "{body}");

    // A second revise keeps incrementing from the max, never duplicating.
    let r = json_req(
        "POST",
        &format!("/api/artifacts/{aid}/versions"),
        &json!({ "content": "v3 body" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let art = if v.get("artifact").is_some() {
        &v["artifact"]
    } else {
        &v
    };
    assert_eq!(art["current_version"], json!(3), "{body}");
    assert_eq!(
        art["versions"].as_array().expect("versions").len(),
        3,
        "{body}"
    );

    let r = json_req(
        "GET",
        &format!("/api/artifacts/{aid}"),
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"current_version\":3"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_soul_chat_streams_scripted_reply() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(speak_reply("web:soul", "hello from web"));
    provider.push(speak_reply("cli:terminal", "misaddressed hello"));
    let env = boot_scripted(provider).await;

    // Correctly-addressed reply at web:soul streams and completes.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "say hello" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("hello from web"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    assert!(!body.contains("event: error"), "{body}");

    // Mis-addressed reply (model echoes cli:terminal from prompt examples):
    // still delivered to the originating web:soul turn.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "say hello again" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("misaddressed hello"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    assert!(!body.contains("event: error"), "{body}");

    // History resolves the mis-addressed act to the web:soul conversation.
    let r = json_req(
        "GET",
        "/api/sessions/web:soul/messages",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("misaddressed hello"), "{body}");
    assert!(body.contains("\"role\":\"assistant\""), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_failure_emits_structured_error_and_runlog() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(ScriptedReply::failure(
        ProviderFailureClass::RateLimit,
        "HTTP 429: quota exceeded",
    ));
    let env = boot_scripted(provider).await;

    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "hello" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("event: error"), "{body}");
    assert!(body.contains("\"code\":\"rate_limited\""), "{body}");
    assert!(body.contains("\"upstream_status\":429"), "{body}");
    assert!(body.contains("429"), "{body}");
    assert!(body.contains("event: done"), "{body}");

    // The failure is recorded in the runlog backing System & Status.
    let entries = env.state.owner.runlog().snapshot();
    assert!(
        entries
            .iter()
            .any(|e| e.message.contains("rate_limited") || e.message.contains("429")),
        "runlog missing structured failure: {:?}",
        entries.iter().map(|e| &e.message).collect::<Vec<_>>()
    );

    // Activity endpoint exposes rows under the UI aliases.
    let r = json_req("GET", "/api/activity", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert!(v["activity"].is_array(), "{body}");
    assert!(v["items"].is_array(), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_slow_model_reply_streams_on_same_turn_without_leak() {
    // >2.5s model latency: the pre-fix 2s flush window emitted
    // `empty_reply` here and the real reply leaked into the NEXT turn.
    let scripted = Arc::new(ScriptedModelProvider::new());
    scripted.push(speak_reply("web:soul", "slow answer one"));
    scripted.push(speak_reply("web:soul", "slow answer two"));
    let provider = Arc::new(DelayedProvider {
        inner: scripted,
        delay: std::time::Duration::from_millis(2600),
    });
    let env = boot_delayed(provider).await;

    let started = std::time::Instant::now();
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "slow question one" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(2500),
        "turn returned before the delayed model answered: {:?}",
        started.elapsed()
    );
    assert!(body.contains("slow answer one"), "{body}");
    assert!(!body.contains("slow answer two"), "{body}");
    assert!(!body.contains("event: error"), "{body}");
    assert!(body.contains("event: done"), "{body}");

    // Second turn gets its own reply only — no cross-turn misattribution.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "slow question two" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("slow answer two"), "{body}");
    assert!(!body.contains("event: error"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn soul_create_persists_name_and_instructions_and_patch_needs_no_epoch() {
    let env = boot().await;

    // Create with the WebUI's flat profile shape: name must not be dropped,
    // instructions must persist into the soul config section.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "name": "E2E Soul", "instructions": "Be terse.", "timezone": "Asia/Jakarta" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(created["display_name"], json!("E2E Soul"), "{body}");
    assert_eq!(
        created["config"]["soul"]["instructions"],
        json!("Be terse."),
        "{body}"
    );
    let soul_id = created["soul_id"].as_str().expect("soul_id").to_owned();

    // Edit without expected_epoch: the handler injects the current epoch.
    let r = json_req(
        "PATCH",
        &format!("/api/souls/{soul_id}"),
        &json!({ "name": "Renamed Soul", "instructions": "Be kind." }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(updated["display_name"], json!("Renamed Soul"), "{body}");
    assert_eq!(
        updated["config"]["soul"]["instructions"],
        json!("Be kind."),
        "{body}"
    );

    // A stale client epoch is refreshed and retried once, not a raw 400/500.
    let r = json_req(
        "PATCH",
        &format!("/api/souls/{soul_id}"),
        &json!({ "display_name": "Again Soul", "expected_epoch": 999 }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(updated["display_name"], json!("Again Soul"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_presets_nested_valve_patches_all_ok_and_reflect() {
    let env = boot().await;

    // Create a soul to patch in soul scope.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "name": "Preset Soul" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let soul_id = serde_json::from_str::<Value>(&body).expect("json")["soul_id"]
        .as_str()
        .expect("soul_id")
        .to_owned();

    // The four WebUI presets, as nested `valve.*` patches (the shape the
    // server allowlist accepts). None may 400.
    let presets: [(&str, &str, bool, bool); 4] = [
        ("yolo", "off", false, false),
        ("auto", "partial", false, false),
        ("request", "enforcing", true, false),
        ("strict", "enforcing", true, true),
    ];
    for (name, mode, pending, chain_brake) in presets {
        let patch = json!({ "valve": {
            "mode": mode,
            "pending_approval": pending,
            "chain_brake": chain_brake,
        }});
        let r = json_req(
            "PATCH",
            &format!("/api/config?soul_id={soul_id}"),
            &patch,
            &env,
            true,
        );
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "preset {name}: {body}");

        let r = json_req(
            "GET",
            &format!("/api/config?soul_id={soul_id}"),
            &json!({}),
            &env,
            false,
        );
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let cfg: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(cfg["valve"]["mode"], json!(mode), "preset {name}: {body}");
        assert_eq!(
            cfg["valve"]["pending_approval"],
            json!(pending),
            "preset {name}: {body}"
        );
        assert_eq!(
            cfg["valve"]["chain_brake"],
            json!(chain_brake),
            "preset {name}: {body}"
        );
    }

    // Global scope accepts the same nested shape.
    let r = json_req(
        "PATCH",
        "/api/config",
        &json!({ "valve": { "mode": "partial", "pending_approval": false } }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "global valve patch: {body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn promises_and_jobs_endpoints_return_arrays() {
    let env = boot().await;
    for uri in ["/api/promises", "/api/promises?soul_id=soul", "/api/jobs"] {
        let r = json_req("GET", uri, &json!({}), &env, false);
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let v: Value = serde_json::from_str(&body).expect("json");
        let key = if uri.contains("jobs") {
            "jobs"
        } else {
            "promises"
        };
        assert!(v[key].is_array(), "{uri}: {body}");
    }
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn plugin_ui_visibility_roundtrip_and_validation() {
    let env = boot().await;
    let r = json_req("GET", "/api/plugins/ui-visibility", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["hidden"], json!([]), "{body}");

    let key = "plugin-workspace:sidebar_views:ws-explorer";
    let r = json_req(
        "PUT",
        "/api/plugins/ui-visibility",
        &json!({ "hidden": [key] }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let r = json_req("GET", "/api/plugins/ui-visibility", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["hidden"], json!([key]), "{body}");

    // Unknown surface / malformed keys are rejected, not persisted.
    let r = json_req(
        "PUT",
        "/api/plugins/ui-visibility",
        &json!({ "hidden": ["no-colon-shape"] }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Persisted file exists under the data dir.
    assert!(env.state.data_dir.join("web_plugin_ui.json").exists());
    drop(env.rt);
}
