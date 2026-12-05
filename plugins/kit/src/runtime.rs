//! Persistent Waist-2 (`monoagens.body.v1`) body runner built atop `monoagens_body_sdk`.
//!
//! Adds atomic file-backed `MONOAGENS_BODY_STATE_DIR` persistence for `idempotency_key`
//! deduplication, `state/query` crash recovery (`B-MUST-03`), `blob/put`/`blob/get`,
//! and strict audience/place validation (`-32006 ERR_UNDECLARED_AUDIENCE`).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use monoagens_body_sdk::{
    ActionCancelParams, ActionExecuteParams, ActionExecuteResult, ActionId, ActionReceiptParams,
    ActionReceiptResult, ApprovalResolveParams, Audience, BlobGetParams, BlobGetResult,
    BlobPutParams, BlobPutResult, BodyDiscoverParams, BodyHandler, BodyHeartbeatParams,
    BodyHeartbeatResult, BodyShutdownParams, BodyStatus, CURRENT_PROTOCOL_VERSION, CapabilityId,
    CapabilitySchemaHash, JSONRPC_VERSION, OpaquePayload, PerceptEmitParams, QuestionAnswerParams,
    Receipt, ReceiptOutcome, StateQueryParams, StateQueryResult, StateQueryStatus,
    TerminationReason, Time, Waist2Error, Waist2Headers, Waist2Method, Waist2Request,
    Waist2Response, sha256_hex, verify_blob_get, verify_blob_put,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

const STATE_FILENAME: &str = "waist2_body_state.json";

/// Maximum entries retained in the persisted Waist-2 idempotency cache.
pub const IDEMPOTENCY_CACHE_MAX_ENTRIES: usize = 1024;
/// Time-to-live (7 days in ms) for entries in the persisted Waist-2 idempotency cache.
pub const IDEMPOTENCY_CACHE_TTL_MS: u64 = 7 * 86_400_000;

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[derive(Debug, Clone, PartialEq)]
struct CachedIdempotencyEntry {
    inserted_at_ms: u64,
    value: Value,
    access_seq: u64,
}

impl Serialize for CachedIdempotencyEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (self.inserted_at_ms, &self.value).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CachedIdempotencyEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        // New tuple format: [inserted_at_ms, Value].
        if let Value::Array(mut items) = raw {
            if items.len() == 2
                && let Some(ts) = items[0].as_u64()
            {
                let value = items.pop().expect("len == 2");
                return Ok(Self {
                    inserted_at_ms: ts,
                    value,
                    access_seq: 0,
                });
            }
            return Ok(Self {
                inserted_at_ms: current_unix_ms(),
                value: Value::Array(items),
                access_seq: 0,
            });
        }
        // Also accept explicit object form if encountered, while keeping legacy bare Value intact.
        if let Value::Object(ref map) = raw
            && map.len() == 2
            && let Some(ts) = map.get("inserted_at_ms").and_then(Value::as_u64)
            && let Some(val) = map.get("value").or_else(|| map.get("response"))
        {
            return Ok(Self {
                inserted_at_ms: ts,
                value: val.clone(),
                access_seq: 0,
            });
        }
        Ok(Self {
            inserted_at_ms: current_unix_ms(),
            value: raw,
            access_seq: 0,
        })
    }
}

/// Reads `MONOAGENS_BODY_STATE_DIR` if set and non-empty.
#[must_use]
pub fn load_state_dir_from_env() -> Option<PathBuf> {
    env::var_os("MONOAGENS_BODY_STATE_DIR")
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
            let mut sorted = serde_json::Map::new();
            for (k, v) in entries {
                sorted.insert(k.clone(), canonical_json(v));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

/// Constructs a terminal [`Receipt`] with Option A fields.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn make_terminal_receipt(
    action_id: ActionId,
    capability_id: CapabilityId,
    outcome: ReceiptOutcome,
    reason_code: Option<String>,
    detail: Option<String>,
    termination_reason: Option<TerminationReason>,
    progress: Option<f32>,
    delivered_units: Option<u64>,
    h_act: Option<monoagens_body_sdk::HAct>,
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

/// Constructs a refused [`Receipt`] with `progress = 0.0` and `delivered_units = 0`.
#[must_use]
pub fn make_refused_receipt(
    action_id: ActionId,
    capability_id: CapabilityId,
    reason_code: impl Into<String>,
    detail: impl Into<String>,
    h_act: Option<monoagens_body_sdk::HAct>,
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
        Some(0),
        h_act,
        timestamp_ms,
    )
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedState {
    idempotency_cache: BTreeMap<String, CachedIdempotencyEntry>,
    journal: BTreeMap<String, StateQueryStatus>,
    blobs: BTreeMap<String, Vec<u8>>,
}

/// Persistent Waist-2 runtime wrapping [`BodyHandler`] with atomic crash-journal state.
pub struct PersistentBodyRuntime {
    state_file: Option<PathBuf>,
    state: PersistedState,
    status: BodyStatus,
    cache_max_entries: usize,
    cache_ttl_ms: u64,
    next_access_seq: u64,
}

impl PersistentBodyRuntime {
    /// Creates a runtime optionally backed by `state_dir/waist2_body_state.json`.
    #[must_use]
    pub fn new(state_dir: Option<PathBuf>) -> Self {
        let state_file = state_dir.map(|dir| dir.join(STATE_FILENAME));
        let mut state = state_file
            .as_deref()
            .and_then(load_state)
            .unwrap_or_default();
        let mut seq = 1u64;
        for entry in state.idempotency_cache.values_mut() {
            entry.access_seq = seq;
            seq = seq.saturating_add(1);
        }
        Self {
            state_file,
            state,
            status: BodyStatus::Ready,
            cache_max_entries: IDEMPOTENCY_CACHE_MAX_ENTRIES,
            cache_ttl_ms: IDEMPOTENCY_CACHE_TTL_MS,
            next_access_seq: seq,
        }
    }

    /// Overrides the idempotency cache bounds (`max_entries`, `ttl_ms`).
    #[must_use]
    pub fn with_cache_limits(mut self, max_entries: usize, ttl_ms: u64) -> Self {
        self.cache_max_entries = max_entries;
        self.cache_ttl_ms = ttl_ms;
        self
    }

    /// Returns the number of entries currently in the idempotency cache.
    #[must_use]
    pub fn idempotency_cache_len(&self) -> usize {
        self.state.idempotency_cache.len()
    }

    /// Returns `true` if `cache_key` (`"<method>:<idempotency_key>"`) is currently cached.
    #[must_use]
    pub fn idempotency_cache_contains(&self, cache_key: &str) -> bool {
        self.state.idempotency_cache.contains_key(cache_key)
    }

    fn alloc_access_seq(&mut self) -> u64 {
        let seq = self.next_access_seq;
        self.next_access_seq = self.next_access_seq.saturating_add(1);
        seq
    }

    fn evict_idempotency_cache(&mut self, now_ms: u64) {
        let ttl_ms = self.cache_ttl_ms;
        self.state
            .idempotency_cache
            .retain(|_, entry| now_ms.saturating_sub(entry.inserted_at_ms) <= ttl_ms);
        if self.cache_max_entries == 0 {
            self.state.idempotency_cache.clear();
            return;
        }
        while self.state.idempotency_cache.len() > self.cache_max_entries {
            let oldest_key = self
                .state
                .idempotency_cache
                .iter()
                .min_by_key(|(_, entry)| (entry.inserted_at_ms, entry.access_seq))
                .map(|(k, _)| k.clone());
            let Some(k) = oldest_key else {
                break;
            };
            self.state.idempotency_cache.remove(&k);
        }
    }

    /// Updates reported operational status (`Ready`, `Busy`, `Degraded`, `Stopped`).
    pub fn set_status(&mut self, status: BodyStatus) {
        self.status = status;
    }

    /// Returns current operational status.
    #[must_use]
    pub const fn status(&self) -> BodyStatus {
        self.status
    }

    /// Records an in-flight action status and flushes state to disk if configured.
    pub fn record_in_flight(&mut self, action_id: &ActionId, progress: Option<f32>) {
        self.state.journal.insert(
            action_id.as_str().to_owned(),
            StateQueryStatus::InFlight { progress },
        );
        self.save();
    }

    /// Records a terminal/held receipt in the crash journal and flushes state to disk.
    pub fn record_terminal(&mut self, receipt: &Receipt) {
        self.state.journal.insert(
            receipt.action_id.as_str().to_owned(),
            StateQueryStatus::Terminal {
                receipt: receipt.clone(),
            },
        );
        self.save();
    }

    /// Queries the crash journal for `action_id`.
    #[must_use]
    pub fn state_query(&self, action_id: &ActionId) -> StateQueryResult {
        StateQueryResult {
            action_id: action_id.clone(),
            status: self
                .state
                .journal
                .get(action_id.as_str())
                .cloned()
                .unwrap_or(StateQueryStatus::Unknown),
        }
    }

    /// Returns the stored terminal receipt for `action_id` if present.
    #[must_use]
    pub fn journal_receipt(&self, action_id: &ActionId) -> Option<&Receipt> {
        match self.state.journal.get(action_id.as_str()) {
            Some(StateQueryStatus::Terminal { receipt }) => Some(receipt),
            _ => None,
        }
    }

    /// Dispatches one NDJSON JSON-RPC 2.0 request line, returning `None` for responses/empty lines.
    pub fn dispatch_line(&mut self, line: &str, handler: &mut dyn BodyHandler) -> Option<String> {
        self.dispatch_line_at(line, handler, current_unix_ms())
    }

    /// Dispatches one NDJSON JSON-RPC 2.0 request line using an explicit `now_ms` timestamp
    /// for idempotency cache insertion and TTL/LRU eviction.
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
        if let Ok(val) = serde_json::from_str::<Value>(trimmed)
            && val.get("method").is_none()
            && (val.get("result").is_some() || val.get("error").is_some())
            && val.get("jsonrpc").and_then(Value::as_str) == Some(JSONRPC_VERSION)
        {
            return None;
        }

        let req: Waist2Request<Value> = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(err) => {
                let resp: Waist2Response<Value> = Waist2Response::err(
                    None,
                    Waist2Error::invalid_receipt_transition(format!("invalid JSON-RPC: {err}")),
                );
                return serde_json::to_string(&resp).ok();
            }
        };
        let id = req.id.clone();
        let resp = match self.dispatch_inner(req, handler, now_ms) {
            Ok(val) => Waist2Response::ok(id, val),
            Err(err) => Waist2Response::err(id, err),
        };
        serde_json::to_string(&resp).ok()
    }

    /// Runs synchronous NDJSON `stdio` framing until EOF.
    pub fn run_stdio(
        &mut self,
        reader: impl BufRead,
        mut writer: impl Write,
        handler: &mut dyn BodyHandler,
    ) -> io::Result<()> {
        for line in reader.lines() {
            let line = line?;
            if let Some(out) = self.dispatch_line(&line, handler) {
                writeln!(writer, "{out}")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    fn dispatch_inner(
        &mut self,
        req: Waist2Request<Value>,
        handler: &mut dyn BodyHandler,
        now_ms: u64,
    ) -> Result<Value, Waist2Error> {
        let headers: Waist2Headers =
            serde_json::from_value(req.params.get("headers").cloned().unwrap_or(Value::Null))
                .map_err(|e| {
                    Waist2Error::invalid_receipt_transition(format!("invalid headers: {e}"))
                })?;
        headers.validate_version(CURRENT_PROTOCOL_VERSION)?;

        let cache_key = format!("{}:{}", req.method, headers.idempotency_key);
        // `body/discover` and `body/heartbeat` are read-only and must always reflect the
        // running binary (an upgraded plugin's descriptors), so they are never replayed.
        let cacheable = !matches!(
            req.method,
            Waist2Method::BodyDiscover | Waist2Method::BodyHeartbeat
        );
        if cacheable {
            let is_expired = self
                .state
                .idempotency_cache
                .get(&cache_key)
                .is_some_and(|entry| now_ms.saturating_sub(entry.inserted_at_ms) > self.cache_ttl_ms);
            if is_expired {
                self.state.idempotency_cache.remove(&cache_key);
            } else if self.state.idempotency_cache.contains_key(&cache_key) {
                let seq = self.alloc_access_seq();
                let entry = self
                    .state
                    .idempotency_cache
                    .get_mut(&cache_key)
                    .expect("checked contains_key");
                entry.inserted_at_ms = now_ms;
                entry.access_seq = seq;
                return Ok(entry.value.clone());
            }
        }

        let result = match req.method {
            Waist2Method::BodyDiscover => {
                let mut val = call::<BodyDiscoverParams, _>(&req.params, |p| handler.discover(p))?;
                if let Some(meta) = handler.discover_meta()
                    && let Some(obj) = val.as_object_mut()
                {
                    obj.insert("_meta".to_owned(), meta);
                }
                Ok(val)
            }
            Waist2Method::BodyHeartbeat => call::<BodyHeartbeatParams, _>(&req.params, |p| {
                Ok(BodyHeartbeatResult {
                    acknowledged_at_ms: p.timestamp_ms,
                })
            }),
            Waist2Method::BodyShutdown => {
                call::<BodyShutdownParams, _>(&req.params, |p| handler.on_shutdown(p))
            }
            Waist2Method::PerceptEmit => call::<PerceptEmitParams, _>(&req.params, |p| {
                if p.audience.as_ref().is_none_or(Audience::is_empty) {
                    return Err(Waist2Error::undeclared_audience());
                }
                handler.on_percept(p)
            }),
            Waist2Method::ActionExecute => call::<ActionExecuteParams, _>(&req.params, |p| {
                if p.audience.is_empty() {
                    return Err(Waist2Error::undeclared_audience());
                }
                if let Some(StateQueryStatus::Terminal { receipt }) =
                    self.state.journal.get(p.action_id.as_str()).cloned()
                {
                    return Ok(ActionExecuteResult {
                        accepted: true,
                        receipt: Some(receipt),
                    });
                }
                self.record_in_flight(&p.action_id, None);
                let res = handler.execute(p)?;
                if let Some(ref receipt) = res.receipt {
                    self.record_terminal(receipt);
                }
                Ok(res)
            }),
            Waist2Method::ActionCancel => call::<ActionCancelParams, _>(&req.params, |p| {
                let res = handler.cancel(p)?;
                if let Some(ref receipt) = res.receipt {
                    self.record_terminal(receipt);
                }
                Ok(res)
            }),
            Waist2Method::ActionReceipt => call::<ActionReceiptParams, _>(&req.params, |p| {
                self.record_terminal(&p.receipt);
                Ok(ActionReceiptResult { recorded: true })
            }),
            Waist2Method::ApprovalResolve => call::<ApprovalResolveParams, _>(&req.params, |p| {
                if let Some(existing) = self.journal_receipt(&p.action_id)
                    && existing.outcome != ReceiptOutcome::Held
                {
                    return Err(Waist2Error::invalid_receipt_transition(format!(
                        "action '{}' is {:?}, not held",
                        p.action_id, existing.outcome
                    )));
                }
                let action_id = p.action_id.clone();
                let approved = p.approved;
                let h_act = p.h_act.clone();
                let resolved_at_ms = p.resolved_at_ms;
                let existing_cap = self
                    .journal_receipt(&action_id)
                    .map(|r| r.capability_id.clone());
                let res = handler.resolve_approval(p)?;
                if res.applied
                    && let Some(cap_id) = existing_cap
                {
                    let still_held = self
                        .journal_receipt(&action_id)
                        .is_some_and(|r| r.outcome == ReceiptOutcome::Held);
                    if still_held {
                        let updated = make_terminal_receipt(
                            action_id,
                            cap_id,
                            if approved {
                                ReceiptOutcome::Done
                            } else {
                                ReceiptOutcome::Refused
                            },
                            Some(if approved { "approved" } else { "rejected" }.to_owned()),
                            None,
                            Some(TerminationReason::Normal),
                            Some(if approved { 1.0 } else { 0.0 }),
                            Some(u64::from(approved)),
                            Some(h_act),
                            resolved_at_ms,
                        );
                        self.record_terminal(&updated);
                    }
                }
                Ok(res)
            }),
            Waist2Method::QuestionAnswer => call::<QuestionAnswerParams, _>(&req.params, |p| {
                if p.audience.is_empty() {
                    return Err(Waist2Error::undeclared_audience());
                }
                handler.on_question(p)
            }),
            Waist2Method::StateQuery => {
                call::<StateQueryParams, _>(&req.params, |p| Ok(self.state_query(&p.action_id)))
            }
            Waist2Method::BlobPut => call::<BlobPutParams, _>(&req.params, |p| {
                if p.inline_bytes.is_none() && p.byte_len > 0 {
                    return Err(Waist2Error::hash_mismatch(
                        &p.sha256,
                        "missing_inline_bytes",
                    ));
                }
                let digest = verify_blob_put(&p)?;
                let blob_ref = format!("blob://sha256/{digest}");
                self.state.blobs.insert(
                    blob_ref.clone(),
                    p.inline_bytes.map(|b| b.0).unwrap_or_default(),
                );
                self.save();
                Ok(BlobPutResult {
                    blob_ref,
                    sha256: digest,
                    expires_at_ms: Time::from_millis(60_000),
                })
            }),
            Waist2Method::BlobGet => call::<BlobGetParams, _>(&req.params, |p| {
                let Some(bytes) = self.state.blobs.get(&p.blob_ref).cloned() else {
                    return Err(Waist2Error::invalid_receipt_transition(format!(
                        "blob '{}' not found",
                        p.blob_ref
                    )));
                };
                let res = BlobGetResult {
                    blob_ref: p.blob_ref,
                    sha256: sha256_hex(&bytes),
                    byte_len: bytes.len() as u64,
                    bytes: Some(OpaquePayload(bytes)),
                };
                verify_blob_get(&res, p.expected_sha256.as_deref())?;
                Ok(res)
            }),
        }?;

        if cacheable && self.cache_max_entries > 0 {
            let seq = self.alloc_access_seq();
            self.state.idempotency_cache.insert(
                cache_key,
                CachedIdempotencyEntry {
                    inserted_at_ms: now_ms,
                    value: result.clone(),
                    access_seq: seq,
                },
            );
            self.evict_idempotency_cache(now_ms);
        } else if cacheable {
            self.evict_idempotency_cache(now_ms);
        }
        self.save();
        Ok(result)
    }

    fn save(&self) {
        let Some(path) = &self.state_file else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = fs::create_dir_all(parent)
        {
            eprintln!(
                "[ERROR][body-kit] failed to create state dir '{}': {err}",
                parent.display()
            );
            return;
        }
        let tmp = path.with_extension("tmp");
        let raw = match serde_json::to_vec(&self.state) {
            Ok(raw) => raw,
            Err(err) => {
                eprintln!(
                    "[ERROR][body-kit] failed to serialize state for '{}': {err}",
                    path.display()
                );
                return;
            }
        };
        if let Err(err) = fs::write(&tmp, raw) {
            eprintln!(
                "[ERROR][body-kit] failed to write temp state '{}': {err}",
                tmp.display()
            );
            return;
        }
        if let Err(err) = fs::rename(&tmp, path) {
            eprintln!(
                "[ERROR][body-kit] failed to rename temp state '{}' -> '{}': {err}",
                tmp.display(),
                path.display()
            );
        }
    }
}

fn load_state(path: &Path) -> Option<PersistedState> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                eprintln!(
                    "[WARN][body-kit] failed to read state file '{}': {err}",
                    path.display()
                );
            }
            return None;
        }
    };
    match serde_json::from_slice(&raw) {
        Ok(state) => Some(state),
        Err(err) => {
            eprintln!(
                "[WARN][body-kit] failed to parse state file '{}': {err}",
                path.display()
            );
            None
        }
    }
}

fn call<P: serde::de::DeserializeOwned, R: Serialize>(
    params: &Value,
    f: impl FnOnce(P) -> Result<R, Waist2Error>,
) -> Result<Value, Waist2Error> {
    let parsed: P = serde_json::from_value(params.clone())
        .map_err(|e| Waist2Error::invalid_receipt_transition(format!("invalid params: {e}")))?;
    serde_json::to_value(f(parsed)?)
        .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))
}
