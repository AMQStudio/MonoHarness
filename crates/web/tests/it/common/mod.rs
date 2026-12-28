#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode};
use monoharness_core::{CoreConfig, MemStore, NoopDoors, StoreError};
use monoharness_gateway::{
    Clock, CueRecorder, DiagnosticSink, DoorController, GatewayConfig, GatewayOptions,
    GatewayOwner, GatewayRuntime, GatewaySeams, OwnerMode, OwnerParams, PluginEnvContext,
    PluginSupervisor, RestartPolicy, RunLog, SystemClock, parse_config_str,
};
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActorId, BodyDiscoverResult, BodyId,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, PlaceId, Receipt, ReceiptOutcome, TerminationReason,
};
use monoharness_reason::{ModelProvider, ProviderSecrets};
use monoharness_web::{AppState, AuthState, build_app};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tower::ServiceExt as _;

pub const MODELS_REPLY: &str = r#"{"data":[{"id":"alpha"}]}"#;

pub fn serve_fake(chat_reply: &'static str) -> String {
    serve_fake_seen(chat_reply).0
}

/// Like [`serve_fake`], and also hands back the body of every chat request it receives.
pub fn serve_fake_seen(chat_reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake provider");
    let addr = listener.local_addr().expect("addr");
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let log = log.clone();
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
                    log.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).into_owned());
                    chat_reply
                };
                let resp = format!(
                    "HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });
    (format!("http://{addr}"), seen)
}

pub struct Env {
    pub rt: GatewayRuntime,
    pub state: AppState,
    pub app: Router,
    pub dir: TempDir,
    pub cookie: String,
    pub csrf: String,
}

/// Registry served by the fake provider at `base`: one keyless provider (`ollama`) and the
/// aliases the web tests select. Written once per `base` under the target tmp dir so every
/// config can point at it by absolute path.
fn write_registry(base: &str) -> std::path::PathBuf {
    let mut text = format!(
        "schema = 1\n[providers.ollama]\ndialect = \"openai_chat\"\nbase_url = \"{base}/v1\"\nkeyless = true\nnested_reasoning = false\nresponse_format = true\nnamed_tool_choice = false\nparallel_tool_calls = false\nretry = {{ max_retries = 0, backoff_base_ms = 0, honor_x_should_retry = true, honor_retry_after = true }}\n"
    );
    for alias in ["alpha", "beta", "gamma"] {
        text.push_str(&format!(
            "[models.{alias}]\ndisplay_name = \"Model {alias}\"\nfamily = \"{alias}\"\nroutes = [{{ provider = \"ollama\", model = \"up-{alias}\" }}]\n"
        ));
    }
    text.push_str("[models.retired-model]\ndisplay_name = \"Retired\"\nretired = true\nretired_message = \"use alpha\"\nroutes = [{ provider = \"ollama\", model = \"up-old\" }]\n");
    let sum: u64 = base
        .bytes()
        .fold(5381, |h, b| h.wrapping_mul(33) ^ u64::from(b));
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("web-registry-{sum:x}.toml"));
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        std::fs::write(&path, text).expect("write registry");
    }
    path
}

/// Config whose registry holds one keyed provider (`cerebras`, env var never set) and alias
/// `llama-small`: the provider is unconfigured until a key is saved.
pub fn keyed_config() -> String {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("web-registry-keyed.toml");
    std::fs::write(
        &path,
        "schema = 1\n[providers.cerebras]\ndialect = \"openai_chat\"\nbase_url = \"http://127.0.0.1:9/v1\"\napi_key_env = \"MONO_TEST_CEREBRAS_KEY_NEVER_SET\"\nnested_reasoning = false\nresponse_format = true\nnamed_tool_choice = false\nparallel_tool_calls = false\nretry = { max_retries = 0, backoff_base_ms = 0, honor_x_should_retry = true, honor_retry_after = true }\n[models.llama-small]\ndisplay_name = \"Llama Small\"\nroutes = [{ provider = \"cerebras\", model = \"llama3.1-8b\" }]\n",
    )
    .expect("write keyed registry");
    format!(
        "version = 1\n[registry]\npath = \"{}\"\n[model]\nalias = \"llama-small\"\n",
        path.display()
    )
}

pub fn ollama_config(base: &str, extra_config: &str) -> String {
    let registry = write_registry(base);
    format!(
        "version = 1\n[registry]\npath = \"{}\"\n[registry.fallback]\nmax_retries = 0\n[model]\nalias = \"alpha\"\n{extra_config}",
        registry.display()
    )
}

pub async fn boot_on_dir_with<F, D>(
    dir: &Path,
    cfg: GatewayConfig,
    port: u16,
    clock: Arc<dyn Clock>,
    provider: Option<Arc<dyn ModelProvider>>,
    doors: D,
    open_store: F,
) -> (GatewayRuntime, AppState, Router)
where
    F: FnOnce() -> Result<MemStore, StoreError> + Send + 'static,
    D: DoorController + 'static,
{
    let config_path = dir.join("monoharness.toml");
    let secrets = ProviderSecrets::default();
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        open_store,
        CoreConfig::default(),
        doors,
        GatewayOptions {
            clock: Arc::clone(&clock),
            provider,
            diagnostics: DiagnosticSink::new(&secrets),
            cues: CueRecorder::new(),
            // The gateway owns the attachment store, as in the binary, so the web state and
            // the gateway share it.
            seams: GatewaySeams {
                attachments: Some(
                    monoharness_gateway::open_attachment_seam(dir, None, Arc::clone(&clock))
                        .expect("attachment seam"),
                ),
                ..GatewaySeams::default()
            },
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
            data_dir: Some(dir.to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        clock,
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

pub async fn boot_on_dir(
    dir: &Path,
    cfg: GatewayConfig,
    port: u16,
    provider: Option<Arc<dyn ModelProvider>>,
) -> (GatewayRuntime, AppState, Router) {
    boot_on_dir_with(
        dir,
        cfg,
        port,
        Arc::new(SystemClock::new()),
        provider,
        NoopDoors,
        || Ok(MemStore::new()),
    )
    .await
}

pub async fn finish_boot(
    cfg: GatewayConfig,
    dir: TempDir,
    provider: Option<Arc<dyn ModelProvider>>,
) -> Env {
    let (rt, state, app) = boot_on_dir(dir.path(), cfg, 4173, provider).await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
    Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    }
}

pub async fn boot_from_toml(
    text: String,
    prefix: &str,
    provider: Option<Arc<dyn ModelProvider>>,
) -> Env {
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    std::fs::write(dir.path().join("monoharness.toml"), &text).unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, Path::new("monoharness.toml"), Path::new("."))
        .expect("parse config");
    finish_boot(cfg, dir, provider).await
}

#[allow(dead_code)]
pub fn test_dir(prefix: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target")
}

/// A server whose guardrails hold actions for the owner, over a log that starts with `events`.
#[allow(dead_code)]
pub async fn boot_with_approvals(
    dir: TempDir,
    events: Vec<monoharness_core::EventRecord>,
    provider: Arc<dyn ModelProvider>,
) -> Env {
    use monoharness_core::Store as _;
    use monoharness_gateway::governance::{build_valve_config, build_valve_snapshot};
    let text = format!(
        "{}\n[valve]\nmode = \"enforcing\"\npending_approval = true\n",
        ollama_config("http://127.0.0.1:9", "")
    );
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &text).unwrap();
    std::fs::write(&secrets_path, "approval_attestation_key = \"test-mac\"\n").unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, &config_path, &secrets_path).expect("parse");
    let clock = Arc::new(SystemClock::new());
    let secrets = monoharness_gateway::load_approval_secrets(Some(&secrets_path), |_| None)
        .expect("approval secrets");
    let mut snapshot = build_valve_snapshot(
        cfg.policy_sections(),
        &ActorId::new("per_owner"),
        clock.now(),
    );
    snapshot.known_actors.insert(ActorId::new("soul"));
    let config = build_valve_config(cfg.policy_sections());
    let mut valve = tokio::task::block_in_place(|| {
        monoharness_valve::Valve::with_default_policies(config, snapshot)
    })
    .expect("build valve");
    valve.set_approval_attestation_key(monoharness_gateway::resolve_approval_mac_key(&secrets));
    let (rt, state, app) = boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        clock,
        Some(provider),
        monoharness_gateway::ValveDoorController::new(valve),
        move || {
            let mut store = MemStore::new();
            for event in events {
                store.append(event)?;
            }
            Ok(store)
        },
    )
    .await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
    Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    }
}

pub fn json_req(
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

pub async fn call_with_headers(
    app: &Router,
    r: axum::http::Request<Body>,
) -> (StatusCode, HeaderMap, String) {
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

pub fn register_fake_workspace_body(owner: Arc<GatewayOwner>, cap_ids: &[&str]) {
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
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 10,
        capability_schema_hash: CapabilitySchemaHash::new(
            "0000000000000000000000000000000000000000000000000000000000000001",
        ),
        sensed_effect: None,
        parameters: None,
    };
    let discover = BodyDiscoverResult {
        body_id: BodyId::new("plugin-workspace"),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: cap_ids.iter().map(|id| make_cap(id)).collect(),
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
                let (outcome, reason_code, detail) =
                    execute_workspace_cap(exec.capability_id.as_str(), &payload, &store, &mut seq);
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

/// Workspace paths the fake body's `workspace.export_blob` resolves, mapped to staged blob refs.
static WORKSPACE_EXPORTS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, String>>> =
    std::sync::OnceLock::new();

/// Makes the fake workspace body export `path` as the already-staged `blob_ref`.
pub fn stage_workspace_export(path: &str, blob_ref: &str) {
    WORKSPACE_EXPORTS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(path.to_owned(), blob_ref.to_owned());
}

fn not_found_receipt() -> (ReceiptOutcome, Option<String>, String) {
    (
        ReceiptOutcome::Failed,
        Some("ERR_NOT_FOUND".to_owned()),
        "not found".to_owned(),
    )
}

fn execute_workspace_cap(
    cap_id: &str,
    payload: &Value,
    store: &Arc<Mutex<Vec<Value>>>,
    seq: &mut u64,
) -> (ReceiptOutcome, Option<String>, String) {
    let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
    match cap_id {
        "artifact.list" => {
            let soul = payload.get("soul_id").and_then(Value::as_str);
            let place = payload.get("place").and_then(Value::as_str);
            let items: Vec<Value> = store
                .lock()
                .unwrap()
                .iter()
                .filter(|a| {
                    soul.is_none_or(|s| a.get("soul_id").and_then(Value::as_str) == Some(s))
                        && place.is_none_or(|p| a.get("place").and_then(Value::as_str) == Some(p))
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
                return (
                    ReceiptOutcome::Refused,
                    Some("ERR_QUOTA_EXCEEDED".to_owned()),
                    "workspace quota exceeded".to_owned(),
                );
            }
            if content.contains("__TOO_LARGE__") {
                return (
                    ReceiptOutcome::Refused,
                    Some("ERR_FILE_TOO_LARGE".to_owned()),
                    "file exceeds max size".to_owned(),
                );
            }
            if title.contains("../") {
                return (
                    ReceiptOutcome::Refused,
                    Some("ERR_PATH_OUTSIDE_SANDBOX".to_owned()),
                    "path outside sandbox".to_owned(),
                );
            }
            *seq += 1;
            let aid = payload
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
                "id": aid,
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
        "artifact.get" => store
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
            .cloned()
            .map_or_else(not_found_receipt, |art| {
                (ReceiptOutcome::Done, None, art.to_string())
            }),
        "artifact.version" => {
            let content = payload.get("content").and_then(Value::as_str).unwrap_or("");
            let mut guard = store.lock().unwrap();
            let Some(art) = guard
                .iter_mut()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
            else {
                return not_found_receipt();
            };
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
        }
        "artifact.rename" => {
            let title = payload.get("title").and_then(Value::as_str).unwrap_or("");
            let mut guard = store.lock().unwrap();
            let Some(art) = guard
                .iter_mut()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
            else {
                return not_found_receipt();
            };
            art["title"] = json!(title);
            (
                ReceiptOutcome::Done,
                None,
                json!({ "artifact": art.clone() }).to_string(),
            )
        }
        "artifact.pin" => {
            let pinned = payload
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut guard = store.lock().unwrap();
            let Some(art) = guard
                .iter_mut()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
            else {
                return not_found_receipt();
            };
            art["pinned"] = json!(pinned);
            (
                ReceiptOutcome::Done,
                None,
                json!({ "artifact": art.clone() }).to_string(),
            )
        }
        "artifact.delete" => {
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
                not_found_receipt()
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
                json!({ "ok": true, "staged_path": format!(".uploads/{fname}") }).to_string(),
            )
        }
        "workspace.export_blob" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            let blob_ref = WORKSPACE_EXPORTS
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .get(path)
                .cloned();
            match blob_ref {
                Some(blob_ref) => (
                    ReceiptOutcome::Done,
                    None,
                    json!({ "path": path, "blob_ref": blob_ref }).to_string(),
                ),
                None => not_found_receipt(),
            }
        }
        "workspace.read_binary" => {
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            if path == "videos/demo.mp4" {
                // "0123456789abcdef0123456789abcdef" (32 bytes) in base64
                (
                    ReceiptOutcome::Done,
                    None,
                    json!({
                        "path": path,
                        "size_bytes": 32,
                        "mime": "video/mp4",
                        "content_base64": "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="
                    })
                    .to_string(),
                )
            } else {
                not_found_receipt()
            }
        }
        other => (
            ReceiptOutcome::Refused,
            Some("ERR_CAPABILITY_NOT_SUPPORTED".to_owned()),
            format!("unsupported {other}"),
        ),
    }
}

/// Parsed `data:` JSON frames of an SSE body (turn envelopes).
#[allow(dead_code)]
pub fn sse_envelopes(body: &str) -> Vec<Value> {
    body.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .collect()
}

/// Last `turn.status` value in a turn stream body (e.g. `completed`, `failed`).
#[allow(dead_code)]
pub fn terminal_status(body: &str) -> Option<String> {
    sse_envelopes(body)
        .iter()
        .rev()
        .find(|e| e["ev"]["type"] == "turn.status")
        .and_then(|e| e["ev"]["status"].as_str().map(ToOwned::to_owned))
}

/// A streaming SSE response read incrementally in the background, so a test can act on a
/// turn that is parked (`requires_action`) while its stream stays open.
#[allow(dead_code)]
pub struct LiveSse {
    pub status: StatusCode,
    buf: Arc<std::sync::Mutex<String>>,
    done: Arc<std::sync::atomic::AtomicBool>,
    reader: tokio::task::JoinHandle<()>,
}

#[allow(dead_code)]
impl LiveSse {
    pub async fn open(app: &Router, r: axum::http::Request<Body>) -> Self {
        use futures_util::StreamExt;
        let resp = app.clone().oneshot(r).await.expect("oneshot");
        let status = resp.status();
        let buf = Arc::new(std::sync::Mutex::new(String::new()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (buf_t, done_t) = (Arc::clone(&buf), Arc::clone(&done));
        let reader = tokio::spawn(async move {
            let mut stream = resp.into_body().into_data_stream();
            while let Some(Ok(chunk)) = stream.next().await {
                buf_t
                    .lock()
                    .expect("sse buffer")
                    .push_str(&String::from_utf8_lossy(&chunk));
            }
            done_t.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        Self {
            status,
            buf,
            done,
            reader,
        }
    }

    /// Goes away like a browser that closes the page.
    pub fn close(&self) {
        self.reader.abort();
    }

    pub fn body(&self) -> String {
        self.buf.lock().expect("sse buffer").clone()
    }

    pub fn finished(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Polls until `pred(body)` holds; panics with the body on timeout.
    pub async fn wait_for(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        for _ in 0..500 {
            let body = self.body();
            if pred(&body) {
                return body;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("timed out waiting for {what}: {}", self.body());
    }
}

/// Last version of each part in first-seen order, and the last status.
pub fn parts_and_status(envelopes: &[Value]) -> (Vec<Value>, Value) {
    let mut parts: Vec<Value> = Vec::new();
    let mut status = Value::Null;
    for ev in envelopes.iter().map(|e| &e["ev"]) {
        if ev["type"] == "turn.status" {
            status = ev.clone();
        } else if ev["type"] == "resync" {
            status = json!({ "status": ev["status"] });
            parts = ev["parts"].as_array().cloned().unwrap_or_default();
        } else if ev["type"] == "part.upsert" {
            match parts.iter_mut().find(|p| p["id"] == ev["part"]["id"]) {
                Some(part) => *part = ev["part"].clone(),
                None => parts.push(ev["part"].clone()),
            }
        }
    }
    (parts, status)
}

/// Test model provider that captures every flattened prompt sent to it.
#[derive(Clone, Default)]
pub struct CaptureProvider {
    pub prompts: Arc<Mutex<Vec<String>>>,
}

impl ModelProvider for CaptureProvider {
    fn provider_name(&self) -> &str {
        "capture"
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        let joined = request
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                monoharness_reason::model::MessagePart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.prompts.lock().unwrap().push(joined);
        Ok(monoharness_reason::ModelCallSuccess {
            record: monoharness_reason::ModelCallRecord {
                request_id: request.request_id,
                purpose: request.purpose,
                provider: "capture".to_owned(),
                model: request.model.clone(),
                usage: Some(monoharness_reason::TokenUsage {
                    input_tokens: 100,
                    output_tokens: 10,
                    cached_tokens: Some(0),
                    reasoning_tokens: None,
                    total_tokens: 110,
                }),
                latency_ms: 1,
                outcome: monoharness_reason::CallOutcome::Success,
                strict_schema: true,
            },
            output: monoharness_reason::ModelOutput::ThoughtActs(
                monoharness_reason::ParsedModelActs {
                    protocol_version: CURRENT_PROTOCOL_VERSION,
                    acts: Vec::new(),
                    rubrics: Vec::new(),
                    fallback_plain_text: false,
                },
            ),
            raw_text: "NO_REPLY".to_owned(),
        })
    }
}

/// Sends an authenticated JSON request through `env.app` and parses the JSON response.
pub async fn send_json(
    env: &Env,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf);
    let req = if let Some(val) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(val.to_string())).unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (st, json)
}

/// Boots an enforcing-Valve test environment with a virtual clock and optional `data_dir`.
pub async fn boot_valve_env(
    t0_ms: u64,
    provider: Arc<dyn ModelProvider>,
    pending_approval: bool,
    with_data_dir: bool,
) -> (Env, Arc<monoharness_gateway::VirtualClock>) {
    let dir = TempDir::new().unwrap();
    let text = format!(
        "{}\n[valve]\nmode = \"enforcing\"\npending_approval = {pending_approval}\nanswer_everyone = true\n",
        ollama_config("http://127.0.0.1:9", "")
    );
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &text).unwrap();
    std::fs::write(&secrets_path, "approval_attestation_key = \"test-mac\"\n").unwrap();
    let mut cfg: GatewayConfig =
        parse_config_str(&text, &config_path, &secrets_path).expect("parse");
    if with_data_dir {
        cfg.data_dir = Some(dir.path().to_path_buf());
    }
    let clock = Arc::new(monoharness_gateway::VirtualClock::new(
        monoharness_protocol::Time::from_millis(t0_ms),
    ));
    let mut snapshot = monoharness_gateway::governance::build_valve_snapshot(
        cfg.policy_sections(),
        &ActorId::new("per_owner"),
        clock.now(),
    );
    snapshot.known_actors.insert(ActorId::new("soul"));
    let valve_cfg = monoharness_gateway::governance::build_valve_config(cfg.policy_sections());
    let valve = tokio::task::block_in_place(|| {
        monoharness_valve::Valve::with_default_policies(valve_cfg, snapshot)
    })
    .expect("build valve");
    let (rt, state, app) = boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        clock.clone(),
        Some(provider),
        monoharness_gateway::ValveDoorController::new(valve),
        || Ok(MemStore::new()),
    )
    .await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
    (
        Env {
            rt,
            state,
            app,
            dir,
            cookie,
            csrf,
        },
        clock,
    )
}
