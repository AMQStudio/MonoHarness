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

use monoharness_core::{Input, OpenAction};
use monoharness_protocol::{
    Action, ActionCancelParams, ActionCancelResult, ActionExecuteParams, ActionExecuteResult,
    ActionId, ActionReceiptParams, ActionReceiptResult, ApprovalResolveParams,
    ApprovalResolveResult, BlobGetParams, BlobPutParams, BodyDiscoverParams, BodyDiscoverResult,
    BodyHeartbeatParams, BodyHeartbeatResult, BodyId, BodyState, BodyStatus,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityId, MAX_INLINE_ATTACHMENT_BYTES,
    PerceptEmitParams, PerceptEmitResult, PlaceId, Receipt, ReceiptOutcome, RpcId,
    StateQueryParams, StateQueryResult, StateQueryStatus, TerminationReason, Time, Waist2Error,
    Waist2Headers, Waist2Method, Waist2Request, Waist2Response, check_version, sort_capabilities,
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
mod connect;
mod display;
pub(crate) mod hooks;
mod inbound;
mod turnstile;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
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

/// How long a body has to say what became of an action after a restart.
const RESTART_ANSWER_MS: u64 = 5_000;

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

/// Guarantees that every dispatched `ActionId` settles in Core AT MOST ONCE (`receipt_cardinality == 1`):
/// settling removes the in-flight entry, so a later receipt finds nothing to settle.
#[derive(Debug, Clone, Default)]
pub struct ActionSettlementTracker {
    pending: Arc<Mutex<BTreeMap<ActionId, PendingActionEntry>>>,
    /// Actions whose dispatch task has not reached a body yet; `true` once withdrawn.
    queued: Arc<Mutex<BTreeMap<ActionId, bool>>>,
}

impl ActionSettlementTracker {
    /// Creates an empty [`ActionSettlementTracker`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Announces an action before its dispatch task runs, so [`Self::withdraw`] can stop it.
    fn queue(&self, action_id: &ActionId) {
        self.queued
            .lock_unpoisoned("queued actions lock")
            .insert(action_id.clone(), false);
    }

    /// Forgets an announced action. `true` when it never reached a body and was not withdrawn.
    fn unqueue(&self, action_id: &ActionId) -> bool {
        self.queued
            .lock_unpoisoned("queued actions lock")
            .remove(action_id)
            == Some(false)
    }

    /// Gives up on an action that Core settled itself: one still queued is never sent, and a
    /// receipt that arrives later finds nothing to settle. Returns the body running it, if any.
    fn withdraw(&self, action_id: &ActionId) -> Option<BodyId> {
        // Same order as `register_pending`, so an action cannot slip from queued to in-flight
        // unseen.
        let mut queued = self.queued.lock_unpoisoned("queued actions lock");
        if let Some(withdrawn) = queued.get_mut(action_id) {
            *withdrawn = true;
        }
        let mut entry = self
            .pending
            .lock_unpoisoned("settlement lock")
            .remove(action_id)?;
        drop(queued);
        if let Some(guard) = entry.cue_guard.take() {
            guard.finish();
        }
        entry.settled_notify.notify_waiters();
        Some(entry.body_id)
    }

    /// Registers an outbound action as in-flight and returns a [`Notify`] signalled upon
    /// settlement, or `None` when the action was withdrawn before it got here.
    pub fn register_pending(
        &self,
        action: &Action,
        body_id: BodyId,
        soul_id: Option<String>,
        cue_guard: Option<WaitCueGuard>,
    ) -> Option<Arc<Notify>> {
        self.register(
            action.action_id.clone(),
            action.capability_id.clone(),
            action.h_act.clone(),
            body_id,
            soul_id,
            cue_guard,
        )
    }

    fn register(
        &self,
        action_id: ActionId,
        capability_id: CapabilityId,
        h_act: Option<monoharness_protocol::HAct>,
        body_id: BodyId,
        soul_id: Option<String>,
        cue_guard: Option<WaitCueGuard>,
    ) -> Option<Arc<Notify>> {
        let mut queued = self.queued.lock_unpoisoned("queued actions lock");
        if queued.remove(&action_id) == Some(true) {
            return None;
        }
        let notify = Arc::new(Notify::new());
        self.pending.lock_unpoisoned("settlement lock").insert(
            action_id,
            PendingActionEntry {
                body_id,
                capability_id,
                h_act,
                soul_id,
                cue_guard,
                settled_notify: Arc::clone(&notify),
            },
        );
        Some(notify)
    }

    /// Attempts to settle `action_id` with `receipt`. Only the first settlement succeeds;
    /// duplicate or post-timeout receipts return [`SettlementOutcome::AlreadySettledOrUnknown`].
    pub fn try_settle(&self, action_id: &ActionId, receipt: Receipt) -> SettlementOutcome {
        let Some(mut entry) = self
            .pending
            .lock_unpoisoned("settlement lock")
            .remove(action_id)
        else {
            return SettlementOutcome::AlreadySettledOrUnknown;
        };
        if let Some(guard) = entry.cue_guard.take() {
            guard.finish();
        }
        entry.settled_notify.notify_waiters();
        SettlementOutcome::SettledFirst(receipt)
    }

    /// Returns `true` while `action_id` is dispatched and not settled.
    #[must_use]
    pub fn is_pending(&self, action_id: &ActionId) -> bool {
        self.pending
            .lock_unpoisoned("settlement lock")
            .contains_key(action_id)
    }

    /// Origin soul recorded for an in-flight action, if dispatch carried one.
    pub fn pending_soul(&self, action_id: &ActionId) -> Option<String> {
        self.pending
            .lock_unpoisoned("settlement lock")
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
        let mut pending = self.pending.lock_unpoisoned("settlement lock");
        let target_ids: Vec<ActionId> = pending
            .iter()
            .filter(|(_, entry)| &entry.body_id == body_id)
            .map(|(id, _)| id.clone())
            .collect();

        let mut receipts = Vec::with_capacity(target_ids.len());
        for action_id in target_ids {
            if let Some(mut entry) = pending.remove(&action_id) {
                if let Some(guard) = entry.cue_guard.take() {
                    guard.finish();
                }
                let receipt = make_terminal_receipt(
                    action_id,
                    entry.capability_id,
                    entry.h_act,
                    ReceiptOutcome::Unknown,
                    Some("ERR_BODY_CRASHED".to_owned()),
                    reason.to_owned(),
                    TerminationReason::Normal,
                    now,
                );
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

/// How a connected body's `chat.speak` capability expects `reply_to_message_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyToKind {
    String,
    Integer,
}

pub(crate) fn reply_to_kind_of(desc: &CapabilityDescriptor) -> Option<ReplyToKind> {
    if let Some(prop) = desc
        .parameters
        .as_ref()
        .and_then(|p| p.pointer("/properties/reply_to_message_id"))
    {
        return Some(match prop.get("type").and_then(serde_json::Value::as_str) {
            Some("integer" | "number") => ReplyToKind::Integer,
            _ => ReplyToKind::String,
        });
    }
    let d = desc.description.as_str();
    if d.contains("\"reply_to_message_id\"?: int") || d.contains("\"reply_to_message_id\": int") {
        Some(ReplyToKind::Integer)
    } else if d.contains("reply_to_message_id") {
        Some(ReplyToKind::String)
    } else {
        None
    }
}

/// Live handle to a connected Waist-2 body over NDJSON transport.
#[derive(Clone)]
pub struct BodyConnection {
    body_id: BodyId,
    run_nonce: u64,
    places: Vec<PlaceId>,
    capabilities: Vec<CapabilityDescriptor>,
    /// The plugin takes several requests at once.
    concurrent: bool,
    /// Per capability, the JSON pointer to what it works on in its payload.
    resources: BTreeMap<String, String>,
    outbound_tx: mpsc::Sender<String>,
    close_writer: tokio::sync::watch::Sender<bool>,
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

    async fn send_and_await(
        &self,
        id_num: i64,
        line: String,
        timeout_ms: u64,
        clock: &dyn Clock,
    ) -> Result<Value, BodyRpcError> {
        let (tx, rx) = oneshot::channel();
        self.pending_rpcs
            .lock_unpoisoned("pending_rpcs lock")
            .insert(RpcKey::Int(id_num), tx);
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
        res.map_err(BodyRpcError::Protocol)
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
        let req = Waist2Request::new(Some(RpcId::Int(id_num)), method, params);
        let line =
            serde_json::to_string(&req).map_err(|e| BodyRpcError::Serialization(e.to_string()))?;
        let val = self.send_and_await(id_num, line, timeout_ms, clock).await?;
        serde_json::from_value::<R>(val).map_err(|e| BodyRpcError::Serialization(e.to_string()))
    }

    /// Sends an arbitrary JSON-RPC request (such as host `event/notify`) and awaits its response.
    pub async fn call_method(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
        clock: &dyn Clock,
    ) -> Result<Value, BodyRpcError> {
        if !self.is_alive() {
            return Err(BodyRpcError::Disconnected);
        }
        let id_num = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id_num,
            "method": method,
            "params": params,
        });
        let line = serde_json::to_string(&frame)
            .map_err(|e| BodyRpcError::Serialization(e.to_string()))?;
        self.send_and_await(id_num, line, timeout_ms, clock).await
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
        let _ = self.close_writer.send(true);
    }
}

pub(crate) type PluginActivator = Arc<
    dyn Fn(Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>
        + Send
        + Sync,
>;

/// Gateway registry routing `PlaceId -> BodyConnection` and dispatching bounded actions.
#[derive(Clone)]
pub struct BodyRouter {
    inner: Arc<Mutex<RouterState>>,
    /// Starts stopped plugins on demand: one per assistant, and one (`None`) for shared plugins.
    activators: Arc<RwLock<BTreeMap<Option<String>, PluginActivator>>>,
    settlement: ActionSettlementTracker,
    turnstile: turnstile::Turnstile,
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
    lost_plugins: tokio::sync::broadcast::Sender<crate::supervisor::LostPlugin>,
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

/// For whom an action is carried out.
#[derive(Debug, Clone)]
pub struct OnBehalf {
    pub person: monoharness_protocol::ActorId,
    /// The assistant whose things it looks at, when that is not the one that asked.
    pub holder: Option<String>,
}

/// Kernel-verified caller provenance for one dispatched action (never taken from model payload).
#[derive(Debug, Clone)]
pub(crate) struct ActionProvenance {
    pub taint: monoharness_protocol::Taint,
    pub origin_actor: monoharness_protocol::ActorId,
    pub soul_id: String,
    pub place: String,
    pub turn_id: Option<String>,
    pub from_person_turn: bool,
    /// Another assistant started the turn and passes on what the owner wants.
    pub is_handed_for_owner: bool,
}

/// Kernel-verified origin of a dispatched action, used to route and bound
/// `bg_job_completed` percepts regardless of client/model-supplied fields.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct BackgroundOrigin {
    body_id: BodyId,
    action_id: ActionId,
    #[serde(default)]
    soul_id: Option<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    audience: Vec<String>,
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
    approval_warnings: Recent<String>,
    action_provenance: Recent<ActionProvenance>,
    /// What the manifest of a connected plugin says about its capabilities.
    manifest_capabilities: BTreeMap<BodyId, BTreeMap<String, crate::plugins::PluginCapabilityMeta>>,
    body_visual_metadata: BTreeMap<BodyId, crate::plugins::PluginVisualMetadata>,
    attested_oob_bodies: BTreeSet<BodyId>,
    action_hooks: crate::waist2::hooks::ActionHooks,
    /// The plugins that are switched on and linked, also while one of them is down for a moment.
    switched_on: BTreeSet<crate::waist2::hooks::PluginInstance>,
    /// Bodies asked to shut down on purpose: their disconnect is logged as a stop, not a crash.
    stopping: BTreeSet<BodyId>,
    children: Vec<Child>,
    background_origins: VecDeque<BackgroundOrigin>,
    /// Optional persistence path so background completion correlation survives a
    /// gateway/server restart while the plugin job is still running.
    background_origins_path: Option<std::path::PathBuf>,
    /// Group or channel places seen from connected apps (including non-standard place ids).
    group_places: BTreeSet<String>,
    /// Private-chat `(body_id, raw_account_id)` senders seen per place.
    place_senders: BTreeMap<String, Vec<(BodyId, String)>>,
    /// The plugin each body belongs to.
    body_plugins: BTreeMap<BodyId, String>,
    /// What each body calls its actions' place when no context is set, by language.
    context_defaults: BTreeMap<BodyId, BTreeMap<String, String>>,
    contexts: crate::plugin_context::PluginContexts,
    looks: crate::plugin_looks::PluginLooks,
    archive: Option<Arc<crate::app_archive::AppArchive>>,
    /// Files of old messages that an assistant was shown: what it calls them, and the assistant,
    /// place and id of the message.
    old_files: BTreeMap<String, [String; 3]>,
    /// Who weighs what nobody in a group addressed to an assistant.
    unaddressed: Option<mpsc::UnboundedSender<Unaddressed>>,
}

/// How a receipt begins when the words of an assistant certainly reached nobody.
pub(crate) const NOT_SENT: &str = "nothing was sent";
/// What an assistant reads when it wrote in a chat whose app is away.
pub(crate) const APP_AWAY: &str = "nothing was sent: the app of this chat is not connected";

/// Whether an action puts something into a chat of a connected app. Only that app can do it; any
/// other one would take the words and nobody would read them.
fn is_said(capability_id: &CapabilityId, places: &[PlaceId]) -> bool {
    capability_id.as_str().starts_with("chat.")
        && (places.first()).is_some_and(|p| crate::concierge::chats::is_connected_app(p.as_str()))
}

/// Whether one of `places` belongs to the app of `conn`: `wa:dm:62…` to the one with `wa:…` places.
fn has_app_of(conn: &BodyConnection, places: &[PlaceId]) -> bool {
    let app = |place: &PlaceId| place.as_str().split(':').next().map(str::to_owned);
    places
        .iter()
        .any(|place| conn.places.iter().any(|own| app(own) == app(place)))
}

/// How many actions have a note; some are never asked for, because the action was refused.
const KEPT_NOTES: usize = 2_000;

/// Notes about actions, of which the oldest go when there are too many.
struct Recent<T> {
    notes: BTreeMap<ActionId, T>,
    order: std::collections::VecDeque<ActionId>,
}

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Self {
            notes: BTreeMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }
}

impl<T> Recent<T> {
    fn insert(&mut self, action: ActionId, note: T, most: usize) {
        self.order.push_back(action.clone());
        self.notes.insert(action, note);
        while self.order.len() > most {
            if let Some(oldest) = self.order.pop_front() {
                self.notes.remove(&oldest);
            }
        }
    }

    fn get(&self, action: &ActionId) -> Option<&T> {
        self.notes.get(action)
    }

    fn remove(&mut self, action: &ActionId) -> Option<T> {
        self.notes.remove(action)
    }
}

/// How `soul` is at `place`: by its own app where it has that app, and else by the app that has the
/// place. Two assistants can be in one chat, each with an account of its own; while the account of
/// one is away, the other's does not speak for it.
fn conn_at<'a>(
    st: &'a RouterState,
    soul: Option<&str>,
    place: &'a PlaceId,
) -> Option<&'a BodyConnection> {
    own_apps_at(st, soul, place)
        .max_by_key(|conn| conn.places.contains(place))
        .or_else(|| {
            if has_app_switched_on(st, soul, place) {
                return None;
            }
            let hears = (st.place_to_body.get(place)).and_then(|body| st.bodies.get(body));
            // Nobody wrote there since the start: the main assistant's app is the usual one.
            hears.or_else(|| own_apps_at(st, None, place).next())
        })
}

/// Whether an app is connected by which `soul` can write to the chat `place`. Without one of its own
/// it writes with that of the main assistant, and that one, which looks after the others, with any.
fn can_speak_at(st: &RouterState, soul: &str, place: &PlaceId) -> bool {
    let is_main = soul == crate::souls::DEFAULT_SOUL_ID;
    own_apps_at(st, Some(soul), place).next().is_some()
        || (!has_app_switched_on(st, Some(soul), place)
            && st.bodies.values().any(|conn| {
                conn.is_alive()
                    && has_app_of(conn, std::slice::from_ref(place))
                    && (is_main || !st.body_soul.contains_key(&conn.body_id))
            }))
}

/// Whether `soul` has a linked app that the chat `place` belongs to, connected or not.
fn has_app_switched_on(st: &RouterState, soul: Option<&str>, place: &PlaceId) -> bool {
    if !crate::concierge::chats::is_connected_app(place.as_str()) {
        return false;
    }
    let app = place.as_str().split(':').next().unwrap_or_default();
    let of_soul = soul.filter(|soul| *soul != crate::souls::DEFAULT_SOUL_ID);
    st.looks.of_app(app).is_some_and(|plugin| {
        let instance = (plugin.to_owned(), of_soul.map(str::to_owned));
        st.switched_on.contains(&instance)
    })
}

/// The own app of `soul` that carries out `action` in a chat of that app.
fn own_app_for<'a>(
    st: &'a RouterState,
    soul: Option<&str>,
    action: &'a Action,
) -> Option<&'a BodyConnection> {
    let is_chat = |place: &&PlaceId| crate::concierge::chats::is_connected_app(place.as_str());
    action.places.iter().filter(is_chat).find_map(|place| {
        own_apps_at(st, soul, place)
            .filter(|conn| conn.capability(action).is_some())
            .max_by_key(|conn| conn.places.contains(place))
    })
}

/// The connected apps of `soul` that `place` can belong to.
fn own_apps_at<'a>(
    st: &'a RouterState,
    soul: Option<&str>,
    place: &'a PlaceId,
) -> impl Iterator<Item = &'a BodyConnection> {
    let main = crate::souls::DEFAULT_SOUL_ID;
    let soul = soul.unwrap_or(main).to_owned();
    st.bodies.values().filter(move |conn| {
        let holder = st.body_soul.get(&conn.body_id).map_or(main, String::as_str);
        // Only the chats of an app are known by how their ids begin; `web:…` is everybody's.
        let is_there = match crate::concierge::chats::is_connected_app(place.as_str()) {
            true => has_app_of(conn, std::slice::from_ref(place)),
            false => conn.places.contains(place),
        };
        holder == soul && conn.is_alive() && is_there
    })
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

/// Lets `body_id` speak for `place`, or tells whose place it is. Two assistants can have the same
/// app, each with its own account, and so be in the same chat. A body of another plugin that did
/// not declare the place is refused: it would take the chat over.
fn claim_place(st: &mut RouterState, body_id: &BodyId, place: &PlaceId) -> Result<(), BodyId> {
    let knows_place =
        |st: &RouterState| (st.bodies.get(body_id)).is_some_and(|conn| conn.places.contains(place));
    if let Some(owner) = st.place_to_body.get(place) {
        let plugin = st.body_plugins.get(body_id);
        let is_same_app = plugin.is_some() && plugin == st.body_plugins.get(owner);
        if owner != body_id && !is_same_app && !knows_place(st) {
            return Err(owner.clone());
        }
    } else {
        st.place_to_body.insert(place.clone(), body_id.clone());
    }
    if !knows_place(st)
        && let Some(conn) = st.bodies.get_mut(body_id)
    {
        conn.places.push(place.clone());
    }
    Ok(())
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

fn plugin_of<'a>(st: &'a RouterState, capability_id: &str) -> Option<&'a str> {
    let offers = |conn: &BodyConnection| {
        let mut capabilities = conn.capabilities().iter();
        capabilities.any(|c| c.id.as_str() == capability_id)
    };
    st.body_plugins
        .iter()
        .find(|(body, _)| st.bodies.get(*body).is_some_and(offers))
        .map(|(_, plugin)| plugin.as_str())
}

/// Headers of a call; the context of the conversation travels in `_meta.context`.
fn call_headers(
    key: String,
    context: Option<crate::plugin_context::PluginContext>,
) -> Waist2Headers {
    let mut headers = Waist2Headers::new(key);
    let shown =
        context.map(|c| serde_json::json!({ "id": c.id, "value": c.value, "set_by": c.set_by }));
    if let Some(meta) = shown.and_then(|c| serde_json::from_value(c).ok()) {
        headers.meta.insert("context".to_owned(), meta);
    }
    headers
}

fn persist_background_origins(st: &RouterState) {
    let Some(path) = &st.background_origins_path else {
        return;
    };
    let Ok(json) = serde_json::to_string(&st.background_origins) else {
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

/// A message that names nobody, with the assistant that its app is linked to; `None` is the main one.
pub(crate) type Unaddressed = (
    Option<String>,
    monoharness_protocol::Percept,
    Option<tokio::sync::oneshot::Sender<Result<crate::TurnOutcome, crate::GatewayError>>>,
);

/// Receipts settled for a crashed/disconnected body with their origin souls.
type CrashedSettlements = Vec<(Receipt, Option<String>)>;

/// Parses the soul binding recorded in a per-soul instance body id `"{plugin}@{soul}"`.
pub(crate) fn soul_binding_of(body_id: &BodyId) -> Option<String> {
    let raw = body_id.as_str();
    let (plugin, soul) = raw.split_once('@')?;
    if plugin.is_empty() || soul.is_empty() || soul.contains('@') {
        return None;
    }
    Some(soul.to_owned())
}

/// Metadata about a connected body/app used to resolve accounts without hardcoding plugin ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownApp {
    pub body_id: BodyId,
    pub plugin_id: Option<String>,
    pub display_name: Option<String>,
    pub soul_id: Option<String>,
    pub schemes: Vec<String>,
    pub is_messaging: bool,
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
            activators: Arc::default(),
            settlement: ActionSettlementTracker::new(),
            turnstile: turnstile::Turnstile::default(),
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
            lost_plugins: tokio::sync::broadcast::channel(16).0,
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

    /// Installs what starts the stopped plugins of `soul_id` (`None`: the shared ones) when an
    /// action needs one.
    pub(crate) fn set_activator(&self, soul_id: Option<String>, activator: PluginActivator) {
        self.activators
            .write_unpoisoned("router activators lock")
            .insert(soul_id, activator);
    }

    /// Enables persistence of background-origin correlation records at `path` and
    /// loads any entries saved before a restart.
    pub fn set_background_origins_path(&self, path: std::path::PathBuf) {
        let mut st = self.inner.lock_unpoisoned("router lock");
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(loaded) = serde_json::from_str::<Vec<BackgroundOrigin>>(&raw)
        {
            for origin in loaded {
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

    /// Reads what plugins attached to conversations from `path` and keeps it there.
    pub(crate) fn open_contexts(&self, path: std::path::PathBuf) {
        self.inner.lock_unpoisoned("router lock").contexts =
            crate::plugin_context::PluginContexts::open(path);
    }

    /// Reads the names and logos of plugins from `path` and keeps them there.
    pub(crate) fn open_looks(&self, path: std::path::PathBuf) {
        self.inner.lock_unpoisoned("router lock").looks =
            crate::plugin_looks::PluginLooks::open(path);
    }

    /// The keys that a plugin named only as missing.
    pub(crate) fn keys_asked_for(&self, plugin_id: &str) -> BTreeSet<String> {
        let state = self.inner.lock_unpoisoned("router lock");
        let look = state.looks.of(plugin_id);
        look.map(|look| look.keys.clone()).unwrap_or_default()
    }

    /// Claims the subset of `names` not already claimed by any other plugin.
    pub(crate) fn claim_keys_asked_for(
        &self,
        plugin_id: &str,
        names: BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut state = self.inner.lock_unpoisoned("router lock");
        let taken = state.looks.keys_claimed_by_others(plugin_id);
        let allowed: BTreeSet<String> = names.difference(&taken).cloned().collect();
        if !allowed.is_empty() {
            state.looks.remember_keys(plugin_id, allowed.clone());
        }
        allowed
    }

    /// The name and logo that a plugin declared when it last ran.
    pub(crate) fn plugin_look(&self, plugin_id: &str) -> Option<crate::plugin_looks::PluginLook> {
        let state = self.inner.lock_unpoisoned("router lock");
        state.looks.of(plugin_id).cloned()
    }

    pub(crate) fn remember_plugin_look(
        &self,
        plugin_id: &str,
        look: crate::plugin_looks::PluginLook,
    ) {
        let mut state = self.inner.lock_unpoisoned("router lock");
        state.looks.remember(plugin_id, look);
    }

    #[cfg(test)]
    pub(crate) fn note_external_app_for_test(&self, plugin_id: &str, app: &str) {
        let mut state = self.inner.lock_unpoisoned("router lock");
        state.looks.remember(
            plugin_id,
            crate::plugin_looks::PluginLook {
                app: Some(app.to_owned()),
                ..Default::default()
            },
        );
        state.switched_on.insert((plugin_id.to_owned(), None));
    }

    /// Keeps the settings that plugin `plugin_id` has, so that they have names before it first runs.
    pub(crate) fn remember_plugin_settings(&self, plugin_id: &str, schema: &serde_json::Value) {
        let mut state = self.inner.lock_unpoisoned("router lock");
        state.looks.remember_settings(plugin_id, schema);
    }

    /// Connected apps that stop working from now on.
    #[must_use]
    pub fn lost_plugins(&self) -> tokio::sync::broadcast::Receiver<crate::supervisor::LostPlugin> {
        self.lost_plugins.subscribe()
    }

    pub(crate) fn report_lost_plugin(&self, lost: crate::supervisor::LostPlugin) {
        let _ = self.lost_plugins.send(lost);
    }

    /// Hands what apps bring without an addressee to the receiver, which passes it on.
    pub(crate) fn take_unaddressed(&self) -> mpsc::UnboundedReceiver<Unaddressed> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.inner.lock_unpoisoned("router lock").unaddressed = Some(tx);
        rx
    }

    pub(crate) fn set_archive(&self, archive: Arc<crate::app_archive::AppArchive>) {
        self.inner.lock_unpoisoned("router lock").archive = Some(archive);
    }

    /// What was written in connected apps before they were connected.
    #[must_use]
    pub fn archive(&self) -> Option<Arc<crate::app_archive::AppArchive>> {
        self.inner.lock_unpoisoned("router lock").archive.clone()
    }

    /// The contexts of the conversation `place`, by plugin.
    #[must_use]
    pub fn contexts_at(
        &self,
        place: &str,
    ) -> BTreeMap<String, crate::plugin_context::PluginContext> {
        self.inner.lock_unpoisoned("router lock").contexts.at(place)
    }

    /// Sets or removes the context of `plugin` in the conversation `place`.
    pub fn set_context(
        &self,
        plugin: &str,
        place: &str,
        context: Option<crate::plugin_context::PluginContext>,
    ) -> std::io::Result<()> {
        let mut st = self.inner.lock_unpoisoned("router lock");
        st.contexts.set(plugin, place, context)
    }

    /// Gives the conversation `to` the contexts of `from`.
    pub fn copy_contexts(&self, from: &str, to: &str) -> std::io::Result<()> {
        let mut st = self.inner.lock_unpoisoned("router lock");
        let contexts = st.contexts.at(from);
        st.contexts.replace(to, contexts)
    }

    /// Removes everything attached to a conversation that is deleted.
    pub fn forget_contexts(&self, place: &str) -> std::io::Result<()> {
        let mut st = self.inner.lock_unpoisoned("router lock");
        st.contexts.replace(place, BTreeMap::new())
    }

    /// The plugin that offers `capability_id`.
    #[must_use]
    pub fn plugin_of(&self, capability_id: &str) -> Option<String> {
        let st = self.inner.lock_unpoisoned("router lock");
        plugin_of(&st, capability_id).map(str::to_owned)
    }

    pub(crate) fn attach_context(&self, action: &mut Action, conversation: Option<&PlaceId>) {
        let st = self.inner.lock_unpoisoned("router lock");
        let plugin = plugin_of(&st, action.capability_id.as_str());
        st.contexts.attach(action, plugin, conversation);
    }

    pub(crate) fn has_current_context(&self, action: &Action) -> bool {
        let st = self.inner.lock_unpoisoned("router lock");
        let plugin = plugin_of(&st, action.capability_id.as_str());
        st.contexts.is_current(action, plugin)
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
    pub fn apply_config(&self, config: crate::config::PolicySections<'_>) {
        if let Some(identity) = &self.seams.identity {
            identity.reload_persons(config.persons);
        }
        self.set_command_context(CommandContext::from_config(config));
    }

    /// Whether `place` is a chat of a messaging app through which `soul` speaks, also while that app
    /// is down for a moment (excluding local CLI/TUI terminal places that render errors natively).
    #[must_use]
    pub(crate) fn is_external_chat_place(&self, soul: Option<&str>, place: &PlaceId) -> bool {
        let p = place.as_str();
        if p.starts_with("cli:")
            || p.starts_with("tui:")
            || p.starts_with("core:")
            || p == "unknown"
        {
            return false;
        }
        // Before anybody wrote there, only the id of the chat tells whose app it belongs to.
        let app = Some(place)
            .filter(|place| crate::concierge::chats::is_connected_app(place.as_str()))
            .and_then(|place| self.body_at(soul, place));
        let st = self.inner.lock_unpoisoned("router lock");
        let conn = app.map_or_else(|| conn_at(&st, soul, place), |body| st.bodies.get(&body));
        let Some(conn) = conn else {
            let is_down = |soul| has_app_switched_on(&st, soul, place);
            return is_down(soul) || is_down(None);
        };
        let speaks =
            |c: &CapabilityDescriptor| c.flags.pin_static_core || c.id.as_str() == "chat.speak";
        conn.is_alive() && conn.capabilities().iter().any(speaks)
    }

    /// Sends `text` of `soul` to `actor` at `place` through its app there, bypassing the core
    /// (no model call, no event). Used for gateway-answered slash commands and failure/refusal notices.
    pub(crate) fn spawn_direct_reply(
        &self,
        soul: Option<&str>,
        place: PlaceId,
        actor: monoharness_protocol::ActorId,
        text: String,
    ) {
        let conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            conn_at(&st, soul, &place).cloned()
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
    /// to the app by which `soul` is at `place`, if that adapter declares `chat.typing`.
    pub(crate) fn spawn_typing_cue(&self, soul: Option<&str>, place: PlaceId, composing: bool) {
        let conn = conn_at(&self.inner.lock_unpoisoned("router lock"), soul, &place).cloned();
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

    /// Whether what `soul` says with `action` can arrive: the app it speaks with in that chat is
    /// connected. True for all that is not said in a chat.
    pub(crate) fn can_be_said(&self, action: &Action, soul: &str) -> bool {
        let st = self.inner.lock_unpoisoned("router lock");
        !is_said(&action.capability_id, &action.places)
            || (action.places.iter()).any(|place| can_speak_at(&st, soul, place))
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

    /// Whether `soul` has an app connected that `place` belongs to.
    #[must_use]
    pub fn has_app_at(&self, soul: Option<&str>, place: &PlaceId) -> bool {
        let st = self.inner.lock_unpoisoned("router lock");
        own_apps_at(&st, soul, place).next().is_some()
    }

    /// The body by which `soul` is at `place`, if one is connected.
    #[must_use]
    pub fn body_at(&self, soul: Option<&str>, place: &PlaceId) -> Option<BodyId> {
        {
            let st = self.inner.lock_unpoisoned("router lock");
            if let Some(conn) = conn_at(&st, soul, place) {
                return Some(conn.body_id.clone());
            }
            if has_app_switched_on(&st, soul, place) {
                return None;
            }
        }
        self.body_of_place_or_prefix(place)
    }

    /// The plugin whose app `place` belongs to, also while it is stopped.
    #[must_use]
    pub fn plugin_of_app(&self, place: &PlaceId) -> Option<String> {
        let app = place.as_str().split(':').next()?;
        let st = self.inner.lock_unpoisoned("router lock");
        st.looks.of_app(app).map(ToOwned::to_owned)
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

    /// Records a place as a multi-person group or channel chat.
    pub(crate) fn note_group_place(&self, place: &str) {
        self.inner
            .lock_unpoisoned("router lock")
            .group_places
            .insert(place.to_owned());
    }

    /// Snapshot of known group/channel places seen on connected apps.
    #[must_use]
    pub(crate) fn group_places_snapshot(&self) -> BTreeSet<String> {
        self.inner
            .lock_unpoisoned("router lock")
            .group_places
            .clone()
    }

    /// Snapshot of private-chat `(body_id, raw_account_id)` senders seen per place.
    #[must_use]
    pub(crate) fn place_senders_snapshot(&self) -> BTreeMap<String, Vec<(BodyId, String)>> {
        self.inner
            .lock_unpoisoned("router lock")
            .place_senders
            .clone()
    }

    /// Returns the wired identity resolver seam, if any.
    #[must_use]
    pub(crate) fn identity_seam(&self) -> Option<Arc<crate::identity::IdentityResolver>> {
        self.seams.identity.clone()
    }

    /// Returns metadata for all currently connected bodies, sorted by body id.
    #[must_use]
    pub fn known_apps(&self) -> Vec<KnownApp> {
        let st = self.inner.lock_unpoisoned("router lock");
        st.bodies
            .values()
            .map(|conn| {
                let mut schemes = Vec::new();
                for place in &conn.places {
                    if let Some((prefix, _)) = place.as_str().split_once(':')
                        && crate::concierge::chats::is_connected_app(&format!("{prefix}:"))
                        && !schemes.iter().any(|s: &String| s == prefix)
                    {
                        schemes.push(prefix.to_owned());
                    }
                }
                let is_messaging = !schemes.is_empty()
                    || conn
                        .capabilities()
                        .iter()
                        .any(|c| c.id.as_str() == "chat.speak");
                let plugin_id = st.body_plugins.get(&conn.body_id).cloned();
                let look_name = plugin_id
                    .as_deref()
                    .and_then(|pid| st.looks.of(pid))
                    .and_then(|l| l.name.clone());
                let display_name = st
                    .body_display_names
                    .get(&conn.body_id)
                    .cloned()
                    .or(look_name);
                KnownApp {
                    body_id: conn.body_id.clone(),
                    plugin_id,
                    display_name,
                    soul_id: st.body_soul.get(&conn.body_id).cloned(),
                    schemes,
                    is_messaging,
                }
            })
            .collect()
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

    /// Reads the arguments of `action` the way its tool declares them. Asked before the owner is,
    /// who can put nothing right in a call. The words of a message are no arguments.
    pub(crate) fn fit_arguments(&self, action: &mut Action) -> Result<(), String> {
        let id = &action.capability_id;
        if id.as_str() == "chat.speak" {
            return Ok(());
        }
        let offered = {
            let st = self.inner.lock_unpoisoned("router lock");
            let mut all = st.bodies.values().flat_map(|conn| conn.capabilities());
            all.find(|c| c.id == *id).map(|c| c.parameters.clone())
        };
        // What no app offers, the core runs. An app that declares nothing reads the call itself.
        let declared = offered.unwrap_or_else(|| crate::provider::declared_parameters(id.as_str()));
        if let Some(schema) = declared
            && let Some(fitted) = crate::arguments::fit(&schema, action.payload.as_bytes())?
        {
            action.payload = monoharness_protocol::OpaquePayload::from_bytes(fitted);
        }
        Ok(())
    }

    /// How to describe an action of `capability_id` to a person.
    #[must_use]
    pub fn capability_text(&self, capability_id: &str) -> crate::capabilities::CapabilityText {
        let st = self.inner.lock_unpoisoned("router lock");
        let offered = st.bodies.iter().find_map(|(body, conn)| {
            let offers = |c: &&CapabilityDescriptor| c.id.as_str() == capability_id;
            Some((body, conn.capabilities().iter().find(offers)?.flags.kind))
        });
        let manifest = offered.and_then(|(body, _)| {
            let declared = st.manifest_capabilities.get(body)?;
            declared.get(capability_id).cloned()
        });
        let context_default = offered
            .and_then(|(body, _)| st.context_defaults.get(body))
            .cloned()
            .unwrap_or_default();
        let advertised_label =
            offered.and_then(|(body, _)| st.body_capability_labels.get(body)?.get(capability_id));
        crate::capabilities::CapabilityText::new(
            capability_id,
            offered.and_then(|(_, kind)| kind),
            advertised_label.map(String::as_str),
            manifest.unwrap_or_default(),
            context_default,
        )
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
                        existing.flags = existing.flags.combined_with(cap.flags);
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

    #[cfg(unix)]
    pub(crate) async fn connect_unix_socket(
        &self,
        path: &Path,
        expected_body_id: Option<BodyId>,
        plugin_id: &str,
    ) -> Result<BodyId, BodyRpcError> {
        let stream = UnixStream::connect(path).await.map_err(|e| {
            BodyRpcError::Transport(format!("failed to connect '{}': {e}", path.display()))
        })?;
        let (read_half, write_half) = stream.into_split();
        let plugin = Some(plugin_id);
        self.connect_ndjson_stream_for_soul(read_half, write_half, expected_body_id, None, plugin)
            .await
    }

    /// Non-Unix stub: Unix-domain-socket transport is unavailable here.
    #[cfg(not(unix))]
    pub(crate) async fn connect_unix_socket(
        &self,
        path: &Path,
        _expected_body_id: Option<BodyId>,
        _plugin_id: &str,
    ) -> Result<BodyId, BodyRpcError> {
        Err(BodyRpcError::Transport(format!(
            "unix socket transport unavailable on this platform: {}",
            path.display()
        )))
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
    /// settling in Core AT MOST ONCE under `action_timeout_ms`. The body gets `turn_id` as
    /// `_meta.task_id`, and in `_meta.person` whose things the action is about.
    pub fn spawn_dispatch_action(
        &self,
        action: Action,
        soul_id: Option<String>,
        turn_id: Option<String>,
        on_behalf: Option<OnBehalf>,
    ) {
        self.spawn_dispatch_action_in_place(action, soul_id, turn_id, None, on_behalf);
    }

    /// Like [`Self::spawn_dispatch_action`], also carrying the verified conversation `place`
    /// so bodies and background completions never trust model-supplied origin fields.
    pub fn spawn_dispatch_action_in_place(
        &self,
        action: Action,
        soul_id: Option<String>,
        turn_id: Option<String>,
        origin_place: Option<String>,
        on_behalf: Option<OnBehalf>,
    ) {
        let router = self.clone();
        let action_id = action.action_id.clone();
        self.settlement.queue(&action_id);
        let holder = on_behalf.as_ref().and_then(|on| on.holder.as_deref());
        let ticket = self.enter(&action, holder.or(soul_id.as_deref()));
        tokio::spawn(async move {
            router
                .dispatch_in_turn(
                    action,
                    soul_id.as_deref(),
                    turn_id,
                    origin_place,
                    on_behalf,
                    ticket,
                )
                .await;
            router.settlement.unqueue(&action_id);
        });
    }

    /// Stops an action that Core cancelled: its late receipts are ignored from now on and the
    /// body that ran it gets `action/cancel`. Returns at once; a body that does not answer only
    /// costs a log line.
    pub fn spawn_cancel_action(&self, action_id: ActionId) {
        let running_on = self.settlement.withdraw(&action_id);
        let conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            running_on
                .as_ref()
                .or_else(|| {
                    // Settled, but it left a background job on this body.
                    st.background_origins
                        .iter()
                        .rev()
                        .find(|o| o.action_id == action_id)
                        .map(|o| &o.body_id)
                })
                .and_then(|body_id| st.bodies.get(body_id))
                .cloned()
        };
        let Some(conn) = conn else {
            return;
        };
        let router = self.clone();
        tokio::spawn(async move {
            let result: Result<ActionCancelResult, _> = conn
                .call(
                    Waist2Method::ActionCancel,
                    ActionCancelParams {
                        headers: Waist2Headers::new(format!("cancel-{action_id}")),
                        action_id: action_id.clone(),
                        reason: Some("cancelled".to_owned()),
                    },
                    router.hook_timeout_ms,
                    router.clock.as_ref(),
                )
                .await;
            if let Err(err) = result {
                router.diagnostics.log(
                    router.clock.now(),
                    LogLevel::Warn,
                    "gateway.action",
                    &format!(
                        "body '{}' did not confirm the cancel of action '{action_id}': {err}",
                        conn.body_id()
                    ),
                );
            }
        });
    }

    /// Settles `action` as refused before any body sees it.
    async fn refuse_action(
        &self,
        action: &Action,
        code: &str,
        detail: String,
        soul_id: Option<&str>,
    ) {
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
        self.submit_receipt_tagged(
            Input::Receipt(receipt),
            soul_id.map(str::to_owned),
            &format!(
                "failed to submit refusal receipt for action '{}'",
                action.action_id
            ),
        )
        .await;
    }

    /// Finds out what became of `actions` that were running when the previous process stopped,
    /// and submits one final receipt for each, in their order. No action is sent again.
    pub fn spawn_ask_outcome(&self, actions: Vec<OpenAction>, soul_id: String) {
        for action in &actions {
            self.settlement.queue(&action.action_id);
        }
        let router = self.clone();
        tokio::spawn(async move {
            let answers: Vec<_> = actions
                .into_iter()
                .map(|action| {
                    let (router, soul_id) = (router.clone(), soul_id.clone());
                    tokio::spawn(async move { router.outcome_of(action, &soul_id).await })
                })
                .collect();
            for answer in answers {
                let Ok(receipt) = answer.await else { continue };
                let action_id = receipt.action_id.clone();
                if router.settlement.unqueue(&action_id) {
                    let context = format!("failed to submit the outcome of action '{action_id}'");
                    router
                        .submit_receipt_tagged(
                            Input::Receipt(receipt),
                            Some(soul_id.clone()),
                            &context,
                        )
                        .await;
                } else {
                    router.settle_and_submit(&action_id, receipt).await;
                }
            }
        });
    }

    /// Asks the bodies that offer the capability of `action` what became of it. A body that is
    /// not connected yet, or still runs the action, has [`RESTART_ANSWER_MS`] to give a result.
    async fn outcome_of(&self, action: OpenAction, soul_id: &str) -> Receipt {
        const POLL_MS: u64 = 100;
        let deadline = self.clock.now().saturating_add_ms(RESTART_ANSWER_MS);
        let bodies = loop {
            let bodies = self.bodies_offering(&action, soul_id);
            if !bodies.is_empty() || self.clock.now() >= deadline {
                break bodies;
            }
            let next = self.clock.now().saturating_add_ms(POLL_MS);
            self.clock.sleep_until(next).await;
        };
        // The app of a chat keeps what it began, so what it does not know never left.
        let mut never_left = is_said(&action.capability_id, &action.places) && !bodies.is_empty();
        for (n, body_id) in bodies.into_iter().enumerate() {
            // Stop, a crash of the body and the body's own late receipt all settle it as usual.
            if n > 0 && !self.settlement.is_pending(&action.action_id) {
                break;
            }
            let Some(settled) = self.settlement.register(
                action.action_id.clone(),
                action.capability_id.clone(),
                None,
                body_id.clone(),
                Some(soul_id.to_owned()),
                None,
            ) else {
                break;
            };
            let answer = self
                .query_body_state(&body_id, action.action_id.clone())
                .await;
            match answer.map(|a| a.status) {
                Ok(StateQueryStatus::Terminal { receipt })
                    if receipt.action_id == action.action_id && receipt.validate().is_ok() =>
                {
                    return Receipt {
                        capability_id: action.capability_id,
                        ..receipt
                    };
                }
                Ok(StateQueryStatus::InFlight { .. }) => {
                    let notified = settled.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self.settlement.is_pending(&action.action_id) {
                        tokio::select! {
                            () = notified => {}
                            () = self.clock.sleep_until(deadline) => {}
                        }
                    }
                    never_left = false;
                    break;
                }
                Ok(StateQueryStatus::Unknown) => {}
                _ => never_left = false,
            }
        }
        let (outcome, detail) = if never_left {
            (
                ReceiptOutcome::Failed,
                format!("{NOT_SENT}: the process restarted before the app of this chat took it"),
            )
        } else {
            (
                ReceiptOutcome::Unknown,
                "the process restarted while this action ran; it may or may not have happened"
                    .to_owned(),
            )
        };
        make_terminal_receipt(
            action.action_id,
            action.capability_id,
            None,
            outcome,
            Some(monoharness_core::OUTCOME_LOST_IN_RESTART.to_owned()),
            detail,
            TerminationReason::Normal,
            self.clock.now(),
        )
    }

    /// Live bodies that may have run `action` for `soul_id`.
    fn bodies_offering(&self, action: &OpenAction, soul_id: &str) -> Vec<BodyId> {
        let st = self.inner.lock_unpoisoned("router lock");
        st.bodies
            .iter()
            .filter(|(id, conn)| {
                conn.is_alive()
                    && (conn.capabilities().iter()).any(|c| c.id == action.capability_id)
                    && (!is_said(&action.capability_id, &action.places)
                        || has_app_of(conn, &action.places))
                    && st.body_soul.get(*id).is_none_or(|bound| bound == soul_id)
            })
            .map(|(id, _)| id.clone())
            .collect()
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
        // No soul means the default soul: a body bound to another soul is never a fallback,
        // so a request without `soul_id` cannot reach another soul's workspace.
        let soul_id = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let st = self.inner.lock_unpoisoned("router lock");
        let mut bound: Option<(BodyConnection, Vec<PlaceId>)> = None;
        let mut unbound: Option<(BodyConnection, Vec<PlaceId>)> = None;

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
            match st.body_soul.get(&conn.body_id) {
                Some(b) if b.as_str() == soul_id => {
                    if bound.is_none() {
                        bound = Some((conn.clone(), places));
                    }
                }
                Some(_) => {
                    // Bound to a different soul; do not route across souls.
                }
                None => {
                    if unbound.is_none() {
                        unbound = Some((conn.clone(), places));
                    }
                }
            }
        }
        bound.or(unbound)
    }

    /// Records an approval preflight warning (e.g. non-restorable oversized file) for an action.
    pub fn record_approval_warning(&self, action_id: &ActionId, warning: String) {
        self.inner
            .lock_unpoisoned("router lock")
            .approval_warnings
            .insert(action_id.clone(), warning, KEPT_NOTES);
    }

    /// Reads any approval preflight warning stored for `action_id`.
    #[must_use]
    pub fn approval_warning(&self, action_id: &str) -> Option<String> {
        self.inner
            .lock_unpoisoned("router lock")
            .approval_warnings
            .get(&ActionId::new(action_id))
            .cloned()
    }

    /// Records kernel-verified provenance for a dispatched action (consumed by in-process bodies).
    pub(crate) fn record_action_provenance(&self, action_id: ActionId, prov: ActionProvenance) {
        self.inner
            .lock_unpoisoned("router lock")
            .action_provenance
            .insert(action_id, prov, KEPT_NOTES);
    }

    /// Pops kernel-verified provenance for `action_id` inside an in-process body handler.
    pub(crate) fn take_action_provenance(&self, action_id: &ActionId) -> Option<ActionProvenance> {
        self.inner
            .lock_unpoisoned("router lock")
            .action_provenance
            .remove(action_id)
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
    /// The call carries `_meta.from = "view"`: a person asked for it, not the model.
    /// Returns `Ok(None)` when no connected body advertises `capability_id` (fail-closed).
    pub async fn invoke_capability(
        &self,
        capability_id: &str,
        payload: Value,
        audience: monoharness_protocol::Audience,
        soul_id: Option<&str>,
        conversation: Option<&str>,
    ) -> Result<Option<Receipt>, BodyRpcError> {
        let context = conversation.and_then(|place| {
            let st = self.inner.lock_unpoisoned("router lock");
            let plugin = plugin_of(&st, capability_id)?;
            st.contexts.get(plugin, place).cloned()
        });
        let Some((conn, places)) = self.find_live_capability_body(capability_id, soul_id) else {
            return Ok(None);
        };
        self.dispatch_direct_on_conn(conn, places, capability_id, payload, audience, context)
            .await
    }

    /// Invokes a manifest-declared internal capability (not advertised in model tool schemas)
    /// directly on the live connected body matching `body_id` (preferring soul-bound instance).
    pub async fn invoke_internal_on_body(
        &self,
        body_id: &str,
        capability_id: &str,
        payload: Value,
        audience: monoharness_protocol::Audience,
        soul_id: Option<&str>,
    ) -> Result<Option<Receipt>, BodyRpcError> {
        let target_soul = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let found = {
            let st = self.inner.lock_unpoisoned("router lock");
            let mut bound: Option<(BodyConnection, Vec<PlaceId>)> = None;
            let mut unbound: Option<(BodyConnection, Vec<PlaceId>)> = None;
            for conn in st.bodies.values() {
                if !conn.is_alive() {
                    continue;
                }
                let bid = conn.body_id().as_str();
                if bid != body_id && !bid.starts_with(&format!("{body_id}@")) {
                    continue;
                }
                let places = if let Some(first) = conn.places().first() {
                    vec![first.clone()]
                } else {
                    vec![PlaceId::new("gateway:capability")]
                };
                match st.body_soul.get(&conn.body_id) {
                    Some(b) if b.as_str() == target_soul => {
                        if bound.is_none() {
                            bound = Some((conn.clone(), places));
                        }
                    }
                    Some(_) => {}
                    None => {
                        if unbound.is_none() {
                            unbound = Some((conn.clone(), places));
                        }
                    }
                }
            }
            bound.or(unbound)
        };
        let Some((conn, places)) = found else {
            return Ok(None);
        };
        self.dispatch_direct_on_conn(conn, places, capability_id, payload, audience, None)
            .await
    }

    fn find_body_for_place(
        &self,
        soul_id: Option<&str>,
        place: &PlaceId,
        capability_id: &str,
    ) -> Option<(BodyConnection, Vec<PlaceId>)> {
        let cap_id = CapabilityId::new(capability_id);
        let ns_sys = place
            .as_str()
            .split(':')
            .next()
            .map(|ns| format!("{ns}:system"));
        let st = self.inner.lock_unpoisoned("router lock");
        let supports = |conn: &BodyConnection| {
            conn.is_alive() && conn.capabilities().iter().any(|c| c.id == cap_id)
        };
        let soul_ok = |conn: &BodyConnection| match soul_id {
            None => true,
            Some(s) => st
                .body_soul
                .get(&conn.body_id)
                .is_none_or(|bound| bound.as_str() == s),
        };
        let mut bound_exact: Option<BodyConnection> = None;
        let mut unbound_exact: Option<BodyConnection> = None;
        for conn in st.bodies.values() {
            if !supports(conn) || !soul_ok(conn) || !conn.places.iter().any(|p| p == place) {
                continue;
            }
            match st.body_soul.get(&conn.body_id) {
                Some(b) if soul_id == Some(b.as_str()) => bound_exact = Some(conn.clone()),
                Some(_) => {}
                None => {
                    if unbound_exact.is_none() {
                        unbound_exact = Some(conn.clone());
                    }
                }
            }
        }
        if let Some(conn) = bound_exact.or(unbound_exact) {
            return Some((conn, vec![place.clone()]));
        }
        let sys_place = ns_sys?;
        let mut matches = st.bodies.values().filter(|conn| {
            supports(conn) && soul_ok(conn) && conn.places.iter().any(|p| p.as_str() == sys_place)
        });
        let first = matches.next().cloned();
        if first.is_some() && matches.next().is_none() {
            return first.map(|conn| (conn, vec![place.clone()]));
        }
        None
    }

    /// Returns `true` when a live connected body owns `place` (or its namespace) and declares
    /// `chat.speak`. Plugin-agnostic: relies only on Waist-2 capability & place declarations.
    #[must_use]
    pub fn can_reply_to_place(&self, soul_id: Option<&str>, place: &PlaceId) -> bool {
        self.find_body_for_place(soul_id, place, "chat.speak")
            .is_some()
    }

    /// Returns how the body serving `chat.speak` at `place` accepts `reply_to_message_id`,
    /// or `None` when it does not declare quote-reply support.
    #[must_use]
    pub fn reply_to_kind(&self, soul_id: Option<&str>, place: &PlaceId) -> Option<ReplyToKind> {
        let (conn, _) = self.find_body_for_place(soul_id, place, "chat.speak")?;
        let desc = conn
            .capabilities()
            .iter()
            .find(|c| c.id.as_str() == "chat.speak")?;
        reply_to_kind_of(desc)
    }

    /// Sends a plain-text `chat.speak` message directly to the live connected body that owns
    /// `place`, returning its settled [`Receipt`] (`Ok(None)` when no live body owns `place`).
    pub async fn send_chat_speak_to_place(
        &self,
        place: &PlaceId,
        text: &str,
        audience: monoharness_protocol::Audience,
        soul_id: Option<&str>,
    ) -> Result<Option<Receipt>, BodyRpcError> {
        let Some((conn, places)) = self.find_body_for_place(soul_id, place, "chat.speak") else {
            return Ok(None);
        };
        let context = {
            let st = self.inner.lock_unpoisoned("router lock");
            plugin_of(&st, "chat.speak")
                .and_then(|plugin| st.contexts.get(plugin, place.as_str()).cloned())
        };
        self.dispatch_raw_on_conn(
            conn,
            places,
            "chat.speak",
            monoharness_protocol::OpaquePayload::from_bytes(text.as_bytes()),
            audience,
            context,
        )
        .await
    }

    async fn dispatch_direct_on_conn(
        &self,
        conn: BodyConnection,
        places: Vec<PlaceId>,
        capability_id: &str,
        payload: Value,
        audience: monoharness_protocol::Audience,
        context: Option<crate::plugin_context::PluginContext>,
    ) -> Result<Option<Receipt>, BodyRpcError> {
        let payload_bytes =
            serde_json::to_vec(&payload).map_err(|e| BodyRpcError::Serialization(e.to_string()))?;
        self.dispatch_raw_on_conn(
            conn,
            places,
            capability_id,
            monoharness_protocol::OpaquePayload::from_bytes(payload_bytes),
            audience,
            context,
        )
        .await
    }

    async fn dispatch_raw_on_conn(
        &self,
        conn: BodyConnection,
        places: Vec<PlaceId>,
        capability_id: &str,
        payload: monoharness_protocol::OpaquePayload,
        audience: monoharness_protocol::Audience,
        context: Option<crate::plugin_context::PluginContext>,
    ) -> Result<Option<Receipt>, BodyRpcError> {
        let n = self
            .next_capability_invoke_seq
            .fetch_add(1, Ordering::SeqCst);
        let id = format!("gwcap-{:016x}-{n}", self.run_nonce);
        let action_id = ActionId::new(id.clone());
        let timeout_ms = self.action_timeout_ms.max(1);

        let (tx, rx) = oneshot::channel();
        self.direct_waiters
            .lock_unpoisoned("direct waiters lock")
            .insert(action_id.clone(), (conn.body_id().clone(), tx));

        let params = ActionExecuteParams {
            headers: {
                let mut headers = call_headers(format!("exec-{id}"), context);
                let view = monoharness_protocol::MetaValue::String("view".to_owned());
                headers.meta.insert("from".to_owned(), view);
                headers
            },
            action_id: action_id.clone(),
            capability_id: CapabilityId::new(capability_id),
            places,
            audience,
            payload,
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
    pub async fn dispatch_action_for_soul(&self, action: Action, soul_id: Option<&str>) {
        let ticket = self.enter(&action, soul_id);
        self.dispatch_in_turn(action, soul_id, None, None, None, ticket)
            .await;
    }

    async fn dispatch_in_turn(
        &self,
        mut action: Action,
        soul_id: Option<&str>,
        turn_id: Option<String>,
        origin_place: Option<String>,
        on_behalf: Option<OnBehalf>,
        mut ticket: turnstile::Ticket,
    ) {
        // Hooks of other plugins, and the plugin's own arguments, never contain it.
        let context = crate::plugin_context::detach(&mut action.payload);
        if let Some(reason) = self.stopped_by_hook(&action, soul_id).await {
            self.refuse_action(&action, "plugin_hook_denied", reason, soul_id)
                .await;
            return;
        }
        // The plugin is chosen after the wait: it may have stopped meanwhile.
        ticket.ready().await;
        let primary_place = action.places.first().cloned();
        let mut effective_places = action.places.clone();
        // Whose plugins run it. The result still goes to the assistant that asked.
        let holder = (on_behalf.as_ref().and_then(|on| on.holder.clone()))
            .or_else(|| soul_id.map(str::to_owned));
        let holder = holder.as_deref();
        let is_for_owner = self
            .command_ctx
            .read_unpoisoned("command ctx lock")
            .owner
            .as_ref()
            == Some(action.origin_actor.actor_id());
        let find_target = |effective_places: &mut Vec<PlaceId>| {
            let st = self.inner.lock_unpoisoned("router lock");
            let body_supports = |conn: &BodyConnection| {
                conn.is_alive()
                    && conn
                        .capabilities()
                        .iter()
                        .any(|c| c.id == action.capability_id)
            };
            let is_own = |conn: &BodyConnection| match holder {
                None => true,
                Some(s) => st
                    .body_soul
                    .get(&conn.body_id)
                    .is_none_or(|bound| bound.as_str() == s),
            };
            // The main assistant looks after the others: what the owner has it say to a chat of an
            // app that only another assistant has goes out there.
            let speaks_for_another = is_said(&action.capability_id, &action.places)
                && is_for_owner
                && holder.is_none_or(|soul| soul == crate::souls::DEFAULT_SOUL_ID)
                && !(st.bodies.values()).any(|conn| {
                    body_supports(conn) && is_own(conn) && has_app_of(conn, &action.places)
                });
            // While the own app is away, nobody else's account speaks for this assistant.
            let is_away = (action.places.iter()).any(|p| has_app_switched_on(&st, holder, p));
            let soul_ok = |conn: &BodyConnection| {
                (speaks_for_another || is_own(conn))
                    && !(is_away && has_app_of(conn, &action.places))
            };
            let own_app = own_app_for(&st, holder, &action).cloned();
            let place_match = own_app.or_else(|| {
                action.places.iter().find_map(|p| {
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
                            Some(b) if holder == Some(b.as_str()) => {
                                bound = Some(conn.clone());
                            }
                            Some(_) if !speaks_for_another => {}
                            _ => {
                                if unbound.is_none() {
                                    unbound = Some(conn.clone());
                                }
                            }
                        }
                    }
                    bound.or(unbound)
                })
            });
            if let Some(conn) = place_match {
                (Some(conn), None)
            } else {
                // Fall back to a unique connected capability provider declaring this capability.
                let providers: Vec<BodyConnection> = st
                    .bodies
                    .values()
                    .filter(|conn| body_supports(conn) && soul_ok(conn))
                    .filter(|conn| {
                        !is_said(&action.capability_id, &action.places)
                            || has_app_of(conn, &action.places)
                    })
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
                    if namespace_match.is_none() && providers.len() != 1 && holder.is_some() {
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
                        *effective_places = cap.places.clone();
                    }
                    (Some(conn), None)
                } else if providers.is_empty() && is_said(&action.capability_id, &action.places) {
                    (None, Some(("ERR_APP_NOT_CONNECTED", APP_AWAY.to_owned())))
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
        let (mut target_conn, mut refusal_reason) = find_target(&mut effective_places);
        if target_conn.is_none() {
            let activators: Vec<PluginActivator> = {
                let all = self.activators.read_unpoisoned("router activators lock");
                let own = holder.and_then(|id| all.get(&Some(id.to_owned())));
                own.into_iter().chain(all.get(&None)).cloned().collect()
            };
            if !activators.is_empty() {
                let mut events = vec![format!("on_capability:{}", action.capability_id.as_str())];
                for p in &action.places {
                    events.push(format!("on_place:{}", p.as_str()));
                }
                for activate in activators {
                    if activate(events.clone()).await {
                        (target_conn, refusal_reason) = find_target(&mut effective_places);
                    }
                    if target_conn.is_some() {
                        break;
                    }
                }
            }
        }

        let Some(conn) = target_conn else {
            let (code, detail) = refusal_reason.unwrap_or_else(|| {
                (
                    "ERR_UNKNOWN_PLACE",
                    "no connected body owns target place".to_owned(),
                )
            });
            self.refuse_action(&action, code, detail, soul_id).await;
            return;
        };

        let body_id = conn.body_id().clone();
        let origin_place_clean = origin_place
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty());
        {
            // Record the authenticated body, soul, conversation place, and audience
            // for every dispatched action so background completions correlate and stay
            // confined to the originating conversation (never client/model-supplied).
            let mut state = self.inner.lock_unpoisoned("router lock");
            let origin = BackgroundOrigin {
                body_id: body_id.clone(),
                action_id: action.action_id.clone(),
                soul_id: soul_id.map(str::to_owned),
                place: origin_place_clean.clone(),
                audience: action
                    .audience
                    .members
                    .iter()
                    .map(|a| a.as_str().to_owned())
                    .collect(),
            };
            if !state.background_origins.contains(&origin) {
                state.background_origins.push_back(origin);
                if state.background_origins.len() > 1024 {
                    state.background_origins.pop_front();
                }
                persist_background_origins(&state);
            }
        }
        let timeout_ms = crate::concierge::time_limit_ms(action.capability_id.as_str())
            .unwrap_or(self.action_timeout_ms)
            .max(1);

        let cue_guard = spawn_wait_cue_monitor(
            Arc::clone(&self.clock),
            self.cues.clone(),
            action.action_id.to_string(),
            soul_id.map(str::to_owned),
            primary_place,
            self.working_cue_ms,
            self.progress_note_ms,
        );
        let Some(settled_notify) = self.settlement.register_pending(
            &action,
            body_id.clone(),
            soul_id.map(str::to_owned),
            Some(cue_guard),
        ) else {
            return;
        };

        let mut headers = call_headers(format!("exec-{}", action.action_id), context);
        if let Some(turn_id) = turn_id {
            let turn_id = monoharness_protocol::MetaValue::String(turn_id);
            headers.meta.insert("task_id".to_owned(), turn_id);
        }
        if let Some(sid) = soul_id.filter(|s| !s.trim().is_empty()) {
            headers.meta.insert(
                "soul_id".to_owned(),
                monoharness_protocol::MetaValue::String(sid.to_owned()),
            );
        }
        if let Some(place) = origin_place_clean {
            headers.meta.insert(
                "conversation_place".to_owned(),
                monoharness_protocol::MetaValue::String(place),
            );
        }
        if let Some(on) = on_behalf {
            let person = monoharness_protocol::MetaValue::String(on.person.as_str().to_owned());
            headers.meta.insert("person".to_owned(), person);
        }
        let params = ActionExecuteParams {
            headers,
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

        let answer = conn
            .call::<ActionExecuteParams, ActionExecuteResult>(
                Waist2Method::ActionExecute,
                params,
                timeout_ms,
                self.clock.as_ref(),
            )
            .await;
        ticket.answered();
        match answer {
            Ok(exec_res) => {
                if let Some(receipt) = exec_res.receipt {
                    // Core would leave this action open and wait for its result forever.
                    let receipt = if receipt.action_id == action.action_id {
                        receipt
                    } else {
                        make_terminal_receipt(
                            action.action_id.clone(),
                            action.capability_id.clone(),
                            action.h_act.clone(),
                            ReceiptOutcome::Unknown,
                            Some("receipt_of_another_action".to_owned()),
                            "body answered with the receipt of another action".to_owned(),
                            TerminationReason::Normal,
                            self.clock.now(),
                        )
                    };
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
                    if !self.settlement.is_pending(&action.action_id) {
                        return;
                    }
                    tokio::select! {
                        biased;
                        _ = notified => {
                            if !self.settlement.is_pending(&action.action_id) {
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
        mut input: Input,
        soul_id: Option<String>,
        context: &str,
    ) -> bool {
        const INGRESS_SUBMIT_MAX_RETRIES: usize = 10;
        const INGRESS_SUBMIT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(5);
        if let Input::Receipt(receipt) = &mut input {
            let dropped = display::check_display(receipt);
            if dropped > 0 {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.receipt",
                    &format!(
                        "{dropped} display item(s) of '{}' are not valid and are not shown",
                        receipt.capability_id
                    ),
                );
            }
        }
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
        soul: Option<&str>,
        prompt_place: &PlaceId,
        audience: monoharness_protocol::Audience,
        req: &ApprovalPromptRequest,
    ) -> Result<bool, BodyRpcError> {
        let target_conn = {
            let st = self.inner.lock_unpoisoned("router lock");
            conn_at(&st, soul, prompt_place).cloned()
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

    /// Asks a connected body what it knows of an action (`state/query`).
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
                // A body replays its answer to a key it has seen: every process asks anew.
                headers: Waist2Headers::new(format!("query-{:016x}-{action_id}", self.run_nonce)),
                action_id,
            },
            RESTART_ANSWER_MS,
            self.clock.as_ref(),
        )
        .await
    }

    /// A name under which a tool can open the file of `message`, which is from before its app was
    /// connected. `None` when nothing was sent with it.
    pub(crate) fn name_old_file(&self, message: &crate::app_archive::Archived) -> Option<String> {
        let said: Value = serde_json::from_str(&message.payload).ok()?;
        let id = said["message_id"]
            .as_str()
            .filter(|_| said["type"] == "media")?;
        let of = [message.soul.clone(), message.place.clone(), id.to_owned()];
        let mut st = self.inner.lock_unpoisoned("router lock");
        if let Some((name, _)) = st.old_files.iter().find(|(_, known)| **known == of) {
            return Some(name.clone());
        }
        let name = format!(
            "old:{:016x}{:016x}",
            generate_run_nonce(),
            generate_run_nonce()
        );
        st.old_files.insert(name.clone(), of);
        Some(name)
    }

    /// The app that has the file of the old message `id`, and what it calls the file. The error is a
    /// code.
    pub fn old_file(
        &self,
        soul: &str,
        place: &str,
        id: &str,
    ) -> Result<(BodyId, String), &'static str> {
        let archive = self.archive().ok_or("message_not_found")?;
        let message = archive
            .message(soul, place, id)
            .ok_or("message_not_found")?;
        let holder = Some(soul).filter(|soul| !soul.is_empty());
        // Only the account that got the message can fetch what belongs to it.
        let at = PlaceId::new(place);
        let body = (self.body_at(holder, &at)).filter(|_| self.has_app_at(holder, &at));
        let body = body.ok_or("plugin_unavailable")?;
        let read = |old: &crate::app_archive::Archived| -> Value {
            serde_json::from_str(&old.payload).unwrap_or_default()
        };
        let next = archive.next(&message).map(|next| {
            let said = read(&next);
            serde_json::json!({ "id": said["message_id"], "from_me": said["from_me"] == true, "at_ms": next.at_ms })
        });
        let said = read(&message);
        let file = serde_json::json!({ "place": place, "id": id, "from_me": said["from_me"] == true, "phone": said["sender_phone"], "next": next });
        Ok((body, format!("message:{file}")))
    }

    /// Fetches a blob from a connected body via Waist-2 `blob/get`, returning the raw JSON result
    /// so callers can read `BlobGetResult` fields and optional `content_type`/`mime_type`/`mime`.
    pub async fn get_body_blob(
        &self,
        body_id: &BodyId,
        blob_ref: &str,
    ) -> Result<Value, BodyRpcError> {
        let conn = self
            .inner
            .lock_unpoisoned("router lock")
            .bodies
            .get(body_id)
            .cloned()
            .ok_or(BodyRpcError::Disconnected)?;
        conn.call(
            Waist2Method::BlobGet,
            BlobGetParams {
                headers: Waist2Headers::new(format!(
                    "blob-get-{}-{}",
                    body_id.as_str(),
                    self.clock.now().as_millis()
                )),
                blob_ref: blob_ref.to_owned(),
                expected_sha256: None,
            },
            // A file of an old message comes from the person's phone.
            if blob_ref.starts_with("message:") {
                75_000
            } else {
                15_000
            },
            self.clock.as_ref(),
        )
        .await
    }

    /// Sends a host lifecycle event (`event/notify`) to a connected body with a bounded timeout.
    pub async fn notify_body_event(
        &self,
        body_id: &BodyId,
        event: &str,
        payload: Value,
    ) -> Result<(), BodyRpcError> {
        let conn = self
            .inner
            .lock_unpoisoned("router lock")
            .bodies
            .get(body_id)
            .cloned()
            .ok_or(BodyRpcError::Disconnected)?;
        let _ = conn
            .call_method(
                "event/notify",
                serde_json::json!({ "event": event, "payload": payload }),
                self.hook_timeout_ms.max(2_000),
                self.clock.as_ref(),
            )
            .await?;
        Ok(())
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

/// Serializes a successful JSON-RPC response carrying `result`.
fn ok_response<T: serde::Serialize>(rpc_id: Option<RpcId>, result: T) -> Option<String> {
    serde_json::to_string(&Waist2Response::ok(rpc_id, result)).ok()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(st: &mut RouterState, body: &str, plugin: &str, soul: Option<&str>, place: &str) {
        let id = BodyId::new(body);
        let conn = BodyConnection {
            body_id: id.clone(),
            run_nonce: 0,
            places: vec![PlaceId::new(place)],
            capabilities: Vec::new(),
            concurrent: false,
            resources: BTreeMap::new(),
            outbound_tx: mpsc::channel(1).0,
            close_writer: tokio::sync::watch::channel(false).0,
            pending_rpcs: PendingRpcMap::default(),
            next_rpc_id: Arc::default(),
            alive: Arc::new(AtomicBool::new(true)),
        };
        if let Some(soul) = soul {
            st.body_soul.insert(id.clone(), soul.to_owned());
        }
        st.body_plugins.insert(id.clone(), plugin.to_owned());
        st.bodies.insert(id, conn);
    }

    #[test]
    fn two_assistants_with_the_same_app_are_in_one_group() {
        let mut st = RouterState::default();
        connect(&mut st, "wa", "whatsapp", None, "wa:system");
        connect(&mut st, "wa@mia", "whatsapp", Some("mia"), "wa:system");
        connect(&mut st, "other", "other", None, "tg:system");
        let group = PlaceId::new("wa:group:1");
        let [main, mia, other] = ["wa", "wa@mia", "other"].map(BodyId::new);
        assert_eq!(claim_place(&mut st, &main, &group), Ok(()));
        assert_eq!(claim_place(&mut st, &mia, &group), Ok(()));
        assert_eq!(claim_place(&mut st, &other, &group), Err(main.clone()));

        let at = |soul| conn_at(&st, soul, &group).map(|conn| conn.body_id.clone());
        assert_eq!(at(None), Some(main.clone()));
        assert_eq!(at(Some("soul")), Some(main.clone()));
        assert_eq!(at(Some("mia")), Some(mia));
        assert_eq!(at(Some("budi")), Some(main), "one without the app");
        assert!(own_apps_at(&st, Some("budi"), &group).next().is_none());
    }

    #[test]
    fn the_account_of_another_assistant_does_not_speak_for_one_whose_app_is_away() {
        let mut st = RouterState::default();
        connect(&mut st, "wa", "whatsapp", None, "wa:system");
        let look = crate::plugin_looks::PluginLook {
            app: Some("wa".to_owned()),
            ..Default::default()
        };
        st.looks.remember("whatsapp", look);
        (st.switched_on).insert(("whatsapp".to_owned(), Some("mia".to_owned())));
        let group = PlaceId::new("wa:group:1");
        assert_eq!(claim_place(&mut st, &BodyId::new("wa"), &group), Ok(()));
        assert!(
            !can_speak_at(&st, "mia", &group),
            "nobody is asked about it"
        );
        assert!(can_speak_at(&st, "soul", &group) && can_speak_at(&st, "budi", &group));

        assert!(conn_at(&st, Some("mia"), &group).is_none(), "hers is away");
        assert!(conn_at(&st, Some("budi"), &group).is_some());
        assert!(conn_at(&st, None, &group).is_some());

        (st.switched_on).clear();
        assert!(conn_at(&st, Some("mia"), &group).is_some(), "switched off");

        // Right after a start nobody wrote yet, and what is no chat has no such rule.
        let quiet = PlaceId::new("wa:group:2");
        assert!(conn_at(&st, Some("budi"), &quiet).is_some());
        (st.switched_on).insert(("whatsapp".to_owned(), None));
        assert!(has_app_switched_on(&st, None, &quiet));
        assert!(!has_app_switched_on(&st, None, &PlaceId::new("wa:system")));
    }

    #[test]
    fn notes_about_actions_do_not_pile_up() {
        let mut notes = Recent::default();
        for n in 1..=3 {
            notes.insert(ActionId::new(n.to_string()), n, 2);
        }
        assert_eq!(notes.get(&ActionId::new("1")), None);
        assert_eq!(notes.remove(&ActionId::new("3")), Some(3));
    }

    #[tokio::test]
    async fn body_shutdown_closes_writer_after_reply() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (gw_read, mut body_write) = tokio::io::duplex(4096);
        let (body_read, gw_write) = tokio::io::duplex(4096);

        let body_task = tokio::spawn(async move {
            let mut reader = BufReader::new(body_read);
            let mut line = String::new();
            let mut saw_shutdown = false;
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.expect("body read");
                if n == 0 {
                    return saw_shutdown;
                }
                let req: serde_json::Value = serde_json::from_str(line.trim()).expect("json");
                if req["method"] == "body/shutdown" {
                    saw_shutdown = true;
                }
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": { "accepted": true },
                });
                body_write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .expect("body write");
                body_write.flush().await.expect("body flush");
            }
        });

        let (outbound_tx, outbound_rx) = mpsc::channel::<String>(4);
        let (close_writer, close_rx) = tokio::sync::watch::channel(false);
        let pending_rpcs: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let next_rpc_id = Arc::new(AtomicI64::new(1));
        connect::spawn_ndjson_writer(gw_write, outbound_rx, Arc::clone(&alive), close_rx);

        let pending_r = Arc::clone(&pending_rpcs);
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(gw_read);
            let mut line = String::new();
            while reader.read_line(&mut line).await.expect("gw read") > 0 {
                let resp: monoharness_protocol::Waist2Response<serde_json::Value> =
                    serde_json::from_str(line.trim()).expect("resp json");
                if let Some(monoharness_protocol::RpcId::Int(id)) = resp.id
                    && let Some(tx) = pending_r
                        .lock_unpoisoned("pending")
                        .remove(&RpcKey::Int(id))
                {
                    let _ = tx.send(Ok(resp.result.unwrap_or(serde_json::Value::Null)));
                }
                line.clear();
            }
        });

        let conn = BodyConnection {
            body_id: BodyId::new("test-body"),
            run_nonce: 1,
            places: Vec::new(),
            capabilities: Vec::new(),
            concurrent: false,
            resources: BTreeMap::new(),
            outbound_tx,
            close_writer,
            pending_rpcs,
            next_rpc_id,
            alive,
        };
        let clock = crate::SystemClock;
        conn.shutdown(Some("test".to_owned()), 1_000, &clock).await;

        let saw_shutdown = tokio::time::timeout(std::time::Duration::from_secs(1), body_task)
            .await
            .expect("writer half must reach EOF right after body/shutdown reply")
            .expect("body task join");
        assert!(saw_shutdown);
        drop(conn);
        reader_task.abort();
    }
}
