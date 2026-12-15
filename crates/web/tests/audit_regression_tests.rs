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

fn register_workspace_artifact_body(owner: Arc<GatewayOwner>) {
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
                    "artifact.write" => {
                        seq += 1;
                        let id = format!("art_{seq}");
                        let content = payload.get("content").and_then(Value::as_str).unwrap_or("");
                        let art = json!({
                            "id": id,
                            "title": payload.get("title").and_then(Value::as_str).unwrap_or("Untitled"),
                            "kind": payload.get("kind").and_then(Value::as_str).unwrap_or("markdown"),
                            "content": content,
                            "mime_type": payload.get("mime_type").and_then(Value::as_str).unwrap_or("text/plain"),
                            "created_at_ms": 1_700_000_000_000u64,
                            "updated_at_ms": 1_700_000_000_000u64,
                            "current_version": 1,
                            "versions": [{ "version": 1, "content": content, "created_at_ms": 1_700_000_000_000u64 }]
                        });
                        store.lock().unwrap().push(art.clone());
                        (ReceiptOutcome::Done, None, art.to_string())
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
                    _ => {
                        let items = store.lock().unwrap().clone();
                        let count = items.len();
                        (
                            ReceiptOutcome::Done,
                            None,
                            json!({ "artifacts": items, "count": count }).to_string(),
                        )
                    }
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
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": serde_json::to_value(ActionExecuteResult { accepted: true, receipt: Some(receipt) }).unwrap()
                })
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
async fn artifact_revise_increments_version_to_v2() {
    let env = boot().await;
    register_workspace_artifact_body(Arc::clone(&env.state.owner));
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
    assert!(body.contains("\"user_message\""), "{body}");
    assert!(body.contains("\"technical_detail\""), "{body}");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn active_turns_and_reattach_stream_replay_running_and_tombstone() {
    let env = boot().await;
    let (turn_id, _rx) = env.state.turns.start_turn(
        "soul".to_owned(),
        "web:soul:reload".to_owned(),
        1_700_000_000_000,
        Some("Reload Test".to_owned()),
    );
    env.state.turns.publish(
        &turn_id,
        monoharness_web::turn_registry::TurnEvent::Thinking {
            text: "Checking steps".to_owned(),
        },
        1_700_000_000_100,
    );
    env.state.turns.publish(
        &turn_id,
        monoharness_web::turn_registry::TurnEvent::Delta {
            text: "Partial reply".to_owned(),
        },
        1_700_000_000_200,
    );

    let r = json_req("GET", "/api/turns/active", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let turns = v["turns"].as_array().expect("turns array");
    assert_eq!(turns.len(), 1, "{body}");
    assert_eq!(turns[0]["turn_id"], json!(turn_id));
    assert_eq!(turns[0]["status"], json!("running"));
    assert_eq!(turns[0]["draft_text"], json!("Partial reply"));

    // Finish turn (keeps 60s tombstone so re-attach replays snapshot + done).
    env.state.turns.publish(
        &turn_id,
        monoharness_web::turn_registry::TurnEvent::Done { ok: true },
        1_700_000_000_300,
    );

    let r = json_req(
        "GET",
        &format!("/api/turns/{turn_id}/stream"),
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Partial reply"), "{body}");
    assert!(body.contains("Checking steps"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_resolve_endpoint_signs_oob_and_succeeds() {
    use monoharness_core::{EventDetail, EventKind, EventRecord, NumericFeatures, Store};
    use monoharness_gateway::governance::{build_valve_config, build_valve_snapshot};
    use monoharness_gateway::{
        Clock, ValveDoorController, load_approval_secrets, resolve_approval_mac_key,
    };
    use monoharness_protocol::{
        Action, ActionId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityId, OpaquePayload,
        OriginActor, PlaceId, ReceiptOutcome, Taint, TerminationReason, Time,
    };
    use monoharness_valve::{Valve, compute_h_act};

    let text = format!(
        "{}\n[valve]\nmode = \"enforcing\"\npending_approval = true\n",
        ollama_config("http://127.0.0.1:9")
    );
    let dir = tempfile::Builder::new()
        .prefix("web-approval-oob-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &text).unwrap();
    std::fs::write(
        &secrets_path,
        "approval_attestation_key = \"test-secret-key\"\n",
    )
    .unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, &config_path, &secrets_path).expect("parse");

    let clock = Arc::new(SystemClock::new());
    let now = clock.now();
    let owner_actor = ActorId::new("per_owner");
    let approval_secrets =
        load_approval_secrets(Some(&secrets_path), |_| None).expect("approval secrets");
    let mac_key = resolve_approval_mac_key(&approval_secrets);
    let valve_cfg = build_valve_config(&cfg);
    let mut snap = build_valve_snapshot(&cfg, &owner_actor, now);
    snap.known_actors.insert(ActorId::new("soul"));
    let mut valve = tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
        .expect("build valve");
    valve.set_approval_attestation_key(mac_key);

    let action_id = ActionId::new("act-web-oob-1");
    let cap_id = CapabilityId::new("shell.exec");
    let payload_bytes = br#"{"command":"echo hi","human_prompt":"May I run echo hi?"}"#.to_vec();
    let places = vec![PlaceId::new("web:soul:main")];
    let act = Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: action_id.clone(),
        capability_id: cap_id.clone(),
        places,
        audience: Audience::new([owner_actor.clone()]),
        origin_actor: OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(payload_bytes.clone()),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: now,
    };
    let h_act = compute_h_act(&act, 0);
    let seeded_action = EventRecord::new_root(
        EventKind::Action,
        now,
        ActorId::new("soul"),
        PlaceId::new("web:soul:main"),
        Audience::new([owner_actor.clone()]),
        OriginActor::new(ActorId::new("soul")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(payload_bytes),
        Vec::new(),
        Some(EventDetail::Action {
            action_id: action_id.clone(),
            capability_id: cap_id.clone(),
            h_act: Some(h_act.clone()),
            correlation_id: None,
        }),
    );
    let seeded_receipt = EventRecord::new_root(
        EventKind::Receipt,
        Time::from_millis(now.as_millis() + 1),
        ActorId::new("soul"),
        PlaceId::new("web:soul:main"),
        Audience::new([owner_actor.clone()]),
        OriginActor::new(ActorId::new("soul")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id,
            capability_id: cap_id,
            outcome: ReceiptOutcome::Held,
            reason_code: None,
            detail: None,
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(0.0),
            delivered_units: Some(0),
            h_act: Some(h_act),
        }),
    );

    let secrets = ProviderSecrets::default();
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        move || {
            let mut store = MemStore::new();
            store.append(seeded_action.clone()).expect("append action");
            store
                .append(seeded_receipt.clone())
                .expect("append receipt");
            Ok(store)
        },
        CoreConfig::default(),
        ValveDoorController::new(valve),
        GatewayOptions {
            clock: clock.clone(),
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
    let sup = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.path().to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        Arc::clone(handle.clock()),
        log.clone(),
        RestartPolicy::default(),
        cfg.effective_plugins(),
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle: handle.clone(),
        supervisor: sup,
        runlog: log,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path,
        secrets_path,
        data_dir: dir.path().to_path_buf(),
        owner_actor,
    }));
    let auth = Arc::new(AuthState::generate(4173));
    let csrf = auth.csrf_token().to_owned();
    let cookie = format!("mono_session={}", auth.session_id());
    let state = AppState::new(owner, auth, dir.path().to_path_buf(), None);
    let app = build_app(state.clone());
    let env = Env {
        rt,
        state,
        app,
        _dir: dir,
        cookie,
        csrf,
    };

    // Verify GET /api/approvals lists it.
    let r = json_req("GET", "/api/approvals", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("act-web-oob-1"), "{body}");

    // Resolve with { decision: "approve" } (must sign with keyed-BLAKE3 + out_of_band_channel: true).
    let r = json_req(
        "POST",
        "/api/approvals/act-web-oob-1/resolve",
        &json!({ "decision": "approve" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["applied"], json!(true), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn system_and_status_endpoints_return_expected_shapes() {
    let env = boot().await;
    let endpoints = [
        ("/api/doctor", "checks"),
        ("/api/usage", "purposes"),
        ("/api/people", "configured_persons"),
        ("/api/promises", "promises"),
        ("/api/activity", "activity"),
        ("/api/policy", "rules"),
        ("/api/update/check", "current_version"),
    ];
    for (uri, expected_key) in endpoints {
        let r = json_req("GET", uri, &json!({}), &env, false);
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let v: Value = serde_json::from_str(&body).expect("json");
        assert!(
            v.get(expected_key).is_some(),
            "{uri} missing '{expected_key}': {body}"
        );
    }
    drop(env.rt);
}
