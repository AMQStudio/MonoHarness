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
