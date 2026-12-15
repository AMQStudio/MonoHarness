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
    boot_with_config("").await
}

async fn boot_with_config(extra_config: &str) -> Env {
    let base = serve_fake();
    let text = format!(
        "version = 1\n[model]\nprovider = \"ollama\"\nmodel = \"alpha\"\n[model.provider_options]\nbase_url = \"{base}/v1\"\n[providers]\nenabled = [\"ollama\"]\n{extra_config}"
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

/// Unauthenticated JSON request (public auth surface): loopback host, no cookie/CSRF.
fn bare_json_req(method: &str, uri: &str, body: &Value) -> axum::http::Request<Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4173")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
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

    // Before registration the boot exchange redirects to `/` WITHOUT a
    // session cookie, so the SPA lands on the first-visit Register screen.
    let good = format!("/auth/boot?t={}", env.state.auth.boot_token());
    let (status, headers, _) = call(&env.app, req("GET", &good)).await;
    assert_eq!(status, StatusCode::FOUND);
    let set_cookie = headers
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        !set_cookie.contains("mono_session="),
        "unregistered boot must not issue a session: {set_cookie}"
    );

    // After registration the same boot exchange issues the session cookie.
    let (status, _, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/register",
            &json!({ "username": "owner", "password": "correct horse battery" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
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
    assert_eq!(v["registered"], json!(false));
    assert_eq!(v["owner_registered"], json!(false));
    assert_eq!(v["provider_configured"], json!(true));
    assert_eq!(v["needs_setup"], json!(false));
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

    // Artifacts CRUD + versions (requires a connected Waist-2 workspace body).
    register_fake_workspace_body(Arc::clone(&env.state.owner));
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

fn session_cookie_value(headers: &HeaderMap) -> String {
    headers
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn owner_auth_register_login_logout_and_rate_limit() {
    let env = boot().await;

    // State before registration: no csrf/username leak.
    let (status, _, body) = call(&env.app, req("GET", "/api/auth/state")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["registered"], json!(false));
    assert_eq!(v["authenticated"], json!(false));
    assert_eq!(v["csrf_token"], Value::Null);
    assert_eq!(v["username"], Value::Null);

    // Foreign Host is refused even on the public surface.
    let mut r = bare_json_req(
        "POST",
        "/api/auth/register",
        &json!({ "username": "owner", "password": "correct horse battery" }),
    );
    r.headers_mut()
        .insert("host", "evil.example".parse().expect("host"));
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("bad_host"), "{body}");

    // Short password rejected; valid registration issues a session.
    let (status, _, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/register",
            &json!({ "username": "owner", "password": "short" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("invalid_password"), "{body}");

    let (status, headers, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/register",
            &json!({ "username": "owner", "password": "correct horse battery" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let set_cookie = session_cookie_value(&headers);
    assert!(set_cookie.contains("mono_session="), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["authenticated"], json!(true));
    assert_eq!(v["username"], json!("owner"));
    let csrf = v["csrf_token"].as_str().expect("csrf").to_owned();
    let session_id = set_cookie
        .split(';')
        .next()
        .unwrap_or("")
        .strip_prefix("mono_session=")
        .expect("session id")
        .to_owned();

    // Double registration conflicts, even unauthenticated.
    let (status, _, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/register",
            &json!({ "username": "other", "password": "password1234" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("already_registered"), "{body}");

    // The issued session authenticates API calls with its own CSRF token.
    let mut r = req("GET", "/api/status");
    r.headers_mut().insert(
        "cookie",
        format!("mono_session={session_id}")
            .parse()
            .expect("cookie"),
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["csrf_token"], json!(csrf));
    assert_eq!(v["registered"], json!(true));

    // Logout revokes the session and clears the cookie.
    let mut r = bare_json_req("POST", "/api/auth/logout", &json!({}));
    r.headers_mut().insert(
        "cookie",
        format!("mono_session={session_id}")
            .parse()
            .expect("cookie"),
    );
    let (status, headers, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(session_cookie_value(&headers).contains("Max-Age=0"));
    let mut r = req("GET", "/api/status");
    r.headers_mut().insert(
        "cookie",
        format!("mono_session={session_id}")
            .parse()
            .expect("cookie"),
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Wrong password 401, correct password issues a fresh session.
    let (status, _, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/login",
            &json!({ "username": "owner", "password": "wrong password" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let (status, headers, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/login",
            &json!({ "username": "owner", "password": "correct horse battery" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(session_cookie_value(&headers).contains("mono_session="));

    // Rate limiting: 10 failures per minute, then even correct credentials 429.
    for _ in 0..10 {
        let (status, _, _) = call(
            &env.app,
            bare_json_req(
                "POST",
                "/api/auth/login",
                &json!({ "username": "owner", "password": "wrong password" }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, body) = call(
        &env.app,
        bare_json_req(
            "POST",
            "/api/auth/login",
            &json!({ "username": "owner", "password": "correct horse battery" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("rate_limited"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn plugin_ui_contributions_assets_traversal_and_invoke() {
    let plugin_root = tempfile::Builder::new()
        .prefix("web-plugin-ui-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("plugin root tempdir");
    let demo_dir = plugin_root.path().join("demo");
    std::fs::create_dir_all(demo_dir.join("ui")).expect("ui dir");
    std::fs::write(demo_dir.join("ui").join("index.html"), "<h1>demo ui</h1>").expect("asset");
    std::fs::write(
        demo_dir.join("mono.plugin.toml"),
        "[[ui.sidebar_views]]\nid = \"chat\"\ntitle = \"Chat\"\nentry = \"index.html\"\n[[ui.commands]]\nid = \"demo.ping\"\ntitle = \"Ping\"\n",
    )
    .expect("manifest");
    let env = boot_with_config(
        "[plugins.demo]\nenabled = true\nkind = \"capability\"\ncommand = \"monoharness-demo-nonexistent\"\n",
    )
    .await;
    // Point plugin discovery at the temp install root (shared Arc with the
    // router's state clone, so handlers see it immediately).
    *env.state.plugin_roots.lock().expect("roots") = vec![plugin_root.path().to_path_buf()];

    // Contributions list carries the declared surface.
    let r = json_req("GET", "/api/plugins/contributions", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let row = v["contributions"]
        .as_array()
        .expect("contributions")
        .iter()
        .find(|c| c["plugin_id"] == "demo")
        .expect("demo contribution");
    assert_eq!(row["sidebar_views"][0]["id"], json!("chat"));
    assert_eq!(row["commands"][0]["id"], json!("demo.ping"));

    // Asset serving: confined, mime-typed, hardened headers.
    let r = json_req(
        "GET",
        "/api/plugins/demo/ui/index.html",
        &json!({}),
        &env,
        false,
    );
    let (status, headers, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("demo ui"), "{body}");
    let ctype = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(ctype.contains("text/html"), "{ctype}");
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let csp = headers
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(csp.contains("default-src"), "{csp}");

    // Traversal never escapes the ui root nor leaks the manifest.
    let mut r = req("GET", "/api/plugins/demo/ui/%2e%2e/mono.plugin.toml");
    r.headers_mut()
        .insert("cookie", env.cookie.parse().expect("cookie"));
    let (status, _, body) = call(&env.app, r).await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND,
        "traversal status {status}: {body}"
    );
    assert!(!body.contains("demo.ping"), "manifest leaked: {body}");

    let r = json_req(
        "GET",
        "/api/plugins/ghost/ui/index.html",
        &json!({}),
        &env,
        false,
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Invoke: undeclared capability refuses, declared-but-unrouted 501s
    // honestly instead of executing anything ungoverned.
    let r = json_req(
        "POST",
        "/api/plugins/demo/ui/invoke",
        &json!({ "capability": "demo.nope", "payload": {} }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("unknown_capability"), "{body}");

    let r = json_req(
        "POST",
        "/api/plugins/demo/ui/invoke",
        &json!({ "capability": "demo.ping", "payload": { "x": 1 } }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert!(body.contains("no_governed_route"), "{body}");

    let r = json_req(
        "POST",
        "/api/plugins/ghost/ui/invoke",
        &json!({ "capability": "demo.ping" }),
        &env,
        true,
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn plugins_display_name_icon_url_and_traversal_rejection() {
    let plugin_root = tempfile::Builder::new()
        .prefix("web-plugin-icons-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("plugin root tempdir");

    // 1. Plugin with manifest-declared display_name and valid SVG icon.
    let alpha_dir = plugin_root.path().join("alpha-sensor");
    std::fs::create_dir_all(alpha_dir.join("assets")).expect("alpha assets");
    std::fs::write(
        alpha_dir.join("assets").join("logo.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><circle cx=\"8\" cy=\"8\" r=\"6\"/></svg>",
    )
    .expect("write svg");
    std::fs::write(
        alpha_dir.join("mono.plugin.toml"),
        "display_name = \"Alpha Sensor Pro\"\nicon = \"assets/logo.svg\"\n",
    )
    .expect("alpha manifest");

    // 2. Plugin without manifest (falls back to clean Title Case, no icon).
    let home_dir = plugin_root.path().join("home-guard-prototype");
    std::fs::create_dir_all(&home_dir).expect("home dir");

    // 3. Plugin attempting path traversal in manifest `icon`.
    let evil_dir = plugin_root.path().join("evil-plugin");
    std::fs::create_dir_all(&evil_dir).expect("evil dir");
    std::fs::write(
        evil_dir.join("mono.plugin.toml"),
        "display_name = \"Evil Plugin\"\nicon = \"../alpha-sensor/assets/logo.svg\"\n",
    )
    .expect("evil manifest");

    // 4. Marketplace entry with a valid icon inside its plugin dir.
    let tg_dir = plugin_root.path().join("telegram");
    std::fs::create_dir_all(tg_dir.join("assets")).expect("tg assets");
    std::fs::write(tg_dir.join("assets").join("tg.png"), b"\x89PNG\r\n\x1a\n").expect("png");
    std::fs::write(
        tg_dir.join("mono.plugin.toml"),
        "icon = \"assets/tg.png\"\n",
    )
    .expect("tg manifest");

    let env = boot_with_config(
        "[plugins.alpha-sensor]\nenabled = true\nkind = \"capability\"\ncommand = \"monoharness-alpha-nonexistent\"\n\
         [plugins.home-guard-prototype]\nenabled = true\nkind = \"adapter\"\ncommand = \"monoharness-home-nonexistent\"\n\
         [plugins.evil-plugin]\nenabled = true\nkind = \"capability\"\ncommand = \"monoharness-evil-nonexistent\"\n",
    )
    .await;
    *env.state.plugin_roots.lock().expect("roots") = vec![plugin_root.path().to_path_buf()];

    // GET /api/plugins returns declared display_name, clean humanized fallback, and icon_url.
    let r = json_req("GET", "/api/plugins", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let plugins = v["plugins"].as_array().expect("plugins array");

    let alpha = plugins
        .iter()
        .find(|p| p["id"] == "alpha-sensor")
        .expect("alpha-sensor");
    assert_eq!(alpha["display_name"], json!("Alpha Sensor Pro"));
    assert_eq!(alpha["icon_url"], json!("/api/plugins/alpha-sensor/icon"));

    let home = plugins
        .iter()
        .find(|p| p["id"] == "home-guard-prototype")
        .expect("home-guard-prototype");
    assert_eq!(home["display_name"], json!("Home Guard Prototype"));
    assert_eq!(home["icon_url"], Value::Null);

    let evil = plugins
        .iter()
        .find(|p| p["id"] == "evil-plugin")
        .expect("evil-plugin");
    assert_eq!(evil["display_name"], json!("Evil Plugin"));
    assert_eq!(evil["icon_url"], Value::Null);

    // GET /api/marketplace includes display_name and icon_url.
    let r = json_req("GET", "/api/marketplace", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mkt: Value = serde_json::from_str(&body).expect("marketplace json");
    let tg = mkt["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["id"] == "telegram")
        .expect("telegram entry");
    assert_eq!(tg["display_name"], json!("Telegram"));
    assert_eq!(tg["icon_url"], json!("/api/plugins/telegram/icon"));

    // Valid SVG icon served with mime_guess, nosniff, and sandboxed CSP.
    let r = json_req(
        "GET",
        "/api/plugins/alpha-sensor/icon",
        &json!({}),
        &env,
        false,
    );
    let (status, headers, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<svg"), "{body}");
    let ctype = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(ctype.contains("image/svg"), "{ctype}");
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );

    // Path traversal via manifest or route is rejected with 403/404.
    let r = json_req(
        "GET",
        "/api/plugins/evil-plugin/icon",
        &json!({}),
        &env,
        false,
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let mut r = req("GET", "/api/plugins/%2e%2e/icon");
    r.headers_mut()
        .insert("cookie", env.cookie.parse().expect("cookie"));
    let (status, _, _) = call(&env.app, r).await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND,
        "unexpected traversal status {status}"
    );

    let r = json_req(
        "GET",
        "/api/plugins/home-guard-prototype/icon",
        &json!({}),
        &env,
        false,
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn operator_endpoints_and_bot_profile() {
    let env = boot().await;

    // Bot profile fields round-trip through souls create/update.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({
            "display_name": "Profile Bot",
            "config_patch": { "soul": { "bio": "hi\nthere", "avatar_url": "/api/attachments/att-9" } }
        }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(created["bio"], json!("hi\nthere"));
    assert_eq!(created["avatar_url"], json!("/api/attachments/att-9"));
    let soul_id = created["soul_id"].as_str().expect("soul id").to_owned();
    let epoch = created["epoch"].as_u64().expect("epoch");

    let r = json_req(
        "PATCH",
        &format!("/api/souls/{soul_id}"),
        &json!({ "expected_epoch": epoch, "avatar_url": "javascript:alert(1)" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // TUI-parity operator reads.
    for uri in [
        "/api/usage",
        "/api/people",
        "/api/promises",
        "/api/activity",
        "/api/events/query?limit=5",
        "/api/policy",
        "/api/rbac",
        "/api/update/check",
    ] {
        let r = json_req("GET", uri, &json!({}), &env, false);
        let (status, _, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }

    let r = json_req("GET", "/api/doctor", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let checks = v["checks"].as_array().expect("checks");
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "gateway" && c["status"] == "pass")
    );
    assert!(checks.iter().any(|c| c["name"] == "data_dir"));
    assert!(checks.iter().any(|c| c["name"] == "plugins"));

    let r = json_req("GET", "/api/update/check", &json!({}), &env, false);
    let (_, _, body) = call(&env.app, r).await;
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["current_version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(v["checked"], json!(false));

    let r = json_req("GET", "/api/events/abc/explain", &json!({}), &env, false);
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // RBAC patch on the default soul applies live, then reads back enabled.
    let r = json_req(
        "PATCH",
        "/api/rbac",
        &json!({ "fallback_role": "viewer" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let r = json_req("GET", "/api/rbac", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["enabled"], json!(true));
    assert!(v["domains"]["plugins"].is_array());

    // Soul reset: typed confirmation required, unknown soul 404, hard reset ok.
    let r = json_req(
        "POST",
        "/api/souls/soul/reset",
        &json!({ "mode": "hard" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("confirm_required"), "{body}");

    let r = json_req(
        "POST",
        "/api/souls/ghost-soul/reset",
        &json!({ "mode": "hard", "confirm": true }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let r = json_req(
        "POST",
        "/api/souls/soul/reset",
        &json!({ "mode": "hard", "confirm": true }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["mode"], json!("hard"));
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn chat_without_provider_emits_explicit_sse_error_event() {
    let dir = tempfile::Builder::new()
        .prefix("web-noprovider-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    let text = "version = 1\n[model]\nprovider = \"openai\"\nmodel = \"gpt-4o\"\n";
    let config_path = dir.path().join("monoharness.toml");
    std::fs::write(&config_path, text).unwrap();
    let cfg: GatewayConfig = parse_config_str(text, Path::new("monoharness.toml"), Path::new("."))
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
            provider: Some(Arc::new(monoharness_reason::ScriptedModelProvider::new())),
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
    let state = AppState::new(owner, auth, dir.path().to_path_buf(), None);
    let app = build_app(state.clone());
    let env = Env {
        rt,
        state: state.clone(),
        app,
        dir,
        cookie: format!("mono_session={}", state.auth.session_id()),
        csrf,
    };

    let r = json_req(
        "POST",
        "/api/sessions/web:soul:untitled/chat",
        &json!({ "text": "Quarterly budget planning review" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let idx_title = body
        .find("event: session_title")
        .expect("no-provider path must still emit session_title");
    let idx_err = body.find("event: error").expect("error event");
    assert!(
        idx_title < idx_err,
        "session_title must precede error event: {body}"
    );
    assert!(body.contains("Quarterly budget planning review"), "{body}");
    assert!(body.contains("\"type\":\"error\""), "{body}");
    assert!(body.contains("No AI provider is configured yet"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    drop(env.rt);
}

async fn boot_app_on_existing_dir(
    dir: &Path,
    config_toml: &str,
    port: u16,
) -> (GatewayRuntime, AppState, Router) {
    let config_path = dir.join("monoharness.toml");
    std::fs::write(&config_path, config_toml).expect("write config");
    let cfg: GatewayConfig =
        parse_config_str(config_toml, Path::new("monoharness.toml"), Path::new("."))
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
            provider: Some(Arc::new(monoharness_reason::ScriptedModelProvider::new())),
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
    let sup = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.to_path_buf()),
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
        secrets_path: dir.join("secrets.toml"),
        data_dir: dir.to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    }));
    let auth = Arc::new(AuthState::generate(port));
    let state = AppState::new(owner, auth, dir.to_path_buf(), None);
    let app = build_app(state.clone());
    (rt, state, app)
}

fn cookie_req(
    method: &str,
    uri: &str,
    cookie: &str,
    csrf: Option<&str>,
    body: &Value,
) -> axum::http::Request<Body> {
    let mut b = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4173")
        .header("cookie", cookie)
        .header("content-type", "application/json");
    if let Some(tok) = csrf {
        b = b.header("x-mono-csrf", tok);
    }
    b.body(Body::from(body.to_string())).expect("request")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn persisted_sessions_survive_restart_and_logout_revokes_permanently() {
    let dir = tempfile::Builder::new()
        .prefix("web-persist-session-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    let base = serve_fake();
    let cfg_toml = format!(
        "version = 1\n[model]\nprovider = \"ollama\"\nmodel = \"alpha\"\n[model.provider_options]\nbase_url = \"{base}/v1\"\n[providers]\nenabled = [\"ollama\"]\n"
    );

    // Boot 1: register owner and obtain session cookie + CSRF token.
    let (rt1, _state1, app1) = boot_app_on_existing_dir(dir.path(), &cfg_toml, 4173).await;
    let (status, headers, body) = call(
        &app1,
        bare_json_req(
            "POST",
            "/api/auth/register",
            &json!({ "username": "owner", "password": "correct horse battery" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("register json");
    let csrf = v["csrf_token"].as_str().expect("csrf").to_owned();
    let set_cookie = session_cookie_value(&headers);
    let session_id = set_cookie
        .split(';')
        .next()
        .unwrap_or("")
        .strip_prefix("mono_session=")
        .expect("session id")
        .to_owned();
    let cookie = format!("mono_session={session_id}");
    drop(app1);
    drop(rt1);

    // Boot 2: fresh AuthState::generate + AppState + build_app on the same data_dir.
    let (rt2, _state2, app2) = boot_app_on_existing_dir(dir.path(), &cfg_toml, 4173).await;
    let mut r = req("GET", "/api/auth/state");
    r.headers_mut()
        .insert("cookie", cookie.parse().expect("cookie"));
    let (status, _, body) = call(&app2, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("auth state");
    assert_eq!(v["registered"], json!(true));
    assert_eq!(v["authenticated"], json!(true));
    assert_eq!(v["csrf_token"], json!(csrf));

    let (status, _, body) = call(
        &app2,
        cookie_req("GET", "/api/status", &cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("status json");
    assert_eq!(v["csrf_token"], json!(csrf));
    assert_eq!(v["owner_registered"], json!(true));

    // Mutations using the pre-restart cookie + CSRF succeed after restart.
    let (status, _, body) = call(
        &app2,
        cookie_req(
            "POST",
            "/api/souls",
            &cookie,
            Some(&csrf),
            &json!({ "soul_id": "persisted", "display_name": "Persisted" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Explicit logout revokes the persisted session cleanly.
    let (status, headers, body) = call(
        &app2,
        cookie_req("POST", "/api/auth/logout", &cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(session_cookie_value(&headers).contains("Max-Age=0"));

    let (status, _, _) = call(
        &app2,
        cookie_req("GET", "/api/status", &cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    drop(app2);
    drop(rt2);

    // Boot 3: revoked session remains rejected after another restart; also
    // verify login + /auth/boot session persistence across restart.
    let (rt3, state3, app3) = boot_app_on_existing_dir(dir.path(), &cfg_toml, 4173).await;
    let (status, _, _) = call(
        &app3,
        cookie_req("GET", "/api/status", &cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let boot_url = format!("/auth/boot?t={}", state3.auth.boot_token());
    let (status, headers, _) = call(&app3, req("GET", &boot_url)).await;
    assert_eq!(status, StatusCode::FOUND);
    let boot_sid = session_cookie_value(&headers)
        .split(';')
        .next()
        .unwrap_or("")
        .strip_prefix("mono_session=")
        .expect("boot session id")
        .to_owned();
    let boot_cookie = format!("mono_session={boot_sid}");
    drop(app3);
    drop(rt3);

    // Boot 4: boot-exchanged session cookie remains valid after restart too.
    let (rt4, _state4, app4) = boot_app_on_existing_dir(dir.path(), &cfg_toml, 4173).await;
    let (status, _, body) = call(
        &app4,
        cookie_req("GET", "/api/status", &boot_cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    drop(rt4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn status_and_setup_status_distinguish_owner_registration_and_provider_setup() {
    let dir = tempfile::Builder::new()
        .prefix("web-readiness-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    // Use a keyed catalog provider without a key in secrets.toml.
    let cfg_toml = "version = 1\n[model]\nprovider = \"cerebras\"\nmodel = \"llama3.1-8b\"\n";
    let (rt, state, app) = boot_app_on_existing_dir(dir.path(), cfg_toml, 4173).await;
    let boot_cookie = format!("mono_session={}", state.auth.session_id());
    let boot_csrf = state.auth.csrf_token().to_owned();

    // Before owner registration and before provider configuration.
    let (status, _, body) = call(
        &app,
        cookie_req("GET", "/api/status", &boot_cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("status json");
    assert_eq!(v["registered"], json!(false));
    assert_eq!(v["owner_registered"], json!(false));
    assert_eq!(v["provider_configured"], json!(false));
    assert_eq!(v["needs_setup"], json!(true));

    let (status, _, body) = call(
        &app,
        cookie_req("GET", "/api/setup/status", &boot_cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("setup status json");
    assert_eq!(v["owner_registered"], json!(false));
    assert_eq!(v["provider_configured"], json!(false));
    assert_eq!(v["needs_setup"], json!(true));

    // After owner registration (still missing provider key).
    let (status, _, body) = call(
        &app,
        bare_json_req(
            "POST",
            "/api/auth/register",
            &json!({ "username": "owner", "password": "correct horse battery" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, body) = call(
        &app,
        cookie_req("GET", "/api/status", &boot_cookie, None, &json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("status json");
    assert_eq!(v["registered"], json!(true));
    assert_eq!(v["owner_registered"], json!(true));
    assert_eq!(v["provider_configured"], json!(false));
    assert_eq!(v["needs_setup"], json!(true));

    // After provider setup completes with a key.
    let (status, _, body) = call(
        &app,
        cookie_req(
            "POST",
            "/api/setup/complete",
            &boot_cookie,
            Some(&boot_csrf),
            &json!({ "provider_id": "cerebras", "api_key": "sk-cerebras-test" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("setup complete json");
    assert_eq!(v["owner_registered"], json!(true));
    assert_eq!(v["provider_configured"], json!(true));
    assert_eq!(v["needs_setup"], json!(false));

    for uri in ["/api/status", "/api/setup/status"] {
        let (status, _, body) =
            call(&app, cookie_req("GET", uri, &boot_cookie, None, &json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let v: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(v["owner_registered"], json!(true), "{uri}: {body}");
        assert_eq!(v["provider_configured"], json!(true), "{uri}: {body}");
        assert_eq!(v["needs_setup"], json!(false), "{uri}: {body}");
    }
    drop(rt);
}

fn register_fake_workspace_body(owner: Arc<GatewayOwner>) {
    use monoharness_protocol::{
        ActionExecuteParams, ActionExecuteResult, BodyDiscoverResult, BodyId,
        CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId,
        CapabilitySchemaHash, PlaceId, Receipt, ReceiptOutcome, TerminationReason,
    };
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let place = PlaceId::new("workspace:default");
    let make_cap = |id: &str| CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: format!("Workspace {id}"),
        places: vec![place.clone()],
        flags: CapabilityFlags {
            communicative: false,
            identity_changing: false,
            irreversible: false,
            pin_static_core: false,
            gateway_internal: false,
        },
        typical_latency_ms: 10,
        capability_schema_hash: CapabilitySchemaHash::new(
            "0000000000000000000000000000000000000000000000000000000000000001",
        ),
        sensed_effect: None,
    };
    let discover = BodyDiscoverResult {
        body_id: BodyId::new("plugin-workspace"),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: vec![
            make_cap("artifact.list"),
            make_cap("artifact.get"),
            make_cap("artifact.write"),
            make_cap("artifact.version"),
            make_cap("artifact.rename"),
            make_cap("artifact.pin"),
            make_cap("artifact.delete"),
            make_cap("workspace.stage_blob"),
        ],
        places: vec![place],
    };

    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let loop_owner = Arc::clone(&owner);
    let store: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(body_read).lines();
        let mut seq = 0u64;
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let rpc_id = req.get("id").cloned();
            let Some(method) = req.get("method").and_then(Value::as_str) else {
                continue;
            };
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            let frame = if method == "action/execute" {
                let exec: ActionExecuteParams =
                    serde_json::from_value(params).expect("ActionExecuteParams");
                let payload: Value =
                    serde_json::from_slice(exec.payload.as_bytes()).unwrap_or_else(|_| json!({}));
                let (outcome, reason_code, detail) = match exec.capability_id.as_str() {
                    "artifact.list" => {
                        let soul = payload.get("soul_id").and_then(Value::as_str);
                        let place = payload.get("place").and_then(Value::as_str);
                        let items: Vec<Value> = store
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|a| {
                                soul.is_none_or(|s| {
                                    a.get("soul_id").and_then(Value::as_str) == Some(s)
                                }) && place.is_none_or(|p| {
                                    a.get("place").and_then(Value::as_str) == Some(p)
                                })
                            })
                            .cloned()
                            .collect();
                        let count = items.len();
                        (
                            ReceiptOutcome::Done,
                            None,
                            json!({ "artifacts": items, "count": count }).to_string(),
                        )
                    }
                    "artifact.write" => {
                        let content = payload.get("content").and_then(Value::as_str).unwrap_or("");
                        let title = payload
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("Untitled");
                        if content.contains("__QUOTA__") {
                            (
                                ReceiptOutcome::Refused,
                                Some("ERR_QUOTA_EXCEEDED".to_owned()),
                                "workspace quota exceeded".to_owned(),
                            )
                        } else if content.contains("__TOO_LARGE__") {
                            (
                                ReceiptOutcome::Refused,
                                Some("ERR_FILE_TOO_LARGE".to_owned()),
                                "file exceeds max size".to_owned(),
                            )
                        } else if title.contains("../") {
                            (
                                ReceiptOutcome::Refused,
                                Some("ERR_PATH_OUTSIDE_SANDBOX".to_owned()),
                                "path outside sandbox".to_owned(),
                            )
                        } else {
                            seq += 1;
                            let id = payload
                                .get("id")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                                .unwrap_or_else(|| format!("art_{seq}"));
                            let kind = payload
                                .get("kind")
                                .and_then(Value::as_str)
                                .unwrap_or("markdown");
                            let mime = payload
                                .get("mime_type")
                                .and_then(Value::as_str)
                                .unwrap_or("text/plain");
                            let art = json!({
                                "id": id,
                                "title": title,
                                "kind": kind,
                                "content": content,
                                "mime_type": mime,
                                "soul_id": payload.get("soul_id").cloned().unwrap_or(Value::Null),
                                "place": payload.get("place").cloned().unwrap_or(Value::Null),
                                "created_at_ms": 1_700_000_000_000u64,
                                "updated_at_ms": 1_700_000_000_000u64,
                                "current_version": 1,
                                "versions": [{
                                    "version": 1,
                                    "content": content,
                                    "mime_type": mime,
                                    "created_at_ms": 1_700_000_000_000u64
                                }]
                            });
                            store.lock().unwrap().push(art.clone());
                            (ReceiptOutcome::Done, None, art.to_string())
                        }
                    }
                    "artifact.get" => {
                        let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                        let found = store
                            .lock()
                            .unwrap()
                            .iter()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                            .cloned();
                        match found {
                            Some(art) => (ReceiptOutcome::Done, None, art.to_string()),
                            None => (
                                ReceiptOutcome::Failed,
                                Some("ERR_NOT_FOUND".to_owned()),
                                "not found".to_owned(),
                            ),
                        }
                    }
                    "artifact.version" => {
                        let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                        let content = payload.get("content").and_then(Value::as_str).unwrap_or("");
                        let mut guard = store.lock().unwrap();
                        if let Some(art) = guard
                            .iter_mut()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                        {
                            let next_v = art["current_version"].as_u64().unwrap_or(1) + 1;
                            art["content"] = json!(content);
                            art["current_version"] = json!(next_v);
                            if let Some(arr) = art["versions"].as_array_mut() {
                                arr.push(json!({
                                    "version": next_v,
                                    "content": content,
                                    "created_at_ms": 1_700_000_000_001u64
                                }));
                            }
                            (ReceiptOutcome::Done, None, art.to_string())
                        } else {
                            (
                                ReceiptOutcome::Failed,
                                Some("ERR_NOT_FOUND".to_owned()),
                                "not found".to_owned(),
                            )
                        }
                    }
                    "artifact.rename" => {
                        let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                        let title = payload.get("title").and_then(Value::as_str).unwrap_or("");
                        let mut guard = store.lock().unwrap();
                        if let Some(art) = guard
                            .iter_mut()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                        {
                            art["title"] = json!(title);
                            (
                                ReceiptOutcome::Done,
                                None,
                                json!({ "artifact": art.clone() }).to_string(),
                            )
                        } else {
                            (
                                ReceiptOutcome::Failed,
                                Some("ERR_NOT_FOUND".to_owned()),
                                "not found".to_owned(),
                            )
                        }
                    }
                    "artifact.pin" => {
                        let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                        let pinned = payload
                            .get("pinned")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut guard = store.lock().unwrap();
                        if let Some(art) = guard
                            .iter_mut()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                        {
                            art["pinned"] = json!(pinned);
                            (
                                ReceiptOutcome::Done,
                                None,
                                json!({ "artifact": art.clone() }).to_string(),
                            )
                        } else {
                            (
                                ReceiptOutcome::Failed,
                                Some("ERR_NOT_FOUND".to_owned()),
                                "not found".to_owned(),
                            )
                        }
                    }
                    "artifact.delete" => {
                        let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                        let mut guard = store.lock().unwrap();
                        let before = guard.len();
                        guard.retain(|a| a.get("id").and_then(Value::as_str) != Some(id));
                        if guard.len() < before {
                            (
                                ReceiptOutcome::Done,
                                None,
                                json!({ "ok": true, "id": id }).to_string(),
                            )
                        } else {
                            (
                                ReceiptOutcome::Failed,
                                Some("ERR_NOT_FOUND".to_owned()),
                                "not found".to_owned(),
                            )
                        }
                    }
                    "workspace.stage_blob" => {
                        let fname = payload
                            .get("filename")
                            .and_then(Value::as_str)
                            .unwrap_or("upload");
                        (
                            ReceiptOutcome::Done,
                            None,
                            json!({ "ok": true, "staged_path": format!(".uploads/{fname}") })
                                .to_string(),
                        )
                    }
                    other => (
                        ReceiptOutcome::Refused,
                        Some("ERR_CAPABILITY_NOT_SUPPORTED".to_owned()),
                        format!("unsupported {other}"),
                    ),
                };
                let receipt = Receipt {
                    action_id: exec.action_id,
                    capability_id: exec.capability_id,
                    outcome,
                    reason_code,
                    detail: Some(detail),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: None,
                    delivered_units: None,
                    h_act: exec.h_act,
                    timestamp_ms: loop_owner.handle().clock().now(),
                };
                let result = ActionExecuteResult {
                    accepted: true,
                    receipt: Some(receipt),
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": serde_json::to_value(result).unwrap()
                })
            } else if method == "body/shutdown" {
                let _ = body_write
                    .write_all(
                        format!(
                            "{}\n",
                            json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "acknowledged": true } })
                        )
                        .as_bytes(),
                    )
                    .await;
                break;
            } else {
                json!({ "jsonrpc": "2.0", "id": rpc_id, "result": {} })
            };
            let mut line_out = serde_json::to_string(&frame).unwrap();
            line_out.push('\n');
            if body_write.write_all(line_out.as_bytes()).await.is_err() {
                break;
            }
            let _ = body_write.flush().await;
        }
    });

    owner.register_inprocess_ndjson_body(gw_read, gw_write, discover, Some("Workspace".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn workspace_artifacts_fail_closed_and_waist2_proxy_roundtrip() {
    let env = boot().await;
    let legacy_path = env.dir.path().join("web_artifacts.json");

    // 1. Disconnected (fail-closed): GET returns workspace_plugin_enabled=false & empty list.
    let r = json_req("GET", "/api/artifacts", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("list json");
    assert_eq!(v["workspace_plugin_enabled"], json!(false), "{body}");
    assert_eq!(v["surface"], json!("workspace"), "{body}");
    assert_eq!(v["artifacts"], json!([]), "{body}");

    // POST / GET /{id} / POST /{id}/versions all fail closed with 503 workspace_plugin_unavailable.
    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Fail", "content": "x" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("workspace_plugin_unavailable"), "{body}");

    let r = json_req("GET", "/api/artifacts/art_missing", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("workspace_plugin_unavailable"), "{body}");

    let r = json_req(
        "POST",
        "/api/artifacts/art_missing/versions",
        &json!({ "content": "v2" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("workspace_plugin_unavailable"), "{body}");
    assert!(
        !legacy_path.exists(),
        "fail-closed routes must never create web_artifacts.json"
    );

    // 2. Connect a real Waist-2 workspace body advertising artifact.* capabilities.
    register_fake_workspace_body(Arc::clone(&env.state.owner));
    assert!(env.state.owner.has_live_capability("artifact.list", None));

    // POST -> 201 Created
    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Spec", "kind": "markdown", "content": "v1", "mime_type": "text/markdown" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("created json");
    let aid = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["current_version"], json!(1), "{body}");

    // GET list -> 200 OK with workspace_plugin_enabled=true and created artifact.
    let r = json_req("GET", "/api/artifacts", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list_v: Value = serde_json::from_str(&body).expect("list json");
    assert_eq!(list_v["workspace_plugin_enabled"], json!(true), "{body}");
    assert_eq!(list_v["artifacts"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(list_v["artifacts"][0]["id"], json!(aid), "{body}");

    // GET /{id} -> 200 OK
    let r = json_req(
        "GET",
        &format!("/api/artifacts/{aid}"),
        &json!({}),
        &env,
        false,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let fetched: Value = serde_json::from_str(&body).expect("get json");
    assert_eq!(fetched["id"], json!(aid), "{body}");

    // POST /{id}/versions -> 200 OK, v2
    let r = json_req(
        "POST",
        &format!("/api/artifacts/{aid}/versions"),
        &json!({ "content": "v2" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rev: Value = serde_json::from_str(&body).expect("version json");
    assert_eq!(rev["current_version"], json!(2), "{body}");
    assert_eq!(rev["content"], json!("v2"), "{body}");

    // Error mappings: ERR_NOT_FOUND -> 404, ERR_QUOTA_EXCEEDED -> 507, ERR_FILE_TOO_LARGE -> 413, ERR_PATH_OUTSIDE_SANDBOX -> 400.
    let r = json_req("GET", "/api/artifacts/no_such_id", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Quota", "content": "__QUOTA__" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{body}");
    assert!(body.contains("quota_exceeded"), "{body}");

    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Huge", "content": "__TOO_LARGE__" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert!(body.contains("file_too_large"), "{body}");

    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "../escape", "content": "bad" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("path_outside_sandbox"), "{body}");

    // Generic plugin UI invoke falls back to live Waist-2 capability invocation
    // without requiring a slash-command wrapper.
    let r = json_req(
        "POST",
        "/api/plugins/plugin-workspace/ui/invoke",
        &json!({ "capability": "artifact.list", "payload": {} }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let inv: Value = serde_json::from_str(&body).expect("invoke json");
    assert_eq!(inv["ok"], json!(true), "{body}");
    assert_eq!(inv["result"]["count"], json!(1), "{body}");

    assert!(
        !legacy_path.exists(),
        "workspace proxy must never fall back to web_artifacts.json"
    );
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn large_non_pdf_upload_workspace_staging_and_artifact_patch_delete_roundtrip() {
    let env = boot().await;
    let legacy_path = env.dir.path().join("web_artifacts.json");

    // PATCH & DELETE artifacts fail closed when workspace body is offline.
    let r = json_req(
        "PATCH",
        "/api/artifacts/art_1",
        &json!({ "title": "Offline" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    let r = json_req("DELETE", "/api/artifacts/art_1", &json!({}), &env, true);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    // 900 KiB PPTX upload (> 256 KiB inline cap, < 50 MiB upload limit) succeeds via staged blob.
    let boundary = "XLARGEPPTX";
    let mut payload = Vec::new();
    payload.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"deck.pptx\"\r\nContent-Type: application/vnd.openxmlformats-officedocument.presentationml.presentation\r\n\r\n"
        )
        .as_bytes(),
    );
    let big_bytes = vec![b'P'; 900 * 1024];
    payload.extend_from_slice(&big_bytes);
    payload.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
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
    let up: Value = serde_json::from_str(&body).expect("upload json");
    let handle = up["handle"].as_str().expect("handle").to_owned();
    assert_eq!(up["size_bytes"], json!(900 * 1024), "{body}");

    // Connect Waist-2 fake workspace body with rename/pin/delete/stage_blob.
    register_fake_workspace_body(Arc::clone(&env.state.owner));

    // Create + PATCH (rename & pin) + DELETE artifact roundtrip.
    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Draft Doc", "content": "hello", "pinned": false, "origin": "manual" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("created json");
    let aid = created["id"].as_str().expect("aid").to_owned();

    let r = json_req(
        "PATCH",
        &format!("/api/artifacts/{aid}"),
        &json!({ "title": "Pinned Final", "pinned": true }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let patched: Value = serde_json::from_str(&body).expect("patched");
    assert_eq!(
        patched["artifact"]["title"],
        json!("Pinned Final"),
        "{body}"
    );
    assert_eq!(patched["artifact"]["pinned"], json!(true), "{body}");

    let r = json_req(
        "DELETE",
        &format!("/api/artifacts/{aid}"),
        &json!({}),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Sending chat with non-PDF handle auto-titles session and stages file cleanly.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul:pptx1/chat",
        &json!({ "text": "Analyze this deck", "attachments": [handle] }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("event: session_title"), "{body}");
    assert!(body.contains("Analyze this deck"), "{body}");
    assert!(body.contains("event: done"), "{body}");

    assert!(!legacy_path.exists());
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn sessions_omit_forced_concierge_sort_recent_first_and_souls_expose_memory_stats() {
    let env = boot().await;

    // Default sessions omit forced Concierge (`system:gateway`) when unused and include `last_activity_ms`.
    let r = json_req("GET", "/api/souls/soul/sessions", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("sessions json");
    let list = v["sessions"].as_array().expect("sessions array");
    assert!(
        !list.iter().any(|s| s["place"] == json!("system:gateway")),
        "Concierge must not be injected by default: {body}"
    );
    assert!(list[0].get("last_activity_ms").is_some(), "{body}");

    // Souls list & config expose real memory stats fields.
    let r = json_req("GET", "/api/souls", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sv: Value = serde_json::from_str(&body).expect("souls json");
    let first_soul = &sv["souls"].as_array().unwrap()[0];
    assert!(first_soul.get("memory_events").is_some(), "{body}");
    assert!(first_soul.get("memory_facts").is_some(), "{body}");
    assert!(first_soul.get("memory_embeddings").is_some(), "{body}");

    let r = json_req("GET", "/api/config", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cv: Value = serde_json::from_str(&body).expect("config json");
    assert!(cv.get("memory_events").is_some(), "{body}");
    assert!(cv.get("memory_facts").is_some(), "{body}");
    assert!(cv.get("memory_embeddings").is_some(), "{body}");

    // Touching session A earlier and session B later puts B at index 0 (recent-first).
    let r = json_req(
        "POST",
        "/api/souls/soul/sessions",
        &json!({ "place": "web:soul:older", "title": "Older" }),
        &env,
        true,
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let r = json_req(
        "POST",
        "/api/souls/soul/sessions",
        &json!({ "place": "web:soul:newer", "title": "Newer" }),
        &env,
        true,
    );
    let (status, _, _) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK);

    let r = json_req("GET", "/api/souls/soul/sessions", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sv: Value = serde_json::from_str(&body).expect("sessions json");
    let ordered: Vec<&str> = sv["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["place"].as_str())
        .collect();
    assert_eq!(ordered[0], "web:soul:newer", "{ordered:?}");

    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn default_and_created_souls_reload_config_and_memory_stats_and_unconfigured_config_apply_succeeds()
 {
    let dir = tempfile::Builder::new()
        .prefix("web-b1b2o2-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    // Unconfigured initial setup: no catalog_provider set yet.
    let toml_text = "version = 1\n";
    let (rt, state, app) = boot_app_on_existing_dir(dir.path(), toml_text, 4173).await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = format!("mono_session={}", state.auth.session_id());
    let env = Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    };

    // BUG-2: PATCH /api/config for [soul] / [model] during initial setup returns 200 OK (no 500 rebuild error).
    let r = json_req(
        "PATCH",
        "/api/config",
        &json!({ "soul": { "timezone": "Asia/Pontianak" }, "model": { "reasoning_effort": "high" } }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // BUG-1 (default soul): PATCH /api/souls/soul instructions/timezone/effort reloads via GET /api/souls & GET /api/config?soul_id=soul.
    let r = json_req(
        "PATCH",
        "/api/souls/soul",
        &json!({
            "display_name": "AuditSoul",
            "instructions": "Be concise and cite files.",
            "timezone": "Asia/Jakarta",
            "effort": "medium"
        }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // OBS-2: Newly created non-default soul gets all 6 numeric memory-stat fields (default 0) too.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "soul_id": "bot-2", "display_name": "Bot Two", "instructions": "Review PRs." }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let r = json_req("GET", "/api/souls", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sv: Value = serde_json::from_str(&body).expect("souls json");
    let souls = sv["souls"].as_array().expect("souls array");
    let default_soul = souls.iter().find(|s| s["soul_id"] == "soul").unwrap();
    assert_eq!(
        default_soul["config"]["soul"]["instructions"],
        json!("Be concise and cite files."),
        "{body}"
    );
    assert_eq!(
        default_soul["config"]["soul"]["timezone"],
        json!("Asia/Jakarta"),
        "{body}"
    );
    assert_eq!(
        default_soul["config"]["model"]["reasoning_effort"],
        json!("medium"),
        "{body}"
    );
    for row in souls {
        assert!(
            row.get("memory_events").and_then(Value::as_u64).is_some(),
            "{row}"
        );
        assert!(
            row.get("events_count").and_then(Value::as_u64).is_some(),
            "{row}"
        );
        assert!(
            row.get("memory_facts").and_then(Value::as_u64).is_some(),
            "{row}"
        );
        assert!(
            row.get("facts_count").and_then(Value::as_u64).is_some(),
            "{row}"
        );
        assert!(
            row.get("memory_embeddings")
                .and_then(Value::as_u64)
                .is_some(),
            "{row}"
        );
        assert!(
            row.get("embeddings_count")
                .and_then(Value::as_u64)
                .is_some(),
            "{row}"
        );
    }

    let r = json_req("GET", "/api/config?soul_id=soul", &json!({}), &env, false);
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cv: Value = serde_json::from_str(&body).expect("config json");
    assert_eq!(cv["soul_id"], json!("soul"), "{body}");
    assert_eq!(
        cv["soul_config"]["soul"]["instructions"],
        json!("Be concise and cite files."),
        "{body}"
    );
    assert_eq!(
        cv["soul_config"]["model"]["reasoning_effort"],
        json!("medium"),
        "{body}"
    );

    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn wave2b_wave3_wave4_plugin_provider_model_prefs_and_app_mono() {
    let extra_cfg = r#"
[plugins.managed-plug]
enabled = true
kind = "adapter"
transport = "stdio"
command = "/bin/false"
managed = true
runtime_managed_lifecycle = true

[plugins.scoped-plug]
enabled = false
kind = "adapter"
transport = "stdio"
command = "/bin/false"

[providers.custom.managed-cloud]
base_url = "https://relay.example/v1"
display_name = "Managed Cloud Relay"
managed = true
enabled = true
"#;
    let env = boot_with_config(extra_cfg).await;

    // Seed plugin-metadata.json for `scoped-plug` in data_dir/plugins/scoped-plug/.
    let scoped_dir = env.dir.path().join("plugins").join("scoped-plug");
    std::fs::create_dir_all(&scoped_dir).expect("mkdir scoped-plug");
    std::fs::write(
        scoped_dir.join("plugin-metadata.json"),
        r#"{
            "icon_svg": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><rect width=\"16\" height=\"16\" x=\"4\" y=\"4\"/></svg>",
            "assistant_scope": "per_assistant",
            "config_schema": [
                {
                    "key": "session_mode",
                    "type": "string",
                    "label": "Session Mode",
                    "default": "qr"
                }
            ]
        }"#,
    )
    .expect("write plugin-metadata.json");
    *env.state.plugin_roots.lock().expect("roots") = vec![env.dir.path().join("plugins")];

    // 1. Wave 2B: `GET /api/plugins` exposes icon_svg, assistant_scope, config_schema, managed, runtime_managed_lifecycle.
    let (status, _, body) = call(
        &env.app,
        json_req("GET", "/api/plugins", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pv: Value = serde_json::from_str(&body).expect("plugins json");
    let plugins = pv["plugins"].as_array().expect("plugins array");
    let mp = plugins
        .iter()
        .find(|p| p["id"] == "managed-plug")
        .expect("managed-plug");
    assert_eq!(mp["managed"], json!(true));
    assert_eq!(mp["runtime_managed_lifecycle"], json!(true));

    let sp = plugins
        .iter()
        .find(|p| p["id"] == "scoped-plug")
        .expect("scoped-plug");
    assert_eq!(sp["assistant_scope"], json!("per_assistant"));
    assert!(sp["icon_svg"].as_str().is_some_and(|s| s.contains("<rect")));
    assert_eq!(sp["config_schema"][0]["key"], json!("session_mode"));

    // Inline SVG icon route serves image/svg+xml.
    let (status, headers, icon_body) = call(
        &env.app,
        json_req(
            "GET",
            "/api/plugins/scoped-plug/icon",
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{icon_body}");
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("image/svg+xml")
    );
    assert!(icon_body.contains("<rect"), "{icon_body}");

    // Managed plugin rejects lifecycle mutations with 403 `plugin_managed`, while allowing config PUT.
    for (method, path) in [
        ("POST", "/api/plugins/managed-plug/disable"),
        ("POST", "/api/plugins/managed-plug/stop"),
        ("POST", "/api/plugins/managed-plug/restart"),
        ("POST", "/api/plugins/managed-plug/remove"),
        ("DELETE", "/api/plugins/managed-plug"),
    ] {
        let (status, _, body) =
            call(&env.app, json_req(method, path, &json!({}), &env, true)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
        let err: Value = serde_json::from_str(&body).expect("err json");
        assert_eq!(err["code"], json!("plugin_managed"), "{body}");
    }
    let (status, _, body) = call(
        &env.app,
        json_req(
            "PUT",
            "/api/plugins/managed-plug/config",
            &json!({ "config": { "mode": "cloud" } }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Per-assistant plugin refuses global enable without `?soul_id`, and supports `?soul_id=bot-x`.
    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/plugins/scoped-plug/enable",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let err: Value = serde_json::from_str(&body).expect("err json");
    assert_eq!(
        err["code"],
        json!("plugin_scope_per_assistant_only"),
        "{body}"
    );

    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/souls",
            &json!({ "soul_id": "bot-x", "display_name": "Bot X" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/plugins/scoped-plug/enable?soul_id=bot-x",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, body) = call(
        &env.app,
        json_req(
            "PUT",
            "/api/plugins/scoped-plug/config?soul_id=bot-x",
            &json!({ "config": { "session_mode": "pairing_code" } }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, body) = call(
        &env.app,
        json_req("GET", "/api/plugins?soul_id=bot-x", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let spv: Value = serde_json::from_str(&body).expect("soul plugins json");
    let bot_scoped = spv["plugins"]
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["id"] == "scoped-plug"))
        .expect("bot-x scoped-plug");
    assert_eq!(bot_scoped["enabled"], json!(true), "{bot_scoped}");

    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/plugins/scoped-plug/disable?soul_id=bot-x",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 2. Wave 3: Providers `enabled`/`managed`/`display_name`, toggle, `0 Models` auto-discovery, per-model preferences.
    let (status, _, body) = call(
        &env.app,
        json_req("GET", "/api/providers", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let prv: Value = serde_json::from_str(&body).expect("providers json");
    let providers = prv["providers"].as_array().expect("providers array");
    let ollama = providers
        .iter()
        .find(|p| p["id"] == "ollama")
        .expect("ollama");
    assert_eq!(ollama["enabled"], json!(true), "{ollama}");
    assert!(
        ollama["model_count"].as_u64().unwrap_or(0) >= 1,
        "0 Models fix should auto-discover models for enabled provider: {ollama}"
    );
    let managed_prov = providers
        .iter()
        .find(|p| p["id"] == "managed-cloud")
        .expect("managed-cloud");
    assert_eq!(managed_prov["managed"], json!(true), "{managed_prov}");
    assert_eq!(
        managed_prov["display_name"],
        json!("Managed Cloud Relay"),
        "{managed_prov}"
    );

    for (method, path, body) in [
        (
            "POST",
            "/api/providers/managed-cloud/toggle",
            json!({ "enabled": false }),
        ),
        (
            "PUT",
            "/api/providers/managed-cloud",
            json!({ "display_name": "Hacked" }),
        ),
        ("DELETE", "/api/providers/managed-cloud", json!({})),
    ] {
        let (status, _, body) = call(&env.app, json_req(method, path, &body, &env, true)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["code"],
            json!("provider_managed"),
            "{method} {path}: {body}"
        );
    }

    let (status, _, body) = call(
        &env.app,
        json_req(
            "PUT",
            "/api/models/preferences",
            &json!({
                "preferences": {
                    "ollama/alpha": { "enabled_in_selector": false, "default_effort": "high" }
                }
            }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, body) = call(
        &env.app,
        json_req("GET", "/api/models/preferences", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pref_json: Value = serde_json::from_str(&body).expect("prefs json");
    assert_eq!(
        pref_json["preferences"]["ollama/alpha"]["enabled_in_selector"],
        json!(false)
    );
    assert_eq!(
        pref_json["preferences"]["ollama/alpha"]["default_effort"],
        json!("high")
    );

    let (status, _, body) = call(
        &env.app,
        json_req("GET", "/api/models", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mv: Value = serde_json::from_str(&body).expect("models json");
    let alpha = mv["models"]
        .as_array()
        .and_then(|arr| arr.iter().find(|m| m["id"] == "alpha"))
        .expect("alpha model");
    assert_eq!(alpha["enabled_in_selector"], json!(false), "{alpha}");
    assert_eq!(alpha["default_effort"], json!("high"), "{alpha}");

    // 3. Wave 4: Self-guide uses "App Mono" rather than legacy "WebUI".
    let self_snap = monoharness_core::CoreSelfSnapshot {
        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
        visible_scope_summary: monoharness_core::VisibleScopeSummary {
            audience_count: 1,
            target_place: Some(monoharness_protocol::PlaceId::new("web:soul:untitled")),
            active_declass_tokens: 0,
        },
        auto_recall_state: monoharness_core::AutoRecallTriggerState::default(),
        recent_receipt_cues: Vec::new(),
    };
    let guide_text = monoharness_reason::render_self_guide(&self_snap, None);
    assert!(guide_text.contains("App Mono"), "{guide_text}");
    assert!(!guide_text.contains("WebUI"), "{guide_text}");

    drop(env.rt);
}
