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
        "/api/sessions/cli:terminal/chat",
        &json!({ "text": "hello" }),
        &env,
        true,
    );
    let (status, _, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("event: error"), "{body}");
    assert!(body.contains("\"type\":\"error\""), "{body}");
    assert!(body.contains("No AI provider is configured yet"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    drop(env.rt);
}
