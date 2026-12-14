//! Integration tests: boot-token exchange, cookie/CSRF/host enforcement,
//! souls/sessions/chat SSE, attachments, artifacts, providers/plugins/
//! approvals/delegations/config, and the embedded SPA shell. Runs fully
//! offline against a fake local provider (no paid model calls).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode};
use monoharness_core::{CoreConfig, MemStore, NoopDoors};
use monoharness_gateway::{
    CueRecorder, DiagnosticSink, GatewayConfig, GatewayOptions, GatewayOwner, GatewayRuntime,
    GatewaySeams, OwnerMode, OwnerParams, PluginEnvContext, PluginSupervisor, RestartPolicy,
    RunLog, SystemClock, parse_config_str,
};
use monoharness_protocol::ActorId;
use monoharness_reason::ProviderSecrets;
use monoharness_web::{AppState, AuthState, build_app};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

const MODELS_REPLY: &str = r#"{"data":[{"id":"alpha"}]}"#;
const CHAT_REPLY: &str = r#"{"model":"m","choices":[{"message":{"content":"{\"acts\":[{\"act\":\"act\",\"capability_id\":\"chat.speak\",\"places\":[\"cli:terminal\"],\"people\":[],\"motivation\":4,\"confidence_0_20\":10,\"used_ids\":[],\"payload\":\"hello from web\"}]}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#;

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
    dir: TempDir,
    cookie: String,
    csrf: String,
}

async fn boot() -> Env {
    let base = serve_fake();
    let text = format!(
        "version = 1\n[model]\nprovider = \"ollama\"\nmodel = \"alpha\"\n[model.provider_options]\nbase_url = \"{base}/v1\"\n[providers]\nenabled = [\"ollama\"]\n"
    );
    let dir = tempfile::Builder::new()
        .prefix("web-test-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    let config_path = dir.path().join("monoharness.toml");
    std::fs::write(&config_path, &text).unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, Path::new("monoharness.toml"), Path::new("."))
        .expect("parse config");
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
    let boot_token = auth.boot_token().to_owned();
    let state = AppState::new(owner, auth, dir.path().to_path_buf(), None);
    let app = build_app(state.clone());
    // Boot exchange happens per-test through the real handler below; store
    // the raw session cookie value for authorized calls.
    let cookie = format!("mono_session={}", state.auth.session_id());
    let _ = boot_token;
    Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    }
}

fn req(method: &str, uri: &str) -> axum::http::Request<Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4173")
        .body(Body::empty())
        .expect("request")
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

async fn call(app: &Router, r: axum::http::Request<Body>) -> (StatusCode, HeaderMap, String) {
    let resp = app.clone().oneshot(r).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn boot_flow_sets_cookie_and_injects_csrf_meta() {
    let env = boot().await;
    let bad = format!("/auth/boot?t={}", "0".repeat(64));
    let (status, _, body) = call(&env.app, req("GET", &bad)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("invalid_boot_token"), "{body}");

    let good = format!("/auth/boot?t={}", env.state.auth.boot_token());
    let (status, headers, _) = call(&env.app, req("GET", &good)).await;
    assert_eq!(status, StatusCode::FOUND);
    let set_cookie = headers
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(set_cookie.contains("mono_session="), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");

    // Authenticated index carries the CSRF meta tag.
    let mut r = req("GET", "/");
    r.headers_mut()
        .insert("cookie", env.cookie.parse().expect("cookie"));
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("mono-csrf"), "{body}");
    assert!(body.contains(&env.csrf), "{body}");

    // SPA client-route fallback serves the shell too.
    let (status, _, body) = call(&env.app, req("GET", "/some/client/route")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("MonoHarness"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn api_requires_session_loopback_host_and_csrf() {
    let env = boot().await;
    // No cookie -> 401 JSON.
    let (status, _, body) = call(&env.app, req("GET", "/api/status")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("unauthorized"), "{body}");

    // Foreign Host -> 403 even with a valid cookie.
    let mut r = json_req("GET", "/api/status", &json!({}), &env, false);
    r.headers_mut()
        .insert("host", "evil.example".parse().expect("host"));
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("bad_host"), "{body}");

    // Mutation without CSRF -> 403.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "display_name": "NoCsrf" }),
        &env,
        false,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("invalid_csrf"), "{body}");

    // Mutation with foreign Origin -> 403.
    let mut r = json_req(
        "POST",
        "/api/souls",
        &json!({ "display_name": "BadOrigin" }),
        &env,
        true,
    );
    r.headers_mut().insert(
        "origin",
        "http://evil.example:4173".parse().expect("origin"),
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("bad_origin"), "{body}");

    // Status with cookie.
    let r = json_req("GET", "/api/status", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).expect("status json");
    assert_eq!(v["csrf_token"], json!(env.csrf));
    assert_eq!(v["default_soul_id"], json!("soul"));
    assert_eq!(v["gateway_online"], json!(true));
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn souls_sessions_chat_and_messages_roundtrip() {
    let env = boot().await;
    // Default soul cannot be deleted.
    let r = json_req("DELETE", "/api/souls/soul", &json!({}), &env, true);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Create + list souls.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "soul_id": "second", "display_name": "Second" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let r = json_req("GET", "/api/souls", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("second"), "{body}");

    // Sessions: default place exists; create + rename a new one.
    let r = json_req("GET", "/api/souls/soul/sessions", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("web:soul"), "{body}");

    let r = json_req(
        "POST",
        "/api/souls/soul/sessions",
        &json!({ "title": "Drafts" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: Value = serde_json::from_str(&body).expect("session json");
    let place = created["place"].as_str().expect("place").to_owned();

    let r = json_req(
        "PATCH",
        &format!("/api/sessions/{place}"),
        &json!({ "title": "Renamed" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Chat SSE against the fake provider.
    let r = json_req(
        "POST",
        "/api/sessions/cli:terminal/chat",
        &json!({ "text": "say hello" }),
        &env,
        true,
    );
    let (status, headers, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ctype = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(ctype.contains("text/event-stream"), "{ctype}");
    assert!(
        body.contains("event: done") || body.contains("\"done\""),
        "{body}"
    );

    // Messages now include the user turn and the assistant reply.
    let r = json_req(
        "GET",
        "/api/sessions/cli:terminal/messages",
        &json!({}),
        &env,
        false,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("say hello"), "{body}");
    // Assistant-side event exists (spoken text when a body owns the place,
    // otherwise the gateway receipt for the turn).
    assert!(body.contains("\"role\":\"assistant\""), "{body}");

    // Cancel is a well-formed no-op when idle.
    let r = json_req(
        "POST",
        "/api/sessions/cli:terminal/cancel",
        &json!({}),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn attachments_artifacts_providers_and_ops_endpoints() {
    let env = boot().await;
    // Multipart upload -> custody handle -> byte roundtrip.
    let boundary = "XWEBBOUNDARY";
    let payload = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nhello attachment\r\n--{boundary}--\r\n"
    );
    let r = axum::http::Request::builder()
        .method("POST")
        .uri("/api/attachments")
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(payload))
        .expect("request");
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let uploaded: Value = serde_json::from_str(&body).expect("upload json");
    assert_eq!(uploaded["mime_type"], json!("text/plain"));
    assert_eq!(uploaded["kind"], json!("file"));
    let handle = uploaded["handle"].as_str().expect("handle").to_owned();

    let r = json_req(
        "GET",
        &format!("/api/attachments/{handle}"),
        &json!({}),
        &env,
        false,
    );
    let (status, headers, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "hello attachment");
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );

    // Artifacts CRUD + versions.
    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Note", "content": "v1", "mime_type": "text/plain" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let art: Value = serde_json::from_str(&body).expect("artifact json");
    let aid = art["id"].as_str().expect("artifact id").to_owned();
    let r = json_req(
        "POST",
        &format!("/api/artifacts/{aid}/versions"),
        &json!({ "content": "v2" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"v2\""), "{body}");
    let r = json_req("GET", "/api/artifacts", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&aid), "{body}");

    // Providers: ollama is keyless -> no setup needed; secret write never echoes.
    let r = json_req("GET", "/api/setup/status", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"needs_setup\":false"), "{body}");

    let r = json_req("GET", "/api/providers", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("ollama"), "{body}");
    assert!(!body.contains("sk-test-secret"), "{body}");

    let r = json_req(
        "POST",
        "/api/providers/ollama/secret",
        &json!({ "api_key": "sk-test-secret" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("sk-test-secret"),
        "secret echoed in response: {body}"
    );
    let secrets_toml =
        std::fs::read_to_string(env.dir.path().join("secrets.toml")).unwrap_or_default();
    assert!(secrets_toml.contains("sk-test-secret"), "{secrets_toml}");

    let r = json_req(
        "GET",
        "/api/providers/ollama/models",
        &json!({}),
        &env,
        false,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Config schema + get.
    let r = json_req("GET", "/api/config/schema", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let r = json_req("GET", "/api/config", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("toml"), "{body}");

    // Ops surfaces are well-formed empty states.
    for uri in [
        "/api/plugins",
        "/api/marketplace",
        "/api/approvals",
        "/api/delegations",
    ] {
        let r = json_req("GET", uri, &json!({}), &env, false);
        let (status, _, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    drop(env.rt);
}
