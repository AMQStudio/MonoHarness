//! Waist-2 (`monoharness.body.v1`) NDJSON `stdio` runner for the built-in workspace extension.
//!
//! Serves `workspace.*`, `artifact.*`, and `pdf.*` capabilities over stdin/stdout with
//! bidirectional `blob/get` / `blob/put` resolution and concurrent `action/execute` /
//! `approval/resolve` dispatch while `action/cancel`, `body/discover`, `body/heartbeat`,
//! `blob/get`, and `event/notify` run immediately on the control path.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use crate::waist2_io::{
    ActionExecuteParams, ActorId, ApprovalResolveParams, Audience, BlobGetParams, BlobGetResult,
    BlobPutResult, BodyHandler, BodyId, InboundFrame, OpaquePayload, OutboundBuilder,
    PersistentBodyRuntime, PlaceId, ReceiptOutcome, RpcId, Time, Waist2Error, Waist2Method,
    Waist2Request, Waist2Response, parse_inbound_line, run_guarded, verify_blob_get,
};
use crate::{
    BUILTIN_SKILLS, PdfBlobResolver, WorkspaceBody, WorkspaceConfig, WorkspacePdfBody,
    resolve_state_dir_from_env,
};
use serde_json::Value;

type PendingMap = Arc<Mutex<HashMap<String, mpsc::SyncSender<Waist2Response<Value>>>>>;

struct StdioBlobBridge {
    stdout: Arc<Mutex<io::Stdout>>,
    builder: Mutex<OutboundBuilder>,
    pending: PendingMap,
}

impl StdioBlobBridge {
    fn new(stdout: Arc<Mutex<io::Stdout>>, pending: PendingMap) -> Self {
        Self {
            stdout,
            builder: Mutex::new(OutboundBuilder::new("plugin-workspace")),
            pending,
        }
    }

    fn call_rpc<T: serde::Serialize>(
        &self,
        label: &str,
        build: impl FnOnce(&mut OutboundBuilder) -> Waist2Request<T>,
    ) -> Result<Value, String> {
        let req = {
            let mut b = self
                .builder
                .lock()
                .map_err(|_| "outbound builder lock poisoned".to_owned())?;
            build(&mut b)
        };
        let id = req
            .id
            .as_ref()
            .ok_or_else(|| format!("outbound {label} missing request id"))?;
        let key = rpc_id_key(id);
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| "pending RPC map lock poisoned".to_owned())?;
            map.insert(key.clone(), tx);
        }

        let wire =
            serde_json::to_string(&req).map_err(|e| format!("failed to encode {label}: {e}"))?;
        {
            let mut out = self
                .stdout
                .lock()
                .map_err(|_| "stdout lock poisoned".to_owned())?;
            if let Err(err) = writeln!(out, "{wire}").and_then(|()| out.flush()) {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&key);
                }
                return Err(format!("failed to write {label} to stdout: {err}"));
            }
        }

        let resp = rx
            .recv()
            .map_err(|_| format!("Gateway closed before replying to {label}"))?;
        if let Some(err) = resp.error {
            return Err(format!(
                "Gateway {label} error [{}]: {}",
                err.code, err.message
            ));
        }
        resp.result
            .ok_or_else(|| format!("Gateway {label} response missing result"))
    }
}

fn rpc_id_key(id: &RpcId) -> String {
    match id {
        RpcId::Int(n) => format!("i:{n}"),
        RpcId::Str(s) => format!("s:{s}"),
    }
}

impl PdfBlobResolver for StdioBlobBridge {
    fn fetch_blob(&self, blob_ref: &str) -> Result<Vec<u8>, String> {
        let val = self.call_rpc("blob/get", |b| b.blob_get(blob_ref.to_owned(), None))?;
        let res: BlobGetResult =
            serde_json::from_value(val).map_err(|e| format!("invalid blob/get result: {e}"))?;
        verify_blob_get(&res, None).map_err(|e| {
            format!(
                "blob/get SHA-256 verification failed [{}]: {}",
                e.code, e.message
            )
        })?;
        res.bytes
            .map(|p| p.0)
            .ok_or_else(|| "blob/get returned no inline bytes".to_owned())
    }

    fn put_blob(&self, bytes: &[u8], filename: &str, mime: &str) -> Result<String, String> {
        let val = self.call_rpc("blob/put", |b| b.blob_put(bytes, filename, mime))?;
        let res: BlobPutResult =
            serde_json::from_value(val).map_err(|e| format!("invalid blob/put result: {e}"))?;
        Ok(res.blob_ref)
    }
}

fn sync_bundled_skills(state_dir: &std::path::Path) {
    let skills_root = state_dir.join("skills");
    for &(slug, body) in BUILTIN_SKILLS {
        let dir = skills_root.join(slug);
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let target = dir.join("SKILL.md");
        if std::fs::read_to_string(&target).is_ok_and(|existing| existing == body) {
            continue;
        }
        let _ = std::fs::write(&target, body);
    }
}

fn write_reply(stdout: &Arc<Mutex<io::Stdout>>, reply: &str) {
    if let Ok(mut out) = stdout.lock() {
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
}

fn parse_args(args: &[String]) -> (Option<String>, Option<String>, Option<String>) {
    let mut body_id_override = None;
    let mut place_override = None;
    let mut root_override = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--body-id" => {
                if let Some(val) = args.get(i + 1) {
                    body_id_override = Some(val.clone());
                    i += 1;
                }
            }
            "--place" => {
                if let Some(val) = args.get(i + 1) {
                    place_override = Some(val.clone());
                    i += 1;
                }
            }
            "--root" => {
                if let Some(val) = args.get(i + 1) {
                    root_override = Some(val.clone());
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    (body_id_override, place_override, root_override)
}

fn attach_bg_completion_hook(workspace: &WorkspaceBody, stdout: Arc<Mutex<io::Stdout>>) {
    let emitter_builder = Arc::new(Mutex::new(OutboundBuilder::new("plugin-workspace")));
    workspace.set_bg_completion_hook(Arc::new(move |payload: Value| {
        let session_place = payload
            .get("session_place")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let place = if session_place.is_empty() {
            payload
                .get("place")
                .and_then(Value::as_str)
                .unwrap_or(crate::DEFAULT_PLACE_ID)
                .to_owned()
        } else {
            session_place
        };
        let mut audience_members: Vec<ActorId> = payload
            .get("audience")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ActorId::new)
                    .collect()
            })
            .unwrap_or_default();
        if audience_members.is_empty()
            && let Some(soul_id) = payload
                .get("soul_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            audience_members.push(ActorId::new(soul_id));
        }
        if audience_members.is_empty() {
            audience_members.push(ActorId::new("plugin-workspace"));
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let mut builder = match emitter_builder.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Ok(req) = builder.percept_emit(
            ActorId::new("plugin-workspace"),
            PlaceId::new(&place),
            Audience::new(audience_members),
            Time::from_millis(now_ms),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        ) else {
            return;
        };
        if let Ok(wire) = serde_json::to_string(&req) {
            write_reply(&stdout, &wire);
        }
    }));
}

/// Runs the Waist-2 NDJSON stdio loop until stdin reaches EOF.
pub fn run_stdio(args: &[String]) {
    let (body_id_override, place_override, root_override) = parse_args(args);
    let mut config = match WorkspaceConfig::load_or_init_from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("plugin-workspace config error: {err}");
            std::process::exit(1);
        }
    };
    if let Some(root) = root_override {
        config.root = Some(root);
    }
    let pdf_enabled = config.pdf_enabled;
    let pdf_config = config.pdf.clone();
    let state_dir = resolve_state_dir_from_env();
    if let Some(dir) = state_dir.as_deref() {
        sync_bundled_skills(dir);
    }

    let workspace = WorkspaceBody::with_config(config)
        .with_state_dir(state_dir.as_deref())
        .with_body_id(BodyId::new(
            body_id_override
                .as_deref()
                .unwrap_or(crate::DEFAULT_BODY_ID),
        ))
        .with_place(PlaceId::new(
            place_override.as_deref().unwrap_or(crate::DEFAULT_PLACE_ID),
        ));

    let stdout = Arc::new(Mutex::new(io::stdout()));
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    let bridge = Arc::new(StdioBlobBridge::new(
        Arc::clone(&stdout),
        Arc::clone(&pending),
    ));
    attach_bg_completion_hook(&workspace, Arc::clone(&stdout));

    let cancel_running_action = workspace.action_canceller();
    let body = WorkspacePdfBody::from_workspace(workspace, pdf_config, pdf_enabled, state_dir)
        .with_blob_resolver(bridge);
    let runtime = Arc::new(Mutex::new(PersistentBodyRuntime::new(
        resolve_state_dir_from_env(),
    )));
    let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                workers.retain(|h| !h.is_finished());

                match parse_inbound_line(trimmed) {
                    Ok(InboundFrame::Response(resp)) => {
                        if let Some(id) = resp.id.as_ref() {
                            let key = rpc_id_key(id);
                            if let Ok(mut map) = pending.lock()
                                && let Some(tx) = map.remove(&key)
                            {
                                let _ = tx.send(resp);
                            }
                        }
                    }
                    Ok(InboundFrame::Request(req))
                        if matches!(
                            req.method,
                            Waist2Method::ActionExecute | Waist2Method::ApprovalResolve
                        ) =>
                    {
                        if let Some(cached) = runtime.lock().ok().and_then(|mut rt| {
                            rt.check_idempotency(req.method, &req.params, req.id.clone())
                        }) {
                            write_reply(&stdout, &cached);
                            continue;
                        }
                        if req.method == Waist2Method::ActionExecute
                            && let Some(action_id) =
                                req.params.get("action_id").and_then(Value::as_str)
                        {
                            let inserted = in_flight
                                .lock()
                                .is_ok_and(|mut set| set.insert(action_id.to_owned()));
                            if !inserted {
                                let resp = Waist2Response::<Value>::err(
                                    req.id,
                                    Waist2Error::duplicate_idempotency(action_id),
                                );
                                if let Ok(wire) = serde_json::to_string(&resp) {
                                    write_reply(&stdout, &wire);
                                }
                                continue;
                            }
                        }

                        let mut worker_body = body.clone();
                        let worker_runtime = Arc::clone(&runtime);
                        let worker_stdout = Arc::clone(&stdout);
                        let worker_in_flight = Arc::clone(&in_flight);
                        workers.push(thread::spawn(move || {
                            dispatch_worker_request(
                                req,
                                &mut worker_body,
                                &worker_runtime,
                                &worker_stdout,
                                &worker_in_flight,
                            );
                        }));
                    }
                    Ok(InboundFrame::Request(req)) if req.method == Waist2Method::BodyShutdown => {
                        let mut control_body = body.clone();
                        let reply = runtime
                            .lock()
                            .ok()
                            .and_then(|mut rt| rt.dispatch_line(trimmed, &mut control_body));
                        if let Some(reply) = reply {
                            write_reply(&stdout, &reply);
                        }
                        if let Ok(mut map) = pending.lock() {
                            map.clear();
                        }
                        break;
                    }
                    Ok(InboundFrame::Request(req)) if req.method == Waist2Method::ActionCancel => {
                        if let Some(id) = req.params.get("action_id").and_then(Value::as_str) {
                            cancel_running_action(id);
                        }
                        let mut control_body = body.clone();
                        let reply = runtime
                            .lock()
                            .ok()
                            .and_then(|mut rt| rt.dispatch_line(trimmed, &mut control_body));
                        if let Some(reply) = reply {
                            write_reply(&stdout, &reply);
                        }
                    }
                    _ => {
                        let mut control_body = body.clone();
                        let reply =
                            try_handle_extension_rpc(trimmed, &control_body).or_else(|| {
                                runtime
                                    .lock()
                                    .ok()
                                    .and_then(|mut rt| rt.dispatch_line(trimmed, &mut control_body))
                            });
                        if let Some(reply) = reply {
                            write_reply(&stdout, &reply);
                        }
                    }
                }
            }
        }
    }

    for handle in workers {
        let _ = handle.join();
    }
    body.workspace().shutdown_bg_jobs();
}

fn dispatch_worker_request(
    req: Waist2Request<Value>,
    body: &mut WorkspacePdfBody,
    runtime: &Arc<Mutex<PersistentBodyRuntime>>,
    stdout: &Arc<Mutex<io::Stdout>>,
    in_flight: &Arc<Mutex<HashSet<String>>>,
) {
    let method = req.method;
    let id = req.id;
    let params = req.params;
    let action_id_guard = if method == Waist2Method::ActionExecute {
        params
            .get("action_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
    } else {
        None
    };

    let (resp, held_update) = match method {
        Waist2Method::ActionExecute => {
            match serde_json::from_value::<ActionExecuteParams>(params.clone()) {
                Ok(parsed) => {
                    let action_id = parsed.action_id.as_str().to_owned();
                    match run_guarded(|| body.execute(parsed)) {
                        Ok(res) => {
                            let is_held = res
                                .receipt
                                .as_ref()
                                .is_some_and(|r| r.outcome == ReceiptOutcome::Held);
                            match serde_json::to_value(res) {
                                Ok(val) => (
                                    Waist2Response::ok(id.clone(), val),
                                    Some((action_id, is_held)),
                                ),
                                Err(e) => (
                                    Waist2Response::err(
                                        id.clone(),
                                        Waist2Error::invalid_receipt_transition(format!(
                                            "encode error: {e}"
                                        )),
                                    ),
                                    None,
                                ),
                            }
                        }
                        Err(err) => (Waist2Response::err(id.clone(), err), None),
                    }
                }
                Err(err) => (
                    Waist2Response::err(
                        id.clone(),
                        Waist2Error {
                            code: -32602,
                            message: format!("invalid params: {err}"),
                            data: None,
                        },
                    ),
                    None,
                ),
            }
        }
        Waist2Method::ApprovalResolve => {
            match serde_json::from_value::<ApprovalResolveParams>(params.clone()) {
                Ok(parsed) => {
                    let action_id = parsed.action_id.as_str().to_owned();
                    match run_guarded(|| body.resolve_approval(parsed)) {
                        Ok(res) => match serde_json::to_value(res) {
                            Ok(val) => (
                                Waist2Response::ok(id.clone(), val),
                                Some((action_id, false)),
                            ),
                            Err(e) => (
                                Waist2Response::err(
                                    id.clone(),
                                    Waist2Error::invalid_receipt_transition(format!(
                                        "encode error: {e}"
                                    )),
                                ),
                                None,
                            ),
                        },
                        Err(err) => (Waist2Response::err(id.clone(), err), None),
                    }
                }
                Err(err) => (
                    Waist2Response::err(
                        id.clone(),
                        Waist2Error {
                            code: -32602,
                            message: format!("invalid params: {err}"),
                            data: None,
                        },
                    ),
                    None,
                ),
            }
        }
        _ => return,
    };

    if let Some(aid) = action_id_guard
        && let Ok(mut set) = in_flight.lock()
    {
        set.remove(&aid);
    }

    if let Ok(wire) = serde_json::to_string(&resp) {
        if let Ok(mut rt) = runtime.lock() {
            rt.record_idempotency(method, &params, &wire, held_update);
        }
        if id.is_some() {
            write_reply(stdout, &wire);
        }
    }
}

/// Intercepts extension-API JSON-RPC requests (`blob/get` and subscribed `event/notify`
/// frames) before falling back to the standard Waist-2 `PersistentBodyRuntime` dispatch.
fn try_handle_extension_rpc(line: &str, body: &WorkspacePdfBody) -> Option<String> {
    let frame: Value = serde_json::from_str(line).ok()?;
    let method = frame.get("method")?.as_str()?;
    let id = frame
        .get("id")
        .and_then(|v| serde_json::from_value::<RpcId>(v.clone()).ok());
    let params = frame.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "blob/get" => {
            let id = id?;
            let resp: Waist2Response<Value> = match serde_json::from_value::<BlobGetParams>(params)
            {
                Ok(p) => match body.handle_blob_get_with_mime(&p) {
                    Ok((res, mime)) => match serde_json::to_value(res) {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("content_type".to_owned(), Value::String(mime.clone()));
                                obj.insert("mime".to_owned(), Value::String(mime));
                            }
                            Waist2Response::ok(Some(id), val)
                        }
                        Err(e) => Waist2Response::err(
                            Some(id),
                            Waist2Error::invalid_receipt_transition(format!(
                                "failed to encode blob/get result: {e}"
                            )),
                        ),
                    },
                    Err(err) => Waist2Response::err(Some(id), err),
                },
                Err(e) => Waist2Response::err(
                    Some(id),
                    Waist2Error::invalid_receipt_transition(format!(
                        "invalid blob/get params: {e}"
                    )),
                ),
            };
            serde_json::to_string(&resp).ok()
        }
        "event/notify" | "event/deliver" | "plugin/event" => {
            let event = params
                .get("event")
                .or_else(|| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let payload = params.get("payload").unwrap_or(&params);
            let result = body.handle_event(event, payload);
            let id = id?;
            let resp: Waist2Response<Value> = match result {
                Ok(val) => Waist2Response::ok(Some(id), val),
                Err(msg) => {
                    Waist2Response::err(Some(id), Waist2Error::invalid_receipt_transition(msg))
                }
            };
            serde_json::to_string(&resp).ok()
        }
        _ => None,
    }
}
