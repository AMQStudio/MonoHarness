//! Minimal Waist-2 (`monoharness.body.v1`) NDJSON framing, idempotency journal,
//! concurrent request dispatch, and metadata helpers over `monoharness-protocol`.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub use monoharness_protocol::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const STATE_FILENAME: &str = "body-runtime-state.json";
const IDEMPOTENCY_CACHE_MAX_ENTRIES: usize = 1024;
const IDEMPOTENCY_CACHE_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MAX_ICON_SVG_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginVisualMetadata {
    pub icon_svg: Option<String>,
    pub assistant_scope: Value,
    pub config_schema: Vec<Value>,
}

/// Computes lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Verifies `bytes` against `expected` SHA-256 hex digest, returning `-32005` on mismatch.
pub fn verify_sha256(expected: &str, bytes: &[u8]) -> Result<String, Waist2Error> {
    let actual = sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected) {
        Ok(actual)
    } else {
        Err(Waist2Error::hash_mismatch(expected, &actual))
    }
}

/// Verifies `blob/get` returned bytes against expected SHA-256.
pub fn verify_blob_get(result: &BlobGetResult, expected: Option<&str>) -> Result<(), Waist2Error> {
    let target = expected.unwrap_or(&result.sha256);
    if let Some(bytes) = &result.bytes {
        verify_sha256(target, bytes.as_bytes())?;
    }
    if let Some(exp) = expected
        && !result.sha256.eq_ignore_ascii_case(exp)
    {
        return Err(Waist2Error::hash_mismatch(exp, &result.sha256));
    }
    Ok(())
}

/// Reads `MONOHARNESS_BODY_STATE_DIR` when non-empty.
#[must_use]
pub fn load_state_dir_from_env() -> Option<PathBuf> {
    env::var_os("MONOHARNESS_BODY_STATE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Computes deterministic `"sha256:<hex>"` hash for a capability's JSON schema/metadata.
#[must_use]
pub fn capability_schema_hash(schema: &Value) -> CapabilitySchemaHash {
    let canonical = canonical_json(schema);
    let encoded = serde_json::to_vec(&canonical).unwrap_or_default();
    CapabilitySchemaHash::new(format!("sha256:{}", sha256_hex(&encoded)))
}

fn canonical_json(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let mut sorted = Map::new();
            for (k, v) in entries {
                sorted.insert(k.clone(), canonical_json(v));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

/// Builds a terminal [`Receipt`].
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn make_terminal_receipt(
    action_id: ActionId,
    capability_id: CapabilityId,
    outcome: ReceiptOutcome,
    reason_code: Option<String>,
    detail: Option<String>,
    termination_reason: Option<TerminationReason>,
    progress: Option<f32>,
    delivered_units: Option<u64>,
    h_act: Option<HAct>,
    timestamp_ms: Time,
) -> Receipt {
    Receipt {
        action_id,
        capability_id,
        outcome,
        reason_code,
        detail,
        termination_reason,
        progress,
        delivered_units,
        h_act,
        timestamp_ms,
    }
}

/// Builds a refused terminal [`Receipt`].
#[must_use]
pub fn make_refused_receipt(
    action_id: ActionId,
    capability_id: CapabilityId,
    reason_code: impl Into<String>,
    detail: impl Into<String>,
    h_act: Option<HAct>,
    timestamp_ms: Time,
) -> Receipt {
    make_terminal_receipt(
        action_id,
        capability_id,
        ReceiptOutcome::Refused,
        Some(reason_code.into()),
        Some(detail.into()),
        Some(TerminationReason::Normal),
        Some(0.0),
        None,
        h_act,
        timestamp_ms,
    )
}

/// Thresholds for body wait-cue reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HonestCueThresholds {
    pub d_art_ms: u64,
    pub working_cue_ms: u64,
    pub progress_note_ms: u64,
}

impl Default for HonestCueThresholds {
    fn default() -> Self {
        Self {
            d_art_ms: 0,
            working_cue_ms: 1_000,
            progress_note_ms: 10_000,
        }
    }
}

/// Validates an inline `icon_svg` string for size, structure, and XSS safety.
pub fn validate_icon_svg(svg: &str) -> Result<(), String> {
    let trimmed = svg.trim();
    if trimmed.is_empty() {
        return Err("icon_svg must not be empty".to_owned());
    }
    if trimmed.len() > MAX_ICON_SVG_BYTES {
        return Err(format!(
            "icon_svg exceeds {MAX_ICON_SVG_BYTES} bytes (got {} bytes)",
            trimmed.len()
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("<svg") || !lower.ends_with("</svg>") {
        return Err("icon_svg must be a self-contained <svg ...>...</svg> element".to_owned());
    }
    if !trimmed.contains("http://www.w3.org/2000/svg") {
        return Err("icon_svg must declare xmlns=\"http://www.w3.org/2000/svg\"".to_owned());
    }
    if !lower.contains("viewbox=") {
        return Err("icon_svg must declare a viewBox attribute".to_owned());
    }
    if lower.contains("<script")
        || lower.contains("<foreignobject")
        || lower.contains("javascript:")
    {
        return Err("icon_svg contains forbidden active content".to_owned());
    }
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        let prev_is_ws = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if prev_is_ws
            && bytes[i] == b'o'
            && bytes[i + 1] == b'n'
            && bytes[i + 2].is_ascii_alphabetic()
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return Err("icon_svg must not contain inline on* event handlers".to_owned());
            }
        }
        i += 1;
    }
    Ok(())
}

/// Builds a `body/discover` `_meta` object directly from an embedded `plugin-metadata.json`.
#[must_use]
pub fn discover_meta_from_plugin_metadata(raw_metadata_json: &str) -> Option<Value> {
    let root: Value = serde_json::from_str(raw_metadata_json).ok()?;
    let visual: PluginVisualMetadata = serde_json::from_value(root.clone()).ok()?;
    let mut out = Map::new();
    if let Some(display_name) = root
        .pointer("/locales/en/display_name")
        .and_then(Value::as_str)
        .or_else(|| root.get("canonical_name").and_then(Value::as_str))
    {
        out.insert(
            "display_name".to_owned(),
            Value::String(display_name.to_owned()),
        );
    }
    if let Some(labels) = root
        .pointer("/locales/en/labels")
        .and_then(Value::as_object)
        && !labels.is_empty()
    {
        out.insert(
            "capability_labels".to_owned(),
            Value::Object(labels.clone()),
        );
    }
    if let Some(svg) = visual
        .icon_svg
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("icon_svg".to_owned(), Value::String(svg.to_owned()));
    }
    if let Ok(scope_val) = serde_json::to_value(visual.assistant_scope) {
        out.insert("assistant_scope".to_owned(), scope_val);
    }
    if let Ok(schema_val) = serde_json::to_value(&visual.config_schema) {
        out.insert("config_schema".to_owned(), schema_val);
    }
    Some(Value::Object(out))
}

/// Classification of an inbound NDJSON frame on a bidirectional Waist-2 stream.
#[derive(Debug, Clone, PartialEq)]
pub enum InboundFrame {
    Request(Waist2Request<Value>),
    Response(Waist2Response<Value>),
}

/// Parses one NDJSON line as either an inbound JSON-RPC request or response.
pub fn parse_inbound_line(line: &str) -> Result<InboundFrame, serde_json::Error> {
    let val: Value = serde_json::from_str(line)?;
    if val.get("method").is_some() {
        Ok(InboundFrame::Request(serde_json::from_value(val)?))
    } else {
        Ok(InboundFrame::Response(serde_json::from_value(val)?))
    }
}

/// Builder for outbound Waist-2 requests with monotonic `RpcId` and `idempotency_key`.
#[derive(Debug, Clone)]
pub struct OutboundBuilder {
    prefix: String,
    next_id: i64,
    next_key: u64,
}

impl OutboundBuilder {
    #[must_use]
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            next_id: 1,
            next_key: 1,
        }
    }

    fn next_rpc_id(&mut self) -> RpcId {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        RpcId::Int(id)
    }

    fn headers(&mut self, tag: &str) -> Waist2Headers {
        let seq = self.next_key;
        self.next_key = self.next_key.saturating_add(1);
        Waist2Headers::new(format!("{}-{tag}-{seq}", self.prefix))
    }

    pub fn blob_get(
        &mut self,
        blob_ref: String,
        expected_sha256: Option<String>,
    ) -> Waist2Request<BlobGetParams> {
        Waist2Request::new(
            Some(self.next_rpc_id()),
            Waist2Method::BlobGet,
            BlobGetParams {
                headers: self.headers("blob-get"),
                blob_ref,
                expected_sha256,
            },
        )
    }

    pub fn blob_put(
        &mut self,
        bytes: &[u8],
        filename: &str,
        mime: &str,
    ) -> Waist2Request<BlobPutParams> {
        let sha256 = sha256_hex(bytes);
        let mut headers = self.headers("blob-put");
        for (key, value) in [("filename", filename), ("mime_type", mime)] {
            let value = MetaValue::String(value.to_owned());
            headers.meta.insert(key.to_owned(), value);
        }
        Waist2Request::new(
            Some(self.next_rpc_id()),
            Waist2Method::BlobPut,
            BlobPutParams {
                headers,
                sha256,
                byte_len: bytes.len() as u64,
                inline_bytes: Some(OpaquePayload::from_bytes(bytes)),
            },
        )
    }

    pub fn percept_emit(
        &mut self,
        actor: ActorId,
        place: PlaceId,
        audience: Audience,
        timestamp_ms: Time,
        payload: OpaquePayload,
    ) -> Result<Waist2Request<PerceptEmitParams>, Waist2Error> {
        if payload.len() > MAX_INLINE_ATTACHMENT_BYTES {
            return Err(Waist2Error {
                code: -32602,
                message: format!(
                    "attachment payload {} bytes exceeds limit {} bytes",
                    payload.len(),
                    MAX_INLINE_ATTACHMENT_BYTES
                ),
                data: None,
            });
        }
        let percept = Percept::minimal(actor, place, audience, timestamp_ms, payload);
        Ok(Waist2Request::new(
            Some(self.next_rpc_id()),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(self.headers("percept"), percept),
        ))
    }
}

/// Server-side handler implemented by Waist-2 bodies.
pub trait BodyHandler {
    fn discover(&mut self, params: BodyDiscoverParams) -> Result<BodyDiscoverResult, Waist2Error>;
    fn execute(&mut self, params: ActionExecuteParams) -> Result<ActionExecuteResult, Waist2Error>;
    fn cancel(&mut self, params: ActionCancelParams) -> Result<ActionCancelResult, Waist2Error>;
    fn resolve_approval(
        &mut self,
        params: ApprovalResolveParams,
    ) -> Result<ApprovalResolveResult, Waist2Error>;
    fn on_percept(&mut self, _p: PerceptEmitParams) -> Result<PerceptEmitResult, Waist2Error> {
        Ok(PerceptEmitResult { accepted: true })
    }
    fn on_question(
        &mut self,
        _p: QuestionAnswerParams,
    ) -> Result<QuestionAnswerResult, Waist2Error> {
        Ok(QuestionAnswerResult { accepted: true })
    }
    fn on_shutdown(&mut self, _p: BodyShutdownParams) -> Result<BodyShutdownResult, Waist2Error> {
        Ok(BodyShutdownResult { accepted: true })
    }
    fn discover_meta(&self) -> Option<Value> {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedReply {
    response_json: String,
    recorded_at_ms: u64,
    #[serde(skip)]
    access_seq: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedState {
    idempotency_cache: HashMap<String, CachedReply>,
    held_actions: HashSet<String>,
}

/// Stateful NDJSON Waist-2 dispatcher with idempotency cache and optional persistence.
pub struct PersistentBodyRuntime {
    state_file: Option<PathBuf>,
    state: PersistedState,
    next_access_seq: u64,
}

impl PersistentBodyRuntime {
    #[must_use]
    pub fn new(state_dir: Option<PathBuf>) -> Self {
        let state_file = state_dir.map(|dir| dir.join(STATE_FILENAME));
        let mut state: PersistedState = state_file
            .as_deref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut seq = 1u64;
        for entry in state.idempotency_cache.values_mut() {
            entry.access_seq = seq;
            seq = seq.saturating_add(1);
        }
        Self {
            state_file,
            state,
            next_access_seq: seq,
        }
    }

    /// Dispatches one NDJSON request line, returning the serialized JSON-RPC reply line.
    pub fn dispatch_line(&mut self, line: &str, handler: &mut dyn BodyHandler) -> Option<String> {
        self.dispatch_line_at(line, handler, current_unix_ms())
    }

    /// Dispatches one NDJSON request line at an explicit timestamp.
    pub fn dispatch_line_at(
        &mut self,
        line: &str,
        handler: &mut dyn BodyHandler,
        now_ms: u64,
    ) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let val: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                return serialize_response(Waist2Response::<Value>::err(
                    None,
                    Waist2Error {
                        code: -32700,
                        message: format!("parse error: {err}"),
                        data: None,
                    },
                ));
            }
        };
        if val.get("method").is_none()
            && (val.get("result").is_some() || val.get("error").is_some())
            && val.get("jsonrpc").and_then(Value::as_str) == Some(JSONRPC_VERSION)
        {
            return None;
        }
        let req: Waist2Request<Value> = match serde_json::from_value(val) {
            Ok(r) => r,
            Err(err) => {
                return serialize_response(Waist2Response::<Value>::err(
                    None,
                    Waist2Error {
                        code: -32600,
                        message: format!("invalid request: {err}"),
                        data: None,
                    },
                ));
            }
        };
        let id = req.id.clone();
        let method = req.method;
        let idem_key = req
            .params
            .get("headers")
            .and_then(|h| h.get("idempotency_key"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|k| format!("{}:{k}", method.as_str()));

        if matches!(
            method,
            Waist2Method::ActionExecute | Waist2Method::ApprovalResolve
        ) && let Some(key) = idem_key.as_deref()
            && let Some(cached) = self.lookup_cached(key, now_ms)
        {
            return rewrite_response_id(&cached, id);
        }

        let resp_json = match method {
            Waist2Method::BodyDiscover => {
                dispatch_typed(id.clone(), req.params, |p: BodyDiscoverParams| {
                    handler.discover(p).and_then(|res| {
                        let mut val = serde_json::to_value(res).map_err(|e| {
                            Waist2Error::invalid_receipt_transition(format!("encode error: {e}"))
                        })?;
                        if let Some(obj) = val.as_object_mut() {
                            let mut meta = handler.discover_meta().unwrap_or_else(|| json!({}));
                            if let Some(meta_obj) = meta.as_object_mut() {
                                meta_obj.insert("concurrent".to_owned(), Value::Bool(true));
                            }
                            obj.insert("_meta".to_owned(), meta);
                        }
                        Ok(val)
                    })
                })
            }
            Waist2Method::BodyHeartbeat => {
                dispatch_typed(id.clone(), req.params, |p: BodyHeartbeatParams| {
                    Ok(BodyHeartbeatResult {
                        acknowledged_at_ms: p.timestamp_ms,
                    })
                })
            }
            Waist2Method::BodyShutdown => {
                dispatch_typed(id.clone(), req.params, |p: BodyShutdownParams| {
                    handler.on_shutdown(p)
                })
            }
            Waist2Method::ActionExecute => {
                dispatch_typed(id.clone(), req.params, |p: ActionExecuteParams| {
                    let action_id = p.action_id.as_str().to_owned();
                    let res = handler.execute(p)?;
                    if res
                        .receipt
                        .as_ref()
                        .is_some_and(|r| r.outcome == ReceiptOutcome::Held)
                    {
                        self.state.held_actions.insert(action_id);
                    } else {
                        self.state.held_actions.remove(&action_id);
                    }
                    Ok(res)
                })
            }
            Waist2Method::ActionCancel => {
                dispatch_typed(id.clone(), req.params, |p: ActionCancelParams| {
                    let res = handler.cancel(p)?;
                    Ok(res)
                })
            }
            Waist2Method::ApprovalResolve => {
                dispatch_typed(id.clone(), req.params, |p: ApprovalResolveParams| {
                    let action_id = p.action_id.as_str().to_owned();
                    if !self.state.held_actions.contains(&action_id) {
                        return Err(Waist2Error::invalid_receipt_transition(format!(
                            "action '{action_id}' is not currently held for approval"
                        )));
                    }
                    let res = handler.resolve_approval(p)?;
                    self.state.held_actions.remove(&action_id);
                    Ok(res)
                })
            }
            Waist2Method::PerceptEmit => {
                dispatch_typed(id.clone(), req.params, |p: PerceptEmitParams| {
                    handler.on_percept(p)
                })
            }
            Waist2Method::QuestionAnswer => {
                dispatch_typed(id.clone(), req.params, |p: QuestionAnswerParams| {
                    handler.on_question(p)
                })
            }
            _ => serialize_response(Waist2Response::<Value>::err(
                id.clone(),
                Waist2Error {
                    code: -32601,
                    message: format!("method not supported: {}", method.as_str()),
                    data: None,
                },
            )),
        };

        if let Some(reply) = resp_json.as_deref()
            && matches!(
                method,
                Waist2Method::ActionExecute | Waist2Method::ApprovalResolve
            )
            && let Some(key) = idem_key
            && serde_json::from_str::<Value>(reply)
                .ok()
                .and_then(|v| v.get("result").cloned())
                .is_some()
        {
            self.record_cached(key, reply.to_owned(), now_ms);
            self.persist();
        }
        id.and(resp_json)
    }

    pub fn check_idempotency(
        &mut self,
        method: Waist2Method,
        params: &Value,
        id: Option<RpcId>,
    ) -> Option<String> {
        let key = idempotency_key_for(method, params)?;
        let cached = self.lookup_cached(&key, current_unix_ms())?;
        rewrite_response_id(&cached, id)
    }

    pub fn record_idempotency(
        &mut self,
        method: Waist2Method,
        params: &Value,
        reply: &str,
        held_action: Option<(String, bool)>,
    ) {
        if let Some((action_id, is_held)) = held_action {
            if is_held {
                self.state.held_actions.insert(action_id);
            } else {
                self.state.held_actions.remove(&action_id);
            }
        }
        if let Some(key) = idempotency_key_for(method, params)
            && serde_json::from_str::<Value>(reply)
                .ok()
                .and_then(|v| v.get("result").cloned())
                .is_some()
        {
            self.record_cached(key, reply.to_owned(), current_unix_ms());
            self.persist();
        }
    }

    fn lookup_cached(&mut self, key: &str, now_ms: u64) -> Option<String> {
        let expired =
            self.state.idempotency_cache.get(key).is_some_and(|e| {
                now_ms.saturating_sub(e.recorded_at_ms) > IDEMPOTENCY_CACHE_TTL_MS
            });
        if expired {
            self.state.idempotency_cache.remove(key);
            return None;
        }
        let seq = self.next_access_seq;
        self.next_access_seq = seq.saturating_add(1);
        let entry = self.state.idempotency_cache.get_mut(key)?;
        entry.access_seq = seq;
        Some(entry.response_json.clone())
    }

    fn record_cached(&mut self, key: String, response_json: String, now_ms: u64) {
        self.state
            .idempotency_cache
            .retain(|_, e| now_ms.saturating_sub(e.recorded_at_ms) <= IDEMPOTENCY_CACHE_TTL_MS);
        while self.state.idempotency_cache.len() >= IDEMPOTENCY_CACHE_MAX_ENTRIES {
            let Some(oldest) = self
                .state
                .idempotency_cache
                .iter()
                .min_by_key(|(_, e)| e.access_seq)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.state.idempotency_cache.remove(&oldest);
        }
        let seq = self.next_access_seq;
        self.next_access_seq = seq.saturating_add(1);
        self.state.idempotency_cache.insert(
            key,
            CachedReply {
                response_json,
                recorded_at_ms: now_ms,
                access_seq: seq,
            },
        );
    }

    fn persist(&self) {
        let Some(path) = self.state_file.as_deref() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&self.state) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, path);
            }
        }
    }
}

fn idempotency_key_for(method: Waist2Method, params: &Value) -> Option<String> {
    params
        .get("headers")
        .and_then(|h| h.get("idempotency_key"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|k| format!("{}:{k}", method.as_str()))
}

fn dispatch_typed<P, R>(
    id: Option<RpcId>,
    params: Value,
    f: impl FnOnce(P) -> Result<R, Waist2Error>,
) -> Option<String>
where
    P: DeserializeOwned,
    R: Serialize,
{
    let resp = match serde_json::from_value::<P>(params) {
        Ok(parsed) => match f(parsed) {
            Ok(result) => match serde_json::to_value(result) {
                Ok(v) => Waist2Response::ok(id, v),
                Err(e) => Waist2Response::err(
                    id,
                    Waist2Error::invalid_receipt_transition(format!("encode error: {e}")),
                ),
            },
            Err(err) => Waist2Response::err(id, err),
        },
        Err(err) => Waist2Response::err(
            id,
            Waist2Error {
                code: -32602,
                message: format!("invalid params: {err}"),
                data: None,
            },
        ),
    };
    serialize_response(resp)
}

fn serialize_response<T: Serialize>(resp: Waist2Response<T>) -> Option<String> {
    serde_json::to_string(&resp).ok()
}

fn rewrite_response_id(raw: &str, id: Option<RpcId>) -> Option<String> {
    let mut val: Value = serde_json::from_str(raw).ok()?;
    val["id"] = match id {
        Some(RpcId::Int(n)) => Value::from(n),
        Some(RpcId::Str(s)) => Value::String(s),
        None => Value::Null,
    };
    serde_json::to_string(&val).ok()
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Helper used by `crates/workspace/src/stdio.rs` for panic-safe concurrent execution.
pub fn run_guarded<T>(work: impl FnOnce() -> Result<T, Waist2Error>) -> Result<T, Waist2Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        Err(Waist2Error::invalid_receipt_transition(
            "the body failed while working on the request",
        ))
    })
}

/// Convenience wrapper matching `Path::exists` checks in tests and callers.
#[must_use]
pub fn state_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(STATE_FILENAME)
}
