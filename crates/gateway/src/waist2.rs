//! Waist-2 (`monoharness.body.v1`) NDJSON transport, body routing, and single-receipt
//! action settlement (`R-36`, `R-45`, `R-50`).

use crate::sync_util::{
    BoundedSendOutcome, DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt, UnpoisonedRwLockExt,
    try_send_bounded,
};
use core::fmt;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use monoharness_core::Input;
use monoharness_protocol::{
    Action, ActionCancelParams, ActionCancelResult, ActionExecuteParams, ActionExecuteResult,
    ActionId, ActionReceiptParams, ActionReceiptResult, ApprovalResolveParams,
    ApprovalResolveResult, BlobGetParams, BlobPutParams, BodyDiscoverParams, BodyDiscoverResult,
    BodyHeartbeatParams, BodyHeartbeatResult, BodyId, BodyState, BodyStatus,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityId, MAX_INLINE_ATTACHMENT_BYTES,
    PerceptEmitParams, PerceptEmitResult, PlaceId, Receipt, ReceiptOutcome, RpcId,
    StateQueryParams, StateQueryResult, TerminationReason, Time, Waist2Error, Waist2Headers,
    Waist2Method, Waist2Request, Waist2Response, check_version, sort_capabilities,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::clock::{Clock, run_with_clock_timeout};
use crate::commands::{CommandRegistry, CommandSpec};
use crate::cues::{CueRecorder, WaitCueGuard, spawn_wait_cue_monitor};
use crate::logging::{DiagnosticSink, LogLevel};
use crate::percept_commands::{self, CommandContext};
use crate::runtime::{ControlCommand, IngressQueue};
use crate::seams::GatewaySeams;

/// Capability ID for generic adapter-rendered approval prompts (`approval.prompt` -> `approval/resolve`).
pub const CAPABILITY_APPROVAL_PROMPT: &str = "approval.prompt";

/// Generic payload dispatched via `action/execute` to any adapter declaring capability `approval.prompt`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalPromptRequest {
    pub action_id: ActionId,
    pub h_act: monoharness_protocol::HAct,
    pub state_epoch: u64,
    pub capability_id: CapabilityId,
    pub target_places: Vec<PlaceId>,
    pub summary: String,
    pub expires_at_ms: Time,
}

const RPC_METHOD_NOT_FOUND: i32 = -32601;
const RPC_INVALID_PARAMS: i32 = -32602;
const RPC_PARSE_ERROR: i32 = -32700;
const RPC_BACKPRESSURE: i32 = -32099;

/// Key used to correlate outbound JSON-RPC request `id`s with responses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RpcKey {
    Int(i64),
    Str(String),
}

type PendingRpcTable = Mutex<HashMap<RpcKey, oneshot::Sender<Result<Value, Waist2Error>>>>;
type PendingRpcMap = Arc<PendingRpcTable>;
type DirectCapabilityWaiters = Arc<Mutex<HashMap<ActionId, (BodyId, oneshot::Sender<Receipt>)>>>;

impl From<&RpcId> for RpcKey {
    fn from(id: &RpcId) -> Self {
        match id {
            RpcId::Int(n) => Self::Int(*n),
            RpcId::Str(s) => Self::Str(s.clone()),
        }
    }
}

/// Errors surfaced by Waist-2 body connection / RPC operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyRpcError {
    Transport(String),
    Serialization(String),
    Timeout { timeout_ms: u64 },
    Protocol(Waist2Error),
    Disconnected,
}

impl fmt::Display for BodyRpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(detail) => write!(f, "body transport error: {detail}"),
            Self::Serialization(detail) => write!(f, "body JSON-RPC serialization error: {detail}"),
            Self::Timeout { timeout_ms } => write!(f, "body RPC timed out after {timeout_ms}ms"),
            Self::Protocol(err) => write!(f, "body protocol error: {err}"),
            Self::Disconnected => f.write_str("body disconnected"),
        }
    }
}

impl std::error::Error for BodyRpcError {}

#[derive(Debug)]
struct PendingActionEntry {
    body_id: BodyId,
    capability_id: CapabilityId,
    h_act: Option<monoharness_protocol::HAct>,
    /// Origin soul recorded at dispatch: receipts settle into this soul's
    /// core even when action ids collide across souls (never index-retagged).
    soul_id: Option<String>,
    cue_guard: Option<WaitCueGuard>,
    settled_notify: Arc<Notify>,
}

/// Outcome of trying to settle an action's single terminal/held receipt.
#[derive(Debug, Clone, PartialEq)]
pub enum SettlementOutcome {
    SettledFirst(Receipt),
    AlreadySettledOrUnknown,
}

/// Guarantees that every dispatched `ActionId` settles in Core AT MOST ONCE (`receipt_cardinality == 1`).
#[derive(Debug, Clone, Default)]
pub struct ActionSettlementTracker {
    state: Arc<Mutex<SettlementState>>,
}

#[derive(Debug, Default)]
struct SettlementState {
    pending: BTreeMap<ActionId, PendingActionEntry>,
    settled: BTreeMap<ActionId, Receipt>,
}

impl ActionSettlementTracker {
    /// Creates an empty [`ActionSettlementTracker`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an outbound action as in-flight and returns a [`Notify`] signalled upon settlement.
    pub fn register_pending(
        &self,
        action: &Action,
        body_id: BodyId,
        soul_id: Option<String>,
        cue_guard: Option<WaitCueGuard>,
    ) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        let mut st = self.state.lock_unpoisoned("settlement lock");
        st.pending.insert(
            action.action_id.clone(),
            PendingActionEntry {
                body_id,
                capability_id: action.capability_id.clone(),
                h_act: action.h_act.clone(),
                soul_id,
                cue_guard,
                settled_notify: Arc::clone(&notify),
            },
        );
        notify
    }

    /// Attempts to settle `action_id` with `receipt`. Only the first settlement succeeds;
    /// duplicate or post-timeout receipts return [`SettlementOutcome::AlreadySettledOrUnknown`].
    pub fn try_settle(&self, action_id: &ActionId, receipt: Receipt) -> SettlementOutcome {
        let mut st = self.state.lock_unpoisoned("settlement lock");
        if st.settled.contains_key(action_id) {
            return SettlementOutcome::AlreadySettledOrUnknown;
        }
        let Some(mut entry) = st.pending.remove(action_id) else {
            return SettlementOutcome::AlreadySettledOrUnknown;
        };
        if let Some(guard) = entry.cue_guard.take() {
            guard.finish();
        }
        st.settled.insert(action_id.clone(), receipt.clone());
        entry.settled_notify.notify_waiters();
        SettlementOutcome::SettledFirst(receipt)
    }

    /// Returns `true` if `action_id` has already settled.
    #[must_use]
    pub fn is_settled(&self, action_id: &ActionId) -> bool {
        self.state
            .lock_unpoisoned("settlement lock")
            .settled
            .contains_key(action_id)
    }

    /// Origin soul recorded for an in-flight action, if dispatch carried one.
    pub fn pending_soul(&self, action_id: &ActionId) -> Option<String> {
        self.state
            .lock_unpoisoned("settlement lock")
            .pending
            .get(action_id)
            .and_then(|e| e.soul_id.clone())
    }

    /// Settles all pending actions belonging to `body_id` ONCE as `ReceiptOutcome::Unknown`
    /// when the body crashes or disconnects mid-action.
    pub fn settle_crashed_body(
        &self,
        body_id: &BodyId,
        now: Time,
        reason: &str,
    ) -> CrashedSettlements {
        let mut st = self.state.lock_unpoisoned("settlement lock");
        let target_ids: Vec<ActionId> = st
            .pending
            .iter()
            .filter(|(_, entry)| &entry.body_id == body_id)
            .map(|(id, _)| id.clone())
            .collect();

        let mut receipts = Vec::with_capacity(target_ids.len());
        for action_id in target_ids {
            if let Some(mut entry) = st.pending.remove(&action_id) {
                if let Some(guard) = entry.cue_guard.take() {
                    guard.finish();
                }
                let receipt = make_terminal_receipt(
                    action_id.clone(),
                    entry.capability_id,
                    entry.h_act,
                    ReceiptOutcome::Unknown,
                    Some("ERR_BODY_CRASHED".to_owned()),
                    reason.to_owned(),
                    TerminationReason::Normal,
                    now,
                );
                st.settled.insert(action_id, receipt.clone());
                entry.settled_notify.notify_waiters();
                receipts.push((receipt, entry.soul_id.clone()));
            }
        }
        receipts
    }

    /// Builds a `Receipt(Unknown, TimedOut)` for an in-flight action if it has not yet settled.
    pub fn try_settle_timeout(
        &self,
        action: &Action,
        timeout_ms: u64,
        now: Time,
    ) -> Option<Receipt> {
        let receipt = make_terminal_receipt(
            action.action_id.clone(),
            action.capability_id.clone(),
            action.h_act.clone(),
            ReceiptOutcome::Unknown,
            Some("timed_out".to_owned()),
            format!("action timed out after {timeout_ms}ms"),
            TerminationReason::TimedOut,
            now,
        );
        match self.try_settle(&action.action_id, receipt) {
            SettlementOutcome::SettledFirst(r) => Some(r),
            SettlementOutcome::AlreadySettledOrUnknown => None,
        }
    }
}

/// Live handle to a connected Waist-2 body over NDJSON transport.
#[derive(Clone)]
pub struct BodyConnection {
    body_id: BodyId,
    run_nonce: u64,
    places: Vec<PlaceId>,
    capabilities: Vec<CapabilityDescriptor>,
    outbound_tx: mpsc::Sender<String>,
    pending_rpcs: PendingRpcMap,
    next_rpc_id: Arc<AtomicI64>,
    alive: Arc<AtomicBool>,
}

impl BodyConnection {
    /// Returns the discovered [`BodyId`].
    #[must_use]
    pub fn body_id(&self) -> &BodyId {
        &self.body_id
    }

    /// Returns the places owned by this body.
    #[must_use]
    pub fn places(&self) -> &[PlaceId] {
        &self.places
    }

    /// Returns the sorted capabilities advertised by this body.
    #[must_use]
    pub fn capabilities(&self) -> &[CapabilityDescriptor] {
        &self.capabilities
    }

    /// Returns `true` if the underlying NDJSON stream has not disconnected or crashed.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Sends a typed Waist-2 RPC request and awaits its response under `timeout_ms`.
    pub async fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        method: Waist2Method,
        params: P,
        timeout_ms: u64,
        clock: &dyn Clock,
    ) -> Result<R, BodyRpcError> {
        if !self.is_alive() {
            return Err(BodyRpcError::Disconnected);
        }
        let id_num = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let rpc_id = RpcId::Int(id_num);
        let req = Waist2Request::new(Some(rpc_id.clone()), method, params);
        let line =
            serde_json::to_string(&req).map_err(|e| BodyRpcError::Serialization(e.to_string()))?;

        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending_rpcs.lock_unpoisoned("pending_rpcs lock");
            pending.insert(RpcKey::Int(id_num), tx);
        }

        match try_send_bounded(&self.outbound_tx, line, "waist2.outbound") {
            BoundedSendOutcome::Sent => {}
            BoundedSendOutcome::Full => {
                self.pending_rpcs
                    .lock_unpoisoned("pending_rpcs lock")
                    .remove(&RpcKey::Int(id_num));
                return Err(BodyRpcError::Transport(format!(
                    "outbound queue saturated for body '{}' (capacity={DEFAULT_BOUNDED_QUEUE_CAP})",
                    self.body_id
                )));
            }
            BoundedSendOutcome::Closed => {
                self.pending_rpcs
                    .lock_unpoisoned("pending_rpcs lock")
                    .remove(&RpcKey::Int(id_num));
                return Err(BodyRpcError::Disconnected);
            }
        }

        let res = match run_with_clock_timeout(clock, timeout_ms.max(1), rx).await {
            Err(_timed_out) => {
                self.pending_rpcs
                    .lock_unpoisoned("pending_rpcs lock")
                    .remove(&RpcKey::Int(id_num));
                return Err(BodyRpcError::Timeout { timeout_ms });
            }
            Ok(Err(_closed)) => return Err(BodyRpcError::Disconnected),
            Ok(Ok(val_res)) => val_res,
        };

        match res {
            Ok(val) => serde_json::from_value::<R>(val)
                .map_err(|e| BodyRpcError::Serialization(e.to_string())),
            Err(err) => Err(BodyRpcError::Protocol(err)),
        }
    }

    /// Sends `body/shutdown` best-effort and closes the outbound channel.
    pub async fn shutdown(&self, reason: Option<String>, timeout_ms: u64, clock: &dyn Clock) {
        if self.is_alive() {
            let params = monoharness_protocol::BodyShutdownParams {
                headers: Waist2Headers::new(format!(
                    "shutdown-{:016x}-{}",
                    self.run_nonce, self.body_id
                )),
                body_id: self.body_id.clone(),
                reason,
            };
            // Shutdown must complete in real time even when the injected
            // clock is virtual and frozen (tests) or the peer never replies:
            // race the clock deadline against a real-time bound equal to the
            // grace period (min 250ms). Production SystemClock makes both
            // timers equivalent.
            let real_bound = std::time::Duration::from_millis(timeout_ms.max(250));
            let _: Result<monoharness_protocol::BodyShutdownResult, _> = match tokio::time::timeout(
                real_bound,
                self.call(Waist2Method::BodyShutdown, params, timeout_ms, clock),
            )
            .await
            {
                Ok(r) => r,
                Err(_) => Err(crate::waist2::BodyRpcError::Timeout { timeout_ms }),
            };
        }
        self.alive.store(false, Ordering::SeqCst);
    }
}

/// Gateway registry routing `PlaceId -> BodyConnection` and dispatching bounded actions.
#[derive(Clone)]
pub struct BodyRouter {
    inner: Arc<Mutex<RouterState>>,
    settlement: ActionSettlementTracker,
    commands: Arc<Mutex<CommandRegistry>>,
    command_ctx: Arc<RwLock<CommandContext>>,
    command_runtime: Arc<Mutex<Option<CommandRuntimeHandles>>>,
    ingress: IngressQueue,
    seams: GatewaySeams,
    diagnostics: DiagnosticSink,
    cues: CueRecorder,
    clock: Arc<dyn Clock>,
    control_tx: Arc<Mutex<Option<mpsc::Sender<ControlCommand>>>>,
    run_nonce: u64,
    next_direct_reply_seq: Arc<AtomicU64>,
    next_typing_cue_seq: Arc<AtomicU64>,
    next_capability_invoke_seq: Arc<AtomicU64>,
    direct_waiters: DirectCapabilityWaiters,
    action_timeout_ms: u64,
    hook_timeout_ms: u64,
    working_cue_ms: u64,
    progress_note_ms: u64,
}

#[derive(Clone)]
pub(crate) struct CommandRuntimeHandles {
    pub live_model: crate::provider::LiveModel,
    pub budget: crate::provider::DailyBudgetTracker,
    pub render_cfg: Arc<RwLock<crate::provider::RenderRuntimeConfig>>,
    pub last_wake_stats: Arc<Mutex<Option<crate::provider::LastWakeContextStats>>>,
    /// Owner-task refreshed promises snapshot for remote `/promises`.
    pub promises: Arc<Mutex<Vec<crate::runtime::PromiseListItem>>>,
}

#[derive(Default)]
struct RouterState {
    bodies: BTreeMap<BodyId, BodyConnection>,
    place_to_body: BTreeMap<PlaceId, BodyId>,
    /// Soul binding recorded at connect time (never from wire claims): body id
    /// `"{plugin}@{soul}"` registered by a per-soul supervisor instance.
    body_soul: BTreeMap<BodyId, String>,
    body_display_names: BTreeMap<BodyId, String>,
    body_capability_labels: BTreeMap<BodyId, BTreeMap<String, String>>,
    body_visual_metadata: BTreeMap<BodyId, crate::plugins::PluginVisualMetadata>,
    attested_oob_bodies: BTreeSet<BodyId>,
    /// Bodies asked to shut down on purpose: their disconnect is logged as a stop, not a crash.
    stopping: BTreeSet<BodyId>,
    children: Vec<Child>,
    background_origins: VecDeque<(BodyId, ActionId, Option<String>)>,
    /// Optional persistence path so background completion correlation survives a
    /// gateway/server restart while the plugin job is still running.
    background_origins_path: Option<std::path::PathBuf>,
}

/// Registers `body_id`'s declared places without letting a per-soul plugin instance
/// clobber the canonical owner for a shared place (e.g. `saas:workspace`). The
/// unbound/global body stays canonical; per-soul instances still declare and receive
/// percepts for the shared place.
fn register_body_places(st: &mut RouterState, body_id: &BodyId, places: &[PlaceId]) {
    let new_bound = st.body_soul.contains_key(body_id);
    for place in places {
        match st.place_to_body.get(place) {
            None => {
                st.place_to_body.insert(place.clone(), body_id.clone());
            }
            Some(existing) if existing == body_id => {}
            Some(existing) => {
                let existing_alive = st.bodies.contains_key(existing);
                let existing_bound = st.body_soul.contains_key(existing);
                if !existing_alive || (existing_bound && !new_bound) {
                    st.place_to_body.insert(place.clone(), body_id.clone());
                }
            }
        }
    }
}

/// Re-elects a canonical owner for places previously owned by a disconnected body.
fn remove_body_places(st: &mut RouterState, body_id: &BodyId) {
    let lost: Vec<PlaceId> = st
        .place_to_body
        .iter()
        .filter(|(_, owner)| *owner == body_id)
        .map(|(place, _)| place.clone())
        .collect();
    for place in lost {
        let replacement = st
            .bodies
            .values()
            .filter(|conn| conn.is_alive() && conn.places.contains(&place))
            .min_by_key(|conn| usize::from(st.body_soul.contains_key(&conn.body_id)))
            .map(|conn| conn.body_id.clone());
        match replacement {
            Some(bid) => {
                st.place_to_body.insert(place, bid);
            }
            None => {
                st.place_to_body.remove(&place);
            }
        }
    }
}

fn persist_background_origins(st: &RouterState) {
    let Some(path) = &st.background_origins_path else {
        return;
    };
    let entries: Vec<(String, String, Option<String>)> = st
        .background_origins
        .iter()
        .map(|(body, action, soul)| {
            (
                body.as_str().to_owned(),
                action.as_str().to_owned(),
                soul.clone(),
            )
        })
        .collect();
    let Ok(json) = serde_json::to_string(&entries) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Receipts settled for a crashed/disconnected body with their origin souls.
type CrashedSettlements = Vec<(Receipt, Option<String>)>;

/// Parses the soul binding recorded in a per-soul instance body id `"{plugin}@{soul}"`.
fn soul_binding_of(body_id: &BodyId) -> Option<String> {
    let raw = body_id.as_str();
    let (plugin, soul) = raw.split_once('@')?;
    if plugin.is_empty() || soul.is_empty() || soul.contains('@') {
        return None;
    }
    Some(soul.to_owned())
}

impl BodyRouter {
    /// Creates a new [`BodyRouter`] wired to `ingress`, `diagnostics`, `cues`, and `clock`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ingress: IngressQueue,
        seams: GatewaySeams,
        diagnostics: DiagnosticSink,
        cues: CueRecorder,
        clock: Arc<dyn Clock>,
        action_timeout_ms: u64,
        hook_timeout_ms: u64,
        working_cue_ms: u64,
        progress_note_ms: u64,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RouterState::default())),
            settlement: ActionSettlementTracker::new(),
            commands: Arc::new(Mutex::new(CommandRegistry::new())),
            command_ctx: Arc::new(RwLock::new(CommandContext::default())),
            command_runtime: Arc::new(Mutex::new(None)),
            ingress,
            seams,
            diagnostics,
            cues,
            clock,
            control_tx: Arc::new(Mutex::new(None)),
            run_nonce: generate_run_nonce(),
            next_direct_reply_seq: Arc::new(AtomicU64::new(1)),
            next_typing_cue_seq: Arc::new(AtomicU64::new(1)),
            next_capability_invoke_seq: Arc::new(AtomicU64::new(1)),
            direct_waiters: Arc::new(Mutex::new(HashMap::new())),
            action_timeout_ms,
            hook_timeout_ms,
            working_cue_ms,
            progress_note_ms,
        }
    }

    /// Enables persistence of background-origin correlation records at `path` and
    /// loads any entries saved before a restart.
    pub fn set_background_origins_path(&self, path: std::path::PathBuf) {
        let mut st = self.inner.lock_unpoisoned("router lock");
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(entries) = serde_json::from_str::<Vec<(String, String, Option<String>)>>(&raw)
        {
            for (body, action, soul) in entries {
                let origin = (BodyId::new(body), ActionId::new(action), soul);
                if !st.background_origins.contains(&origin) {
                    st.background_origins.push_back(origin);
                }
            }
            while st.background_origins.len() > 1024 {
                st.background_origins.pop_front();
            }
        }
        st.background_origins_path = Some(path);
    }

    /// Returns the shared [`CommandRegistry`] populated from built-ins and `body/discover` `_meta.commands`.
    #[must_use]
    pub fn command_registry(&self) -> Arc<Mutex<CommandRegistry>> {
        Arc::clone(&self.commands)
    }

    /// Replaces the facts adapter slash commands are answered from.
    pub fn set_command_context(&self, ctx: CommandContext) {
        *self.command_ctx.write_unpoisoned("command ctx lock") = ctx;
    }

    /// Returns a snapshot of the live adapter slash-command context.
    #[must_use]
    pub fn command_context(&self) -> CommandContext {
        self.command_ctx.read_unpoisoned("command ctx lock").clone()
    }

    /// Attaches live runtime handles so zero-LLM `/status` and `/context` commands report
    /// accurate model, budget, connected-body, and last-wake context telemetry.
    pub(crate) fn set_command_runtime(&self, handles: CommandRuntimeHandles) {
        *self.command_runtime.lock_unpoisoned("command runtime lock") = Some(handles);
    }

    fn build_command_runtime_snapshot(&self) -> Option<percept_commands::CommandRuntimeSnapshot> {
        let handles = self
            .command_runtime
            .lock_unpoisoned("command runtime lock")
            .clone()?;
        let rcfg = handles
            .render_cfg
            .read_unpoisoned("render cfg lock")
            .clone();
        let provider_id = handles
            .live_model
            .label_for(monoharness_core::ModelPurpose::Reason);
        let (_, model_id) = handles
            .live_model
            .route_for(monoharness_core::ModelPurpose::Reason);
        let model_context_window = handles
            .live_model
            .context_window_for(monoharness_core::ModelPurpose::Reason);
        let (daily_tokens_used, daily_token_limit) = handles.budget.snapshot(self.clock.now());
        let body_display_names = self.body_display_names();
        let mut labels: BTreeSet<String> = BTreeSet::new();
        for bid in self.connected_bodies() {
            let label = crate::provider::resolve_body_display_label(
                &bid,
                &body_display_names,
                &rcfg.plugin_display_names,
            );
            if !label.is_empty() {
                labels.insert(label);
            }
        }
        let last_wake = handles
            .last_wake_stats
            .lock_unpoisoned("last wake stats lock")
            .clone();
        Some(percept_commands::CommandRuntimeSnapshot {
            promises: handles
                .promises
                .lock_unpoisoned("promises snapshot lock")
                .clone(),
            now_ms: self.clock.now().as_millis(),
            provider_id,
            model_id,
            model_context_window,
            daily_tokens_used,
            daily_token_limit,
            connected_bodies: labels.into_iter().collect(),
            last_wake,
        })
    }

    /// Applies an edited configuration live: `[[person]]` account mappings (identity) and the
    /// command facts (owner, RBAC, guest access).
    pub fn apply_config(&self, config: &crate::config::GatewayConfig) {
        if let Some(identity) = &self.seams.identity {
            identity.reload_persons(&config.persons);
        }
        self.set_command_context(CommandContext::from_config(config));
    }

    /// Returns `true` when `place` is owned by a connected external messaging adapter
    /// declaring `chat.speak` (excluding local CLI/TUI terminal places that render errors natively).
    #[must_use]
    pub(crate) fn is_external_chat_place(&self, place: &PlaceId) -> bool {
        let p = place.as_str();
        if p.starts_with("cli:")
            || p.starts_with("tui:")
            || p.starts_with("core:")
            || p == "unknown"
        {
            return false;
        }
        let st = self.inner.lock_unpoisoned("router lock");
        st.place_to_body
            .get(place)
            .and_then(|bid| st.bodies.get(bid))
            .is_some_and(|conn| {
                conn.is_alive()
                    && conn
                        .capabilities()
                        .iter()
                        .any(|c| c.flags.pin_static_core || c.id.as_str() == "chat.speak")
            })
    }

    /// Sends `text` to `actor` at `place` through the body owning the place, bypassing the core
    /// (no model call, no event). Used for gateway-answered slash commands and failure/refusal notices.
    pub(crate) fn spawn_direct_reply(
        &self,
        place: PlaceId,
        actor: monoharness_protocol::ActorId,
        text: String,
    ) {
        let conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            st.place_to_body
                .get(&place)
                .and_then(|bid| st.bodies.get(bid))
                .cloned()
        };
        let Some(conn) = conn else { return };
        let Some(capability_id) = conn
            .capabilities()
            .iter()
            .find(|c| c.id.as_str() == "chat.speak")
            .map(|c| c.id.clone())
        else {
            return;
        };
        let n = self.next_direct_reply_seq.fetch_add(1, Ordering::SeqCst);
        let id = format!("cmd-{:016x}-{n}", self.run_nonce);
        let params = ActionExecuteParams {
            headers: Waist2Headers::new(id.clone()),
            action_id: ActionId::new(id),
            capability_id,
            places: vec![place],
            audience: monoharness_protocol::Audience::new([actor]),
            payload: monoharness_protocol::OpaquePayload::from_bytes(
                serde_json::json!({ "text": text }).to_string().as_bytes(),
            ),
            timeout_ms: Some(self.action_timeout_ms.max(1)),
            h_act: None,
        };
        let clock = Arc::clone(&self.clock);
        let timeout_ms = self.action_timeout_ms.max(1);
        let diagnostics = self.diagnostics.clone();
        tokio::spawn(async move {
            if let Err(err) = conn
                .call::<ActionExecuteParams, ActionExecuteResult>(
                    Waist2Method::ActionExecute,
                    params,
                    timeout_ms,
                    clock.as_ref(),
                )
                .await
            {
                diagnostics.log(
                    clock.now(),
                    LogLevel::Warn,
                    "gateway.commands",
                    &format!("direct reply failed: {err}"),
                );
            }
        });
    }

    /// Dispatches a generic `chat.typing` cue (`working_cue` / `progress_note` -> native typing)
    /// to the connected adapter owning `place`, if that adapter declares `chat.typing`.
    pub(crate) fn spawn_typing_cue(&self, place: PlaceId, composing: bool) {
        let conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            st.place_to_body
                .get(&place)
                .and_then(|bid| st.bodies.get(bid))
                .cloned()
        };
        let Some(conn) = conn else { return };
        if !conn.is_alive() {
            return;
        }
        let Some(capability_id) = conn
            .capabilities()
            .iter()
            .find(|c| c.id.as_str() == "chat.typing")
            .map(|c| c.id.clone())
        else {
            return;
        };
        let n = self.next_typing_cue_seq.fetch_add(1, Ordering::SeqCst);
        let id = format!("typing-{:016x}-{n}", self.run_nonce);
        let payload_json = if composing {
            serde_json::json!({ "state": "composing", "action": "typing" })
        } else {
            serde_json::json!({ "state": "paused" })
        };
        let params = ActionExecuteParams {
            headers: Waist2Headers::new(id.clone()),
            action_id: ActionId::new(id),
            capability_id,
            places: vec![place],
            audience: monoharness_protocol::Audience::new([monoharness_protocol::ActorId::new(
                "soul",
            )]),
            payload: monoharness_protocol::OpaquePayload::from_bytes(
                payload_json.to_string().as_bytes(),
            ),
            timeout_ms: Some(self.hook_timeout_ms.max(1)),
            h_act: None,
        };
        let clock = Arc::clone(&self.clock);
        let timeout_ms = self.hook_timeout_ms.max(1);
        let diagnostics = self.diagnostics.clone();
        tokio::spawn(async move {
            if let Err(err) = conn
                .call::<ActionExecuteParams, ActionExecuteResult>(
                    Waist2Method::ActionExecute,
                    params,
                    timeout_ms,
                    clock.as_ref(),
                )
                .await
            {
                diagnostics.log(
                    clock.now(),
                    LogLevel::Warn,
                    "gateway.cues",
                    &format!("typing indicator dispatch failed: {err}"),
                );
            }
        });
    }

    pub(crate) fn set_control_tx(&self, tx: mpsc::Sender<ControlCommand>) {
        *self.control_tx.lock_unpoisoned("control_tx lock") = Some(tx);
    }

    /// Registers a `BodyId` as an attested out-of-band owner control channel permitted to
    /// submit `approval/resolve` (`I-HITL`). Unregistered chat bodies fail closed.
    pub fn register_out_of_band_control_body(&self, body_id: BodyId) {
        self.inner
            .lock_unpoisoned("router lock")
            .attested_oob_bodies
            .insert(body_id);
    }

    /// Revokes out-of-band control status for `body_id`.
    pub fn unregister_out_of_band_control_body(&self, body_id: &BodyId) {
        self.inner
            .lock_unpoisoned("router lock")
            .attested_oob_bodies
            .remove(body_id);
    }

    /// Returns the shared [`ActionSettlementTracker`].
    #[must_use]
    pub fn settlement(&self) -> &ActionSettlementTracker {
        &self.settlement
    }

    /// Returns currently registered [`BodyId`]s.
    #[must_use]
    pub fn registered_bodies(&self) -> Vec<BodyId> {
        self.inner
            .lock_unpoisoned("router lock")
            .bodies
            .keys()
            .cloned()
            .collect()
    }

    /// Returns `true` while `body_id` is registered and its stream is alive.
    #[must_use]
    pub fn is_body_connected(&self, body_id: &BodyId) -> bool {
        self.inner
            .lock_unpoisoned("router lock")
            .bodies
            .get(body_id)
            .is_some_and(BodyConnection::is_alive)
    }

    /// Sends `body/shutdown` to one body (best effort, bounded by `timeout_ms`) and marks it dead.
    pub async fn shutdown_body(&self, body_id: &BodyId, reason: &str, timeout_ms: u64) {
        let conn = {
            let mut st = self.inner.lock_unpoisoned("router lock");
            let conn = st.bodies.get(body_id).cloned();
            if conn.is_some() {
                st.stopping.insert(body_id.clone());
            }
            conn
        };
        if let Some(conn) = conn {
            conn.shutdown(Some(reason.to_owned()), timeout_ms, self.clock.as_ref())
                .await;
        }
    }

    /// Returns currently connected [`BodyId`]s.
    #[must_use]
    pub fn connected_bodies(&self) -> Vec<BodyId> {
        self.registered_bodies()
    }

    /// Returns all [`PlaceId`]s currently owned by `body_id` (static + dynamically registered).
    #[must_use]
    pub fn owned_places(&self, body_id: &BodyId) -> Vec<PlaceId> {
        let st = self.inner.lock_unpoisoned("router lock");
        st.place_to_body
            .iter()
            .filter_map(|(place, owner)| (owner == body_id).then_some(place.clone()))
            .collect()
    }

    /// The body that owns `place`, if one is connected.
    #[must_use]
    pub fn body_of_place(&self, place: &PlaceId) -> Option<BodyId> {
        self.inner
            .lock_unpoisoned("router lock")
            .place_to_body
            .get(place)
            .cloned()
    }

    /// Resolves the body owning `place` directly, or—if that exact place has not yet been seen
    /// since restart—by unambiguous `<scheme>:` prefix owned by a single connected body.
    ///
    /// Strictly data-driven from live connected bodies' registered places (zero hardcoded platform tables).
    #[must_use]
    pub fn body_of_place_or_prefix(&self, place: &PlaceId) -> Option<BodyId> {
        let st = self.inner.lock_unpoisoned("router lock");
        if let Some(body) = st.place_to_body.get(place) {
            return Some(body.clone());
        }
        let colon = place.as_str().find(':')?;
        let prefix = &place.as_str()[..=colon];
        let mut matched: Option<&BodyId> = None;
        for (known_place, owner) in &st.place_to_body {
            if known_place.as_str().starts_with(prefix) {
                match matched {
                    None => matched = Some(owner),
                    Some(prev) if prev == owner => {}
                    Some(_) => return None,
                }
            }
        }
        matched.cloned()
    }

    /// Returns declared `display_name` metadata (`_meta.display_name` from `body/discover`)
    /// keyed by [`BodyId`].
    #[must_use]
    pub fn body_display_names(&self) -> BTreeMap<BodyId, String> {
        self.inner
            .lock_unpoisoned("router lock")
            .body_display_names
            .clone()
    }

    /// Returns plugin-declared capability labels (`_meta.capability_labels` from `body/discover`)
    /// keyed by [`BodyId`].
    #[must_use]
    pub fn body_capability_labels(&self) -> BTreeMap<BodyId, BTreeMap<String, String>> {
        self.inner
            .lock_unpoisoned("router lock")
            .body_capability_labels
            .clone()
    }

    /// Returns plugin-declared visual metadata (`_meta.icon_svg`, `_meta.assistant_scope`,
    /// `_meta.config_schema` from `body/discover`) keyed by [`BodyId`].
    #[must_use]
    pub fn body_visual_metadata(&self) -> BTreeMap<BodyId, crate::plugins::PluginVisualMetadata> {
        self.inner
            .lock_unpoisoned("router lock")
            .body_visual_metadata
            .clone()
    }

    /// Returns all currently registered [`CapabilityDescriptor`]s across live bodies,
    /// deduplicated by [`CapabilityId`].
    #[must_use]
    pub fn all_capabilities(&self) -> Vec<CapabilityDescriptor> {
        let st = self.inner.lock_unpoisoned("router lock");
        let mut by_id: BTreeMap<CapabilityId, CapabilityDescriptor> = BTreeMap::new();
        for conn in st.bodies.values() {
            for cap in conn.capabilities() {
                match by_id.get_mut(&cap.id) {
                    Some(existing) => {
                        existing.places.extend(cap.places.iter().cloned());
                        existing.flags.communicative |= cap.flags.communicative;
                        existing.flags.identity_changing |= cap.flags.identity_changing;
                        existing.flags.irreversible |= cap.flags.irreversible;
                        existing.flags.pin_static_core |= cap.flags.pin_static_core;
                        existing.flags.gateway_internal |= cap.flags.gateway_internal;
                        if existing.description.trim().is_empty()
                            && !cap.description.trim().is_empty()
                        {
                            existing.description = cap.description.clone();
                        }
                    }
                    None => {
                        by_id.insert(cap.id.clone(), cap.clone());
                    }
                }
            }
        }
        let mut out: Vec<CapabilityDescriptor> = by_id.into_values().collect();
        sort_capabilities(&mut out);
        out
    }

    /// Returns currently registered [`CapabilityDescriptor`]s grouped by connected [`BodyId`].
    #[must_use]
    pub fn capabilities_by_body(&self) -> BTreeMap<BodyId, Vec<CapabilityDescriptor>> {
        let st = self.inner.lock_unpoisoned("router lock");
        st.bodies
            .iter()
            .map(|(body_id, conn)| {
                let mut caps = conn.capabilities().to_vec();
                sort_capabilities(&mut caps);
                (body_id.clone(), caps)
            })
            .collect()
    }

    /// Connects a child process speaking Waist-2 NDJSON over `stdin`/`stdout`, runs
    /// `body/discover` under `hook_timeout_ms`, and registers it into routing and Core.
    pub async fn connect_stdio_process(
        &self,
        command: &str,
        args: &[String],
    ) -> Result<BodyId, BodyRpcError> {
        self.connect_stdio_process_with_env(command, args, &[])
            .await
    }

    /// Connects a child process speaking Waist-2 NDJSON over `stdin`/`stdout` with extra
    /// injected environment variables (e.g. `MONOHARNESS_PLUGIN_CONFIG`), runs `body/discover`
    /// under `hook_timeout_ms`, and registers it into routing and Core.
    pub async fn connect_stdio_process_with_env(
        &self,
        command: &str,
        args: &[String],
        extra_envs: &[(String, String)],
    ) -> Result<BodyId, BodyRpcError> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(extra_envs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| BodyRpcError::Transport(format!("failed to spawn '{command}': {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| BodyRpcError::Transport("child missing piped stdin".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BodyRpcError::Transport("child missing piped stdout".to_owned()))?;
        self.inner
            .lock_unpoisoned("router lock")
            .children
            .push(child);
        self.connect_ndjson_stream(stdout, stdin, None).await
    }

    #[cfg(unix)]
    pub async fn connect_unix_socket(&self, path: &Path) -> Result<BodyId, BodyRpcError> {
        let stream = UnixStream::connect(path).await.map_err(|e| {
            BodyRpcError::Transport(format!("failed to connect '{}': {e}", path.display()))
        })?;
        let (read_half, write_half) = stream.into_split();
        self.connect_ndjson_stream(read_half, write_half, None)
            .await
    }

    /// Non-Unix stub: Unix-domain-socket transport is unavailable here.
    #[cfg(not(unix))]
    pub async fn connect_unix_socket(&self, path: &Path) -> Result<BodyId, BodyRpcError> {
        let _ = self;
        Err(BodyRpcError::Transport(format!(
            "unix socket transport unavailable on this platform: {}",
            path.display()
        )))
    }

    /// Connects any bidirectional async NDJSON stream (`AsyncRead` + `AsyncWrite`), runs
    /// `body/discover` under `hook_timeout_ms`, registers places/capabilities, and submits
    /// `Input::BodyState` to Core.
    pub async fn connect_ndjson_stream<R, W>(
        &self,
        reader: R,
        writer: W,
        expected_body_id: Option<BodyId>,
    ) -> Result<BodyId, BodyRpcError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        self.connect_ndjson_stream_for_soul(reader, writer, expected_body_id, None)
            .await
    }

    /// Connects a bidirectional NDJSON stream and binds it to `soul_id` when specified.
    pub async fn connect_ndjson_stream_for_soul<R, W>(
        &self,
        reader: R,
        mut writer: W,
        expected_body_id: Option<BodyId>,
        soul_id: Option<String>,
    ) -> Result<BodyId, BodyRpcError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<String>(DEFAULT_BOUNDED_QUEUE_CAP);
        let pending_rpcs: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let next_rpc_id = Arc::new(AtomicI64::new(1));

        // Spawn writer task for NDJSON lines.
        let alive_w = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(line) = outbound_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                    || writer.flush().await.is_err()
                {
                    alive_w.store(false, Ordering::SeqCst);
                    break;
                }
            }
        });

        let body_slot: Arc<Mutex<Option<BodyId>>> = Arc::new(Mutex::new(expected_body_id.clone()));

        // Spawn reader task for NDJSON lines (responses + inbound body requests).
        let router_r = self.clone();
        let pending_r = Arc::clone(&pending_rpcs);
        let outbound_r = outbound_tx.clone();
        let alive_r = Arc::clone(&alive);
        let body_slot_r = Arc::clone(&body_slot);
        tokio::spawn(async move {
            let mut buf_reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match buf_reader.read_line(&mut line).await {
                    Ok(0) => {
                        // EOF -> body exited or crashed.
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let current_body_id = body_slot_r.lock_unpoisoned("body_slot lock").clone();
                        router_r
                            .handle_inbound_ndjson_line(
                                trimmed,
                                current_body_id.as_ref(),
                                &pending_r,
                                &outbound_r,
                            )
                            .await;
                    }
                    Err(err) => {
                        let bid = body_slot_r.lock_unpoisoned("body_slot lock").clone();
                        router_r.diagnostics.log(
                            router_r.clock.now(),
                            LogLevel::Warn,
                            "gateway.body",
                            &format!(
                                "body {} read error: {err}",
                                bid.as_ref().map_or("<unknown>", BodyId::as_str)
                            ),
                        );
                        break;
                    }
                }
            }

            alive_r.store(false, Ordering::SeqCst);
            // Fail all waiting outbound RPCs immediately.
            let drained: Vec<_> = {
                let mut map = pending_r.lock_unpoisoned("pending_rpcs lock");
                map.drain().map(|(_, tx)| tx).collect()
            };
            for tx in drained {
                let _ = tx.send(Err(Waist2Error::invalid_receipt_transition(
                    "body stream closed",
                )));
            }
            let disconnected_bid = body_slot_r.lock_unpoisoned("body_slot lock").clone();
            if let Some(bid) = disconnected_bid {
                router_r
                    .handle_body_disconnect_async(&bid, "body stream closed unexpectedly")
                    .await;
            }
        });

        let probe_conn = BodyConnection {
            body_id: expected_body_id
                .clone()
                .unwrap_or_else(|| BodyId::new("discovering")),
            run_nonce: self.run_nonce,
            places: Vec::new(),
            capabilities: Vec::new(),
            outbound_tx: outbound_tx.clone(),
            pending_rpcs: Arc::clone(&pending_rpcs),
            next_rpc_id: Arc::clone(&next_rpc_id),
            alive: Arc::clone(&alive),
        };

        let discover_val: Value = probe_conn
            .call(
                Waist2Method::BodyDiscover,
                BodyDiscoverParams {
                    headers: Waist2Headers::new("discover"),
                    body_id: expected_body_id.clone(),
                },
                self.hook_timeout_ms,
                self.clock.as_ref(),
            )
            .await?;
        let discover: BodyDiscoverResult = serde_json::from_value(discover_val.clone())
            .map_err(|e| BodyRpcError::Serialization(e.to_string()))?;

        if let Err(ver_err) = check_version(discover.protocol_version, CURRENT_PROTOCOL_VERSION) {
            alive.store(false, Ordering::SeqCst);
            return Err(BodyRpcError::Protocol(Waist2Error::unsupported_version(
                ver_err.received,
                ver_err.supported,
            )));
        }

        let mut caps = discover.capabilities;
        sort_capabilities(&mut caps);
        // Per-soul plugin instances register under the supervisor-supplied
        // expected id ("{plugin}@{soul}") so the same plugin binary serving
        // several souls never collides on the child's declared body id.
        let body_id = expected_body_id
            .clone()
            .unwrap_or_else(|| discover.body_id.clone());
        *body_slot.lock_unpoisoned("body_slot lock") = Some(body_id.clone());

        if let Some(cmds_val) = discover_val.get("_meta").and_then(|m| m.get("commands")) {
            match serde_json::from_value::<Vec<CommandSpec>>(cmds_val.clone()) {
                Ok(cmds) => {
                    self.commands
                        .lock_unpoisoned("commands lock")
                        .register_plugin_commands(&body_id, cmds);
                }
                Err(err) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.commands",
                        &format!("failed to parse _meta.commands for body '{body_id}': {err}"),
                    );
                }
            }
        }

        let declared_display_name = discover_val
            .get("_meta")
            .and_then(|m| m.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let declared_cap_labels: BTreeMap<String, String> = discover_val
            .get("_meta")
            .and_then(|m| m.get("capability_labels"))
            .and_then(Value::as_object)
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| {
                        let label = v.as_str()?.trim();
                        if k.trim().is_empty() || label.is_empty() {
                            None
                        } else {
                            Some((k.trim().to_owned(), label.to_owned()))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let declared_visual_meta: Option<crate::plugins::PluginVisualMetadata> = discover_val
            .get("_meta")
            .and_then(|meta| {
                serde_json::from_value::<crate::plugins::PluginVisualMetadata>(meta.clone()).ok()
            })
            .map(|mut visual| {
                if let Some(svg) = visual.icon_svg.take() {
                    let trimmed = svg.trim().to_owned();
                    if crate::plugins::validate_icon_svg(&trimmed).is_ok() {
                        visual.icon_svg = Some(trimmed);
                    }
                }
                visual.config_schema.retain(|f| !f.key.trim().is_empty());
                visual
            });

        let conn = BodyConnection {
            body_id: body_id.clone(),
            run_nonce: self.run_nonce,
            places: discover.places.clone(),
            capabilities: caps.clone(),
            outbound_tx,
            pending_rpcs,
            next_rpc_id,
            alive: Arc::clone(&alive),
        };

        {
            let mut st = self.inner.lock_unpoisoned("router lock");
            if expected_body_id.is_some() && st.bodies.contains_key(&body_id) {
                alive.store(false, Ordering::SeqCst);
                return Err(BodyRpcError::Transport(format!(
                    "body '{}' already connected",
                    body_id.as_str()
                )));
            }
            if let Some(soul) = soul_id.or_else(|| soul_binding_of(&body_id)) {
                st.body_soul.insert(body_id.clone(), soul);
            }
            register_body_places(&mut st, &body_id, &discover.places);
            if let Some(name) = declared_display_name {
                st.body_display_names.insert(body_id.clone(), name);
            } else {
                st.body_display_names.remove(&body_id);
            }
            if declared_cap_labels.is_empty() {
                st.body_capability_labels.remove(&body_id);
            } else {
                st.body_capability_labels
                    .insert(body_id.clone(), declared_cap_labels);
            }
            if let Some(visual) = declared_visual_meta
                && (visual.icon_svg.is_some()
                    || visual.assistant_scope != crate::plugins::AssistantScope::AllAssistants
                    || !visual.config_schema.is_empty()
                    || !visual.capability_meta.is_empty())
            {
                st.body_visual_metadata.insert(body_id.clone(), visual);
            } else {
                st.body_visual_metadata.remove(&body_id);
            }
            st.bodies.insert(body_id.clone(), conn);
        }

        if let Some(service) = &self.seams.pre_queue_service {
            service.index_capabilities(&body_id, &caps);
        }
        if let Some(index) = &self.seams.pre_queue_index {
            index
                .lock_unpoisoned("pre_queue_index lock")
                .index_capabilities(&body_id, &caps);
        }

        let body_state = BodyState {
            protocol_version: discover.protocol_version,
            body_id: body_id.clone(),
            status: BodyStatus::Ready,
            capabilities: caps,
            timestamp_ms: self.clock.now(),
        };
        self.submit_reliable(
            Input::BodyState(body_state),
            "gateway.body",
            &format!("failed to submit BodyState Ready for '{body_id}'"),
        )
        .await;

        Ok(body_id)
    }

    /// Synchronously registers an in-process NDJSON Waist-2 body (e.g. `builtin-concierge`)
    /// whose [`BodyDiscoverResult`] is already known, spawning its async NDJSON reader/writer
    /// loops and enqueuing `Input::BodyState(Ready)` immediately so no race window exists
    /// between `GatewayOwner::new` and the first `read_events` / `capabilities_list` / turn.
    pub(crate) fn register_inprocess_ndjson_body<R, W>(
        &self,
        reader: R,
        mut writer: W,
        discover: BodyDiscoverResult,
        declared_display_name: Option<String>,
    ) -> BodyId
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<String>(DEFAULT_BOUNDED_QUEUE_CAP);
        let pending_rpcs: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let next_rpc_id = Arc::new(AtomicI64::new(1));

        let alive_w = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(line) = outbound_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                    || writer.flush().await.is_err()
                {
                    alive_w.store(false, Ordering::SeqCst);
                    break;
                }
            }
        });

        let mut caps = discover.capabilities;
        sort_capabilities(&mut caps);
        let body_id = discover.body_id;

        let router_r = self.clone();
        let pending_r = Arc::clone(&pending_rpcs);
        let outbound_r = outbound_tx.clone();
        let alive_r = Arc::clone(&alive);
        let bid_r = body_id.clone();
        tokio::spawn(async move {
            let mut buf_reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match buf_reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        router_r
                            .handle_inbound_ndjson_line(
                                trimmed,
                                Some(&bid_r),
                                &pending_r,
                                &outbound_r,
                            )
                            .await;
                    }
                    Err(err) => {
                        router_r.diagnostics.log(
                            router_r.clock.now(),
                            LogLevel::Warn,
                            "gateway.body",
                            &format!("body {} read error: {err}", bid_r.as_str()),
                        );
                        break;
                    }
                }
            }

            alive_r.store(false, Ordering::SeqCst);
            let drained: Vec<_> = {
                let mut map = pending_r.lock_unpoisoned("pending_rpcs lock");
                map.drain().map(|(_, tx)| tx).collect()
            };
            for tx in drained {
                let _ = tx.send(Err(Waist2Error::invalid_receipt_transition(
                    "body stream closed",
                )));
            }
            router_r
                .handle_body_disconnect_async(&bid_r, "in-process body stream closed")
                .await;
        });

        let conn = BodyConnection {
            body_id: body_id.clone(),
            run_nonce: self.run_nonce,
            places: discover.places.clone(),
            capabilities: caps.clone(),
            outbound_tx,
            pending_rpcs,
            next_rpc_id,
            alive,
        };

        {
            let mut st = self.inner.lock_unpoisoned("router lock");
            register_body_places(&mut st, &body_id, &discover.places);
            if let Some(name) = declared_display_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            {
                st.body_display_names.insert(body_id.clone(), name);
            } else {
                st.body_display_names.remove(&body_id);
            }
            st.bodies.insert(body_id.clone(), conn);
        }

        if let Some(service) = &self.seams.pre_queue_service {
            service.index_capabilities(&body_id, &caps);
        }
        if let Some(index) = &self.seams.pre_queue_index {
            index
                .lock_unpoisoned("pre_queue_index lock")
                .index_capabilities(&body_id, &caps);
        }

        let body_state = BodyState {
            protocol_version: discover.protocol_version,
            body_id: body_id.clone(),
            status: BodyStatus::Ready,
            capabilities: caps,
            timestamp_ms: self.clock.now(),
        };
        if self
            .ingress
            .try_submit(Input::BodyState(body_state.clone()))
            .is_err()
        {
            let router_s = self.clone();
            let bid_s = body_id.clone();
            tokio::spawn(async move {
                router_s
                    .submit_reliable(
                        Input::BodyState(body_state),
                        "gateway.body",
                        &format!("failed to submit BodyState Ready for '{bid_s}'"),
                    )
                    .await;
            });
        }

        body_id
    }

    async fn handle_inbound_ndjson_line(
        &self,
        line: &str,
        body_id: Option<&BodyId>,
        pending_rpcs: &PendingRpcTable,
        outbound_tx: &mpsc::Sender<String>,
    ) {
        let val: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(err) => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.waist2",
                    &format!("invalid JSON-RPC line from body: {err}"),
                );
                let resp: Waist2Response<Value> = Waist2Response::err(
                    None,
                    Waist2Error {
                        code: RPC_PARSE_ERROR,
                        message: format!("parse error: {err}"),
                        data: None,
                    },
                );
                if let Ok(s) = serde_json::to_string(&resp)
                    && matches!(
                        try_send_bounded(outbound_tx, s, "waist2.outbound.parse_error"),
                        BoundedSendOutcome::Full
                    )
                {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.waist2",
                        "dropped parse-error reply because body outbound queue is saturated",
                    );
                }
                return;
            }
        };

        // Response to an outbound request?
        if val.get("method").is_none() {
            let resp: Waist2Response<Value> = match serde_json::from_value(val) {
                Ok(r) => r,
                Err(err) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.waist2",
                        &format!("malformed JSON-RPC response from body: {err}"),
                    );
                    return;
                }
            };
            if let Some(id) = resp.id {
                let key = RpcKey::from(&id);
                let sender = pending_rpcs
                    .lock_unpoisoned("pending_rpcs lock")
                    .remove(&key);
                if let Some(tx) = sender {
                    let payload = match (resp.result, resp.error) {
                        (_, Some(err)) => Err(err),
                        (Some(res), None) => Ok(res),
                        (None, None) => Ok(Value::Null),
                    };
                    let _ = tx.send(payload);
                }
            }
            return;
        }

        // Inbound RPC request/notification from body.
        let rpc_id: Option<RpcId> = val
            .get("id")
            .and_then(|v| serde_json::from_value::<RpcId>(v.clone()).ok());
        let method = val
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let params = val.get("params").cloned().unwrap_or(Value::Null);

        let reply_json = match method.as_str() {
            "percept/emit" => {
                self.handle_percept_emit(rpc_id.clone(), params, body_id)
                    .await
            }
            "action/receipt" => self.handle_action_receipt(rpc_id.clone(), params).await,
            "body/heartbeat" => self.handle_body_heartbeat(rpc_id.clone(), params),
            "blob/put" => self.handle_blob_put(rpc_id.clone(), params),
            "blob/get" => self.handle_blob_get(rpc_id.clone(), params),
            "approval/resolve" => {
                self.handle_approval_resolve(rpc_id.clone(), params, body_id)
                    .await
            }
            other => serialize_err_response(
                rpc_id.clone(),
                RPC_METHOD_NOT_FOUND,
                &format!("method '{other}' not supported on Gateway inbound"),
            ),
        };

        if rpc_id.is_some()
            && let Some(line) = reply_json
            && matches!(
                try_send_bounded(outbound_tx, line, "waist2.outbound.reply"),
                BoundedSendOutcome::Full
            )
        {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.waist2",
                "dropped inbound RPC reply because body outbound queue is saturated",
            );
        }
    }

    async fn handle_percept_emit(
        &self,
        rpc_id: Option<RpcId>,
        params: Value,
        body_id: Option<&BodyId>,
    ) -> Option<String> {
        let parsed: PerceptEmitParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid percept/emit params: {err}"),
                );
            }
        };
        let mut percept = match parsed.into_percept(CURRENT_PROTOCOL_VERSION) {
            Ok(p) => p,
            Err(werr) => {
                return serde_json::to_string(&Waist2Response::<PerceptEmitResult>::err(
                    rpc_id, werr,
                ))
                .ok();
            }
        };

        // Normalize platform-supplied timestamps when skewed relative to the local Gateway clock
        // (> 2s drift, e.g. WSL clock skew vs WhatsApp/Telegram server time) so Core's event log
        // stays monotonically ordered on one clock.
        if body_id.is_some() {
            let gw_now = self.clock.now();
            if percept
                .timestamp_ms
                .as_millis()
                .abs_diff(gw_now.as_millis())
                > 2_000
            {
                percept.timestamp_ms = gw_now;
            }
        }

        // Dynamic place ownership registration + anti-hijack guard for authenticated bodies.
        if let Some(bid) = body_id {
            let mut st = self.inner.lock_unpoisoned("router lock");
            match st.place_to_body.get(&percept.place) {
                None => {
                    st.place_to_body.insert(percept.place.clone(), bid.clone());
                    if let Some(conn) = st.bodies.get_mut(bid)
                        && !conn.places.contains(&percept.place)
                    {
                        conn.places.push(percept.place.clone());
                    }
                }
                Some(existing_owner) if existing_owner != bid => {
                    // Multiple instances of the same plugin family (global + per-soul)
                    // legitimately declare a shared place. Only reject a body that did
                    // not declare the place (dynamic hijack attempt).
                    let sender_declares = st
                        .bodies
                        .get(bid)
                        .is_some_and(|conn| conn.places.contains(&percept.place));
                    if !sender_declares {
                        let owner = existing_owner.clone();
                        drop(st);
                        self.diagnostics.log(
                            self.clock.now(),
                            LogLevel::Warn,
                            "gateway.waist2",
                            &format!(
                                "ERR_PLACE_OWNED_BY_OTHER_BODY: body '{bid}' attempted to claim place '{}' owned by '{owner}'",
                                percept.place
                            ),
                        );
                        return serialize_err_response(
                            rpc_id,
                            RPC_INVALID_PARAMS,
                            &format!(
                                "ERR_PLACE_OWNED_BY_OTHER_BODY: place '{}' is already owned by body '{owner}'",
                                percept.place
                            ),
                        );
                    }
                }
                Some(_) => {}
            }
        }

        // Correlate a completion to the authenticated body that received the original
        // action. Client-supplied place, audience, and soul do not determine continuation.
        if let Ok(completion) = serde_json::from_slice::<Value>(percept.payload.as_bytes())
            && completion.get("kind").and_then(Value::as_str) == Some("bg_job_completed")
            && let Some(action_id) = completion
                .get("origin_action_id")
                .and_then(Value::as_str)
                .filter(|action| !action.is_empty())
        {
            let origin = body_id.and_then(|body| {
                let state = self.inner.lock_unpoisoned("router lock");
                let mut matching = state
                    .background_origins
                    .iter()
                    .filter(|(b, action, _)| b == body && action.as_str() == action_id);
                let origin = matching.next().map(|(_, _, soul)| soul.clone());
                if matching.next().is_none() {
                    origin
                } else {
                    None
                }
            });
            let Some(origin) = origin else {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    "unknown background action",
                );
            };
            percept.channel = Some(monoharness_protocol::ChannelId::new("core:background"));
            if !self
                .submit_receipt_tagged(
                    Input::Percept(Box::new(percept)),
                    origin,
                    "failed to submit correlated background completion",
                )
                .await
            {
                return serialize_err_response(
                    rpc_id,
                    RPC_BACKPRESSURE,
                    "background completion back-pressure",
                );
            }
            return serde_json::to_string(&Waist2Response::ok(
                rpc_id,
                PerceptEmitResult { accepted: true },
            ))
            .ok();
        }
        // Reserved internal envelopes must come from the correlated routing path.
        if percept
            .channel
            .as_ref()
            .is_some_and(|channel| channel.as_str() == "core:background")
        {
            return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, "reserved percept channel");
        }

        // Seam 4.3: canonical κ(b, a) identity resolution if wired.
        // Keep the sender's raw account ID for direct gateway slash commands (`/whoami`),
        // while pseudonymizing unmapped WhatsApp guest phone numbers (`wa:user:...`) to
        // deterministic `guest_<hex16>` before persisting into `events.actor`.
        // An unregistered account that claims a reserved id (owner, person, `soul`, `core`) is
        // pseudonymized like any other guest, so a body can never speak as the owner or the core.
        let raw_actor = percept.actor.clone();
        let claims_reserved_actor = body_id.is_some()
            && self
                .command_ctx
                .read_unpoisoned("command ctx lock")
                .is_reserved_actor(&raw_actor);
        if let Some(bid) = body_id {
            let pseudonymize = claims_reserved_actor || raw_actor.as_str().starts_with("wa:user:");
            let resolved = if let Some(id_seam) = &self.seams.identity {
                match id_seam.resolve_registered(bid, &raw_actor) {
                    Some(canonical) => canonical,
                    None if pseudonymize => id_seam.pseudonymize_guest(bid, &raw_actor),
                    None => raw_actor.clone(),
                }
            } else if pseudonymize {
                crate::identity::derive_guest_actor_id(bid, raw_actor.as_str())
            } else {
                raw_actor.clone()
            };
            if resolved != raw_actor {
                percept.actor = resolved.clone();
                if let Some(origin) = &percept.origin_actor
                    && origin.actor_id() == &raw_actor
                {
                    percept.origin_actor =
                        Some(monoharness_protocol::OriginActor::new(resolved.clone()));
                }
                if percept.audience.members.remove(&raw_actor) {
                    percept.audience.members.insert(resolved);
                }
            }
        }

        // Slash commands from an adapter are answered here, with no model call, for every
        // admitted sender (guests included) and filtered by their permissions.
        if body_id.is_some()
            && let Some(text) = percept_commands::percept_text(&percept)
            && text.trim_start().starts_with('/')
        {
            let capabilities = self.all_capabilities();
            let mut cmd_percept = percept.clone();
            if cmd_percept.actor.as_str().starts_with("guest_") && !claims_reserved_actor {
                cmd_percept.actor = raw_actor.clone();
            }
            let rt_snap = self.build_command_runtime_snapshot();
            let reply = {
                let ctx = self.command_ctx.read_unpoisoned("command ctx lock");
                let registry = self.commands.lock_unpoisoned("commands lock");
                percept_commands::answer_with_runtime(
                    &registry,
                    &ctx,
                    &cmd_percept,
                    &text,
                    &capabilities,
                    rt_snap.as_ref(),
                )
            };
            if let Some(reply) = reply {
                self.spawn_direct_reply(percept.place.clone(), percept.actor.clone(), reply);
                return serde_json::to_string(&Waist2Response::ok(
                    rpc_id,
                    PerceptEmitResult { accepted: true },
                ))
                .ok();
            }
        }

        // Seam 4.4: inline attachment custody if wired; reject oversized inline payloads cleanly.
        if let (Some(att_seam), Some(bid)) = (&self.seams.attachments, body_id) {
            if let Err(err) = att_seam
                .lock_unpoisoned("attachments seam lock")
                .ingest_percept_attachments(bid, &mut percept)
            {
                return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string());
            }
        } else if percept.payload.len() > MAX_INLINE_ATTACHMENT_BYTES {
            return serialize_err_response(
                rpc_id,
                RPC_INVALID_PARAMS,
                &format!(
                    "inline payload {} bytes exceeds {} KiB limit and no attachment store seam is wired",
                    percept.payload.len(),
                    MAX_INLINE_ATTACHMENT_BYTES / 1024
                ),
            );
        }

        // Seam 4.5: pre-queue embedder if wired; outages/timeouts degrade cleanly to vector-less percepts.
        if let Some(service) = &self.seams.pre_queue_service {
            let report = service.enrich_percept_async(&mut percept).await;
            if let Some(reason) = report.degraded_reason {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.embedder",
                    &format!("pre-queue embedder degraded (continuing vector-less): {reason}"),
                );
            }
        } else if let Some(embed_seam) = &self.seams.pre_queue_index
            && let Err(err) = embed_seam
                .lock_unpoisoned("pre_queue_index seam lock")
                .enrich_percept(&mut percept)
        {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.embedder",
                &format!("pre-queue embedder failed (continuing vector-less): {err}"),
            );
        }

        // Bounded async gateway hooks (`hook_timeout_ms`).
        for hook in &self.seams.hooks {
            let fut = hook.on_percept(&percept);
            match run_with_clock_timeout(self.clock.as_ref(), self.hook_timeout_ms, fut).await {
                Ok(Ok(())) => {}
                Ok(Err(reason)) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.hook",
                        &format!("hook '{}' failed: {reason}", hook.name()),
                    );
                }
                Err(_timed_out) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.hook",
                        &format!(
                            "hook '{}' timed out after {}ms",
                            hook.name(),
                            self.hook_timeout_ms
                        ),
                    );
                }
            }
        }

        if let Err(err) = self.ingress.try_submit(Input::Percept(Box::new(percept))) {
            return serialize_err_response(
                rpc_id,
                RPC_BACKPRESSURE,
                &format!("ingress queue back-pressure: {err}"),
            );
        }

        serde_json::to_string(&Waist2Response::ok(
            rpc_id,
            PerceptEmitResult { accepted: true },
        ))
        .ok()
    }

    async fn handle_action_receipt(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let parsed: ActionReceiptParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid action/receipt params: {err}"),
                );
            }
        };
        if let Err(err) = check_version(parsed.headers.protocol_version, CURRENT_PROTOCOL_VERSION) {
            return serde_json::to_string(&Waist2Response::<ActionReceiptResult>::err(
                rpc_id,
                Waist2Error::unsupported_version(err.received, err.supported),
            ))
            .ok();
        }
        if let Err(err) = parsed.receipt.validate() {
            return serde_json::to_string(&Waist2Response::<ActionReceiptResult>::err(
                rpc_id,
                err.into(),
            ))
            .ok();
        }

        let direct_tx = self
            .direct_waiters
            .lock_unpoisoned("direct waiters lock")
            .remove(&parsed.receipt.action_id)
            .map(|(_, tx)| tx);
        if let Some(tx) = direct_tx {
            let recorded = tx.send(parsed.receipt).is_ok();
            return serde_json::to_string(&Waist2Response::ok(
                rpc_id,
                ActionReceiptResult { recorded },
            ))
            .ok();
        }

        let origin_soul = self.settlement.pending_soul(&parsed.receipt.action_id);
        let recorded = match self
            .settlement
            .try_settle(&parsed.receipt.action_id, parsed.receipt.clone())
        {
            SettlementOutcome::SettledFirst(receipt) => {
                let action_id = receipt.action_id.clone();
                self.submit_receipt_tagged(
                    Input::Receipt(receipt),
                    origin_soul,
                    &format!("failed to enqueue receipt for action '{action_id}'"),
                )
                .await
            }
            SettlementOutcome::AlreadySettledOrUnknown => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.receipt",
                    &format!(
                        "ignored duplicate or post-timeout receipt for action '{}'",
                        parsed.receipt.action_id
                    ),
                );
                false
            }
        };

        serde_json::to_string(&Waist2Response::ok(
            rpc_id,
            ActionReceiptResult { recorded },
        ))
        .ok()
    }

    fn handle_body_heartbeat(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let parsed: BodyHeartbeatParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid body/heartbeat params: {err}"),
                );
            }
        };
        if let Err(err) = check_version(parsed.headers.protocol_version, CURRENT_PROTOCOL_VERSION) {
            return serde_json::to_string(&Waist2Response::<BodyHeartbeatResult>::err(
                rpc_id,
                Waist2Error::unsupported_version(err.received, err.supported),
            ))
            .ok();
        }
        let now = self.clock.now();
        serde_json::to_string(&Waist2Response::ok(
            rpc_id,
            BodyHeartbeatResult {
                acknowledged_at_ms: now,
            },
        ))
        .ok()
    }

    async fn handle_approval_resolve(
        &self,
        rpc_id: Option<RpcId>,
        params: Value,
        body_id: Option<&BodyId>,
    ) -> Option<String> {
        let mut parsed: ApprovalResolveParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid approval/resolve params: {err}"),
                );
            }
        };
        if let Err(err) = check_version(parsed.headers.protocol_version, CURRENT_PROTOCOL_VERSION) {
            return serde_json::to_string(&Waist2Response::<ApprovalResolveResult>::err(
                rpc_id,
                Waist2Error::unsupported_version(err.received, err.supported),
            ))
            .ok();
        }
        let Some(control_tx) = self.control_tx.lock_unpoisoned("control_tx lock").clone() else {
            return serialize_err_response(
                rpc_id,
                RPC_METHOD_NOT_FOUND,
                "approval/resolve capability is not wired in this Gateway",
            );
        };

        if let (Some(id_seam), Some(bid)) = (&self.seams.identity, body_id)
            && let Some(resolved) = id_seam.resolve_registered(bid, &parsed.resolver)
            && resolved != parsed.resolver
        {
            parsed.resolver = resolved;
        }

        let is_attested_oob = body_id.is_some_and(|bid| {
            self.inner
                .lock_unpoisoned("router lock")
                .attested_oob_bodies
                .contains(bid)
        });
        let from_in_band_body = if is_attested_oob {
            None
        } else {
            Some(
                body_id
                    .cloned()
                    .unwrap_or_else(|| BodyId::new("unknown_in_band_body")),
            )
        };

        let (tx, rx) = oneshot::channel();
        match try_send_bounded(
            &control_tx,
            ControlCommand::ResolveApproval {
                params: Box::new(parsed),
                from_in_band_body,
                reply: tx,
            },
            "gateway.control",
        ) {
            BoundedSendOutcome::Sent => {}
            BoundedSendOutcome::Full => {
                return serialize_err_response(rpc_id, RPC_BACKPRESSURE, "control queue saturated");
            }
            BoundedSendOutcome::Closed => {
                return serialize_err_response(rpc_id, RPC_BACKPRESSURE, "owner task exited");
            }
        }
        match rx.await {
            Ok(Ok(res)) => serde_json::to_string(&Waist2Response::ok(rpc_id, res)).ok(),
            Ok(Err(werr)) => {
                serde_json::to_string(&Waist2Response::<ApprovalResolveResult>::err(rpc_id, werr))
                    .ok()
            }
            Err(_) => serialize_err_response(rpc_id, RPC_BACKPRESSURE, "owner task exited"),
        }
    }

    fn handle_blob_put(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let Some(att_seam) = &self.seams.attachments else {
            return serialize_err_response(
                rpc_id,
                RPC_METHOD_NOT_FOUND,
                "blob/put capability is not wired in this Gateway",
            );
        };
        let parsed: BlobPutParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string());
            }
        };
        match att_seam
            .lock_unpoisoned("attachments seam lock")
            .handle_blob_put(parsed)
        {
            Ok(res) => serde_json::to_string(&Waist2Response::ok(rpc_id, res)).ok(),
            Err(werr) => serde_json::to_string(&Waist2Response::<Value>::err(rpc_id, werr)).ok(),
        }
    }

    fn handle_blob_get(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let Some(att_seam) = &self.seams.attachments else {
            return serialize_err_response(
                rpc_id,
                RPC_METHOD_NOT_FOUND,
                "blob/get capability is not wired in this Gateway",
            );
        };
        let parsed: BlobGetParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string());
            }
        };
        match att_seam
            .lock_unpoisoned("attachments seam lock")
            .handle_blob_get(parsed)
        {
            Ok(res) => serde_json::to_string(&Waist2Response::ok(rpc_id, res)).ok(),
            Err(werr) => serde_json::to_string(&Waist2Response::<Value>::err(rpc_id, werr)).ok(),
        }
    }

    /// Async variant of [`Self::handle_body_disconnect`] using bounded retry on backpressure.
    pub async fn handle_body_disconnect_async(&self, body_id: &BodyId, reason: &str) {
        if let Some((unknown_receipts, stopped)) = self.prepare_body_disconnect(body_id, reason) {
            for (receipt, soul_id) in unknown_receipts {
                let action_id = receipt.action_id.clone();
                self.submit_receipt_tagged(
                    Input::Receipt(receipt),
                    soul_id,
                    &format!("failed to submit crash unknown receipt for action '{action_id}'"),
                )
                .await;
            }
            self.submit_reliable(
                Input::BodyState(stopped),
                "gateway.body",
                &format!("failed to submit BodyState::Stopped for '{body_id}'"),
            )
            .await;
        }
    }

    /// Removes a crashed/disconnected body from routing, logs the failure for the owner,
    /// settles all its pending actions ONCE as `unknown`, and notifies Core (`BodyStatus::Stopped`).
    pub fn handle_body_disconnect(&self, body_id: &BodyId, reason: &str) {
        if let Some((unknown_receipts, stopped)) = self.prepare_body_disconnect(body_id, reason) {
            for (receipt, soul_id) in unknown_receipts {
                let action_id = receipt.action_id.clone();
                if let Err(err) =
                    self.ingress
                        .try_submit_for_soul(soul_id, Input::Receipt(receipt), None)
                {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Error,
                        "gateway.receipt",
                        &format!(
                            "failed to submit crash unknown receipt for action '{action_id}': {err}"
                        ),
                    );
                }
            }
            if let Err(err) = self.ingress.try_submit(Input::BodyState(stopped)) {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Error,
                    "gateway.body",
                    &format!("failed to submit BodyState::Stopped for '{body_id}': {err}"),
                );
            }
        }
    }

    fn prepare_body_disconnect(
        &self,
        body_id: &BodyId,
        reason: &str,
    ) -> Option<(CrashedSettlements, BodyState)> {
        let (removed, intentional) = {
            let mut st = self.inner.lock_unpoisoned("router lock");
            let conn = st.bodies.remove(body_id);
            st.body_soul.remove(body_id);
            remove_body_places(&mut st, body_id);
            (conn.is_some(), st.stopping.remove(body_id))
        };

        if !removed {
            return None;
        }

        self.commands
            .lock_unpoisoned("commands lock")
            .unregister_plugin_commands(body_id);
        if let Some(service) = &self.seams.pre_queue_service {
            service.remove_body_capabilities(body_id);
        }
        if let Some(index) = &self.seams.pre_queue_index {
            index
                .lock_unpoisoned("pre_queue_index lock")
                .remove_body_capabilities(body_id);
        }

        let now = self.clock.now();
        if !intentional {
            // An intentional stop is reported once by the supervisor (info), not here.
            self.diagnostics.log(
                now,
                LogLevel::Error,
                "gateway.body",
                &format!("body '{body_id}' disconnected/crashed: {reason}"),
            );
        }

        self.direct_waiters
            .lock_unpoisoned("direct waiters lock")
            .retain(|_, (bid, _)| bid != body_id);

        let unknown_receipts = self.settlement.settle_crashed_body(body_id, now, reason);
        let stopped = BodyState {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            body_id: body_id.clone(),
            status: BodyStatus::Stopped,
            capabilities: Vec::new(),
            timestamp_ms: now,
        };
        Some((unknown_receipts, stopped))
    }

    /// Spawns a bounded async task to dispatch `action` to the body owning its primary place,
    /// settling in Core AT MOST ONCE under `action_timeout_ms`.
    pub fn spawn_dispatch_action(&self, action: Action, soul_id: Option<String>) {
        let router = self.clone();
        tokio::spawn(async move {
            router
                .dispatch_action_for_soul(action, soul_id.as_deref())
                .await;
        });
    }

    /// Soul this body was bound to at connect time (`"{plugin}@{soul}"` ids), if any.
    #[must_use]
    pub fn body_soul(&self, body_id: &BodyId) -> Option<String> {
        self.inner
            .lock_unpoisoned("router lock")
            .body_soul
            .get(body_id)
            .cloned()
    }

    fn find_live_capability_body(
        &self,
        capability_id: &str,
        soul_id: Option<&str>,
    ) -> Option<(BodyConnection, Vec<PlaceId>)> {
        let st = self.inner.lock_unpoisoned("router lock");
        let mut bound: Option<(BodyConnection, Vec<PlaceId>)> = None;
        let mut unbound: Option<(BodyConnection, Vec<PlaceId>)> = None;
        let mut any_other: Option<(BodyConnection, Vec<PlaceId>)> = None;

        for conn in st.bodies.values() {
            if !conn.is_alive() {
                continue;
            }
            let Some(cap) = conn
                .capabilities()
                .iter()
                .find(|c| c.id.as_str() == capability_id)
            else {
                continue;
            };
            let places = if !cap.places.is_empty() {
                cap.places.clone()
            } else if let Some(first) = conn.places().first() {
                vec![first.clone()]
            } else {
                vec![PlaceId::new("gateway:capability")]
            };
            match (soul_id, st.body_soul.get(&conn.body_id)) {
                (Some(s), Some(b)) if b.as_str() == s => {
                    if bound.is_none() {
                        bound = Some((conn.clone(), places));
                    }
                }
                (Some(_), Some(_)) => {
                    // Bound to a different soul; do not route across souls.
                }
                (_, None) => {
                    if unbound.is_none() {
                        unbound = Some((conn.clone(), places));
                    }
                }
                (None, Some(_)) => {
                    if any_other.is_none() {
                        any_other = Some((conn.clone(), places));
                    }
                }
            }
        }
        bound.or(unbound).or(any_other)
    }

    /// Returns `true` if any currently connected, alive Waist-2 body advertises `capability_id`
    /// for `soul_id` (matching a soul-bound body or a gateway-level body).
    #[must_use]
    pub fn has_live_capability(&self, capability_id: &str, soul_id: Option<&str>) -> bool {
        self.find_live_capability_body(capability_id, soul_id)
            .is_some()
    }

    /// Directly invokes a capability on a live connected Waist-2 body via `action/execute`
    /// and awaits its settled [`Receipt`] under `action_timeout_ms`.
    ///
    /// Returns `Ok(None)` when no connected body advertises `capability_id` (fail-closed).
    pub async fn invoke_capability(
        &self,
        capability_id: &str,
        payload: Value,
        audience: monoharness_protocol::Audience,
        soul_id: Option<&str>,
    ) -> Result<Option<Receipt>, BodyRpcError> {
        let Some((conn, places)) = self.find_live_capability_body(capability_id, soul_id) else {
            return Ok(None);
        };
        let n = self
            .next_capability_invoke_seq
            .fetch_add(1, Ordering::SeqCst);
        let id = format!("gwcap-{:016x}-{n}", self.run_nonce);
        let action_id = ActionId::new(id.clone());
        let timeout_ms = self.action_timeout_ms.max(1);
        let payload_bytes =
            serde_json::to_vec(&payload).map_err(|e| BodyRpcError::Serialization(e.to_string()))?;

        let (tx, rx) = oneshot::channel();
        self.direct_waiters
            .lock_unpoisoned("direct waiters lock")
            .insert(action_id.clone(), (conn.body_id().clone(), tx));

        let params = ActionExecuteParams {
            headers: Waist2Headers::new(format!("exec-{id}")),
            action_id: action_id.clone(),
            capability_id: CapabilityId::new(capability_id),
            places,
            audience,
            payload: monoharness_protocol::OpaquePayload::from_bytes(payload_bytes),
            timeout_ms: Some(timeout_ms),
            h_act: None,
        };

        let deadline = self.clock.now().saturating_add_ms(timeout_ms);
        match conn
            .call::<ActionExecuteParams, ActionExecuteResult>(
                Waist2Method::ActionExecute,
                params,
                timeout_ms,
                self.clock.as_ref(),
            )
            .await
        {
            Ok(exec_res) => {
                if let Some(receipt) = exec_res.receipt {
                    self.direct_waiters
                        .lock_unpoisoned("direct waiters lock")
                        .remove(&action_id);
                    return Ok(Some(receipt));
                }
                if !exec_res.accepted {
                    self.direct_waiters
                        .lock_unpoisoned("direct waiters lock")
                        .remove(&action_id);
                    return Ok(Some(make_terminal_receipt(
                        action_id,
                        CapabilityId::new(capability_id),
                        None,
                        ReceiptOutcome::Failed,
                        Some("action_rejected".to_owned()),
                        "body returned accepted=false without receipt".to_owned(),
                        TerminationReason::Normal,
                        self.clock.now(),
                    )));
                }
                tokio::select! {
                    biased;
                    res = rx => match res {
                        Ok(receipt) => Ok(Some(receipt)),
                        Err(_) => Err(BodyRpcError::Disconnected),
                    },
                    _ = self.clock.sleep_until(deadline) => {
                        self.direct_waiters
                            .lock_unpoisoned("direct waiters lock")
                            .remove(&action_id);
                        Err(BodyRpcError::Timeout { timeout_ms })
                    }
                }
            }
            Err(err) => {
                self.direct_waiters
                    .lock_unpoisoned("direct waiters lock")
                    .remove(&action_id);
                Err(err)
            }
        }
    }

    /// Dispatches `action` to its target body under `action_timeout_ms` and settles once.
    ///
    /// Routing prefers a connected body owning `action.places.first()` that declares
    /// `action.capability_id`, then any other place in `action.places` whose owning body declares
    /// `action.capability_id`, and finally a unique connected body declaring `action.capability_id`
    /// (rewriting `params.places` to that body's declared places for the capability so tool plugins
    /// like `web.search` work even when invoked from a chat place like `cli:terminal`).
    pub async fn dispatch_action(&self, action: Action) {
        self.dispatch_action_for_soul(action, None).await;
    }

    async fn auto_resolve_send_media_paths(&self, action: &mut Action, soul_id: Option<&str>) {
        let Ok(mut payload_val) = serde_json::from_slice::<Value>(action.payload.as_bytes()) else {
            return;
        };
        let Some(items) = payload_val
            .get_mut("attachments")
            .and_then(Value::as_array_mut)
        else {
            return;
        };
        let mut changed = false;
        for item in items.iter_mut() {
            let Some(obj) = item.as_object_mut() else {
                continue;
            };
            let has_blob = obj
                .get("blob_ref")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let has_content = obj
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let Some(raw_path) = obj
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                continue;
            };
            if has_blob || has_content {
                continue;
            }
            if let Ok(Some(receipt)) = self
                .invoke_capability(
                    "workspace.export_blob",
                    serde_json::json!({ "path": raw_path }),
                    action.audience.clone(),
                    soul_id,
                )
                .await
                && receipt.outcome == ReceiptOutcome::Done
                && let Some(detail) = receipt.detail.as_deref()
                && let Ok(exported) = serde_json::from_str::<Value>(detail)
                && let Some(blob_ref) = exported.get("blob_ref").and_then(Value::as_str)
            {
                obj.insert("blob_ref".to_owned(), Value::String(blob_ref.to_owned()));
                if !obj.contains_key("filename")
                    && let Some(fname) = exported.get("filename").and_then(Value::as_str)
                {
                    obj.insert("filename".to_owned(), Value::String(fname.to_owned()));
                }
                if !obj.contains_key("mime_type")
                    && let Some(mime) = exported.get("mime").and_then(Value::as_str)
                {
                    obj.insert("mime_type".to_owned(), Value::String(mime.to_owned()));
                }
                changed = true;
            }
        }
        if changed && let Ok(bytes) = serde_json::to_vec(&payload_val) {
            action.payload = monoharness_protocol::OpaquePayload::from_bytes(bytes);
        }
    }

    pub async fn dispatch_action_for_soul(&self, action: Action, soul_id: Option<&str>) {
        let primary_place = action.places.first().cloned();
        let mut effective_places = action.places.clone();
        let (target_conn, refusal_reason) = {
            let st = self.inner.lock_unpoisoned("router lock");
            let body_supports = |conn: &BodyConnection| {
                conn.is_alive()
                    && conn
                        .capabilities()
                        .iter()
                        .any(|c| c.id == action.capability_id)
            };
            let soul_ok = |conn: &BodyConnection| match soul_id {
                None => true,
                Some(s) => st
                    .body_soul
                    .get(&conn.body_id)
                    .is_none_or(|bound| bound.as_str() == s),
            };
            let place_match = action.places.iter().find_map(|p| {
                let mut bound: Option<BodyConnection> = None;
                let mut unbound: Option<BodyConnection> = None;
                for conn in st.bodies.values() {
                    if !body_supports(conn) || !soul_ok(conn) {
                        continue;
                    }
                    if !conn.places.iter().any(|pl| pl == p) {
                        continue;
                    }
                    match st.body_soul.get(&conn.body_id) {
                        Some(b) if soul_id == Some(b.as_str()) => {
                            bound = Some(conn.clone());
                        }
                        Some(_) => {}
                        None => {
                            if unbound.is_none() {
                                unbound = Some(conn.clone());
                            }
                        }
                    }
                }
                bound.or(unbound)
            });
            if let Some(conn) = place_match {
                (Some(conn), None)
            } else {
                // Fall back to a unique connected capability provider declaring this capability.
                let providers: Vec<BodyConnection> = st
                    .bodies
                    .values()
                    .filter(|conn| body_supports(conn) && soul_ok(conn))
                    .cloned()
                    .collect();
                // Dynamic-place adapter fallback (e.g. `wa:dm:...` -> body declaring `wa:system`,
                // `tg:dm:...` -> body declaring `tg:system`): preserves the target `effective_places`
                // so multi-adapter setups (like WhatsApp + Door Guard) can initiate outbound DMs
                // immediately after boot without a prior inbound message.
                let namespace_match: Option<BodyConnection> = action.places.iter().find_map(|p| {
                    let ns = p.as_str().split(':').next()?;
                    let sys_place = format!("{ns}:system");
                    let mut matches = providers
                        .iter()
                        .filter(|conn| conn.places.iter().any(|pl| pl.as_str() == sys_place));
                    let first = matches.next().cloned();
                    if first.is_some() && matches.next().is_none() {
                        first
                    } else {
                        None
                    }
                });
                let bound_conn: Option<BodyConnection> =
                    if namespace_match.is_none() && providers.len() != 1 && soul_id.is_some() {
                        let mut bound_iter = providers
                            .iter()
                            .filter(|c| st.body_soul.contains_key(&c.body_id));
                        let first = bound_iter.next().cloned();
                        if first.is_some() && bound_iter.next().is_none() {
                            first
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                if let Some(conn) = namespace_match {
                    (Some(conn), None)
                } else if providers.len() == 1 || bound_conn.is_some() {
                    let conn = bound_conn
                        .unwrap_or_else(|| providers.into_iter().next().expect("checked len == 1"));
                    if let Some(cap) = conn
                        .capabilities()
                        .iter()
                        .find(|c| c.id == action.capability_id)
                        && !cap.places.is_empty()
                    {
                        effective_places = cap.places.clone();
                    }
                    (Some(conn), None)
                } else if providers.is_empty() {
                    let place_owned = primary_place
                        .as_ref()
                        .is_some_and(|p| st.place_to_body.contains_key(p));
                    if place_owned {
                        (
                            None,
                            Some((
                                "ERR_CAPABILITY_NOT_SUPPORTED",
                                format!(
                                    "no connected body supports capability '{}'",
                                    action.capability_id.as_str()
                                ),
                            )),
                        )
                    } else {
                        (
                            None,
                            Some((
                                "ERR_UNKNOWN_PLACE",
                                "no connected body owns target place".to_owned(),
                            )),
                        )
                    }
                } else {
                    let valid_places: Vec<String> = providers
                        .iter()
                        .flat_map(|c| {
                            c.capabilities()
                                .iter()
                                .filter(|d| d.id == action.capability_id)
                                .flat_map(|d| d.places.iter().map(|p| p.as_str().to_owned()))
                        })
                        .collect();
                    (
                        None,
                        Some((
                            "ERR_CAPABILITY_NOT_SUPPORTED",
                            format!(
                                "target place does not support '{}'; valid places: [{}]",
                                action.capability_id.as_str(),
                                valid_places.join(", ")
                            ),
                        )),
                    )
                }
            }
        };

        let Some(conn) = target_conn else {
            let (code, detail) = refusal_reason.unwrap_or_else(|| {
                (
                    "ERR_UNKNOWN_PLACE",
                    "no connected body owns target place".to_owned(),
                )
            });
            let receipt = make_terminal_receipt(
                action.action_id.clone(),
                action.capability_id.clone(),
                action.h_act.clone(),
                ReceiptOutcome::Refused,
                Some(code.to_owned()),
                detail,
                TerminationReason::Normal,
                self.clock.now(),
            );
            let action_id = receipt.action_id.clone();
            self.submit_receipt_tagged(
                Input::Receipt(receipt),
                soul_id.map(str::to_owned),
                &format!("failed to submit refusal receipt for action '{action_id}'"),
            )
            .await;
            return;
        };

        let mut action = action;
        let body_id = conn.body_id().clone();
        {
            // Record the authenticated body + originating soul for every dispatched
            // action so background completions correlate for web and non-web turns
            // alike (client-supplied place/audience never decide continuation).
            let mut state = self.inner.lock_unpoisoned("router lock");
            let origin = (
                body_id.clone(),
                action.action_id.clone(),
                soul_id.map(str::to_owned),
            );
            if !state.background_origins.contains(&origin) {
                state.background_origins.push_back(origin);
                if state.background_origins.len() > 1024 {
                    state.background_origins.pop_front();
                }
                persist_background_origins(&state);
            }
        }
        if action.capability_id.as_str() == "chat.send_media" && body_id.as_str() != "builtin-web" {
            self.auto_resolve_send_media_paths(&mut action, soul_id)
                .await;
        }
        let cap_limit_ms = conn
            .capabilities()
            .iter()
            .find(|c| c.id == action.capability_id)
            .map(|c| c.typical_latency_ms);
        // Spec D2: T_act = min(action_timeout_ms, body_limit) when body specifies a bound,
        // otherwise action_timeout_ms. Wait: typical_latency_ms is an estimate, not a hard timeout,
        // so keep action_timeout_ms as the hard cap unless explicitly overridden.
        let _ = cap_limit_ms;
        let timeout_ms = self.action_timeout_ms.max(1);

        let cue_guard = spawn_wait_cue_monitor(
            Arc::clone(&self.clock),
            self.cues.clone(),
            action.action_id.to_string(),
            primary_place,
            self.working_cue_ms,
            self.progress_note_ms,
        );
        let settled_notify = self.settlement.register_pending(
            &action,
            body_id.clone(),
            soul_id.map(str::to_owned),
            Some(cue_guard),
        );

        let params = ActionExecuteParams {
            headers: Waist2Headers::new(format!("exec-{}", action.action_id)),
            action_id: action.action_id.clone(),
            capability_id: action.capability_id.clone(),
            places: effective_places,
            audience: action.audience.clone(),
            payload: action.payload.clone(),
            timeout_ms: Some(timeout_ms),
            h_act: action.h_act.clone(),
        };

        let started_at = self.clock.now();
        let deadline = started_at.saturating_add_ms(timeout_ms);

        match conn
            .call::<ActionExecuteParams, ActionExecuteResult>(
                Waist2Method::ActionExecute,
                params,
                timeout_ms,
                self.clock.as_ref(),
            )
            .await
        {
            Ok(exec_res) => {
                if let Some(receipt) = exec_res.receipt {
                    self.settle_and_submit(&action.action_id, receipt).await;
                    return;
                }
                if !exec_res.accepted {
                    let receipt = make_terminal_receipt(
                        action.action_id.clone(),
                        action.capability_id.clone(),
                        action.h_act.clone(),
                        ReceiptOutcome::Failed,
                        Some("action_rejected".to_owned()),
                        "body returned accepted=false without receipt".to_owned(),
                        TerminationReason::Normal,
                        self.clock.now(),
                    );
                    self.settle_and_submit(&action.action_id, receipt).await;
                    return;
                }

                // Async action accepted: wait for `action/receipt`, crash, or `T_act` timeout.
                loop {
                    // Enable before checking settlement (lost-wakeup race:
                    // a receipt settling between check and poll of a fresh
                    // `notified()` would park this loop until the far-future
                    // virtual-clock deadline — the intermittent suite hang).
                    let notified = settled_notify.notified();
                    tokio::pin!(notified);
                    let _ = notified.as_mut().enable();
                    if self.settlement.is_settled(&action.action_id) {
                        return;
                    }
                    tokio::select! {
                        biased;
                        _ = notified => {
                            if self.settlement.is_settled(&action.action_id) {
                                return;
                            }
                        }
                        _ = self.clock.sleep_until(deadline) => {
                            if let Some(r) = self.settlement.try_settle_timeout(&action, timeout_ms, self.clock.now()) {
                                self.diagnostics.log(
                                    self.clock.now(),
                                    LogLevel::Warn,
                                    "gateway.action",
                                    &format!("action '{}' timed out after {}ms on body '{}'", action.action_id, timeout_ms, body_id),
                                );
                                self.submit_receipt_tagged(
                                    Input::Receipt(r),
                                    soul_id.map(str::to_owned),
                                    &format!("failed to submit timeout receipt for action '{}'", action.action_id),
                                )
                                .await;
                            }
                            return;
                        }
                    }
                }
            }
            Err(BodyRpcError::Timeout { .. }) => {
                if let Some(r) =
                    self.settlement
                        .try_settle_timeout(&action, timeout_ms, self.clock.now())
                {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.action",
                        &format!(
                            "action '{}' execute RPC timed out after {}ms on body '{}'",
                            action.action_id, timeout_ms, body_id
                        ),
                    );
                    self.submit_receipt_tagged(
                        Input::Receipt(r),
                        soul_id.map(str::to_owned),
                        &format!(
                            "failed to submit execute-timeout receipt for action '{}'",
                            action.action_id
                        ),
                    )
                    .await;
                }
            }
            Err(BodyRpcError::Disconnected) | Err(BodyRpcError::Transport(_)) => {
                self.handle_body_disconnect_async(
                    &body_id,
                    "body disconnected during action/execute",
                )
                .await;
            }
            Err(BodyRpcError::Protocol(werr)) => {
                let outcome = if werr.code == -32001 {
                    ReceiptOutcome::Refused
                } else {
                    ReceiptOutcome::Failed
                };
                let receipt = make_terminal_receipt(
                    action.action_id.clone(),
                    action.capability_id.clone(),
                    action.h_act.clone(),
                    outcome,
                    werr.data.map(|d| d.symbol),
                    werr.message,
                    TerminationReason::Normal,
                    self.clock.now(),
                );
                self.settle_and_submit(&action.action_id, receipt).await;
            }
            Err(BodyRpcError::Serialization(detail)) => {
                let receipt = make_terminal_receipt(
                    action.action_id.clone(),
                    action.capability_id.clone(),
                    action.h_act.clone(),
                    ReceiptOutcome::Failed,
                    Some("ERR_SERIALIZATION".to_owned()),
                    detail,
                    TerminationReason::Normal,
                    self.clock.now(),
                );
                self.settle_and_submit(&action.action_id, receipt).await;
            }
        }
    }

    async fn settle_and_submit(&self, action_id: &ActionId, receipt: Receipt) {
        if std::env::var_os("MH_TRACE_AWAITS").is_some() {
            eprintln!("[trace-await] settle_and_submit action={action_id}");
        }
        let soul_id = self.settlement.pending_soul(action_id);
        if let SettlementOutcome::SettledFirst(r) = self.settlement.try_settle(action_id, receipt) {
            self.submit_receipt_tagged(
                Input::Receipt(r),
                soul_id,
                &format!("failed to submit settled receipt for action '{action_id}'"),
            )
            .await;
        }
    }

    /// Submits a receipt tagged with its origin soul when dispatch carried
    /// one (settlement-recorded, never wire/index-derived); untagged receipts
    /// keep the legacy ingress retag path.
    async fn submit_receipt_tagged(
        &self,
        input: Input,
        soul_id: Option<String>,
        context: &str,
    ) -> bool {
        const INGRESS_SUBMIT_MAX_RETRIES: usize = 10;
        const INGRESS_SUBMIT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(5);
        match self
            .ingress
            .submit_with_retry_for_soul(
                soul_id,
                input,
                INGRESS_SUBMIT_MAX_RETRIES,
                INGRESS_SUBMIT_RETRY_DELAY,
            )
            .await
        {
            Ok(_) => true,
            Err(err) => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Error,
                    "gateway.receipt",
                    &format!("{context}: {err}"),
                );
                false
            }
        }
    }

    async fn submit_reliable(&self, input: Input, component: &str, context: &str) -> bool {
        const INGRESS_SUBMIT_MAX_RETRIES: usize = 10;
        const INGRESS_SUBMIT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(5);
        match self
            .ingress
            .submit_with_retry(
                input,
                INGRESS_SUBMIT_MAX_RETRIES,
                INGRESS_SUBMIT_RETRY_DELAY,
            )
            .await
        {
            Ok(_) => true,
            Err(err) => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Error,
                    component,
                    &format!("{context}: {err}"),
                );
                false
            }
        }
    }

    /// Dispatches a generic [`CAPABILITY_APPROVAL_PROMPT`] (`"approval.prompt"`) action to the
    /// adapter owning `prompt_place` if and only if that adapter declared `"approval.prompt"` in
    /// `body/discover`.
    ///
    /// Returns `Ok(false)` cleanly when no body owns `prompt_place` or the owning body does not
    /// declare `"approval.prompt"` (so callers fall back to CLI/text prompts), and `Ok(true)` when
    /// the adapter accepted the prompt dispatch.
    pub async fn dispatch_approval_prompt(
        &self,
        prompt_place: &PlaceId,
        audience: monoharness_protocol::Audience,
        req: &ApprovalPromptRequest,
    ) -> Result<bool, BodyRpcError> {
        let target_conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            st.place_to_body
                .get(prompt_place)
                .and_then(|bid| st.bodies.get(bid))
                .cloned()
        };
        let Some(conn) = target_conn else {
            return Ok(false);
        };
        let declares_prompt = conn
            .capabilities()
            .iter()
            .any(|cap| cap.id.as_str() == CAPABILITY_APPROVAL_PROMPT);
        if !declares_prompt {
            return Ok(false);
        }

        let payload_bytes =
            serde_json::to_vec(req).map_err(|e| BodyRpcError::Serialization(e.to_string()))?;
        let timeout_ms = self.action_timeout_ms.max(1);
        let params = ActionExecuteParams {
            headers: Waist2Headers::new(format!("approval-prompt-{}", req.action_id)),
            action_id: ActionId::new(format!("approval-prompt:{}", req.action_id)),
            capability_id: CapabilityId::new(CAPABILITY_APPROVAL_PROMPT),
            places: vec![prompt_place.clone()],
            audience,
            payload: monoharness_protocol::OpaquePayload::from_bytes(payload_bytes),
            timeout_ms: Some(timeout_ms),
            h_act: Some(req.h_act.clone()),
        };

        let res: ActionExecuteResult = conn
            .call(
                Waist2Method::ActionExecute,
                params,
                timeout_ms,
                self.clock.as_ref(),
            )
            .await?;
        Ok(res.accepted)
    }

    /// Sends `action/cancel` to the body owning `places.first()` when Core cancels an action.
    pub async fn cancel_action_on_body(
        &self,
        action_id: ActionId,
        place: Option<&PlaceId>,
        reason: Option<String>,
    ) -> Result<ActionCancelResult, BodyRpcError> {
        let target_conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            place
                .and_then(|p| st.place_to_body.get(p))
                .and_then(|bid| st.bodies.get(bid))
                .cloned()
        };
        let Some(conn) = target_conn else {
            return Err(BodyRpcError::Disconnected);
        };
        conn.call(
            Waist2Method::ActionCancel,
            ActionCancelParams {
                headers: Waist2Headers::new(format!("cancel-{action_id}")),
                action_id,
                reason,
            },
            self.hook_timeout_ms,
            self.clock.as_ref(),
        )
        .await
    }

    /// Queries crash-recovery state (`state/query`) on a connected body (`<= 5000 ms`).
    pub async fn query_body_state(
        &self,
        body_id: &BodyId,
        action_id: ActionId,
    ) -> Result<StateQueryResult, BodyRpcError> {
        let conn = self
            .inner
            .lock_unpoisoned("router lock")
            .bodies
            .get(body_id)
            .cloned()
            .ok_or(BodyRpcError::Disconnected)?;
        conn.call(
            Waist2Method::StateQuery,
            StateQueryParams {
                headers: Waist2Headers::new(format!("query-{action_id}")),
                action_id,
            },
            5_000,
            self.clock.as_ref(),
        )
        .await
    }

    /// Gracefully shuts down all connected bodies and reaps any spawned child processes.
    pub async fn shutdown_all(&self, grace_ms: u64) {
        let conns: Vec<BodyConnection> = self
            .inner
            .lock_unpoisoned("router lock")
            .bodies
            .values()
            .cloned()
            .collect();
        for conn in conns {
            conn.shutdown(
                Some("gateway_shutdown".to_owned()),
                grace_ms,
                self.clock.as_ref(),
            )
            .await;
        }
        let mut children: Vec<Child> = {
            let mut st = self.inner.lock_unpoisoned("router lock");
            st.bodies.clear();
            st.place_to_body.clear();
            std::mem::take(&mut st.children)
        };
        for child in &mut children {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

fn generate_run_nonce() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        u64::from_le_bytes(bytes)
    } else {
        static FALLBACK: AtomicU64 = AtomicU64::new(1);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        nanos ^ FALLBACK.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
    }
}

fn serialize_err_response(rpc_id: Option<RpcId>, code: i32, message: &str) -> Option<String> {
    serde_json::to_string(&Waist2Response::<Value>::err(
        rpc_id,
        Waist2Error {
            code,
            message: message.to_owned(),
            data: None,
        },
    ))
    .ok()
}

/// Constructs a terminal/unknown [`Receipt`]; `Unknown` receipts omit progress and delivered units.
#[allow(clippy::too_many_arguments)]
fn make_terminal_receipt(
    action_id: ActionId,
    capability_id: CapabilityId,
    h_act: Option<monoharness_protocol::HAct>,
    outcome: ReceiptOutcome,
    reason_code: Option<String>,
    detail: String,
    termination_reason: TerminationReason,
    timestamp_ms: Time,
) -> Receipt {
    let (progress, delivered_units) = if outcome == ReceiptOutcome::Unknown {
        (None, None)
    } else {
        (Some(0.0), Some(0))
    };
    Receipt {
        action_id,
        capability_id,
        outcome,
        reason_code,
        detail: Some(detail),
        termination_reason: Some(termination_reason),
        progress,
        delivered_units,
        h_act,
        timestamp_ms,
    }
}
