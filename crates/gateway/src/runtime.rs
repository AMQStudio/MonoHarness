//! Single-owner Core task, bounded 3-class `IngressQueue`, `next_due()` timer driver,
//! and clean lifecycle management.

use crate::sync_util::{DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt};
use core::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use monoharness_core::{
    ContextPlan, Core, CoreConfig, CoreError, DoorDecision, Doors, Effect, EventKind, EventRecord,
    ExpectationBook, Input, ModelPurpose, NumericFeatures, QueueClass, QueueOverflow, Store,
    StoreError, ThreeClassQueue,
};
use monoharness_protocol::{
    ActionId, ActorId, ApprovalResolveParams, ApprovalResolveResult, Audience, BodyId, EventId,
    ExpectKind, OpaquePayload, OriginActor, PlaceId, Taint, Time, Waist2Error,
};
use monoharness_reason::{ModelProvider, TokenUsage};
use monoharness_store::{ConfigLoadError, SegmentedStore, StoreConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::clock::Clock;
use crate::commands::CommandRegistry;
use crate::config::{BodyTransportConfig, GatewayConfig, PluginConfig};
use crate::cues::CueRecorder;
use crate::identity::IdentityResolver;
use crate::logging::{DiagnosticSink, LogLevel};
use crate::prequeue::{PreQueueService, build_embedder_from_config_async};
use crate::provider::{
    DailyBudgetTracker, GatewayModelExecutor, LastWakeContextStats, LiveModel, PersistedModelUsage,
    TurnRegistry, UsedRoute, build_model_routes_async, purpose_from_name,
};
use crate::seams::{DoorController, GatewaySeams};
use crate::waist2::{BodyRouter, BodyRpcError};

/// Outcome returned when submitting an [`Input`] with [`GatewayHandle::submit_and_wait`].
#[derive(Debug, Clone, PartialEq)]
pub struct TurnOutcome {
    pub effects_spawned: usize,
    /// The turn that a message started, joined or answered.
    pub turn_id: Option<String>,
    pub next_due: Option<Time>,
}

/// Outcome of attempting to connect a single configured external body plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyConnectOutcome {
    pub config_id: String,
    pub result: Result<BodyId, BodyRpcError>,
}

/// Typed errors produced by the Gateway runtime and ingress queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayError {
    QueueOverflow(QueueOverflow),
    Core(String),
    Store(String),
    CoreConfig(String),
    OwnerExited,
    ProviderInit(String),
}

impl fmt::Display for GatewayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QueueOverflow(ov) => write!(f, "{ov}"),
            Self::Core(msg) => write!(f, "core error: {msg}"),
            Self::Store(msg) => write!(f, "store error: {msg}"),
            Self::CoreConfig(msg) => write!(f, "core config error: {msg}"),
            Self::OwnerExited => f.write_str("core owner task exited"),
            Self::ProviderInit(msg) => write!(f, "provider init error: {msg}"),
        }
    }
}

impl std::error::Error for GatewayError {}

impl From<QueueOverflow> for GatewayError {
    fn from(err: QueueOverflow) -> Self {
        Self::QueueOverflow(err)
    }
}

impl From<CoreError> for GatewayError {
    fn from(err: CoreError) -> Self {
        Self::Core(err.to_string())
    }
}

impl From<StoreError> for GatewayError {
    fn from(err: StoreError) -> Self {
        Self::Store(err.to_string())
    }
}

impl From<ConfigLoadError> for GatewayError {
    fn from(err: ConfigLoadError) -> Self {
        Self::CoreConfig(err.to_string())
    }
}

/// Envelope queued inside [`IngressQueue`].
pub struct IngressEnvelope {
    pub soul_id: Option<String>,
    pub input: Input,
    pub ack: Option<oneshot::Sender<Result<TurnOutcome, GatewayError>>>,
}

/// Single bounded 3-class ingress priority queue (`A=256 > B=512 > C=256`) feeding the
/// dedicated Core owner task. Back-pressure always returns [`GatewayError::QueueOverflow`].
#[derive(Clone)]
pub struct IngressQueue {
    queue: Arc<Mutex<ThreeClassQueue<IngressEnvelope>>>,
    notify: Arc<Notify>,
    drained: Arc<Notify>,
    closed: Arc<AtomicBool>,
}

impl Default for IngressQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl IngressQueue {
    /// Creates an empty [`IngressQueue`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            queue: Arc::new(Mutex::new(ThreeClassQueue::new())),
            notify: Arc::new(Notify::new()),
            drained: Arc::new(Notify::new()),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Marks the ingress queue closed (owner task exited) and wakes any waiting submitters.
    pub fn mark_closed(&self) {
        self.closed.store(true, Ordering::Release);
        self.drained.notify_waiters();
    }

    /// Enqueues `input` into its priority class (`A > B > C`), returning [`GatewayError::QueueOverflow`]
    /// immediately if that class is full (never silently dropping).
    pub fn try_submit(&self, input: Input) -> Result<QueueClass, GatewayError> {
        self.try_submit_with_ack(input, None)
    }

    /// Submits `input` with a bounded retry loop on transient queue backpressure, failing
    /// immediately if the owner runtime has shut down (`GatewayError::OwnerExited`).
    pub async fn submit_with_retry(
        &self,
        input: Input,
        max_retries: usize,
        retry_delay: std::time::Duration,
    ) -> Result<QueueClass, GatewayError> {
        self.submit_with_retry_for_soul(None, input, max_retries, retry_delay)
            .await
    }

    pub async fn submit_with_retry_for_soul(
        &self,
        soul_id: Option<String>,
        input: Input,
        max_retries: usize,
        retry_delay: std::time::Duration,
    ) -> Result<QueueClass, GatewayError> {
        let class = input.queue_class();
        let mut opt_input = Some(input);
        for attempt in 0..=max_retries {
            if self.closed.load(Ordering::Acquire) {
                return Err(GatewayError::OwnerExited);
            }
            {
                let mut q = self.queue.lock_unpoisoned("ingress queue lock");
                if q.class_len(class) < class.capacity() {
                    let item = opt_input.take().expect("input present before push");
                    q.push(
                        class,
                        IngressEnvelope {
                            input: item,
                            ack: None,
                            soul_id,
                        },
                    )?;
                    drop(q);
                    self.notify.notify_one();
                    return Ok(class);
                }
            }
            if attempt == max_retries {
                let cap = class.capacity();
                return Err(GatewayError::QueueOverflow(QueueOverflow {
                    class,
                    capacity: cap,
                    current_len: cap,
                }));
            }
            let _ = tokio::time::timeout(retry_delay, self.drained.notified()).await;
        }
        unreachable!("loop returns on attempt == max_retries")
    }

    /// Enqueues `input` with an optional completion ack sender.
    pub(crate) fn try_submit_with_ack(
        &self,
        input: Input,
        ack: Option<oneshot::Sender<Result<TurnOutcome, GatewayError>>>,
    ) -> Result<QueueClass, GatewayError> {
        let class = input.queue_class();
        let mut q = self.queue.lock_unpoisoned("ingress queue lock");
        q.push(
            class,
            IngressEnvelope {
                input,
                ack,
                soul_id: None,
            },
        )?;
        drop(q);
        self.notify.notify_one();
        Ok(class)
    }

    /// Pops the highest-priority item (`A > B > C`).
    pub(crate) fn try_submit_for_soul(
        &self,
        soul_id: Option<String>,
        input: Input,
        ack: Option<oneshot::Sender<Result<TurnOutcome, GatewayError>>>,
    ) -> Result<QueueClass, GatewayError> {
        let class = input.queue_class();
        let mut q = self.queue.lock_unpoisoned("ingress queue lock");
        q.push(
            class,
            IngressEnvelope {
                input,
                ack,
                soul_id,
            },
        )?;
        drop(q);
        self.notify.notify_one();
        Ok(class)
    }

    pub fn try_pop(&self) -> Option<(QueueClass, IngressEnvelope)> {
        let popped = self.queue.lock_unpoisoned("ingress queue lock").pop();
        if popped.is_some() {
            self.drained.notify_waiters();
        }
        popped
    }

    /// Returns total queued items across all 3 classes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.lock_unpoisoned("ingress queue lock").len()
    }

    /// Returns `true` if all 3 classes are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.lock_unpoisoned("ingress queue lock").is_empty()
    }

    /// Returns current length of `class`.
    #[must_use]
    pub fn class_len(&self, class: QueueClass) -> usize {
        self.queue
            .lock_unpoisoned("ingress queue lock")
            .class_len(class)
    }

    /// Future resolving when new ingress may be available.
    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

/// One active promise expectation projected for clients (`promises.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromiseListItem {
    /// Expectation event id as a decimal string.
    pub id: String,
    /// Due time (epoch ms).
    pub due_ms: u64,
    /// Expiry time (epoch ms).
    pub expiry_ms: u64,
    /// Due time reached (stored flag or `now >= due_ms`) while still active.
    pub overdue: bool,
    /// Core already woke this expectation at its due time.
    pub due_woken: bool,
    /// Places the promise is bound to (TUI chats map by `place_id`).
    pub places: Vec<String>,
    /// People the promise involves.
    pub people: Vec<String>,
    /// Expectation condition text (label source; clients truncate).
    pub condition: String,
}

/// Projects active Promise-kind expectations from the book, sorted by due.
#[must_use]
pub fn promise_list_items(book: &ExpectationBook, now_ms: u64) -> Vec<PromiseListItem> {
    let mut items: Vec<PromiseListItem> = book
        .expectations
        .values()
        .filter(|r| r.kind == ExpectKind::Promise && r.is_active())
        .map(|r| PromiseListItem {
            id: r.expectation_id.as_u64().to_string(),
            due_ms: r.due_ms.as_millis(),
            expiry_ms: r.expiry_ms.as_millis(),
            overdue: r.is_overdue || now_ms >= r.due_ms.as_millis(),
            due_woken: r.due_woken,
            places: r.places.iter().map(|p| p.as_str().to_owned()).collect(),
            people: r.people.iter().map(|a| a.as_str().to_owned()).collect(),
            condition: r.condition.clone(),
        })
        .collect();
    items.sort_by_key(|i| i.due_ms);
    items
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitmentListItem {
    pub id: String,
    pub expectation_id: u64,
    pub kind: ExpectKind,
    pub state: monoharness_core::ExpectationLifecycleState,
    pub due_ms: u64,
    pub expiry_ms: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub overdue: bool,
    pub due_woken: bool,
    pub places: Vec<String>,
    pub people: Vec<String>,
    pub condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<monoharness_protocol::RecurrenceSpec>,
}

/// Projects expectations from `book`, optionally filtered by `kind` and active status.
#[must_use]
pub fn commitment_list_items(
    book: &ExpectationBook,
    kind_filter: Option<ExpectKind>,
    include_inactive: bool,
    now_ms: u64,
) -> Vec<CommitmentListItem> {
    let mut items: Vec<CommitmentListItem> = book
        .expectations
        .values()
        .filter(|r| kind_filter.is_none_or(|k| r.kind == k) && (include_inactive || r.is_active()))
        .map(|r| CommitmentListItem {
            id: r.expectation_id.as_u64().to_string(),
            expectation_id: r.expectation_id.as_u64(),
            kind: r.kind,
            state: r.state,
            due_ms: r.due_ms.as_millis(),
            expiry_ms: r.expiry_ms.as_millis(),
            created_at_ms: r.created_at_ms.as_millis(),
            updated_at_ms: r.updated_at_ms.as_millis(),
            overdue: r.is_overdue || (r.is_active() && now_ms >= r.due_ms.as_millis()),
            due_woken: r.due_woken,
            places: r.places.iter().map(|p| p.as_str().to_owned()).collect(),
            people: r.people.iter().map(|a| a.as_str().to_owned()).collect(),
            condition: r.condition.clone(),
            recurrence: r.recurrence.clone(),
        })
        .collect();
    items.sort_by_key(|i| i.due_ms);
    items
}

pub(crate) enum CommitmentOp {
    List {
        kind: Option<ExpectKind>,
        include_inactive: bool,
        reply: oneshot::Sender<Result<Vec<CommitmentListItem>, GatewayError>>,
    },
    Open {
        place: PlaceId,
        kind: ExpectKind,
        due_ms: Time,
        expiry_ms: Time,
        condition: String,
        recurrence: Option<monoharness_protocol::RecurrenceSpec>,
        reply: oneshot::Sender<Result<u64, GatewayError>>,
    },
    Update {
        expectation_id: EventId,
        to_state: Option<monoharness_core::ExpectationLifecycleState>,
        condition: Option<String>,
        due_ms: Option<Time>,
        expiry_ms: Option<Time>,
        reply: oneshot::Sender<Result<bool, GatewayError>>,
    },
    IngestLessons {
        report: Box<monoharness_protocol::TaskReport>,
        reply: oneshot::Sender<Result<usize, GatewayError>>,
    },
}

fn handle_commitment_op<S: Store>(core: Option<&mut Core<S>>, op: CommitmentOp, now: Time) {
    match op {
        CommitmentOp::List {
            kind,
            include_inactive,
            reply,
        } => {
            let items = core.map_or_else(Vec::new, |c| {
                commitment_list_items(
                    &c.state().expectation_book,
                    kind,
                    include_inactive,
                    now.as_millis(),
                )
            });
            let _ = reply.send(Ok(items));
        }
        CommitmentOp::Open {
            place,
            kind,
            due_ms,
            expiry_ms,
            condition,
            recurrence,
            reply,
        } => {
            let res = core.map_or(Ok(0), |c| {
                open_commitment_on_core(
                    c, place, kind, due_ms, expiry_ms, condition, recurrence, now,
                )
            });
            let _ = reply.send(res);
        }
        CommitmentOp::Update {
            expectation_id,
            to_state,
            condition,
            due_ms,
            expiry_ms,
            reply,
        } => {
            let res = core.map_or(Ok(false), |c| {
                update_commitment_on_core(
                    c,
                    expectation_id,
                    to_state,
                    condition,
                    due_ms,
                    expiry_ms,
                    now,
                )
            });
            let _ = reply.send(res);
        }
        CommitmentOp::IngestLessons { report, reply } => {
            let count = core.map_or(0, |c| {
                let aud = Audience::new([c.state().soul_actor_id.clone()]);
                monoharness_core::ingest_task_report_lessons(c, &report, aud, Taint::Trusted, now)
            });
            let _ = reply.send(Ok(count));
        }
    }
}

/// Real per-soul memory counters read from the soul's live `CoreState` / store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulMemoryStats {
    pub memory_events: usize,
    pub memory_facts: usize,
    pub memory_embeddings: usize,
}

pub(crate) enum ControlCommand {
    ReadEvents {
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    /// Events for a specific soul (live bundle or cold store).
    ReadEventsForSoul {
        soul_id: String,
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    /// Events strictly after `after` (cursor read; O(new events)).
    ReadEventsAfter {
        after: monoharness_protocol::EventId,
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    /// Events strictly after `after` sequence number for `soul_id` (cursor read; O(new events)).
    ReadEventsAfterSeq {
        soul_id: String,
        after: Option<monoharness_core::LogSeq>,
        limit: usize,
        reply: oneshot::Sender<Result<(u64, Vec<EventRecord>), GatewayError>>,
    },
    /// Last recorded sequence number for `soul_id` (O(1) from live bundle, or MAX(seq) cold).
    LastSeqForSoul {
        soul_id: String,
        reply: oneshot::Sender<Result<u64, GatewayError>>,
    },
    /// Last event recorded at `place` for `soul_id` (O(1) indexed lookup, never scans full log).
    LastEventAtPlaceForSoul {
        soul_id: String,
        place: PlaceId,
        reply: oneshot::Sender<Result<Option<EventRecord>, GatewayError>>,
    },
    /// Single event lookup by id for `soul_id` (O(1) indexed get).
    GetEventForSoul {
        soul_id: String,
        id: EventId,
        reply: oneshot::Sender<Result<Option<EventRecord>, GatewayError>>,
    },
    /// Whether an open bundle has unfinished work left from restart (O(1)).
    HasUnfinishedWork {
        soul_id: String,
        reply: oneshot::Sender<Result<Option<bool>, GatewayError>>,
    },
    /// Markers that started the turns of a live soul which have not ended.
    OpenTurns {
        soul_id: String,
        reply: oneshot::Sender<Vec<EventId>>,
    },
    /// Report of one turn of `soul_id`, or `None` while it is still open.
    TurnReport {
        soul_id: String,
        turn_id: String,
        reply: oneshot::Sender<Result<Option<monoharness_protocol::TaskReport>, GatewayError>>,
    },
    NextDue {
        reply: oneshot::Sender<Option<Time>>,
    },
    ListPromises {
        reply: oneshot::Sender<Result<Vec<PromiseListItem>, GatewayError>>,
    },
    ListPromisesForSoul {
        soul_id: String,
        reply: oneshot::Sender<Result<Vec<PromiseListItem>, GatewayError>>,
    },
    Commitment {
        soul_id: Option<String>,
        op: CommitmentOp,
    },
    ListLearnedSkillsForSoul {
        soul_id: String,
        reply: oneshot::Sender<Result<Vec<crate::skills::LearnedSkillSummary>, GatewayError>>,
    },
    SeedSessionMessages {
        soul_id: String,
        place: String,
        owner_actor: ActorId,
        items: Vec<SeedSessionMessage>,
        reply: oneshot::Sender<Result<usize, GatewayError>>,
    },
    MemoryInventory {
        actors: Option<Vec<ActorId>>,
        reply: oneshot::Sender<Result<u64, GatewayError>>,
    },
    AllSoulsMemoryStats {
        reply: oneshot::Sender<std::collections::BTreeMap<String, SoulMemoryStats>>,
    },
    ListStoreActors {
        reply: oneshot::Sender<Result<Vec<ActorId>, GatewayError>>,
    },
    HardForget {
        actors: Vec<ActorId>,
        reason: String,
        reply: oneshot::Sender<Result<monoharness_core::HardForgetReport, GatewayError>>,
    },
    ResolveApproval {
        params: Box<ApprovalResolveParams>,
        from_in_band_body: Option<BodyId>,
        reply: oneshot::Sender<Result<ApprovalResolveResult, Waist2Error>>,
    },
    LivePendingApprovalIds {
        reply: oneshot::Sender<Option<Vec<String>>>,
    },
    ReloadValve {
        config: Box<GatewayConfig>,
        reply: oneshot::Sender<bool>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// One historical message seeded into a forked or imported session without waking the model.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SeedSessionMessage {
    pub role: String,
    pub text: String,
    pub timestamp_ms: u64,
    pub untrusted: bool,
    pub source: Option<String>,
}

/// Statistics asserting single-owner non-concurrent execution of `Core::step`.
#[derive(Debug, Clone, Default)]
pub struct OwnershipStats {
    active_calls: Arc<AtomicUsize>,
    max_concurrent_calls: Arc<AtomicUsize>,
    total_steps: Arc<AtomicUsize>,
}

impl OwnershipStats {
    fn enter_step(&self) {
        let prev = self.active_calls.fetch_add(1, Ordering::SeqCst);
        let concurrent = prev + 1;
        self.max_concurrent_calls
            .fetch_max(concurrent, Ordering::SeqCst);
        assert_eq!(
            prev, 0,
            "Core::step invoked concurrently by {concurrent} tasks — ownership invariant violated"
        );
    }

    fn exit_step(&self) {
        self.active_calls.fetch_sub(1, Ordering::SeqCst);
        self.total_steps.fetch_add(1, Ordering::SeqCst);
    }

    /// Maximum observed concurrent `Core::step` calls (MUST always be `<= 1`).
    #[must_use]
    pub fn max_concurrent_calls(&self) -> usize {
        self.max_concurrent_calls.load(Ordering::SeqCst)
    }

    /// Total completed `Core::step` calls.
    #[must_use]
    pub fn total_steps(&self) -> usize {
        self.total_steps.load(Ordering::SeqCst)
    }
}

/// Cloneable handle to interact with a running [`GatewayRuntime`].
#[derive(Clone)]
pub struct GatewayHandle {
    ingress: IngressQueue,
    control_tx: mpsc::Sender<ControlCommand>,
    router: BodyRouter,
    diagnostics: DiagnosticSink,
    cues: CueRecorder,
    budget: DailyBudgetTracker,
    usage_tx: mpsc::Sender<PersistedModelUsage>,
    clock: Arc<dyn Clock>,
    seams: GatewaySeams,
    ownership_stats: OwnershipStats,
    shutdown_grace_ms: u64,
    turns: TurnRegistry,
    live_model: LiveModel,
    preview: crate::preview::PreviewHub,
    last_wake_stats: Arc<Mutex<Option<LastWakeContextStats>>>,
    plugin_supervisor: Arc<std::sync::RwLock<Option<crate::supervisor::PluginSupervisor>>>,
    discovery_cache: Arc<std::sync::RwLock<Option<Arc<monoharness_reason::DiscoveryCache>>>>,
    user_memory: Option<Arc<crate::user_memory::UserMemoryStore>>,
    data_root: std::path::PathBuf,
    provider_secrets: Arc<std::sync::RwLock<monoharness_reason::ProviderSecrets>>,
    soul_supervisors: SoulSupervisors,
    soul_budgets: SoulBudgets,
    event_seqs: Arc<Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>>,
    souls_changed: tokio::sync::watch::Sender<u64>,
}

impl GatewayHandle {
    /// The attachment custody store rooted at `data_dir`, owned by this gateway's attachment seam.
    #[must_use]
    pub fn attachment_store_for_root(
        &self,
        data_dir: &std::path::Path,
    ) -> Option<Arc<Mutex<crate::attachments::AttachmentStore>>> {
        crate::attachments::seam_store_for_root(&self.seams, data_dir)
    }

    /// Attaches the live [`crate::supervisor::PluginSupervisor`] so owner-scoped `[RUNTIME]`
    /// prompt cards include live plugin states and zero-secret readiness reasons.
    pub fn attach_plugin_supervisor(&self, supervisor: crate::supervisor::PluginSupervisor) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self
            .plugin_supervisor
            .write_unpoisoned("plugin supervisor lock") = Some(supervisor);
    }

    /// Attaches the shared [`monoharness_reason::DiscoveryCache`] so model requests use
    /// discovered provider output limits when available.
    pub fn attach_discovery_cache(&self, cache: Arc<monoharness_reason::DiscoveryCache>) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self
            .discovery_cache
            .write_unpoisoned("discovery cache lock") = Some(cache);
    }
    /// Submits an [`Input`] into the single bounded ingress queue (non-blocking).
    pub fn try_submit(&self, input: Input) -> Result<QueueClass, GatewayError> {
        self.ingress.try_submit(input)
    }

    /// Submits an [`Input`] into the ingress queue and awaits its turn outcome.
    pub async fn submit_and_wait(&self, input: Input) -> Result<TurnOutcome, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.ingress.try_submit_with_ack(input, Some(tx))?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    pub async fn submit_and_wait_to_soul(
        &self,
        soul_id: &str,
        input: Input,
    ) -> Result<TurnOutcome, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.ingress
            .try_submit_for_soul(Some(soul_id.to_owned()), input, Some(tx))?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Connects a bidirectional NDJSON Waist-2 body stream and registers it.
    pub async fn connect_ndjson_body<R, W>(
        &self,
        reader: R,
        writer: W,
        expected_body_id: Option<BodyId>,
    ) -> Result<BodyId, BodyRpcError>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        self.router
            .connect_ndjson_stream(reader, writer, expected_body_id)
            .await
    }

    /// Connects a bidirectional NDJSON Waist-2 body stream bound to `soul_id`.
    pub async fn connect_ndjson_body_for_soul<R, W>(
        &self,
        reader: R,
        writer: W,
        expected_body_id: Option<BodyId>,
        soul_id: Option<String>,
    ) -> Result<BodyId, BodyRpcError>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        self.router
            .connect_ndjson_stream_for_soul(reader, writer, expected_body_id, soul_id)
            .await
    }

    /// Connects a configured stdio child process body.
    pub async fn connect_stdio_body(
        &self,
        command: &str,
        args: &[String],
    ) -> Result<BodyId, BodyRpcError> {
        self.router.connect_stdio_process(command, args).await
    }

    /// Connects a configured stdio child process body with extra injected environment variables.
    pub async fn connect_stdio_body_with_env(
        &self,
        command: &str,
        args: &[String],
        extra_envs: &[(String, String)],
    ) -> Result<BodyId, BodyRpcError> {
        self.router
            .connect_stdio_process_with_env(command, args, extra_envs)
            .await
    }

    /// Connects a configured Unix socket body.
    pub async fn connect_unix_body(&self, path: &std::path::Path) -> Result<BodyId, BodyRpcError> {
        self.router.connect_unix_socket(path).await
    }

    /// Returns the shared [`CommandRegistry`] on the router.
    #[must_use]
    pub fn command_registry(&self) -> Arc<Mutex<CommandRegistry>> {
        self.router.command_registry()
    }

    /// Reads all events currently persisted in Core's store via the owner task.
    pub async fn read_events(&self) -> Result<Vec<EventRecord>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ReadEvents { reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Reads the events recorded strictly after `after` via the owner task (cursor read).
    pub async fn read_events_after(
        &self,
        after: monoharness_protocol::EventId,
    ) -> Result<Vec<EventRecord>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ReadEventsAfter { after, reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Reads up to `limit` events recorded strictly after sequence `after` for `soul_id`,
    /// returning `(latest_seq, events)`.
    pub async fn read_events_after_seq(
        &self,
        soul_id: Option<&str>,
        after: Option<monoharness_core::LogSeq>,
        limit: usize,
    ) -> Result<(u64, Vec<EventRecord>), GatewayError> {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ReadEventsAfterSeq {
                soul_id: sid,
                after,
                limit,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Returns the last event recorded at `place` for `soul_id` via the `(place, seq)` index.
    pub async fn last_event_at_place_for_soul(
        &self,
        soul_id: Option<&str>,
        place: PlaceId,
    ) -> Result<Option<EventRecord>, GatewayError> {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::LastEventAtPlaceForSoul {
                soul_id: sid,
                place,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Returns the latest recorded sequence number for `soul_id`.
    pub async fn last_seq_for_soul(&self, soul_id: Option<&str>) -> Result<u64, GatewayError> {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::LastSeqForSoul {
                soul_id: sid,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Fetches a single event by id for `soul_id`.
    pub async fn get_event_for_soul(
        &self,
        soul_id: Option<&str>,
        id: EventId,
    ) -> Result<Option<EventRecord>, GatewayError> {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::GetEventForSoul {
                soul_id: sid,
                id,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Returns `Some(bool)` if `soul_id` has a live bundle in the owner, or `None` if cold.
    pub async fn has_unfinished_work_live(
        &self,
        soul_id: Option<&str>,
    ) -> Result<Option<bool>, GatewayError> {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::HasUnfinishedWork {
                soul_id: sid,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Markers that started the turns of `soul_id` which have not ended.
    pub(crate) async fn open_turns(&self, soul_id: &str) -> Result<Vec<EventId>, GatewayError> {
        let (reply, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::OpenTurns {
                soul_id: soul_id.to_owned(),
                reply,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)
    }

    /// Waits until `turn_id` of `soul_id` has ended and returns its report.
    pub(crate) async fn turn_ended(
        &self,
        soul_id: &str,
        turn_id: &str,
    ) -> Result<monoharness_protocol::TaskReport, GatewayError> {
        let mut seq = self.subscribe_soul_seq(soul_id);
        loop {
            let _ = seq.borrow_and_update();
            let (reply, rx) = oneshot::channel();
            self.control_tx
                .send(ControlCommand::TurnReport {
                    soul_id: soul_id.to_owned(),
                    turn_id: turn_id.to_owned(),
                    reply,
                })
                .await
                .map_err(|_| GatewayError::OwnerExited)?;
            if let Some(report) = rx.await.map_err(|_| GatewayError::OwnerExited)?? {
                return Ok(report);
            }
            if seq.changed().await.is_err() {
                return Err(GatewayError::OwnerExited);
            }
        }
    }

    /// Subscribes to notifications emitted when a new soul starts recording events.
    #[must_use]
    pub fn subscribe_souls_changed(&self) -> tokio::sync::watch::Receiver<u64> {
        self.souls_changed.subscribe()
    }

    /// Subscribes to the monotonic last-sequence watch channel for `soul_id`.
    /// Callers MUST read from their cursor after subscribing (or after `changed()`).
    #[must_use]
    pub fn subscribe_soul_seq(&self, soul_id: &str) -> tokio::sync::watch::Receiver<u64> {
        let key = if soul_id.is_empty() {
            crate::souls::DEFAULT_SOUL_ID
        } else {
            soul_id
        };
        let mut map = self.event_seqs.lock_unpoisoned("event seqs lock");
        if let Some(tx) = map.get(key) {
            return tx.subscribe();
        }
        let (tx, rx) = tokio::sync::watch::channel(0u64);
        map.insert(key.to_owned(), tx);
        rx
    }

    /// Queries `Core::next_due()` via the owner task.
    pub async fn next_due(&self) -> Result<Option<Time>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::NextDue { reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)
    }

    /// Lists active promise expectations via the owner task.
    pub async fn promises_list(&self) -> Result<Vec<PromiseListItem>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ListPromises { reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Lists active promise expectations for `soul_id` (`None` or default => default soul).
    pub async fn promises_list_for_soul(
        &self,
        soul_id: Option<&str>,
    ) -> Result<Vec<PromiseListItem>, GatewayError> {
        match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => self.promises_list().await,
            Some(sid) => {
                let (tx, rx) = oneshot::channel();
                self.control_tx
                    .send(ControlCommand::ListPromisesForSoul {
                        soul_id: sid.to_owned(),
                        reply: tx,
                    })
                    .await
                    .map_err(|_| GatewayError::OwnerExited)?;
                rx.await.map_err(|_| GatewayError::OwnerExited)?
            }
        }
    }

    async fn send_commitment<T>(
        &self,
        soul_id: Option<&str>,
        op: CommitmentOp,
        rx: oneshot::Receiver<Result<T, GatewayError>>,
    ) -> Result<T, GatewayError> {
        self.control_tx
            .send(ControlCommand::Commitment {
                soul_id: soul_id.map(ToOwned::to_owned),
                op,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    pub async fn list_commitments(
        &self,
        soul_id: Option<&str>,
        kind: Option<ExpectKind>,
        include_inactive: bool,
    ) -> Result<Vec<CommitmentListItem>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.send_commitment(
            soul_id,
            CommitmentOp::List {
                kind,
                include_inactive,
                reply: tx,
            },
            rx,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open_commitment(
        &self,
        soul_id: Option<&str>,
        place: PlaceId,
        kind: ExpectKind,
        due_ms: Time,
        expiry_ms: Time,
        condition: String,
        recurrence: Option<monoharness_protocol::RecurrenceSpec>,
    ) -> Result<u64, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.send_commitment(
            soul_id,
            CommitmentOp::Open {
                place,
                kind,
                due_ms,
                expiry_ms,
                condition,
                recurrence,
                reply: tx,
            },
            rx,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_commitment(
        &self,
        soul_id: Option<&str>,
        expectation_id: EventId,
        to_state: Option<monoharness_core::ExpectationLifecycleState>,
        condition: Option<String>,
        due_ms: Option<Time>,
        expiry_ms: Option<Time>,
    ) -> Result<bool, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.send_commitment(
            soul_id,
            CommitmentOp::Update {
                expectation_id,
                to_state,
                condition,
                due_ms,
                expiry_ms,
                reply: tx,
            },
            rx,
        )
        .await
    }

    pub async fn ingest_task_report_lessons(
        &self,
        soul_id: Option<&str>,
        report: monoharness_protocol::TaskReport,
    ) -> Result<usize, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.send_commitment(
            soul_id,
            CommitmentOp::IngestLessons {
                report: Box::new(report),
                reply: tx,
            },
            rx,
        )
        .await
    }

    /// Lists learned procedures & contrastive lessons in `SkillBook` for `soul_id`.
    pub async fn learned_skills_list_for_soul(
        &self,
        soul_id: Option<&str>,
    ) -> Result<Vec<crate::skills::LearnedSkillSummary>, GatewayError> {
        let sid = soul_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ListLearnedSkillsForSoul {
                soul_id: sid,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Appends historical fork/import messages into `place` without triggering a live wake.
    pub async fn seed_session_messages(
        &self,
        soul_id: Option<&str>,
        place: &str,
        owner_actor: ActorId,
        items: Vec<SeedSessionMessage>,
    ) -> Result<usize, GatewayError> {
        let sid = soul_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::SeedSessionMessages {
                soul_id: sid,
                place: place.to_owned(),
                owner_actor,
                items,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Reads recorded events for `soul_id` (`None` or default => default soul).
    pub async fn read_events_for_soul(
        &self,
        soul_id: Option<&str>,
    ) -> Result<Vec<EventRecord>, GatewayError> {
        match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => self.read_events().await,
            Some(sid) => {
                let (tx, rx) = oneshot::channel();
                self.control_tx
                    .send(ControlCommand::ReadEventsForSoul {
                        soul_id: sid.to_owned(),
                        reply: tx,
                    })
                    .await
                    .map_err(|_| GatewayError::OwnerExited)?;
                rx.await.map_err(|_| GatewayError::OwnerExited)?
            }
        }
    }

    /// Erasable-event count for `actors` (`None` = all) via the owner task.
    pub async fn memory_inventory(
        &self,
        actors: Option<Vec<ActorId>>,
    ) -> Result<u64, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::MemoryInventory { actors, reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Real per-soul memory statistics (`memory_events`, `memory_facts`, `memory_embeddings`).
    pub async fn all_souls_memory_stats(
        &self,
    ) -> Result<std::collections::BTreeMap<String, SoulMemoryStats>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::AllSoulsMemoryStats { reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)
    }

    /// Distinct actors present in the store via the owner task.
    pub async fn list_store_actors(&self) -> Result<Vec<ActorId>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ListStoreActors { reply: tx })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Physical `hard_forget` scrub + core projection purge via the owner task.
    pub async fn hard_forget(
        &self,
        actors: Vec<ActorId>,
        reason: String,
    ) -> Result<monoharness_core::HardForgetReport, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::HardForget {
                actors,
                reason,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }
    /// Registers a `BodyId` as an attested out-of-band owner control channel for `approval/resolve`.
    pub fn register_out_of_band_control_body(&self, body_id: BodyId) {
        self.router.register_out_of_band_control_body(body_id);
    }

    /// Submits an attested out-of-band `approval/resolve` command directly into `OwnerTaskContext`.
    pub async fn resolve_approval(
        &self,
        params: ApprovalResolveParams,
    ) -> Result<ApprovalResolveResult, Waist2Error> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ResolveApproval {
                params: Box::new(params),
                from_in_band_body: None,
                reply: tx,
            })
            .await
            .map_err(|_| Waist2Error::invalid_receipt_transition("owner task exited"))?;
        rx.await
            .map_err(|_| Waist2Error::invalid_receipt_transition("owner task exited"))?
    }

    /// Returns all currently active pending `action_id`s across all live door
    /// approval managers, or `None` when running with [`NoopDoors`].
    pub async fn live_pending_approval_ids(&self) -> Option<Vec<String>> {
        let (tx, rx) = oneshot::channel();
        if self
            .control_tx
            .send(ControlCommand::LivePendingApprovalIds { reply: tx })
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok().flatten()
    }

    /// Returns the shared [`IngressQueue`].
    #[must_use]
    pub fn ingress(&self) -> &IngressQueue {
        &self.ingress
    }

    /// Returns the [`BodyRouter`].
    #[must_use]
    pub fn router(&self) -> &BodyRouter {
        &self.router
    }

    /// Returns the most recent reasoning wake's context budget & cache telemetry (for `/context`).
    #[must_use]
    pub fn last_wake_context_stats(&self) -> Option<LastWakeContextStats> {
        self.last_wake_stats
            .lock_unpoisoned("last wake stats lock")
            .clone()
    }

    /// Returns the [`DiagnosticSink`].
    #[must_use]
    pub fn diagnostics(&self) -> &DiagnosticSink {
        &self.diagnostics
    }

    /// Returns the honest [`CueRecorder`].
    #[must_use]
    pub fn cues(&self) -> &CueRecorder {
        &self.cues
    }

    /// Returns the [`DailyBudgetTracker`].
    #[must_use]
    pub fn budget(&self) -> &DailyBudgetTracker {
        &self.budget
    }

    /// Returns single-owner execution statistics (`max_concurrent_calls` MUST be `<= 1`).
    #[must_use]
    pub fn ownership_stats(&self) -> &OwnershipStats {
        &self.ownership_stats
    }

    /// Returns the injected [`Clock`].
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// Returns the wired [`GatewaySeams`].
    #[must_use]
    pub fn seams(&self) -> &GatewaySeams {
        &self.seams
    }

    /// Returns the wired [`PreQueueService`], if configured.
    #[must_use]
    pub fn pre_queue_service(&self) -> Option<&Arc<PreQueueService>> {
        self.seams.pre_queue_service.as_ref()
    }

    /// Cancels every in-flight turn model call: each gets `Input::ModelFailure` with reason
    /// `cancelled_by_owner` submitted (recorded as an event, so replay stays identical) and
    /// stops being awaited; a late result from the abandoned call is discarded.
    ///
    /// Returns the number of cancelled calls (`0` means nothing was in flight and nothing
    /// was submitted).
    pub fn cancel_turn(&self) -> usize {
        self.turns
            .cancel_reasoning(&self.ingress, &self.diagnostics, self.clock.now())
            .len()
    }

    /// Cancels in-flight `Reason` model calls for `soul_id` (`None` cancels all), limited to the
    /// conversation at `place` when one is given.
    pub fn cancel_turn_for_soul(&self, soul_id: Option<&str>, place: Option<&str>) -> usize {
        self.turns
            .cancel_reasoning_for(
                soul_id,
                place,
                &self.ingress,
                &self.diagnostics,
                self.clock.now(),
            )
            .len()
    }

    /// Returns the live per-soul [`PluginSupervisor`], if one has been started for `soul_id`.
    #[must_use]
    pub fn soul_supervisor(
        &self,
        soul_id: &str,
    ) -> Option<Arc<crate::supervisor::PluginSupervisor>> {
        self.soul_supervisors
            .lock_unpoisoned("soul supervisors lock")
            .get(soul_id)
            .cloned()
    }

    /// Updates cached provider secrets used when instantiating or refreshing soul routes.
    pub fn set_provider_secrets(&self, secrets: &monoharness_reason::ProviderSecrets) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self
            .provider_secrets
            .write_unpoisoned("provider secrets lock") = secrets.clone();
    }

    /// Returns the per-soul [`DailyBudgetTracker`] (`default` or fallback when none seeded yet).
    #[must_use]
    pub fn budget_for_soul(&self, soul_id: Option<&str>) -> DailyBudgetTracker {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        if sid == crate::souls::DEFAULT_SOUL_ID {
            return self.budget.clone();
        }
        let guard = self.soul_budgets.lock_unpoisoned("soul budgets lock");
        guard.get(sid).cloned().unwrap_or_else(|| {
            DailyBudgetTracker::new(self.clock.now(), self.budget.snapshot(self.clock.now()).1)
        })
    }

    /// The owner-only draft preview hub: the TUI subscribes here (never an adapter or body).
    #[must_use]
    pub fn preview(&self) -> &crate::preview::PreviewHub {
        &self.preview
    }

    /// The swappable provider routes (main and per-purpose) of this gateway.
    #[must_use]
    /// Shared user-memory store (owner API + soul promotion), if a data_dir is configured.
    pub fn user_memory(&self) -> &Option<Arc<crate::user_memory::UserMemoryStore>> {
        &self.user_memory
    }

    pub fn live_model(&self) -> &LiveModel {
        &self.live_model
    }

    /// Returns a metered `(provider, model)` route for [`ModelPurpose::Classify`] (used by
    /// out-of-band callers such as the TUI chat titler) so usage is recorded in
    /// [`DailyBudgetTracker`] and persisted to the event log.
    #[must_use]
    pub fn metered_classify_route(&self) -> (Arc<dyn ModelProvider>, String) {
        self.live_model.metered_route_for(
            ModelPurpose::Classify,
            self.budget.clone(),
            self.diagnostics.clone(),
            Arc::clone(&self.clock),
            Some(self.usage_tx.clone()),
        )
    }

    /// Fail-closed metered `Classify` route for `soul_id` (`None` or default => default soul).
    #[must_use]
    pub fn metered_classify_route_for_soul(
        &self,
        soul_id: Option<&str>,
    ) -> Option<(Arc<dyn ModelProvider>, String)> {
        let sid = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        self.live_model.metered_route_for_soul(
            sid,
            ModelPurpose::Classify,
            self.budget.clone(),
            self.diagnostics.clone(),
            Arc::clone(&self.clock),
            Some(self.usage_tx.clone()),
        )
    }

    /// Rebuilds the main and per-purpose providers from `config` + `secrets` and swaps them in
    /// live: the next model request uses them, in-flight calls finish on the old provider.
    /// Registered non-default soul routes are freshly re-derived (or evicted on failure — never
    /// cloned stale or fallen back silently to the default route).
    /// On error on the default route, the previous routes stay in place.
    pub async fn rebuild_model(
        &self,
        config: &GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
    ) -> Result<(), crate::provider::ProviderInitError> {
        self.set_provider_secrets(secrets);
        if config.registry.path.is_some() && config.model.model.is_empty() {
            // Nothing is selected yet (first setup): the registry must still be valid, but
            // there is no route to build until a model is chosen.
            return crate::model_registry::load_registry(&config.registry, secrets)
                .map(|_| ())
                .map_err(|e| crate::provider::ProviderInitError {
                    detail: e.to_string(),
                });
        }
        let default_routes = build_model_routes_async(config, secrets, None).await?;
        let existing_souls = self.live_model.soul_route_ids();
        let mut refreshed_souls = std::collections::BTreeMap::new();
        if !existing_souls.is_empty() && !self.data_root.as_os_str().is_empty() {
            let reg = crate::souls::SoulRegistry::load_readonly(&self.data_root);
            for sid in existing_souls {
                let Some(rec) = reg.soul_record(&sid) else {
                    continue;
                };
                if rec.state != "registered" && rec.state != "active" {
                    continue;
                }
                let Ok((eff_cfg, differs)) = soul_effective_gateway_config(config, &rec) else {
                    continue;
                };
                if !differs {
                    refreshed_souls.insert(sid, default_routes.clone());
                } else {
                    match build_model_routes_async(&eff_cfg, secrets, None).await {
                        Ok(sr) => {
                            refreshed_souls.insert(sid, sr);
                        }
                        Err(err) => {
                            self.diagnostics.log(
                                self.clock.now(),
                                LogLevel::Warn,
                                "gateway.souls",
                                &format!(
                                    "evicting model route for soul '{sid}' after config refresh failure (no fallback to default): {err}"
                                ),
                            );
                        }
                    }
                }
            }
        }
        self.live_model
            .replace_with_souls(default_routes, refreshed_souls);
        self.live_model
            .set_model_prices(config.model.prices.clone());
        Ok(())
    }

    /// Number of model calls currently in flight.
    #[must_use]
    pub fn in_flight_model_calls(&self) -> usize {
        self.turns.in_flight()
    }

    /// Hot-reloads Valve settings and live runtime metadata (`soul.*`, `[[person]]`, RBAC)
    /// from `config` inside the Core owner task (applies from the next door evaluation).
    /// Returns `false` when the door controller has no Valve.
    pub async fn reload_valve(&self, config: &GatewayConfig) -> Result<bool, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::ReloadValve {
                config: Box::new(config.clone()),
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)
    }

    /// Gracefully shuts down connected bodies and stops the Core owner task.
    pub async fn shutdown(&self) {
        self.router.shutdown_all(self.shutdown_grace_ms).await;
        let (tx, rx) = oneshot::channel();
        // Bounded real-time teardown: a wedged owner task must not hang
        // lifecycle shutdown forever (diagnostic-logged, then proceed).
        match tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.control_tx.send(ControlCommand::Shutdown { reply: tx }),
        )
        .await
        {
            Ok(Ok(())) => {
                if tokio::time::timeout(std::time::Duration::from_secs(2), rx)
                    .await
                    .is_err()
                {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Error,
                        "gateway.shutdown",
                        "owner task did not acknowledge shutdown within 2s",
                    );
                }
            }
            _ => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Error,
                    "gateway.shutdown",
                    "failed to deliver shutdown control command within 2s",
                );
            }
        }
    }
}

/// Optional runtime builders for [`GatewayRuntime::start`].
pub struct GatewayOptions {
    pub clock: Arc<dyn Clock>,
    pub provider: Option<Arc<dyn ModelProvider>>,
    pub diagnostics: DiagnosticSink,
    pub cues: CueRecorder,
    pub seams: GatewaySeams,
    /// `secrets.toml` path for per-soul plugin instance env filtering.
    pub plugin_secrets_path: Option<std::path::PathBuf>,
    /// Plugin config dir for per-soul plugin instance env (`plugins/{id}.toml`).
    pub plugin_config_dir: Option<std::path::PathBuf>,
}

/// Running Gateway instance owning the handle and background Core owner task.
pub struct GatewayRuntime {
    handle: GatewayHandle,
    owner_join: Option<tokio::task::JoinHandle<()>>,
    cue_join: Option<tokio::task::JoinHandle<()>>,
}

impl GatewayRuntime {
    /// Starts the Gateway with one dedicated Core owner task that calls `Core::open` and `Core::step`.
    pub async fn start<S, F, D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        open_store: F,
        core_config: CoreConfig,
        doors: D,
        mut options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        S: Store + Send + 'static,
        F: FnOnce() -> Result<S, StoreError> + Send + 'static,
        D: DoorController + 'static,
    {
        core_config
            .validate()
            .map_err(|e| GatewayError::CoreConfig(e.to_string()))?;
        options.diagnostics.register_secrets(secrets);

        if options.seams.identity.is_none() {
            let log_path = config
                .data_dir
                .as_ref()
                .map(|d| d.join("identity_events.jsonl"));
            let resolver =
                IdentityResolver::new(config.identity.clone(), &config.persons, log_path)
                    .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;
            options.seams.identity = Some(Arc::new(resolver));
        }

        if options.seams.pre_queue_service.is_none() {
            let embedder = build_embedder_from_config_async(&config.embed, secrets)
                .await
                .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;
            let service = Arc::new(PreQueueService::new(
                embedder,
                None,
                options.diagnostics.clone(),
                Arc::clone(&options.clock),
                config.embed.timeout_ms,
            ));
            options.seams.pre_queue_service = Some(service);
        }

        let main_provider_override = options.provider.clone();
        let routes = build_model_routes_async(&config, secrets, options.provider)
            .await
            .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;

        let (usage_tx, usage_rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        let budget = DailyBudgetTracker::new(options.clock.now(), config.model.daily_token_budget);
        let mut model_exec = GatewayModelExecutor::with_routes(
            routes,
            &config,
            budget.clone(),
            options.diagnostics.clone(),
            options.cues.clone(),
            Arc::clone(&options.clock),
        )
        .with_usage_sink(usage_tx.clone());

        let turns = model_exec.turns().clone();
        let live_model = model_exec.live_model().clone();
        let preview = model_exec.preview().clone();
        let last_wake_stats = model_exec.last_wake_stats_handle();
        let plugin_supervisor = model_exec.plugin_supervisor_handle();
        let discovery_cache = model_exec.discovery_cache_handle();
        let seams_for_handle = options.seams.clone();
        let pre_queue_for_owner = options.seams.pre_queue_service.clone();
        let ingress = IngressQueue::new();
        let router = BodyRouter::new(
            ingress.clone(),
            options.seams,
            options.diagnostics.clone(),
            options.cues.clone(),
            Arc::clone(&options.clock),
            config.runtime.action_timeout_ms,
            config.runtime.hook_timeout_ms,
            config.runtime.working_cue_ms,
            config.runtime.progress_note_ms,
        );
        if let Some(dir) = config.data_dir.as_ref() {
            router.set_background_origins_path(dir.join("background_origins.json"));
            router.open_contexts(dir.join("plugin_contexts.json"));
        }
        model_exec.attach_router(router.clone());
        if let Some(dir) = config.data_dir.as_ref()
            && let Some(store) = crate::attachments::seam_store_for_root(&seams_for_handle, dir)
        {
            model_exec.attach_attachment_store(store);
        }
        let user_memory: Option<Arc<crate::user_memory::UserMemoryStore>> = match &config.data_dir {
            Some(dir) => match crate::user_memory::UserMemoryStore::open(dir) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    options.diagnostics.log(
                        options.clock.now(),
                        LogLevel::Error,
                        "gateway.user_memory",
                        &format!("user memory store unavailable: {e}"),
                    );
                    None
                }
            },
            None => None,
        };
        if let Some(um) = &user_memory {
            model_exec
                .attach_user_memory(Arc::clone(um), config.data_dir.clone().unwrap_or_default());
        }

        let (control_tx, control_rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        router.set_control_tx(control_tx.clone());
        router.set_command_context(crate::percept_commands::CommandContext::from_config(
            config.policy_sections(),
        ));
        let promises_snapshot: Arc<Mutex<Vec<PromiseListItem>>> = Arc::new(Mutex::new(Vec::new()));
        router.set_command_runtime(crate::waist2::CommandRuntimeHandles {
            live_model: live_model.clone(),
            budget: budget.clone(),
            render_cfg: model_exec.render_cfg_handle(),
            last_wake_stats: Arc::clone(&last_wake_stats),
            promises: Arc::clone(&promises_snapshot),
        });
        let (ready_tx, ready_rx) = oneshot::channel();
        let ownership_stats = OwnershipStats::default();
        let data_root = config.data_dir.clone().unwrap_or_default();
        let provider_secrets = Arc::new(std::sync::RwLock::new(secrets.clone()));
        let soul_supervisors: SoulSupervisors =
            Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new()));
        let soul_budgets: SoulBudgets = Arc::new(std::sync::Mutex::new(
            [(crate::souls::DEFAULT_SOUL_ID.to_owned(), budget.clone())]
                .into_iter()
                .collect(),
        ));
        let event_seqs: Arc<
            Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>,
        > = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
        let (souls_changed, _) = tokio::sync::watch::channel(0u64);

        let mut doors = doors;
        doors.attach_router(router.clone());
        let owner_ctx = OwnerTaskContext {
            doors: DoorsSlot::Global(doors),
            ingress: ingress.clone(),
            control_rx,
            usage_rx,
            router: router.clone(),
            model_exec,
            budget: budget.clone(),
            diagnostics: options.diagnostics.clone(),
            clock: Arc::clone(&options.clock),
            stats: ownership_stats.clone(),
            pre_queue_service: pre_queue_for_owner,
            burst_debounce_ms: config.runtime.burst_debounce_ms,
            burst_max_wait_ms: config.runtime.burst_max_wait_ms,
            soul_language: config.soul.language.clone(),
            promises_snapshot: Arc::clone(&promises_snapshot),
            soul_data_root: data_root.clone(),
            soul_budgets: Arc::clone(&soul_budgets),
            base_config: config.clone(),
            provider_secrets: Arc::clone(&provider_secrets),
            main_provider_override,
            soul_languages: std::collections::BTreeMap::new(),
            action_owners: std::collections::BTreeMap::new(),
            user_memory: user_memory.clone(),
            plugin_configs: config.plugins.clone(),
            plugin_secrets_path: options.plugin_secrets_path.clone(),
            plugin_config_dir: options.plugin_config_dir.clone(),
            plugin_rbac_enabled: config.rbac.is_some(),
            soul_supervisors: Arc::clone(&soul_supervisors),
            event_seqs: Arc::clone(&event_seqs),
            souls_changed: souls_changed.clone(),
        };

        let owner_join = tokio::spawn(async move {
            run_core_owner_task(open_store, core_config, owner_ctx, ready_tx).await;
        });

        ready_rx.await.map_err(|_| GatewayError::OwnerExited)??;

        let mut cue_rx = options.cues.subscribe();
        let cue_router = router.clone();
        let cue_join = tokio::spawn(async move {
            while let Some(cue) = cue_rx.recv().await {
                if matches!(
                    cue.kind,
                    crate::cues::LifecycleCueKind::WorkingCue
                        | crate::cues::LifecycleCueKind::ProgressNote
                ) && let Some(place) = cue.place
                {
                    cue_router.spawn_typing_cue(place, true);
                }
            }
        });

        let handle = GatewayHandle {
            ingress,
            control_tx,
            router,
            diagnostics: options.diagnostics,
            cues: options.cues,
            budget,
            usage_tx,
            clock: options.clock,
            seams: seams_for_handle,
            ownership_stats,
            shutdown_grace_ms: config.runtime.body_shutdown_grace_ms,
            turns,
            live_model,
            preview,
            last_wake_stats,
            plugin_supervisor,
            discovery_cache,
            user_memory,
            data_root,
            provider_secrets,
            soul_supervisors,
            soul_budgets,
            event_seqs,
            souls_changed,
        };

        Ok(Self {
            handle,
            owner_join: Some(owner_join),
            cue_join: Some(cue_join),
        })
    }

    /// Convenience starter opening a durable [`SegmentedStore`] rooted at `store_dir`.
    pub async fn start_segmented<D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        store_dir: std::path::PathBuf,
        core_config: CoreConfig,
        doors: D,
        options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        D: DoorController + 'static,
    {
        Self::start(
            config,
            secrets,
            move || SegmentedStore::open(StoreConfig::new(store_dir)),
            core_config,
            doors,
            options,
        )
        .await
    }

    /// Convenience starter opening a durable [`SegmentedStore`] rooted at `store_dir` and
    /// loading `[soul] core_config` at the edge.
    pub async fn start_segmented_with_configured_core<D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        store_dir: std::path::PathBuf,
        doors: D,
        options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        D: DoorController + 'static,
    {
        let loaded_cfg = config.load_core_config()?;
        Self::start_segmented(
            config,
            secrets,
            store_dir,
            loaded_cfg.config,
            doors,
            options,
        )
        .await
    }

    /// Returns a cloneable [`GatewayHandle`].
    #[must_use]
    pub fn handle(&self) -> GatewayHandle {
        self.handle.clone()
    }

    /// Gracefully shuts down the Gateway and awaits the Core owner task exit.
    pub async fn shutdown(mut self) {
        if let Some(cue_join) = self.cue_join.take() {
            cue_join.abort();
        }
        self.handle.shutdown().await;
        shutdown_all_soul_supervisors(&self.handle.soul_supervisors).await;
        if let Some(mut join) = self.owner_join.take()
            && tokio::time::timeout(std::time::Duration::from_secs(2), &mut join)
                .await
                .is_err()
        {
            join.abort();
            let _ = join.await;
        }
    }
}

async fn shutdown_all_soul_supervisors(supervisors: &SoulSupervisors) {
    let drained: Vec<Arc<crate::supervisor::PluginSupervisor>> = {
        let mut map = supervisors.lock_unpoisoned("soul supervisors lock");
        std::mem::take(&mut *map).into_values().collect()
    };
    for sup in drained {
        sup.shutdown().await;
    }
}

type SoulSupervisors = Arc<
    std::sync::Mutex<std::collections::BTreeMap<String, Arc<crate::supervisor::PluginSupervisor>>>,
>;

type SoulBudgets = Arc<std::sync::Mutex<std::collections::BTreeMap<String, DailyBudgetTracker>>>;

struct OwnerTaskContext<D: DoorController> {
    doors: DoorsSlot<D>,
    ingress: IngressQueue,
    control_rx: mpsc::Receiver<ControlCommand>,
    usage_rx: mpsc::Receiver<PersistedModelUsage>,
    router: BodyRouter,
    model_exec: GatewayModelExecutor,
    budget: DailyBudgetTracker,
    diagnostics: DiagnosticSink,
    clock: Arc<dyn Clock>,
    stats: OwnershipStats,
    pre_queue_service: Option<Arc<PreQueueService>>,
    burst_debounce_ms: u64,
    burst_max_wait_ms: u64,
    soul_language: String,
    soul_data_root: std::path::PathBuf,
    soul_budgets: SoulBudgets,
    base_config: GatewayConfig,
    provider_secrets: Arc<std::sync::RwLock<monoharness_reason::ProviderSecrets>>,
    main_provider_override: Option<Arc<dyn ModelProvider>>,
    soul_languages: std::collections::BTreeMap<String, String>,
    promises_snapshot: Arc<Mutex<Vec<PromiseListItem>>>,
    /// Dispatcher-recorded ownership index for dispatched actions and held
    /// approvals, keyed by action id. Inserted only at trusted dispatcher
    /// points (dispatch + pending persist + bundle replay seeding).
    action_owners: std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    /// Shared user-memory store (see `user_memory` module); promotion of
    /// soul belief/fact events happens in `process_one` when permitted.
    user_memory: Option<Arc<crate::user_memory::UserMemoryStore>>,
    plugin_configs: Vec<crate::config::PluginConfig>,
    plugin_secrets_path: Option<std::path::PathBuf>,
    plugin_config_dir: Option<std::path::PathBuf>,
    plugin_rbac_enabled: bool,
    soul_supervisors: SoulSupervisors,
    event_seqs: Arc<Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>>,
    souls_changed: tokio::sync::watch::Sender<u64>,
}

fn publish_soul_seq(
    event_seqs: &Arc<Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>>,
    souls_changed: &tokio::sync::watch::Sender<u64>,
    soul_id: &str,
    seq: u64,
) {
    let mut inserted = false;
    {
        let mut map = event_seqs.lock_unpoisoned("event seqs lock");
        if let Some(tx) = map.get(soul_id) {
            tx.send_if_modified(|cur| {
                if seq > *cur {
                    *cur = seq;
                    true
                } else {
                    false
                }
            });
        } else {
            let (tx, _rx) = tokio::sync::watch::channel(seq);
            map.insert(soul_id.to_owned(), tx);
            inserted = true;
        }
    }
    if inserted {
        souls_changed.send_modify(|rev| *rev = rev.saturating_add(1));
    }
}

/// One ownership record in the dispatcher's action index.
#[derive(Clone)]
struct ActionOwner {
    soul_id: String,
    h_act: Option<String>,
}

/// Diagnostic tracing for the intermittent suite hang (env-gated, remove
/// once root-caused): each line marks a completed await point so the last
/// line before a stall names the operation that never returned.
fn trace_await(site: &str, detail: &str) {
    if std::env::var_os("MH_TRACE_AWAITS").is_some() {
        eprintln!("[trace-await] {site} {detail}");
    }
}

fn trace_input_label(input: &Input) -> &'static str {
    match input {
        Input::Percept(_) => "Percept",
        Input::Receipt(_) => "Receipt",
        Input::Tick => "Tick",
        Input::ModelResult { .. } => "ModelResult",
        Input::ModelFailure { .. } => "ModelFailure",
        Input::BodyState(_) => "BodyState",
        _ => "Other",
    }
}

fn index_insert(
    owners: &mut std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: ActionId,
    soul_id: &str,
    h_act: Option<String>,
) {
    let entries = owners.entry(action_id).or_default();
    if !entries
        .iter()
        .any(|o| o.soul_id == soul_id && o.h_act == h_act)
    {
        entries.push(ActionOwner {
            soul_id: soul_id.to_owned(),
            h_act,
        });
    }
}

/// Receipts carry no `h_act`: routable only when every record for the action
/// agrees on one soul. Ambiguous or unknown ⇒ `None` (fail-closed).
fn lookup_receipt_soul(
    owners: &std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: &ActionId,
) -> Option<String> {
    let entries = owners.get(action_id)?;
    let mut distinct: Vec<&str> = Vec::new();
    for e in entries {
        if !distinct.contains(&e.soul_id.as_str()) {
            distinct.push(e.soul_id.as_str());
        }
    }
    if distinct.len() == 1 {
        Some(distinct[0].to_owned())
    } else {
        None
    }
}

/// Approvals carry `h_act`: unique `(action_id, h_act)` match wins even when
/// the same `action_id` exists under another soul with a different `h_act`.
fn lookup_approval_soul(
    owners: &std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: &ActionId,
    h_act: &str,
) -> Option<String> {
    let mut distinct: Vec<&str> = Vec::new();
    for e in owners.get(action_id)? {
        if e.h_act.as_deref() == Some(h_act) && !distinct.contains(&e.soul_id.as_str()) {
            distinct.push(e.soul_id.as_str());
        }
    }
    if distinct.len() == 1 {
        Some(distinct[0].to_owned())
    } else {
        None
    }
}

fn index_remove_soul(
    owners: &mut std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: &ActionId,
    soul_id: &str,
) {
    if let Some(entries) = owners.get_mut(action_id) {
        entries.retain(|o| o.soul_id != soul_id);
        if entries.is_empty() {
            owners.remove(action_id);
        }
    }
}

/// Drops the owners of actions that `events` settle: a settled action takes no receipt and no
/// approval any more, so the index holds open actions only.
fn forget_settled_owners(
    owners: &mut std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    soul_id: &str,
    events: &[EventRecord],
) {
    for event in events {
        if let Some(monoharness_core::EventDetail::Receipt {
            action_id, outcome, ..
        }) = &event.detail
            && *outcome != monoharness_protocol::ReceiptOutcome::Held
        {
            index_remove_soul(owners, action_id, soul_id);
        }
    }
}

struct IngressCloseGuard(IngressQueue);

impl Drop for IngressCloseGuard {
    fn drop(&mut self) {
        self.0.mark_closed();
    }
}

type WakeKey = (PlaceId, Vec<ActorId>);

fn wake_key_for_plan(plan: &ContextPlan) -> Option<WakeKey> {
    let place = plan.place.clone().or_else(|| {
        plan.visible_scope
            .as_ref()
            .and_then(|s| s.target_place.clone())
    })?;
    let members = plan
        .visible_scope
        .as_ref()
        .map(|s| s.audience.members.iter().cloned().collect())
        .unwrap_or_default();
    Some(wake_key(place, members))
}

fn wake_key(place: PlaceId, mut members: Vec<ActorId>) -> WakeKey {
    members.sort();
    members.dedup();
    (place, members)
}

/// The turn that the events of one step belong to.
fn turn_of_step(events: &[EventRecord]) -> Option<String> {
    events.iter().find_map(|event| match &event.detail {
        Some(monoharness_core::EventDetail::Verdict { label, .. })
            if label.starts_with("turn.") =>
        {
            let data: serde_json::Value = serde_json::from_slice(event.payload.as_bytes()).ok()?;
            data["turn_id"].as_str().map(ToOwned::to_owned)
        }
        _ => None,
    })
}

#[derive(Default)]
struct WakeSlot {
    active_request_id: Option<EventId>,
    /// Plans that wait for the active call or for the pre-wake debounce, oldest first. Every one
    /// belongs to another turn, so they are sent one after the other and never merged.
    waiting: std::collections::VecDeque<ContextPlan>,
    /// Arrival timestamp of the first bubble in an idle pre-wake debounce batch.
    debounce_first_at: Option<Time>,
    /// Sliding deadline (`min(now + burst_debounce_ms, first_at + burst_max_wait_ms)`) for an
    /// idle pre-wake debounce batch.
    debounce_deadline: Option<Time>,
}

impl WakeSlot {
    fn stop_debounce(&mut self) {
        self.debounce_first_at = None;
        self.debounce_deadline = None;
    }

    /// Waits a little longer for the next bubble of somebody who is still typing.
    fn slide_debounce(&mut self, debounce_ms: u64, max_wait_ms: u64, now: Time) {
        let first_at = *self.debounce_first_at.get_or_insert(now);
        let cap = first_at.saturating_add_ms(max_wait_ms.max(debounce_ms));
        self.debounce_deadline = Some(now.saturating_add_ms(debounce_ms).min(cap));
    }
}

#[derive(Default)]
struct WakeCoordinator {
    slots: std::collections::HashMap<WakeKey, WakeSlot>,
    request_to_key: std::collections::HashMap<EventId, WakeKey>,
}

impl WakeCoordinator {
    fn earliest_debounce_deadline(&self) -> Option<Time> {
        self.slots
            .values()
            .filter(|slot| slot.active_request_id.is_none())
            .filter_map(|slot| slot.debounce_deadline)
            .min()
    }

    fn flush_expired_debounces<S: Store, D: DoorController>(
        &mut self,
        core: &mut Core<S>,
        ctx: &mut OwnerTaskContext<D>,
        now: Time,
    ) {
        let ready_keys: Vec<WakeKey> = self
            .slots
            .iter()
            .filter(|(_, slot)| {
                slot.active_request_id.is_none()
                    && slot
                        .debounce_deadline
                        .is_some_and(|deadline| deadline <= now)
            })
            .map(|(k, _)| k.clone())
            .collect();

        for key in ready_keys {
            self.send_next(core, ctx, &key, now);
        }
    }

    /// Sends the oldest waiting plan of an idle slot whose turn still runs, and forgets the slot
    /// when there is none.
    fn send_next<S: Store, D: DoorController>(
        &mut self,
        core: &mut Core<S>,
        ctx: &mut OwnerTaskContext<D>,
        key: &WakeKey,
        now: Time,
    ) {
        let Some(slot) = self.slots.get_mut(key) else {
            return;
        };
        slot.stop_debounce();
        while let Some(mut plan) = slot.waiting.pop_front() {
            if !refresh_waiting_plan(core, ctx, &mut plan, now) {
                continue;
            }
            slot.active_request_id = plan.trigger_event_id;
            if let Some(rid) = plan.trigger_event_id {
                self.request_to_key.insert(rid, key.clone());
            }
            spawn_model_effect(core, ctx, ModelPurpose::Reason, plan);
            return;
        }
        self.slots.remove(key);
    }

    /// A message joined a turn at `key`. When its first prompt still waits for the person to
    /// finish typing, it waits a little longer.
    fn slide_debounce(&mut self, key: &WakeKey, debounce_ms: u64, max_wait_ms: u64, now: Time) {
        if let Some(slot) = self.slots.get_mut(key)
            && slot.debounce_deadline.is_some()
        {
            slot.slide_debounce(debounce_ms, max_wait_ms, now);
        }
    }
}

fn is_percept_trigger<S: Store>(core: &Core<S>, plan: &ContextPlan) -> bool {
    plan.trigger_event_id.is_some_and(|id| {
        core.store()
            .get(id)
            .ok()
            .flatten()
            .is_some_and(|rec| rec.kind == EventKind::Percept)
    })
}

pub(crate) fn jiff_cron_mapper(
    timezone: &str,
    epoch_ms: i64,
) -> Option<monoharness_core::LocalCronFields> {
    let tz = jiff::tz::TimeZone::get(timezone.trim()).unwrap_or(jiff::tz::TimeZone::UTC);
    let ts = jiff::Timestamp::from_millisecond(epoch_ms).ok()?;
    let zoned = ts.to_zoned(tz);
    Some(monoharness_core::LocalCronFields {
        minute: u32::try_from(zoned.minute()).ok()?,
        hour: u32::try_from(zoned.hour()).ok()?,
        dom: u32::try_from(zoned.day()).ok()?,
        month: u32::try_from(zoned.month()).ok()?,
        dow: u32::try_from(zoned.weekday().to_sunday_zero_offset()).ok()?,
    })
}

async fn run_core_owner_task<S, F, D>(
    open_store: F,
    core_config: CoreConfig,
    mut ctx: OwnerTaskContext<D>,
    ready_tx: oneshot::Sender<Result<(), GatewayError>>,
) where
    S: Store + 'static,
    F: FnOnce() -> Result<S, StoreError>,
    D: DoorController,
{
    let _ingress_close_guard = IngressCloseGuard(ctx.ingress.clone());

    let store = match open_store() {
        Ok(s) => s,
        Err(err) => {
            let _ = ready_tx.send(Err(GatewayError::Store(err.to_string())));
            return;
        }
    };

    let core_config_template = core_config.clone();
    let mut core = match Core::open(store, core_config) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(GatewayError::Core(err.to_string())));
            return;
        }
    };
    core.set_soul_timezone(
        &ctx.base_config.soul.timezone,
        Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
    );
    let startup_now = ctx.clock.now();
    let _ = monoharness_core::ensure_night_sleep_monitor(&mut core, startup_now);
    let startup_events = core
        .store()
        .read_in_order(None, usize::MAX)
        .unwrap_or_default();
    seed_budget_from_events(&ctx.budget, &startup_events, startup_now);

    let (used, limit) = ctx.budget.snapshot(startup_now);
    core.set_daily_budget(used as f64, limit.unwrap_or(0) as f64);

    ctx.doors.replay_from_store_events(&startup_events);
    for (action_id, h_act) in ctx.doors.pending_approvals() {
        index_insert(
            &mut ctx.action_owners,
            action_id,
            crate::souls::DEFAULT_SOUL_ID,
            Some(h_act),
        );
    }
    ctx.doors.sync_state_epoch(core.state().epoch);
    publish_soul_seq(
        &ctx.event_seqs,
        &ctx.souls_changed,
        crate::souls::DEFAULT_SOUL_ID,
        core.state().last_seq.as_u64(),
    );

    let mut wake_by_soul: std::collections::BTreeMap<String, WakeCoordinator> =
        std::collections::BTreeMap::new();
    wake_by_soul.insert(
        crate::souls::DEFAULT_SOUL_ID.to_owned(),
        WakeCoordinator::default(),
    );

    if core.state().startup_recovery_pending {
        let now = ctx.clock.now();
        ctx.doors.sync_runtime_state(
            core.state().last_seq,
            now,
            used,
            &ctx.router.all_capabilities(),
        );
        ctx.doors.sync_state_epoch(core.state().epoch);
        ctx.stats.enter_step();
        let recovery_res = core.recover_startup(now, &mut ctx.doors);
        ctx.stats.exit_step();
        persist_door_approval_events(&mut core, &mut ctx);
        match recovery_res {
            Ok(effects) => {
                dispatch_step_effects(
                    &mut core,
                    &mut ctx,
                    wake_by_soul
                        .entry(crate::souls::DEFAULT_SOUL_ID.to_owned())
                        .or_default(),
                    effects,
                    None,
                    now,
                );
            }
            Err(err) => {
                ctx.diagnostics.log(
                    now,
                    LogLevel::Error,
                    "gateway.core",
                    &format!("startup recovery failed: {err}"),
                );
            }
        }
    }

    let _ = ready_tx.send(Ok(()));

    let startup_at = ctx.clock.now();
    let sleep_not_before = startup_at.saturating_add_ms(core.config().sleep_idle_ms);
    let mut bundles: std::collections::BTreeMap<String, SoulBundle<S>> =
        std::collections::BTreeMap::new();
    bundles.insert(
        crate::souls::DEFAULT_SOUL_ID.to_owned(),
        SoulBundle::Default(core),
    );
    let mut current_soul: String = crate::souls::DEFAULT_SOUL_ID.to_owned();
    let mut last_fired_by_soul: std::collections::HashMap<String, Option<Time>> =
        std::collections::HashMap::new();
    let mut guest_notice_cooldown: std::collections::HashMap<
        (monoharness_protocol::PlaceId, monoharness_protocol::ActorId),
        Time,
    > = std::collections::HashMap::new();

    loop {
        // 1. Drain all pending ingress items in strict A > B > C order.
        while let Some((_class, mut env)) = ctx.ingress.try_pop() {
            // Untagged receipts resolve their origin soul from the ownership
            // index; unknown/ambiguous ownership fails closed (dropped with
            // a log line), never delivered to the default core.
            if env.soul_id.is_none()
                && let Input::Receipt(receipt) = &env.input
                && let Some(owner) = lookup_receipt_soul(&ctx.action_owners, &receipt.action_id)
            {
                env.soul_id = Some(owner);
            }
            let mut target_id = env
                .soul_id
                .clone()
                .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
            if env.soul_id.is_none() {
                if let Input::Receipt(receipt) = &env.input {
                    // Single-soul deployments have no ownership ambiguity:
                    // receipts for actions dispatched outside the dispatcher
                    // (legacy direct-router paths) keep their historical
                    // default-core routing. Multi-soul registries fail closed.
                    let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
                    let ids = reg.soul_ids();
                    if ids.is_empty() || (ids.len() == 1 && ids[0] == crate::souls::DEFAULT_SOUL_ID)
                    {
                        // fall through with untagged envelope -> default soul
                    } else {
                        ctx.diagnostics.log(
                            ctx.clock.now(),
                            LogLevel::Error,
                            "gateway.souls",
                            &format!(
                                "dropping receipt for action {}: ownership unknown or ambiguous",
                                receipt.action_id.as_str()
                            ),
                        );
                        if let Some(ack) = env.ack {
                            let _ = ack.send(Err(GatewayError::Core(
                                "receipt ownership unknown or ambiguous".to_owned(),
                            )));
                        }
                        continue;
                    }
                }
                if let Input::Percept(p) = &env.input {
                    if let Some(bound) = place_bound_soul(&ctx.soul_data_root, &p.place) {
                        target_id = bound;
                    }
                    if let Some(spoofed) = spoofed_addressee(&ctx.soul_data_root, p, &target_id) {
                        ctx.diagnostics.log(
                            ctx.clock.now(),
                            LogLevel::Error,
                            "gateway.souls",
                            &format!(
                                "refusing percept at {} addressed to soul {spoofed} but routed to {target_id}",
                                p.place.as_str()
                            ),
                        );
                        if let Some(ack) = env.ack {
                            let _ = ack.send(Err(GatewayError::Core(format!(
                                "percept addressed to soul {spoofed} refused"
                            ))));
                        }
                        continue;
                    }
                }
            }
            let mut ensure_err = if bundles.contains_key(&target_id) {
                match revalidate_soul_bundle(
                    &mut bundles,
                    &ctx.soul_data_root,
                    &target_id,
                    &ctx.soul_supervisors,
                ) {
                    Ok(()) => None,
                    Err(e) if e.starts_with("soul epoch stale:") => {
                        ctx.model_exec.live_model().remove_soul_routes(&target_id);
                        ctx.model_exec.remove_soul_render_config(&target_id);
                        ctx.soul_languages.remove(&target_id);
                        None
                    }
                    Err(e) => {
                        ctx.model_exec.live_model().remove_soul_routes(&target_id);
                        ctx.model_exec.remove_soul_render_config(&target_id);
                        ctx.soul_languages.remove(&target_id);
                        Some(e)
                    }
                }
            } else {
                None
            };
            if ensure_err.is_none() && !bundles.contains_key(&target_id) {
                let args = SoulBundleArgs::from_ctx(&ctx, &core_config_template);
                match ensure_soul_bundle(&mut bundles, &args, &target_id).await {
                    Ok(soul_lang) => {
                        ctx.soul_languages.insert(target_id.clone(), soul_lang);
                    }
                    Err(e) => {
                        ensure_err = Some(e);
                    }
                }
            }
            seed_bundle_owners(&bundles, &mut ctx, &target_id);
            if let Some(reason) = ensure_err {
                ctx.diagnostics.log(
                    ctx.clock.now(),
                    LogLevel::Warn,
                    "gateway.souls",
                    &format!("refusing turn for soul {target_id}: {reason}"),
                );
                if let Some(ack) = env.ack {
                    let _ = ack.send(Err(GatewayError::Core(reason)));
                }
                continue;
            }
            if current_soul != target_id {
                // Global doors belong to the default soul; extra souls swap in
                // their own bundle doors inside process_envelope, keeping the
                // default soul's doors intact across switches.
                if target_id == crate::souls::DEFAULT_SOUL_ID
                    && let Some(epoch) = bundle_epoch(&bundles, &target_id)
                {
                    ctx.doors.sync_state_epoch(epoch);
                }
                current_soul = target_id.clone();
            }
            trace_await(
                "ingress",
                &format!("soul={target_id} input={}", trace_input_label(&env.input)),
            );
            let lf = last_fired_by_soul.entry(target_id.clone()).or_insert(None);
            process_envelope(
                &mut bundles,
                &target_id,
                &mut wake_by_soul,
                env,
                &mut ctx,
                &mut guest_notice_cooldown,
                lf,
            );
        }

        // 2. Drain pending model usage events, non-blocking control commands, and expired burst
        //    debounce batches before sleeping.
        drain_pending_usage(&mut bundles, &mut ctx);
        while let Ok(cmd) = ctx.control_rx.try_recv() {
            if handle_control_routed(
                cmd,
                &mut bundles,
                &mut ctx,
                &mut wake_by_soul,
                &core_config_template,
            )
            .await
            {
                return;
            }
        }
        let flush_now = ctx.clock.now();
        for (sid, coord) in wake_by_soul.iter_mut() {
            match bundles.get_mut(sid) {
                Some(SoulBundle::Default(c)) => {
                    coord.flush_expired_debounces(c, &mut ctx, flush_now)
                }
                Some(SoulBundle::Extra(c, _, _)) => {
                    coord.flush_expired_debounces(c, &mut ctx, flush_now)
                }
                None => {}
            }
        }

        // 3. Compute nearest due time from Core, deferring overdue idle sleep consolidation
        //    until the freshly started daemon has been idle for `sleep_idle_ms`.
        let mut due_by_soul: Vec<(String, Time)> = Vec::new();
        for (sid, bundle) in bundles.iter() {
            let due = match bundle {
                SoulBundle::Default(c) => c.next_due_with_sleep_floor(sleep_not_before),
                SoulBundle::Extra(c, _, _) => c.next_due_with_sleep_floor(sleep_not_before),
            };
            let last = last_fired_by_soul.get(sid).copied().flatten();
            if due != last {
                last_fired_by_soul.insert(sid.clone(), None);
            }
            if let Some(d) = due
                && last != Some(d)
            {
                due_by_soul.push((sid.clone(), d));
            }
        }
        due_by_soul.sort_by_key(|(_, d)| *d);
        let active_due = due_by_soul.first().map(|(_, d)| *d);
        let debounce_due = wake_by_soul
            .values()
            .filter_map(|c| c.earliest_debounce_deadline())
            .min();

        // 4. Wait for next ingress, usage event, control command, debounce batch, or Core timer.
        let due_fut = async {
            match active_due {
                Some(deadline) => ctx.clock.sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        let debounce_fut = async {
            match debounce_due {
                Some(deadline) => ctx.clock.sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            cmd = ctx.control_rx.recv() => {
                match cmd {
                    Some(c) => {
                        if handle_control_routed(c, &mut bundles, &mut ctx, &mut wake_by_soul, &core_config_template).await {
                            return;
                        }
                    }
                    None => {
                        drain_pending_usage(&mut bundles, &mut ctx);
                        return;
                    }
                }
            }
            Some(usage) = ctx.usage_rx.recv() => {
                persist_usage_to_bundles(&mut bundles, &ctx, usage);
                drain_pending_usage(&mut bundles, &mut ctx);
            }
            _ = ctx.ingress.notified() => {}
            _ = debounce_fut => {
                let flush_now = ctx.clock.now();
        for (sid, coord) in wake_by_soul.iter_mut() {
            match bundles.get_mut(sid) {
                Some(SoulBundle::Default(c)) => coord.flush_expired_debounces(c, &mut ctx, flush_now),
                Some(SoulBundle::Extra(c, _, _)) => coord.flush_expired_debounces(c, &mut ctx, flush_now),
                None => {}
            }
        }
            }
            _ = due_fut => {
                if let Some(due_time) = active_due {
                    for (sid, d) in due_by_soul.iter().filter(|(_, d)| *d == due_time) {
                        last_fired_by_soul.insert(sid.clone(), Some(*d));
                        if let Err(err) = ctx.ingress.try_submit_for_soul(Some(sid.clone()), Input::Tick, None) {
                            ctx.diagnostics.log(ctx.clock.now(), LogLevel::Warn, "gateway.timer", &format!("failed to enqueue scheduled Tick: {err}"));
                        }
                    }
                }
            }
        }
    }
}

/// Per-soul door slot in the owner context: exactly one soul's doors are active
/// while the single dispatcher steps that soul's core. Swapped in/out around
/// `process_one` for extra souls (the previous slot value is held in a local
/// during the step and restored immediately after).
enum DoorsSlot<D: DoorController> {
    Global(D),
    Extra(Box<crate::seams::ValveDoorController>),
}

impl<D: DoorController> Doors for DoorsSlot<D> {
    fn inbound(
        &mut self,
        percept: &mut monoharness_protocol::Percept,
    ) -> monoharness_core::DoorDecision {
        match self {
            DoorsSlot::Global(d) => d.inbound(percept),
            DoorsSlot::Extra(d) => d.inbound(percept),
        }
    }
    fn context(&mut self, plan: &mut ContextPlan) -> monoharness_core::DoorDecision {
        match self {
            DoorsSlot::Global(d) => d.context(plan),
            DoorsSlot::Extra(d) => d.context(plan),
        }
    }
    fn action(
        &mut self,
        action: &mut monoharness_protocol::Action,
    ) -> monoharness_core::DoorDecision {
        match self {
            DoorsSlot::Global(d) => d.action(action),
            DoorsSlot::Extra(d) => d.action(action),
        }
    }
    fn observe_item_audiences(&mut self, items: &[(EventId, Audience)]) {
        match self {
            DoorsSlot::Global(d) => d.observe_item_audiences(items),
            DoorsSlot::Extra(d) => d.observe_item_audiences(items),
        }
    }
    fn observe_conversation(
        &mut self,
        action_id: &ActionId,
        place: Option<&monoharness_protocol::PlaceId>,
    ) {
        match self {
            DoorsSlot::Global(d) => d.observe_conversation(action_id, place),
            DoorsSlot::Extra(d) => d.observe_conversation(action_id, place),
        }
    }
    fn observe_destination(&mut self, action_id: &ActionId, readers: Option<Audience>) {
        match self {
            DoorsSlot::Global(d) => d.observe_destination(action_id, readers),
            DoorsSlot::Extra(d) => d.observe_destination(action_id, readers),
        }
    }
}

impl<D: DoorController> DoorController for DoorsSlot<D> {
    fn sync_runtime_state(
        &mut self,
        log_seq: monoharness_core::LogSeq,
        now: Time,
        daily_tokens_used: u64,
        capabilities: &[monoharness_protocol::CapabilityDescriptor],
    ) {
        match self {
            DoorsSlot::Global(d) => {
                d.sync_runtime_state(log_seq, now, daily_tokens_used, capabilities)
            }
            DoorsSlot::Extra(d) => {
                d.sync_runtime_state(log_seq, now, daily_tokens_used, capabilities)
            }
        }
    }
    fn sync_state_epoch(&mut self, state_epoch: u64) {
        match self {
            DoorsSlot::Global(d) => d.sync_state_epoch(state_epoch),
            DoorsSlot::Extra(d) => d.sync_state_epoch(state_epoch),
        }
    }
    fn sync_peer_loop_state(
        &mut self,
        automated_actors: std::collections::BTreeSet<ActorId>,
        consecutive_by_place: std::collections::BTreeMap<PlaceId, u32>,
    ) {
        match self {
            DoorsSlot::Global(d) => d.sync_peer_loop_state(automated_actors, consecutive_by_place),
            DoorsSlot::Extra(d) => d.sync_peer_loop_state(automated_actors, consecutive_by_place),
        }
    }
    fn set_wake_hint(&mut self, hint: monoharness_valve::WakeDispatchHint) {
        match self {
            DoorsSlot::Global(d) => d.set_wake_hint(hint),
            DoorsSlot::Extra(d) => d.set_wake_hint(hint),
        }
    }
    fn take_pending_digest_holds(&mut self) -> Vec<monoharness_valve::HeldDigestSchedule> {
        match self {
            DoorsSlot::Global(d) => d.take_pending_digest_holds(),
            DoorsSlot::Extra(d) => d.take_pending_digest_holds(),
        }
    }
    fn approved_action_ids(&self) -> Vec<ActionId> {
        match self {
            DoorsSlot::Global(d) => d.approved_action_ids(),
            DoorsSlot::Extra(d) => d.approved_action_ids(),
        }
    }
    fn replay_from_store_events(&mut self, events: &[EventRecord]) {
        match self {
            DoorsSlot::Global(d) => d.replay_from_store_events(events),
            DoorsSlot::Extra(d) => d.replay_from_store_events(events),
        }
    }
    fn sync_item_audiences(&mut self, events: &[EventRecord]) {
        match self {
            DoorsSlot::Global(d) => d.sync_item_audiences(events),
            DoorsSlot::Extra(d) => d.sync_item_audiences(events),
        }
    }
    fn resolve_approval(
        &mut self,
        params: &ApprovalResolveParams,
    ) -> Option<Result<ApprovalResolveResult, Waist2Error>> {
        match self {
            DoorsSlot::Global(d) => d.resolve_approval(params),
            DoorsSlot::Extra(d) => d.resolve_approval(params),
        }
    }
    fn record_in_band_rejection_audit(&mut self, params: &ApprovalResolveParams, detail: &str) {
        match self {
            DoorsSlot::Global(d) => d.record_in_band_rejection_audit(params, detail),
            DoorsSlot::Extra(d) => d.record_in_band_rejection_audit(params, detail),
        }
    }
    fn take_pending_approval_events(&mut self) -> Vec<EventRecord> {
        match self {
            DoorsSlot::Global(d) => d.take_pending_approval_events(),
            DoorsSlot::Extra(d) => d.take_pending_approval_events(),
        }
    }
    fn reload_valve(&mut self, config: crate::config::PolicySections<'_>) -> bool {
        match self {
            DoorsSlot::Global(d) => d.reload_valve(config),
            DoorsSlot::Extra(d) => d.reload_valve(config),
        }
    }
    fn take_approved_action(
        &mut self,
        action_id: &ActionId,
    ) -> Option<monoharness_protocol::Action> {
        match self {
            DoorsSlot::Global(d) => d.take_approved_action(action_id),
            DoorsSlot::Extra(d) => d.take_approved_action(action_id),
        }
    }
    fn take_pending_denial_receipt(
        &mut self,
        action_id: &ActionId,
    ) -> Option<monoharness_protocol::Receipt> {
        match self {
            DoorsSlot::Global(d) => d.take_pending_denial_receipt(action_id),
            DoorsSlot::Extra(d) => d.take_pending_denial_receipt(action_id),
        }
    }
    fn withdraw_approval(&mut self, action_id: &ActionId) {
        match self {
            DoorsSlot::Global(d) => d.withdraw_approval(action_id),
            DoorsSlot::Extra(d) => d.withdraw_approval(action_id),
        }
    }
    fn pending_approvals(&self) -> Vec<(ActionId, String)> {
        match self {
            DoorsSlot::Global(d) => d.pending_approvals(),
            DoorsSlot::Extra(d) => d.pending_approval_pairs(),
        }
    }
    fn has_live_approval_manager(&self) -> bool {
        match self {
            DoorsSlot::Global(d) => d.has_live_approval_manager(),
            DoorsSlot::Extra(_) => true,
        }
    }
}

// Bundles live behind BTreeMap entries; the size asymmetry is intentional and
// boxing the default-soul core would churn every generic call site.
#[allow(clippy::large_enum_variant)]
enum SoulBundle<S: Store> {
    Default(Core<S>),
    Extra(
        Core<monoharness_store::SegmentedStore>,
        Option<crate::seams::ValveDoorController>,
        u64,
    ),
}

fn bundle_epoch<S: Store>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    soul_id: &str,
) -> Option<u64> {
    match bundles.get(soul_id) {
        Some(SoulBundle::Default(core)) => Some(core.state().epoch),
        Some(SoulBundle::Extra(core, _, _)) => Some(core.state().epoch),
        None => None,
    }
}

fn default_core_mut<S: Store>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
) -> &mut Core<S> {
    match bundles.get_mut(crate::souls::DEFAULT_SOUL_ID) {
        Some(SoulBundle::Default(core)) => core,
        _ => unreachable!("default soul bundle always present"),
    }
}

/// Owned snapshot of everything bundle creation needs from the owner context.
/// Passed into `ensure_soul_bundle` instead of `&OwnerTaskContext<D>` so the
/// dispatcher never holds `&ctx` across the `spawn_blocking` await (that
/// would require `D: Sync`); every field here is `Sync`.
struct SoulBundleArgs {
    data_root: std::path::PathBuf,
    base_config: GatewayConfig,
    provider_secrets: monoharness_reason::ProviderSecrets,
    main_provider_override: Option<Arc<dyn ModelProvider>>,
    model_exec: GatewayModelExecutor,
    now: Time,
    live_model: crate::provider::LiveModel,
    template: CoreConfig,
    router: BodyRouter,
    clock: Arc<dyn Clock>,
    diagnostics: DiagnosticSink,
    plugin_configs: Vec<crate::config::PluginConfig>,
    plugin_secrets_path: Option<std::path::PathBuf>,
    plugin_config_dir: Option<std::path::PathBuf>,
    plugin_rbac_enabled: bool,
    supervisors: SoulSupervisors,
    soul_budgets: SoulBudgets,
}

impl SoulBundleArgs {
    fn from_ctx<D: DoorController>(ctx: &OwnerTaskContext<D>, template: &CoreConfig) -> Self {
        use crate::sync_util::UnpoisonedRwLockExt;
        let secrets = ctx
            .provider_secrets
            .read_unpoisoned("provider secrets lock")
            .clone();
        Self {
            data_root: ctx.soul_data_root.clone(),
            base_config: ctx.base_config.clone(),
            provider_secrets: secrets,
            main_provider_override: ctx.main_provider_override.clone(),
            model_exec: ctx.model_exec.clone(),
            now: ctx.clock.now(),
            live_model: ctx.model_exec.live_model().clone(),
            template: template.clone(),
            router: ctx.router.clone(),
            clock: Arc::clone(&ctx.clock),
            diagnostics: ctx.diagnostics.clone(),
            plugin_configs: ctx.plugin_configs.clone(),
            plugin_secrets_path: ctx.plugin_secrets_path.clone(),
            plugin_config_dir: ctx.plugin_config_dir.clone(),
            plugin_rbac_enabled: ctx.plugin_rbac_enabled,
            supervisors: Arc::clone(&ctx.soul_supervisors),
            soul_budgets: Arc::clone(&ctx.soul_budgets),
        }
    }
}

/// True when every capability matched by `entry` is also matched by `cover`.
/// Pattern forms: `*` (all), `pre*` (prefix), exact id. Fail-closed on mixed forms.
fn capability_pattern_covers(cover: &str, entry: &str) -> bool {
    if cover == "*" {
        return true;
    }
    match (cover.strip_suffix('*'), entry.strip_suffix('*')) {
        (Some(cp), Some(ep)) => ep.starts_with(cp),
        (Some(cp), None) => entry.starts_with(cp),
        (None, Some(_)) => false,
        (None, None) => cover == entry,
    }
}

/// Applies per-soul `rbac.allow`/`rbac.deny` as a strictly narrowing layer:
/// role allows survive only when covered by a soul allow pattern; soul deny
/// patterns are unioned (deny is evaluated before allow/tier grants in Valve).
fn apply_rbac_narrowing(cfg: &mut GatewayConfig, allow: Option<&[String]>, deny: &[String]) {
    if allow.is_none() && deny.is_empty() {
        return;
    }
    let rbac = cfg.rbac.get_or_insert_with(Default::default);
    if let Some(allow) = allow {
        for role in rbac.roles.values_mut() {
            role.allow
                .retain(|e| allow.iter().any(|p| capability_pattern_covers(p, e)));
        }
    }
    if !deny.is_empty() {
        for role in rbac.roles.values_mut() {
            for d in deny {
                if !role.deny.iter().any(|x| x == d) {
                    role.deny.push(d.clone());
                }
            }
        }
    }
}

fn apply_rbac_override(cfg: &mut GatewayConfig, rbac_val: &serde_json::Value) {
    let path_list = |map: &serde_json::Map<String, serde_json::Value>, key: &str| {
        map.get(key).and_then(|v| v.as_array()).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect::<Vec<String>>()
        })
    };
    let has_narrowing = rbac_val
        .as_object()
        .is_some_and(|m| m.contains_key("allow") || m.contains_key("deny"));
    if !has_narrowing
        && let Ok(full) = serde_json::from_value::<monoharness_valve::RbacConfig>(rbac_val.clone())
    {
        cfg.rbac = Some(full);
        return;
    }
    let Some(map) = rbac_val.as_object() else {
        return;
    };
    let allow = path_list(map, "allow");
    let deny = path_list(map, "deny").unwrap_or_default();
    let rbac = cfg.rbac.get_or_insert_with(Default::default);
    if let Some(fb) = map.get("fallback_role") {
        rbac.fallback_role = fb.as_str().map(ToOwned::to_owned);
    }
    if let Some(roles_val) = map.get("roles")
        && let Ok(roles) = serde_json::from_value::<
            std::collections::BTreeMap<String, monoharness_valve::RoleDefinition>,
        >(roles_val.clone())
    {
        rbac.roles = roles;
    }
    if let Some(ar_val) = map.get("actor_roles")
        && let Ok(ar) = serde_json::from_value::<std::collections::BTreeMap<ActorId, Vec<String>>>(
            ar_val.clone(),
        )
    {
        rbac.actor_roles = ar;
    }
    if let Some(pl_val) = map.get("places")
        && let Ok(pl) = serde_json::from_value::<
            std::collections::BTreeMap<PlaceId, monoharness_valve::PlaceAccessRule>,
        >(pl_val.clone())
    {
        rbac.places = pl;
    }
    if let Some(pb_val) = map.get("permission_bases")
        && let Ok(pb) = serde_json::from_value::<
            std::collections::BTreeMap<String, Option<monoharness_valve::RoleTier>>,
        >(pb_val.clone())
    {
        rbac.permission_bases = pb;
    }
    apply_rbac_narrowing(cfg, allow.as_deref(), &deny);
}

pub(crate) fn soul_effective_gateway_config(
    base: &GatewayConfig,
    rec: &crate::souls::SoulRecord,
) -> Result<(GatewayConfig, bool), String> {
    apply_soul_config_overlay(base, &rec.soul_id, &rec.display_name, &rec.config_redacted)
}

/// Applies a per-soul JSON config patch/snapshot onto `base`, returning `(effective_config, model_differs)`.
pub fn apply_soul_config_overlay(
    base: &GatewayConfig,
    soul_id: &str,
    display_name: &str,
    config: &serde_json::Value,
) -> Result<(GatewayConfig, bool), String> {
    let mut cfg = base.clone();
    if !display_name.trim().is_empty() {
        cfg.soul.name = display_name.to_owned();
    }
    let c = config;

    if let Some(dn) = c.get("display_name").and_then(|v| v.as_str())
        && !dn.trim().is_empty()
    {
        cfg.soul.name = dn.to_owned();
    }
    if let Some(lang) = c
        .pointer("/soul/language")
        .or_else(|| c.get("language"))
        .and_then(|v| v.as_str())
    {
        let norm = crate::notices::normalize_soul_language(lang)
            .ok_or_else(|| format!("invalid language '{lang}' for soul '{soul_id}'"))?;
        cfg.soul.language = norm.to_owned();
    }
    if let Some(tz) = c
        .pointer("/soul/timezone")
        .or_else(|| c.get("timezone"))
        .and_then(|v| v.as_str())
    {
        let tz_trim = tz.trim();
        if tz_trim.is_empty() || jiff::tz::TimeZone::get(tz_trim).is_err() {
            return Err(format!("invalid timezone '{tz}' for soul '{soul_id}'"));
        }
        cfg.soul.timezone = tz_trim.to_owned();
    }
    if let Some(name) = c.pointer("/soul/name").and_then(|v| v.as_str())
        && !name.trim().is_empty()
    {
        cfg.soul.name = name.to_owned();
    }
    if let Some(seed) = c
        .pointer("/soul/seed")
        .or_else(|| c.get("seed"))
        .and_then(|v| v.as_u64())
    {
        cfg.soul.seed = seed;
    }

    if let Some(model_str) = c.get("model").and_then(|v| v.as_str()) {
        cfg.model.model = model_str.to_owned();
    } else if let Some(m_obj) = c.get("model").and_then(|v| v.as_object()) {
        if let Some(m) = m_obj.get("alias").and_then(|v| v.as_str()) {
            cfg.model.model = m.to_owned();
        }
        if let Some(b) = m_obj.get("daily_token_budget") {
            cfg.model.daily_token_budget = b.as_u64();
        }
        if let Some(mot) = m_obj.get("max_output_tokens") {
            cfg.model.max_output_tokens = mot.as_u64().map(|v| v as u32);
        }
        if let Some(t) = m_obj.get("temperature") {
            cfg.model.temperature = t.as_f64().map(|f| f as f32);
        }
        if let Some(re) = m_obj.get("reasoning_effort") {
            cfg.model.reasoning_effort = re
                .as_str()
                .filter(|s| *s != "auto")
                .and_then(|s| s.parse::<monoharness_reason::ReasoningEffort>().ok());
        }
        if let Some(purposes) = m_obj.get("purposes").and_then(|v| v.as_object()) {
            for (pname, pval) in purposes {
                if pval.is_null() {
                    cfg.model.purposes.remove(pname);
                } else if let Some(po) = pval.as_object()
                    && let Some(m) = po.get("alias").and_then(|v| v.as_str())
                {
                    cfg.model.purposes.insert(
                        pname.clone(),
                        crate::config::PurposeModelConfig {
                            model: m.to_owned(),
                        },
                    );
                }
            }
        }
    }

    if let Some(limits) = c.get("limits").and_then(|v| v.as_object()) {
        if let Some(b) = limits.get("daily_token_budget").and_then(|v| v.as_u64()) {
            cfg.model.daily_token_budget =
                Some(cfg.model.daily_token_budget.map_or(b, |cur| cur.min(b)));
        }
        if let Some(m) = limits.get("max_output_tokens").and_then(|v| v.as_u64()) {
            let capped = u32::try_from(m).unwrap_or(u32::MAX);
            cfg.model.max_output_tokens = Some(
                cfg.model
                    .max_output_tokens
                    .map_or(capped, |cur| cur.min(capped)),
            );
        }
    }

    if let Some(v_obj) = c.get("valve").and_then(|v| v.as_object()) {
        if let Some(mode) = v_obj.get("mode").and_then(|v| v.as_str()) {
            cfg.valve.mode = mode.to_owned();
        }
        if let Some(mcw) = v_obj.get("max_chain_wakes").and_then(|v| v.as_u64()) {
            cfg.valve.max_chain_wakes = mcw as u32;
        }
        if let Some(b) = v_obj.get("guest_access").and_then(|v| v.as_bool()) {
            cfg.valve.guest_access = b;
        }
        if let Some(b) = v_obj.get("cedar_abac").and_then(|v| v.as_bool()) {
            cfg.valve.cedar_abac = b;
        }
        if let Some(b) = v_obj.get("line2_scope").and_then(|v| v.as_bool()) {
            cfg.valve.line2_scope = b;
        }
        if let Some(b) = v_obj.get("taint_blocking").and_then(|v| v.as_bool()) {
            cfg.valve.taint_blocking = b;
        }
        if let Some(b) = v_obj.get("pending_approval").and_then(|v| v.as_bool()) {
            cfg.valve.pending_approval = b;
        }
        if let Some(b) = v_obj.get("budget_guard").and_then(|v| v.as_bool()) {
            cfg.valve.budget_guard = b;
        }
        if let Some(b) = v_obj.get("chain_brake").and_then(|v| v.as_bool()) {
            cfg.valve.chain_brake = b;
        }
        if let Some(b) = v_obj.get("quiet_hours").and_then(|v| v.as_bool()) {
            cfg.valve.quiet_hours = b;
        }
        if let Some(s) = v_obj.get("quiet_hours_start").and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                cfg.valve.quiet_hours_start = None;
            } else if crate::config::parse_quiet_hour_str(trimmed).is_ok() {
                cfg.valve.quiet_hours_start = Some(trimmed.to_owned());
            }
        }
        if let Some(s) = v_obj.get("quiet_hours_end").and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                cfg.valve.quiet_hours_end = None;
            } else if crate::config::parse_quiet_hour_str(trimmed).is_ok() {
                cfg.valve.quiet_hours_end = Some(trimmed.to_owned());
            }
        }
        if let Some(b) = v_obj.get("proactive_cap").and_then(|v| v.as_bool()) {
            cfg.valve.proactive_cap = b;
        }
    }

    if let Some(rbac_val) = c.get("rbac") {
        apply_rbac_override(&mut cfg, rbac_val);
    }

    if let Some(p_obj) = c.get("plugins").and_then(|v| v.as_object()) {
        for (pid, pval) in p_obj {
            if pval.is_null() {
                cfg.plugins.retain(|p| p.id != *pid);
                continue;
            }
            let Some(po) = pval.as_object() else {
                continue;
            };
            if let Some(existing) = cfg.plugins.iter_mut().find(|p| p.id == *pid) {
                if let Some(en) = po.get("enabled").and_then(|v| v.as_bool()) {
                    existing.enabled = en;
                }
                if let Some(dn) = po.get("display_name") {
                    existing.display_name = dn.as_str().map(ToOwned::to_owned);
                }
                if let Some(sb) = po.get("sandbox").and_then(|v| v.as_bool()) {
                    existing.sandbox = sb;
                }
                if let Some(k) = po.get("kind").and_then(|v| v.as_str())
                    && let Some(parsed) = crate::config::PluginKind::parse(k)
                {
                    existing.kind = parsed;
                }
                if let Some(args_arr) = po.get("args").and_then(|v| v.as_array())
                    && let BodyTransportConfig::Stdio { args, .. } = &mut existing.transport
                {
                    *args = args_arr
                        .iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect();
                }
            } else if let Some(cmd) = po.get("command").and_then(|v| v.as_str()) {
                let kind = po
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .and_then(crate::config::PluginKind::parse)
                    .unwrap_or(crate::config::PluginKind::Capability);
                let args = po
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                cfg.plugins.push(PluginConfig {
                    id: pid.clone(),
                    display_name: po
                        .get("display_name")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned),
                    enabled: po.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                    kind,
                    transport: BodyTransportConfig::Stdio {
                        command: cmd.to_owned(),
                        args,
                    },
                    dependencies: Vec::new(),
                    optional_dependencies: Vec::new(),
                    sandbox: po.get("sandbox").and_then(|v| v.as_bool()).unwrap_or(false),
                    managed: false,
                    runtime_managed_lifecycle: false,
                });
            }
            if let Some(perms) = po.get("permissions").and_then(|v| v.as_object()) {
                let rbac = cfg.rbac.get_or_insert_with(Default::default);
                let role_name = perms
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("member")
                    .to_owned();
                let entry = rbac.roles.entry(role_name.clone()).or_insert_with(|| {
                    monoharness_valve::RoleDefinition {
                        name: role_name,
                        base: monoharness_valve::RoleTier::Member,
                        allow: Vec::new(),
                        deny: Vec::new(),
                        approval: None,
                        label: None,
                        context: None,
                    }
                });
                if let Some(allow) = perms.get("allow").and_then(|v| v.as_array()) {
                    for cap in allow.iter().filter_map(|v| v.as_str()) {
                        if !entry.allow.iter().any(|c| c == cap) {
                            entry.allow.push(cap.to_owned());
                        }
                    }
                }
                if let Some(deny) = perms.get("deny").and_then(|v| v.as_array()) {
                    for cap in deny.iter().filter_map(|v| v.as_str()) {
                        if !entry.deny.iter().any(|c| c == cap) {
                            entry.deny.push(cap.to_owned());
                        }
                    }
                }
            }
        }
    }

    let model_differs = cfg.model != base.model;
    Ok((cfg, model_differs))
}

/// Plugins an assistant runs as its own instances.
fn soul_plugin_configs(
    args: &SoulBundleArgs,
    rec: &crate::souls::SoulRecord,
    eff_cfg: &GatewayConfig,
) -> Vec<crate::config::PluginConfig> {
    let own = rec.config_redacted.get("plugins");
    let configs = if own.is_some_and(serde_json::Value::is_object) {
        eff_cfg.effective_plugins()
    } else {
        args.plugin_configs.clone()
    };
    let is_on = plugin_is_on(
        &args.model_exec,
        &args.router,
        &args.data_root,
        &rec.soul_id,
        own,
    );
    configs
        .into_iter()
        .filter(|c| {
            let general = args.plugin_configs.iter().find(|p| p.id == c.id);
            is_on(&c.id, general.map_or(c.enabled, |p| p.enabled))
        })
        .map(|c| crate::config::PluginConfig { enabled: true, ..c })
        .collect()
}

/// Answers "is this plugin on for `soul_id`", given the plugin and its general switch.
fn plugin_is_on<'a>(
    model_exec: &GatewayModelExecutor,
    router: &'a BodyRouter,
    data_root: &'a std::path::Path,
    soul_id: &'a str,
    own: Option<&'a serde_json::Value>,
) -> impl Fn(&str, bool) -> bool + 'a {
    let supervisor = model_exec.plugin_supervisor_handle();
    move |id, general| {
        use crate::sync_util::UnpoisonedRwLockExt;
        let body = supervisor
            .read_unpoisoned("plugin supervisor lock")
            .as_ref()
            .and_then(|s| s.info(id))
            .and_then(|i| i.body_id);
        let scope = crate::plugins::plugin_scope(router, data_root, body.as_deref(), id);
        crate::plugins::plugin_on_for(soul_id, own, id, scope, general)
    }
}

fn soul_plugin_secret_names(
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    target: &str,
) -> Vec<String> {
    let mut names = reg.plugin_secret_names(target);
    if let Some(p_obj) = rec
        .config_redacted
        .get("plugins")
        .and_then(|v| v.as_object())
    {
        for pval in p_obj.values() {
            if let Some(arr) = pval.get("env_allowlist").and_then(|v| v.as_array()) {
                for item in arr.iter().filter_map(|v| v.as_str()) {
                    if !names.iter().any(|n| n == item) {
                        names.push(item.to_owned());
                    }
                }
            }
        }
    }
    names
}

fn soul_plugin_env_ctx(
    args: &SoulBundleArgs,
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    rbac_enabled: bool,
) -> crate::plugins::PluginEnvContext {
    let shared = args.plugin_secrets_path.as_deref();
    let ids = args.plugin_configs.iter().map(|p| p.id.as_str());
    let plugin_env = soul_plugin_env(&args.router, &args.data_root, shared, reg, rec, ids)
        .unwrap_or_else(|e| {
            args.diagnostics.log(
                args.now,
                LogLevel::Warn,
                "gateway.soul_plugins",
                &format!("soul '{}' plugin secrets unavailable: {e}", rec.soul_id),
            );
            std::collections::BTreeMap::new()
        });
    crate::plugins::PluginEnvContext {
        config_dir: args.plugin_config_dir.clone(),
        data_dir: Some(args.data_root.join("souls").join(&rec.soul_id)),
        rbac_enabled: args.plugin_rbac_enabled || rbac_enabled,
        plugin_env,
    }
}

/// Secrets entered for one assistant only.
pub(crate) fn soul_secrets_path(data_root: &std::path::Path, soul_id: &str) -> std::path::PathBuf {
    data_root.join("souls").join(soul_id).join("secrets.toml")
}

/// Secrets for the plugins of one assistant: from the shared ones those on its allowlist and
/// those that plugins for all assistants declare, then the ones entered for it.
pub(crate) fn soul_plugin_env<'a>(
    router: &BodyRouter,
    data_root: &std::path::Path,
    shared: Option<&std::path::Path>,
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    plugin_ids: impl Iterator<Item = &'a str>,
) -> Result<
    std::collections::BTreeMap<String, monoharness_reason::SecretString>,
    crate::secrets::SecretsLoadError,
> {
    let mut names = soul_plugin_secret_names(reg, rec, &rec.soul_id);
    for id in plugin_ids {
        let dirs = crate::plugins::default_plugin_candidate_dirs(data_root, id);
        let about = crate::plugins::plugin_visual_metadata(router, None, id, &dirs);
        if about.assistant_scope == crate::plugins::AssistantScope::AllAssistants {
            let secrets = about.config_schema.into_iter().filter(|f| f.secret);
            names.extend(secrets.map(|f| f.key));
        }
    }
    let mut env = std::collections::BTreeMap::new();
    if let Some(path) = shared {
        env = filter_plugin_secrets(&crate::secrets::load_plugin_env_secrets(path)?, &names);
    }
    let own = soul_secrets_path(data_root, &rec.soul_id);
    env.extend(crate::secrets::load_plugin_env_secrets(&own)?);
    Ok(env)
}

/// Keeps only allowlisted secret names (per-soul `plugin_secrets` config).
fn filter_plugin_secrets(
    all: &std::collections::BTreeMap<String, monoharness_reason::SecretString>,
    names: &[String],
) -> std::collections::BTreeMap<String, monoharness_reason::SecretString> {
    let mut out = std::collections::BTreeMap::new();
    for name in names {
        if let Some(value) = all.get(name) {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

#[cfg(test)]
mod soul_plugin_env_tests {
    use super::filter_plugin_secrets;
    use monoharness_reason::SecretString;

    #[test]
    fn filter_keeps_only_allowlisted_names() {
        let all: std::collections::BTreeMap<String, SecretString> = [
            ("ALLOWED".to_owned(), SecretString::new("yes")),
            ("DENIED".to_owned(), SecretString::new("no")),
        ]
        .into_iter()
        .collect();
        let filtered = filter_plugin_secrets(&all, &["ALLOWED".to_owned(), "MISSING".to_owned()]);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered["ALLOWED"].expose(), "yes");
        assert!(!filtered.contains_key("DENIED"));
        assert!(filter_plugin_secrets(&all, &[]).is_empty());
    }
}

/// Runs the plugins of one assistant: child processes bound to it only (registered
/// "{plugin}@{soul}"), with their own state directories and with the secrets of its
/// `plugin_secrets` allowlist. When they run already, only what changed is restarted.
async fn start_soul_plugins(
    args: &SoulBundleArgs,
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    eff_cfg: &GatewayConfig,
) {
    let target = rec.soul_id.as_str();
    let configs = soul_plugin_configs(args, rec, eff_cfg);
    let running = args
        .supervisors
        .lock_unpoisoned("soul supervisors lock")
        .get(target)
        .cloned();
    if let Some(running) = running {
        running.reload(configs).await;
        return;
    }
    if configs.is_empty() {
        return;
    }
    let env_ctx = soul_plugin_env_ctx(args, reg, rec, eff_cfg.rbac.is_some());
    let runlog =
        crate::runlog::RunLog::new(Arc::clone(&args.clock), args.diagnostics.clone(), None);
    let sup = Arc::new(
        crate::supervisor::PluginSupervisor::new_for_soul_with_router(
            args.router.clone(),
            env_ctx,
            Arc::clone(&args.clock),
            runlog,
            crate::supervisor::RestartPolicy::default(),
            configs,
            target.to_owned(),
        ),
    );
    args.supervisors
        .lock_unpoisoned("soul supervisors lock")
        .insert(target.to_owned(), Arc::clone(&sup));
    sup.start_enabled().await;
}

async fn ensure_soul_bundle<S: Store>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    args: &SoulBundleArgs,
    target: &str,
) -> Result<String, String> {
    if let Some(SoulBundle::Extra(_, _, _)) = bundles.get(target) {
        return Ok(args.base_config.soul.language.clone());
    }
    if target == crate::souls::DEFAULT_SOUL_ID {
        return Err("default soul bundle missing".to_owned());
    }
    let data_root = &args.data_root;
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    let Some(rec) = reg.soul_record(target) else {
        return Err(format!("soul not found: {target}"));
    };
    if rec.state != "registered" && rec.state != "active" {
        return Err(format!("soul not routable: {target} (state {})", rec.state));
    }
    let (eff_cfg, model_differs) = soul_effective_gateway_config(&args.base_config, &rec)?;
    if model_differs {
        let soul_routes = build_model_routes_async(
            &eff_cfg,
            &args.provider_secrets,
            args.main_provider_override.clone(),
        )
        .await
        .map_err(|e| {
            format!("soul '{target}' model routing failed closed (no fallback to default): {e}")
        })?;
        args.live_model.set_soul_routes(target, soul_routes);
    } else {
        args.live_model.register_soul_from_default(target);
    }

    let root = data_root.join("souls").join(target);
    let store = monoharness_store::SegmentedStore::open(monoharness_store::StoreConfig::new(root))
        .map_err(|e| e.to_string())?;
    let mut cfg = args.template.clone();
    cfg.seed = eff_cfg.soul.seed;
    cfg.daily_budget_limit = eff_cfg.model.daily_token_budget.unwrap_or(0) as f64;
    let mut core = Core::open(store, cfg).map_err(|e| e.to_string())?;
    core.set_soul_actor_id(monoharness_protocol::ActorId::new(target));
    core.set_soul_timezone(
        &eff_cfg.soul.timezone,
        Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
    );
    stop_soul_supervisor(&args.supervisors, target);
    start_soul_plugins(args, &reg, &rec, &eff_cfg).await;
    // Policy-bundle verification block_on()s a solver runtime internally, so
    // construction must run on a blocking thread (same pattern as cli/common.rs).
    let owner_actor = crate::governance::owner_actor_from_cfg(Some(eff_cfg.policy_sections()));
    let mut snapshot =
        crate::governance::build_valve_snapshot(eff_cfg.policy_sections(), &owner_actor, args.now);
    snapshot.known_actors.insert(ActorId::new(target));
    let valve_cfg = crate::governance::build_valve_config(eff_cfg.policy_sections());
    let valve = tokio::task::spawn_blocking(move || {
        monoharness_valve::Valve::with_default_policies(valve_cfg, snapshot)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let mut doors = crate::seams::ValveDoorController::new(valve);
    doors.attach_router(args.router.clone());
    let existing_events = core
        .store()
        .read_in_order(None, usize::MAX)
        .unwrap_or_default();
    doors.replay_from_store_events(&existing_events);
    doors.sync_state_epoch(core.state().epoch);
    args.model_exec.set_soul_render_config(target, &eff_cfg);
    {
        let mut guard = args.soul_budgets.lock_unpoisoned("soul budgets lock");
        let tracker = guard.entry(target.to_owned()).or_insert_with(|| {
            let t = DailyBudgetTracker::new(args.now, eff_cfg.model.daily_token_budget);
            seed_budget_from_events(&t, &existing_events, args.now);
            t
        });
        tracker.set_limit(eff_cfg.model.daily_token_budget);
    }
    let soul_language = eff_cfg.soul.language.clone();
    bundles.insert(
        target.to_owned(),
        SoulBundle::Extra(core, Some(doors), rec.epoch),
    );
    Ok(soul_language)
}

fn process_envelope<S: Store, D: DoorController>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    target_id: &str,
    coords: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    env: IngressEnvelope,
    ctx: &mut OwnerTaskContext<D>,
    guest_notice_cooldown: &mut std::collections::HashMap<
        (monoharness_protocol::PlaceId, monoharness_protocol::ActorId),
        Time,
    >,
    last_fired_due: &mut Option<Time>,
) {
    drain_pending_usage(bundles, ctx);
    let coord = coords.entry(target_id.to_owned()).or_default();
    match bundles.get_mut(target_id) {
        Some(SoulBundle::Default(core)) => {
            let now = ctx.clock.now();
            let limit = ctx.budget.snapshot(now).1;
            let soul_budget = {
                let mut guard = ctx.soul_budgets.lock_unpoisoned("soul budgets lock");
                guard
                    .entry(target_id.to_owned())
                    .or_insert_with(|| DailyBudgetTracker::new(now, limit))
                    .clone()
            };
            let saved = std::mem::replace(&mut ctx.budget, soul_budget);
            process_one(core, env, ctx, coord, guest_notice_cooldown, last_fired_due);
            ctx.budget = saved;
        }
        Some(SoulBundle::Extra(core, doors, _)) => {
            let now = ctx.clock.now();
            let limit = ctx.budget.snapshot(now).1;
            let soul_budget = {
                let mut guard = ctx.soul_budgets.lock_unpoisoned("soul budgets lock");
                guard
                    .entry(target_id.to_owned())
                    .or_insert_with(|| DailyBudgetTracker::new(now, limit))
                    .clone()
            };
            let saved_budget = std::mem::replace(&mut ctx.budget, soul_budget);
            let soul_lang = ctx
                .soul_languages
                .get(target_id)
                .cloned()
                .unwrap_or_else(|| ctx.soul_language.clone());
            let saved_lang = std::mem::replace(&mut ctx.soul_language, soul_lang);
            let extra_doors = doors
                .take()
                .expect("extra soul doors present outside its forwarded step");
            let saved_doors =
                std::mem::replace(&mut ctx.doors, DoorsSlot::Extra(Box::new(extra_doors)));
            process_one(core, env, ctx, coord, guest_notice_cooldown, last_fired_due);
            let restored = std::mem::replace(&mut ctx.doors, saved_doors);
            match restored {
                DoorsSlot::Extra(d) => *doors = Some(*d),
                _ => unreachable!("extra soul doors swapped back after step"),
            }
            ctx.soul_language = saved_lang;
            ctx.budget = saved_budget;
        }
        None => {}
    }
}

fn process_one<S2: Store, D: DoorController>(
    core: &mut Core<S2>,
    mut env: IngressEnvelope,
    ctx: &mut OwnerTaskContext<D>,
    wake_coord: &mut WakeCoordinator,
    guest_notice_cooldown: &mut std::collections::HashMap<
        (monoharness_protocol::PlaceId, monoharness_protocol::ActorId),
        Time,
    >,
    last_fired_due: &mut Option<Time>,
) {
    let now = ctx.clock.now();
    let (used, limit) = ctx.budget.snapshot(now);
    core.set_daily_budget(used as f64, limit.unwrap_or(0) as f64);
    let (soul_caps, settled) = soul_capability_view(ctx, core.state().soul_actor_id.as_str());
    offer_capabilities(core, ctx, &soul_caps, settled);
    ctx.doors
        .sync_runtime_state(core.state().last_seq, now, used, &soul_caps);
    ctx.doors.sync_state_epoch(core.state().epoch);
    let automated_actors = core
        .state()
        .actor_facts
        .iter()
        .filter_map(|(actor, facts)| facts.automated_peer.then_some(actor.clone()))
        .collect();
    ctx.doors.sync_peer_loop_state(
        automated_actors,
        core.state().consecutive_automated_turns_by_place.clone(),
    );
    core.set_model_context_window(
        ctx.model_exec
            .live_model()
            .context_window_for_soul(core.state().soul_actor_id.as_str(), ModelPurpose::Reason),
    );
    if let Input::ResumeTurns { approved } = &mut env.input {
        *approved = ctx.doors.approved_action_ids();
    }
    let prev_seq = core.state().last_seq;
    let is_tick = matches!(env.input, Input::Tick);
    let is_body_state = matches!(env.input, Input::BodyState(_));
    let finished_wake = match &env.input {
        Input::ModelResult { request_id, .. } | Input::ModelFailure { request_id, .. } => {
            Some(*request_id)
        }
        _ => None,
    };
    if let Some(request_id) = finished_wake
        && let Some(comp) = ctx
            .model_exec
            .take_compaction(core.state().soul_actor_id.as_str(), request_id)
        && let Err(err) = core.record_context_compaction(
            comp.place,
            comp.source_event_ids,
            comp.kept_event_ids,
            comp.summary.as_deref(),
            now,
        )
    {
        ctx.diagnostics.log(
            now,
            LogLevel::Warn,
            "gateway.compaction",
            &format!("failed to persist context.compacted marker: {err}"),
        );
    }
    let message_key = match &env.input {
        Input::Percept(message) => Some(wake_key(
            message.place.clone(),
            message.audience.members.iter().cloned().collect(),
        )),
        _ => None,
    };
    ctx.doors.set_wake_hint(derive_wake_hint(core, &env.input));
    ctx.stats.enter_step();
    let step_res = core.step(env.input, now, &mut ctx.doors);
    ctx.stats.exit_step();
    persist_door_approval_events(core, ctx);
    let pending_digests = ctx.doors.take_pending_digest_holds();
    let new_events = if core.state().last_seq > prev_seq {
        let latest_seq = core
            .store()
            .last_seq()
            .unwrap_or(core.state().last_seq)
            .as_u64();
        publish_soul_seq(
            &ctx.event_seqs,
            &ctx.souls_changed,
            core.state().soul_actor_id.as_str(),
            latest_seq,
        );
        core.store()
            .read_after_seq(Some(prev_seq), usize::MAX)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if !new_events.is_empty() {
        ctx.doors.sync_item_audiences(&new_events);
        forget_settled_owners(
            &mut ctx.action_owners,
            core.state().soul_actor_id.as_str(),
            &new_events,
        );
    }
    if !pending_digests.is_empty() {
        let mut recorded_any = false;
        for hold in pending_digests {
            let mut caused_by = hold.caused_by;
            for ev in &new_events {
                let matches_action = matches!(
                    &ev.detail,
                    Some(monoharness_core::EventDetail::Action { action_id, .. })
                        | Some(monoharness_core::EventDetail::Receipt { action_id, .. })
                        if action_id == &hold.action_id
                );
                if matches_action {
                    for id in &ev.caused_by {
                        if !caused_by.contains(id) {
                            caused_by.push(*id);
                        }
                    }
                    if !caused_by.contains(&ev.id) {
                        caused_by.push(ev.id);
                    }
                }
            }
            match core.record_held_digest(
                hold.action_id,
                hold.place,
                hold.audience,
                hold.capability_id,
                hold.payload,
                hold.scheduled_at_ms,
                hold.reason.as_str(),
                caused_by,
                now,
            ) {
                Ok(_) => recorded_any = true,
                Err(err) => ctx.diagnostics.log(
                    now,
                    LogLevel::Warn,
                    "valve",
                    &format!("failed to persist held digest: {err}"),
                ),
            }
        }
        if recorded_any {
            let latest_seq = core
                .store()
                .last_seq()
                .unwrap_or(core.state().last_seq)
                .as_u64();
            publish_soul_seq(
                &ctx.event_seqs,
                &ctx.souls_changed,
                core.state().soul_actor_id.as_str(),
                latest_seq,
            );
        }
    }
    // Shared-user-memory promotion: structured belief/fact events about a
    // person are copied (with provenance) into the shared store when this
    // soul's registry config allows writes. Private soul memory (raw
    // history, promises, personality) never promotes.
    if let Some(um) = &ctx.user_memory {
        let has_candidates = new_events
            .iter()
            .any(|e| matches!(e.kind, EventKind::BeliefChanged | EventKind::ActorFacts));
        if has_candidates {
            let soul_str = core.state().soul_actor_id.as_str().to_owned();
            let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
            let (_cats, write) = reg.user_memory_access(&soul_str);
            if write {
                for e in &new_events {
                    let category = match e.kind {
                        EventKind::BeliefChanged => "preference",
                        EventKind::ActorFacts => "fact",
                        _ => continue,
                    };
                    let text: String = String::from_utf8_lossy(e.payload.as_bytes())
                        .chars()
                        .take(500)
                        .collect();
                    let text = text.trim().to_owned();
                    if text.is_empty() {
                        continue;
                    }
                    let fact = crate::user_memory::UserFact {
                        person_id: e.actor.as_str().to_owned(),
                        category: category.to_owned(),
                        key: None,
                        text,
                        origin_soul_id: soul_str.clone(),
                        source_event_id: Some(e.seq.0),
                        created_ms: now.as_millis(),
                    };
                    if let Err(err) = um.record(&fact) {
                        ctx.diagnostics.log(
                            now,
                            LogLevel::Warn,
                            "gateway.user_memory",
                            &format!("user fact promotion failed: {err}"),
                        );
                    }
                }
            }
        }
    }
    match step_res {
        Ok(effects) => {
            if is_body_state && let Some(pq) = &ctx.pre_queue_service {
                for entry in pq.core_capability_catalog() {
                    core.register_capability_item(entry);
                }
            }
            let last_error = last_error_of_failed_turn(core, ctx, &new_events);
            let is_digest_turn = new_events.iter().any(|ev| {
                ev.kind == EventKind::Failure
                    && ev.caused_by.iter().any(|id| {
                        core.turn_cause_and_place_for_request(*id)
                            .is_some_and(|(cause, _)| cause == monoharness_core::TurnCause::Digest)
                    })
            });
            maybe_send_user_visible_fallbacks(
                &*ctx,
                last_error.as_deref(),
                is_digest_turn,
                &new_events,
                &effects,
                now,
                guest_notice_cooldown,
            );
            let effects_spawned = effects.len();
            if let Some(key) = &message_key
                && !effects.iter().any(|e| matches!(e, Effect::Model { .. }))
            {
                wake_coord.slide_debounce(key, ctx.burst_debounce_ms, ctx.burst_max_wait_ms, now);
            }
            dispatch_step_effects(core, ctx, wake_coord, effects, finished_wake, now);
            if !is_tick {
                *last_fired_due = None;
            }
            trace_await(
                "ack-ok",
                &format!("soul={}", core.state().soul_actor_id.as_str()),
            );
            if let Some(ack) = env.ack {
                let _ = ack.send(Ok(TurnOutcome {
                    effects_spawned,
                    turn_id: message_key.and_then(|_| turn_of_step(&new_events)),
                    next_due: core.next_due(),
                }));
            }
        }
        Err(err) => {
            let msg = ctx.diagnostics.redact(&err.to_string());
            ctx.diagnostics.log(
                now,
                LogLevel::Error,
                "gateway.core",
                &format!("Core::step failed: {msg}"),
            );
            if let Some(finished) = finished_wake {
                dispatch_step_effects(core, ctx, wake_coord, Vec::new(), Some(finished), now);
            }
            if let Some(ack) = env.ack {
                let _ = ack.send(Err(GatewayError::Core(msg)));
            }
        }
    }
}

fn persist_door_approval_events<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
) {
    let events = ctx.doors.take_pending_approval_events();
    for ev in events {
        let held_prompt =
            serde_json::from_slice::<monoharness_valve::ApprovalLogRecord>(ev.payload.as_bytes())
                .ok()
                .and_then(|rec| match rec {
                    monoharness_valve::ApprovalLogRecord::Held { pending, .. } => {
                        let prompt_place = ctx
                            .model_exec
                            .last_wake_context_stats()
                            .and_then(|s| s.place)
                            .or_else(|| pending.places.first().cloned())
                            .unwrap_or_else(|| ev.place.clone());
                        let summary = pending
                            .reason
                            .as_deref()
                            .map(str::trim)
                            .filter(|r| {
                                !r.is_empty()
                                    && *r
                                        != monoharness_valve::ValveReasonTag::PendingApproval
                                            .as_str()
                                    && *r
                                        != monoharness_valve::ValveReasonTag::TaintBlocked.as_str()
                            })
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                format!(
                                    "Approve {} ({})",
                                    pending.capability_id.as_str(),
                                    pending.action_id.as_str()
                                )
                            });
                        let req = crate::waist2::ApprovalPromptRequest {
                            action_id: pending.action_id.clone(),
                            h_act: pending.h_act.clone(),
                            state_epoch: pending.state_epoch,
                            capability_id: pending.capability_id.clone(),
                            target_places: pending.places.clone(),
                            summary,
                            expires_at_ms: pending.expires_at_ms,
                        };
                        Some((prompt_place, ev.audience.clone(), req))
                    }
                    _ => None,
                });

        if let Err(err) = core.store_mut().append(ev) {
            ctx.diagnostics.log(
                ctx.clock.now(),
                LogLevel::Error,
                "gateway.approval",
                &format!("failed to persist approval event: {err}"),
            );
            continue;
        }
        let latest_seq = core
            .store()
            .last_seq()
            .unwrap_or(core.state().last_seq)
            .as_u64();
        publish_soul_seq(
            &ctx.event_seqs,
            &ctx.souls_changed,
            core.state().soul_actor_id.as_str(),
            latest_seq,
        );

        if let Some((prompt_place, audience, req)) = held_prompt {
            index_insert(
                &mut ctx.action_owners,
                req.action_id.clone(),
                core.state().soul_actor_id.as_str(),
                Some(req.h_act.as_str().to_owned()),
            );
            let router = ctx.router.clone();
            let diagnostics = ctx.diagnostics.clone();
            let clock = Arc::clone(&ctx.clock);
            tokio::spawn(async move {
                if let Err(err) = router
                    .dispatch_approval_prompt(&prompt_place, audience, &req)
                    .await
                {
                    diagnostics.log(
                        clock.now(),
                        LogLevel::Warn,
                        "gateway.approval",
                        &format!(
                            "failed to dispatch approval.prompt for {}: {err}",
                            req.action_id
                        ),
                    );
                }
            });
        }
    }
}

/// Control dispatch with origin-soul routing for approval resolves: the
/// ownership index decides the target core/doors; unknown or ambiguous
/// ownership fails closed. All other control commands keep their existing
/// default-soul semantics.
async fn handle_control_routed<S: Store, D: DoorController>(
    cmd: ControlCommand,
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &mut OwnerTaskContext<D>,
    wake_by_soul: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    template: &CoreConfig,
) -> bool {
    match cmd {
        ControlCommand::ResolveApproval {
            params,
            from_in_band_body,
            reply,
        } => {
            trace_await(
                "control-resolve-routed",
                &format!("action={}", params.action_id.as_str()),
            );
            let mut owner =
                lookup_approval_soul(&ctx.action_owners, &params.action_id, params.h_act.as_str());
            if owner.is_none() {
                // Restart case: the owning bundle may not exist yet, so its
                // replayed pending approvals are not seeded. Create+seed all
                // registered souls once, then look up again.
                let ids = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root).soul_ids();
                for sid in &ids {
                    if sid == crate::souls::DEFAULT_SOUL_ID {
                        continue;
                    }
                    if !bundles.contains_key(sid) {
                        let args = SoulBundleArgs::from_ctx(ctx, template);
                        if let Ok(lang) = ensure_soul_bundle(bundles, &args, sid).await {
                            ctx.soul_languages.insert(sid.clone(), lang);
                        }
                    }
                    seed_bundle_owners(bundles, ctx, sid);
                }
                owner = lookup_approval_soul(
                    &ctx.action_owners,
                    &params.action_id,
                    params.h_act.as_str(),
                );
            }
            match owner {
                Some(soul) if soul != crate::souls::DEFAULT_SOUL_ID => {
                    if let Err(reason) = revalidate_soul_bundle(
                        bundles,
                        &ctx.soul_data_root,
                        &soul,
                        &ctx.soul_supervisors,
                    ) {
                        let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(reason)));
                        return false;
                    }
                    handle_resolve_approval_extra(
                        bundles,
                        ctx,
                        wake_by_soul,
                        *params,
                        from_in_band_body,
                        reply,
                        &soul,
                    )
                }
                Some(_) => handle_control_command(
                    ControlCommand::ResolveApproval {
                        params,
                        from_in_band_body,
                        reply,
                    },
                    default_core_mut(bundles),
                    ctx,
                    wake_by_soul
                        .entry(crate::souls::DEFAULT_SOUL_ID.to_owned())
                        .or_default(),
                ),
                None => {
                    let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(
                        "approval ownership unknown or ambiguous",
                    )));
                    false
                }
            }
        }
        ControlCommand::ReadEventsForSoul { soul_id, reply } => {
            let res = read_events_for_soul_inner(bundles, ctx, &soul_id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReadEventsAfterSeq {
            soul_id,
            after,
            limit,
            reply,
        } => {
            let res = read_events_after_seq_inner(bundles, ctx, &soul_id, after, limit);
            let _ = reply.send(res);
            false
        }
        ControlCommand::LastSeqForSoul { soul_id, reply } => {
            let res = last_seq_for_soul_inner(bundles, ctx, &soul_id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::LastEventAtPlaceForSoul {
            soul_id,
            place,
            reply,
        } => {
            let res = last_event_at_place_for_soul_inner(bundles, ctx, &soul_id, &place);
            let _ = reply.send(res);
            false
        }
        ControlCommand::GetEventForSoul { soul_id, id, reply } => {
            let res = get_event_for_soul_inner(bundles, ctx, &soul_id, id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::HasUnfinishedWork { soul_id, reply } => {
            let res = bundles.get(&soul_id).map(|b| match b {
                SoulBundle::Default(c) => c.has_unfinished_work(),
                SoulBundle::Extra(c, _, _) => c.has_unfinished_work(),
            });
            let _ = reply.send(Ok(res));
            false
        }
        ControlCommand::OpenTurns { soul_id, reply } => {
            let open = bundles.get(&soul_id).map(|b| match b {
                SoulBundle::Default(c) => c.open_turns(),
                SoulBundle::Extra(c, _, _) => c.open_turns(),
            });
            let _ = reply.send(open.unwrap_or_default());
            false
        }
        ControlCommand::TurnReport {
            soul_id,
            turn_id,
            reply,
        } => {
            let res = match bundles.get(&soul_id) {
                Some(SoulBundle::Default(c)) => c
                    .turn_report(&turn_id)
                    .map_err(|e| GatewayError::Core(e.to_string())),
                Some(SoulBundle::Extra(c, _, _)) => c
                    .turn_report(&turn_id)
                    .map_err(|e| GatewayError::Core(e.to_string())),
                None => Err(GatewayError::Core(format!("soul not found: {soul_id}"))),
            };
            let _ = reply.send(res);
            false
        }
        ControlCommand::ListPromisesForSoul { soul_id, reply } => {
            let res = list_promises_for_soul_inner(bundles, ctx, &soul_id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::Commitment { soul_id, op } => {
            let key = soul_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
            let now = ctx.clock.now();
            match bundles.get_mut(key) {
                Some(SoulBundle::Default(c)) => handle_commitment_op(Some(c), op, now),
                Some(SoulBundle::Extra(c, _, _)) => handle_commitment_op(Some(c), op, now),
                None => handle_commitment_op::<S>(None, op, now),
            }
            false
        }
        ControlCommand::ListLearnedSkillsForSoul { soul_id, reply } => {
            let res = list_learned_skills_for_soul_inner(bundles, &soul_id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::SeedSessionMessages {
            soul_id,
            place,
            owner_actor,
            items,
            reply,
        } => {
            let res = seed_session_messages_inner(bundles, &soul_id, &place, &owner_actor, &items);
            if let Ok(written) = &res
                && *written > 0
                && let Some(bundle) = bundles.get(&soul_id)
            {
                let seq = match bundle {
                    SoulBundle::Default(c) => c.state().last_seq.as_u64(),
                    SoulBundle::Extra(c, _, _) => c.state().last_seq.as_u64(),
                };
                publish_soul_seq(&ctx.event_seqs, &ctx.souls_changed, &soul_id, seq);
            }
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReloadValve { config, reply } => {
            let plugins_changed = ctx.plugin_configs != config.plugins;
            let mut applied = ctx.doors.reload_valve(config.policy_sections());
            ctx.soul_language = config.soul.language.clone();
            ctx.model_exec.reload_render_config(&config);
            ctx.router.apply_config(config.policy_sections());
            ctx.base_config = *config.clone();
            ctx.plugin_configs = config.plugins.clone();
            ctx.plugin_rbac_enabled = config.rbac.is_some();
            if let Some(SoulBundle::Default(core)) = bundles.get_mut(crate::souls::DEFAULT_SOUL_ID)
            {
                core.set_soul_timezone(
                    &config.soul.timezone,
                    Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
                );
            }

            if !ctx.soul_data_root.as_os_str().is_empty() {
                let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
                for (sid, bundle) in bundles.iter_mut() {
                    if let SoulBundle::Extra(core, Some(doors), _) = bundle
                        && let Some(rec) = reg.soul_record(sid)
                        && let Ok((eff_cfg, _)) = soul_effective_gateway_config(&config, &rec)
                    {
                        core.set_soul_timezone(
                            &eff_cfg.soul.timezone,
                            Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
                        );
                        applied |= doors.reload_valve(eff_cfg.policy_sections());
                        ctx.model_exec.set_soul_render_config(sid, &eff_cfg);
                        ctx.soul_languages
                            .insert(sid.clone(), eff_cfg.soul.language.clone());
                        if plugins_changed {
                            let args = SoulBundleArgs::from_ctx(ctx, template);
                            start_soul_plugins(&args, &reg, &rec, &eff_cfg).await;
                        }
                    }
                }
            }
            let _ = reply.send(applied);
            false
        }
        ControlCommand::Shutdown { reply } => {
            drain_pending_usage(bundles, ctx);
            checkpoint_all_bundle_wals(bundles);
            shutdown_all_soul_supervisors(&ctx.soul_supervisors).await;
            let _ = reply.send(());
            true
        }
        ControlCommand::MemoryInventory { actors, reply } => {
            let res = inventory_all_stores(bundles, ctx, actors.as_deref());
            let _ = reply.send(res);
            false
        }
        ControlCommand::AllSoulsMemoryStats { reply } => {
            let res = collect_all_souls_memory_stats(bundles, ctx);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ListStoreActors { reply } => {
            let res = list_all_store_actors(bundles, ctx);
            let _ = reply.send(res);
            false
        }
        ControlCommand::LivePendingApprovalIds { reply } => {
            if !ctx.doors.has_live_approval_manager() {
                let _ = reply.send(None);
                return false;
            }
            if !ctx.soul_data_root.as_os_str().is_empty() {
                let ids = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root).soul_ids();
                for sid in &ids {
                    if sid == crate::souls::DEFAULT_SOUL_ID || bundles.contains_key(sid) {
                        continue;
                    }
                    let args = SoulBundleArgs::from_ctx(ctx, template);
                    if let Ok(lang) = ensure_soul_bundle(bundles, &args, sid).await {
                        ctx.soul_languages.insert(sid.clone(), lang);
                    }
                }
            }
            let mut out: Vec<String> = ctx
                .doors
                .pending_approvals()
                .into_iter()
                .map(|(aid, _)| aid.as_str().to_owned())
                .collect();
            for bundle in bundles.values() {
                if let SoulBundle::Extra(_, Some(extra_doors), _) = bundle {
                    for (aid, _) in extra_doors.pending_approval_pairs() {
                        let s = aid.as_str().to_owned();
                        if !out.contains(&s) {
                            out.push(s);
                        }
                    }
                }
            }
            let _ = reply.send(Some(out));
            false
        }
        ControlCommand::HardForget {
            actors,
            reason,
            reply,
        } => {
            let res = hard_forget_all_stores(bundles, ctx, &actors, &reason);
            let _ = reply.send(res);
            false
        }
        other => handle_control_command(
            other,
            default_core_mut(bundles),
            ctx,
            wake_by_soul
                .entry(crate::souls::DEFAULT_SOUL_ID.to_owned())
                .or_default(),
        ),
    }
}

fn cold_soul_store_dirs<S: Store>(
    data_root: &std::path::Path,
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
) -> Vec<(String, std::path::PathBuf)> {
    if data_root.as_os_str().is_empty() {
        return Vec::new();
    }
    let souls_dir = data_root.join("souls");
    let Ok(entries) = std::fs::read_dir(&souls_dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("hot.db").is_file() {
            continue;
        }
        let sid = entry.file_name().to_string_lossy().into_owned();
        if sid == crate::souls::DEFAULT_SOUL_ID || bundles.contains_key(&sid) {
            continue;
        }
        dirs.push((sid, path));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    dirs
}

fn list_all_store_actors<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
) -> Result<Vec<ActorId>, GatewayError> {
    let mut set = std::collections::BTreeSet::new();
    for bundle in bundles.values() {
        let actors = match bundle {
            SoulBundle::Default(c) => c.store().store_actors().map_err(GatewayError::from)?,
            SoulBundle::Extra(c, _, _) => c.store().store_actors().map_err(GatewayError::from)?,
        };
        for actor in actors {
            set.insert(actor);
        }
    }
    for (_sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, bundles) {
        let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
        for actor in store.store_actors().map_err(GatewayError::from)? {
            set.insert(actor);
        }
    }
    if let Some(um) = &ctx.user_memory {
        for actor in um.list_actors().map_err(GatewayError::Store)? {
            set.insert(actor);
        }
    }
    Ok(set.into_iter().collect())
}

fn core_memory_stats<S: Store>(core: &Core<S>) -> SoulMemoryStats {
    let st = core.state();
    let memory_events = st.memory_entries.values().filter(|m| !m.erased).count();
    let belief_facts = st
        .belief_book
        .beliefs
        .values()
        .filter(|b| !b.erased)
        .count();
    let gist_facts = st
        .memory_entries
        .values()
        .filter(|m| !m.erased && m.is_gist)
        .count();
    let memory_embeddings = st
        .memory_entries
        .values()
        .filter(|m| !m.erased && !m.embeddings.is_empty())
        .count();
    SoulMemoryStats {
        memory_events,
        memory_facts: belief_facts.saturating_add(gist_facts),
        memory_embeddings,
    }
}

fn collect_all_souls_memory_stats<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
) -> std::collections::BTreeMap<String, SoulMemoryStats> {
    let mut out = std::collections::BTreeMap::new();
    for (sid, bundle) in bundles {
        let stats = match bundle {
            SoulBundle::Default(c) => core_memory_stats(c),
            SoulBundle::Extra(c, _, _) => core_memory_stats(c),
        };
        out.insert(sid.clone(), stats);
    }
    for (sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, bundles) {
        if let Ok(store) = SegmentedStore::open(StoreConfig::new(dir))
            && let Ok(events) = store.inventory_events(None)
        {
            out.insert(
                sid,
                SoulMemoryStats {
                    memory_events: usize::try_from(events).unwrap_or(usize::MAX),
                    memory_facts: 0,
                    memory_embeddings: 0,
                },
            );
        }
    }
    out
}

fn inventory_all_stores<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    actors: Option<&[ActorId]>,
) -> Result<u64, GatewayError> {
    let mut total = 0u64;
    for bundle in bundles.values() {
        let count = match bundle {
            SoulBundle::Default(c) => c
                .store()
                .inventory_events(actors)
                .map_err(GatewayError::from)?,
            SoulBundle::Extra(c, _, _) => c
                .store()
                .inventory_events(actors)
                .map_err(GatewayError::from)?,
        };
        total = total.saturating_add(count);
    }
    for (_sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, bundles) {
        let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
        total = total.saturating_add(store.inventory_events(actors).map_err(GatewayError::from)?);
    }
    if let Some(um) = &ctx.user_memory {
        total = total.saturating_add(um.inventory_events(actors).map_err(GatewayError::Store)?);
    }
    Ok(total)
}

fn hard_forget_all_stores<S: Store, D: DoorController>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &mut OwnerTaskContext<D>,
    actors: &[ActorId],
    reason: &str,
) -> Result<monoharness_core::HardForgetReport, GatewayError> {
    let now = ctx.clock.now();
    if actors.is_empty() {
        let epoch = default_core_mut(bundles).state().epoch;
        return Ok(monoharness_core::HardForgetReport {
            epoch,
            erased_event_ids: Vec::new(),
            byte_scan_clean: true,
        });
    }
    let actors_vec = actors.to_vec();
    let reason_owned = reason.to_owned();
    let mut default_epoch = 0u64;
    let mut erased_event_ids = Vec::new();
    let mut byte_scan_clean = true;

    for (sid, bundle) in bundles.iter_mut() {
        match bundle {
            SoulBundle::Default(core) => {
                let report = core
                    .store_mut()
                    .hard_forget_actors(actors, reason, now)
                    .map_err(GatewayError::from)?;
                core.hard_forget(Vec::new(), actors_vec.clone(), reason_owned.clone(), now)
                    .map_err(GatewayError::from)?;
                ctx.doors.sync_state_epoch(core.state().epoch);
                default_epoch = report.epoch;
                erased_event_ids.extend(report.erased_event_ids);
                byte_scan_clean &= report.byte_scan_clean;
            }
            SoulBundle::Extra(core, doors_opt, _) => {
                let report = core
                    .store_mut()
                    .hard_forget_actors(actors, reason, now)
                    .map_err(GatewayError::from)?;
                core.hard_forget(Vec::new(), actors_vec.clone(), reason_owned.clone(), now)
                    .map_err(GatewayError::from)?;
                if let Some(doors) = doors_opt.as_mut() {
                    doors.sync_state_epoch(core.state().epoch);
                }
                let _ = sid;
                erased_event_ids.extend(report.erased_event_ids);
                byte_scan_clean &= report.byte_scan_clean;
            }
        }
    }

    for (_sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, bundles) {
        let mut store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
        let report = store
            .hard_forget_actors(actors, reason, now)
            .map_err(GatewayError::from)?;
        erased_event_ids.extend(report.erased_event_ids);
        byte_scan_clean &= report.byte_scan_clean;
    }

    if let Some(um) = &ctx.user_memory {
        let report = um
            .hard_forget_actors(actors, reason, now)
            .map_err(GatewayError::Store)?;
        erased_event_ids.extend(report.erased_event_ids);
        byte_scan_clean &= report.byte_scan_clean;
    }

    Ok(monoharness_core::HardForgetReport {
        epoch: default_epoch,
        erased_event_ids,
        byte_scan_clean,
    })
}

fn read_events_for_soul_inner<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
) -> Result<Vec<EventRecord>, GatewayError> {
    if let Some(bundle) = bundles.get(soul_id) {
        return match bundle {
            SoulBundle::Default(c) => c
                .store()
                .read_in_order(None, usize::MAX)
                .map_err(GatewayError::from),
            SoulBundle::Extra(c, _, _) => c
                .store()
                .read_in_order(None, usize::MAX)
                .map_err(GatewayError::from),
        };
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(Vec::new());
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    store
        .read_in_order(None, usize::MAX)
        .map_err(GatewayError::from)
}

fn read_events_after_seq_inner<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
    after: Option<monoharness_core::LogSeq>,
    limit: usize,
) -> Result<(u64, Vec<EventRecord>), GatewayError> {
    if let Some(bundle) = bundles.get(soul_id) {
        return match bundle {
            SoulBundle::Default(c) => {
                let last = c.store().last_seq().map_err(GatewayError::from)?.as_u64();
                let events = c
                    .store()
                    .read_after_seq(after, limit)
                    .map_err(GatewayError::from)?;
                Ok((last, events))
            }
            SoulBundle::Extra(c, _, _) => {
                let last = c.store().last_seq().map_err(GatewayError::from)?.as_u64();
                let events = c
                    .store()
                    .read_after_seq(after, limit)
                    .map_err(GatewayError::from)?;
                Ok((last, events))
            }
        };
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok((0, Vec::new()));
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok((0, Vec::new()));
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    let last = store.last_seq().map_err(GatewayError::from)?.as_u64();
    let events = store
        .read_after_seq(after, limit)
        .map_err(GatewayError::from)?;
    Ok((last, events))
}

fn last_event_at_place_for_soul_inner<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
    place: &PlaceId,
) -> Result<Option<EventRecord>, GatewayError> {
    const PLACE_KINDS: [EventKind; 5] = [
        EventKind::Percept,
        EventKind::Action,
        EventKind::Receipt,
        EventKind::Verdict,
        EventKind::ExpectationOpened,
    ];
    if let Some(bundle) = bundles.get(soul_id) {
        return match bundle {
            SoulBundle::Default(c) => c
                .store()
                .read_place_tail(place, &PLACE_KINDS, None, 1)
                .map(|mut rows| rows.pop())
                .map_err(GatewayError::from),
            SoulBundle::Extra(c, _, _) => c
                .store()
                .read_place_tail(place, &PLACE_KINDS, None, 1)
                .map(|mut rows| rows.pop())
                .map_err(GatewayError::from),
        };
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(None);
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(None);
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    store
        .read_place_tail(place, &PLACE_KINDS, None, 1)
        .map(|mut rows| rows.pop())
        .map_err(GatewayError::from)
}

fn last_seq_for_soul_inner<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
) -> Result<u64, GatewayError> {
    if let Some(bundle) = bundles.get(soul_id) {
        return Ok(match bundle {
            SoulBundle::Default(c) => c.store().last_seq().map_err(GatewayError::from)?.as_u64(),
            SoulBundle::Extra(c, _, _) => {
                c.store().last_seq().map_err(GatewayError::from)?.as_u64()
            }
        });
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(0);
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(0);
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    Ok(store.last_seq().map_err(GatewayError::from)?.as_u64())
}

fn get_event_for_soul_inner<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
    id: EventId,
) -> Result<Option<EventRecord>, GatewayError> {
    if let Some(bundle) = bundles.get(soul_id) {
        return match bundle {
            SoulBundle::Default(c) => c.store().get(id).map_err(GatewayError::from),
            SoulBundle::Extra(c, _, _) => c.store().get(id).map_err(GatewayError::from),
        };
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(None);
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(None);
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    store.get(id).map_err(GatewayError::from)
}

fn seed_session_messages_on_core<S: Store>(
    core: &mut Core<S>,
    soul_id: &str,
    place: &str,
    owner_actor: &ActorId,
    items: &[SeedSessionMessage],
) -> Result<usize, GatewayError> {
    let audience =
        monoharness_protocol::Audience::new([owner_actor.clone(), ActorId::new(soul_id)]);
    let place_id = PlaceId::new(place);
    let mut written = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        let ts = Time::from_millis(item.timestamp_ms);
        let taint = if item.untrusted {
            Taint::Untrusted
        } else {
            Taint::Trusted
        };
        let is_assistant = item.role.eq_ignore_ascii_case("assistant")
            || item.role.eq_ignore_ascii_case("model")
            || item.role.eq_ignore_ascii_case("bot");
        let rec = if is_assistant {
            let act_id =
                monoharness_protocol::ActionId::new(format!("seed-{idx}-{}", item.timestamp_ms));
            let origin_actor = if item.untrusted {
                ActorId::new(format!(
                    "import:{}",
                    item.source.as_deref().unwrap_or("external")
                ))
            } else {
                ActorId::new(soul_id)
            };
            EventRecord::new_root(
                EventKind::Action,
                ts,
                ActorId::new("soul"),
                place_id.clone(),
                audience.clone(),
                monoharness_protocol::OriginActor::new(origin_actor),
                taint,
                monoharness_core::NumericFeatures::default(),
                monoharness_protocol::OpaquePayload(text.as_bytes().to_vec()),
                Vec::new(),
                Some(monoharness_core::EventDetail::Action {
                    action_id: act_id,
                    capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
                    h_act: None,
                    correlation_id: None,
                }),
            )
        } else {
            let origin_actor = if item.untrusted {
                ActorId::new(format!(
                    "import:{}",
                    item.source.as_deref().unwrap_or("external")
                ))
            } else {
                owner_actor.clone()
            };
            EventRecord::new_root(
                EventKind::Percept,
                ts,
                owner_actor.clone(),
                place_id.clone(),
                audience.clone(),
                monoharness_protocol::OriginActor::new(origin_actor),
                taint,
                monoharness_core::NumericFeatures::default(),
                monoharness_protocol::OpaquePayload(text.as_bytes().to_vec()),
                Vec::new(),
                None,
            )
        };
        core.append_seeded_event(rec)?;
        written += 1;
    }
    Ok(written)
}

fn seed_session_messages_inner<S: Store>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    soul_id: &str,
    place: &str,
    owner_actor: &ActorId,
    items: &[SeedSessionMessage],
) -> Result<usize, GatewayError> {
    match bundles.get_mut(soul_id) {
        Some(SoulBundle::Default(c)) => {
            seed_session_messages_on_core(c, soul_id, place, owner_actor, items)
        }
        Some(SoulBundle::Extra(c, _, _)) => {
            seed_session_messages_on_core(c, soul_id, place, owner_actor, items)
        }
        None => Err(GatewayError::Core(format!("unknown soul '{soul_id}'"))),
    }
}

fn list_learned_skills_for_soul_inner<S: Store>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    soul_id: &str,
) -> Result<Vec<crate::skills::LearnedSkillSummary>, GatewayError> {
    match bundles.get(soul_id) {
        Some(SoulBundle::Default(c)) => {
            Ok(crate::skills::collect_learned_skills(&c.state().skill_book))
        }
        Some(SoulBundle::Extra(c, _, _)) => {
            Ok(crate::skills::collect_learned_skills(&c.state().skill_book))
        }
        None => Ok(Vec::new()),
    }
}

fn list_promises_for_soul_inner<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
) -> Result<Vec<PromiseListItem>, GatewayError> {
    let now_ms = ctx.clock.now().as_millis();
    match bundles.get(soul_id) {
        Some(SoulBundle::Default(c)) => Ok(promise_list_items(&c.state().expectation_book, now_ms)),
        Some(SoulBundle::Extra(c, _, _)) => {
            Ok(promise_list_items(&c.state().expectation_book, now_ms))
        }
        None => Ok(Vec::new()),
    }
}

#[allow(clippy::too_many_arguments)]
fn open_commitment_on_core<S: Store>(
    core: &mut Core<S>,
    place: PlaceId,
    kind: ExpectKind,
    due_ms: Time,
    expiry_ms: Time,
    condition: String,
    recurrence: Option<monoharness_protocol::RecurrenceSpec>,
    now: Time,
) -> Result<u64, GatewayError> {
    let exp_id = EventId::new(core.state().last_seq.as_u64().saturating_add(1).max(1));
    let soul = core.state().soul_actor_id.clone();
    let rec = EventRecord::new_root(
        EventKind::ExpectationOpened,
        now,
        soul.clone(),
        place.clone(),
        Audience::new([soul]),
        OriginActor::new(ActorId::new("core")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(monoharness_core::EventDetail::ExpectationRecordOpened {
            expectation_id: exp_id,
            origin_event_id: exp_id,
            target_event_id: exp_id,
            kind,
            places: vec![place],
            people: Vec::new(),
            domain: None,
            condition,
            condition_embeddings: Vec::new(),
            due_ms,
            expiry_ms,
            recurrence,
            promise_meta: None,
            urgency_weight: 1.0,
            action_id: None,
            capability_id: None,
            channel: None,
            lat_min_ms: 0,
            lat_max_ms: 0,
            delta_pred: None,
            sigma_channel: None,
            correlation_id: None,
            declared_sensor: false,
            act_embeddings: Vec::new(),
            expected_reply_embeddings: Vec::new(),
            is_judged_silence: false,
            silence_propensity: None,
            silence_sender: None,
            stakes: 0.0,
            medium: None,
            about_ids: Vec::new(),
            accept_done_receipt: false,
            expected_latency_ms: 0,
        }),
    );
    core.append_seeded_event(rec)?;
    Ok(exp_id.as_u64())
}

fn update_commitment_on_core<S: Store>(
    core: &mut Core<S>,
    expectation_id: EventId,
    to_state: Option<monoharness_core::ExpectationLifecycleState>,
    condition: Option<String>,
    due_ms: Option<Time>,
    expiry_ms: Option<Time>,
    now: Time,
) -> Result<bool, GatewayError> {
    let Some(ex) = core
        .state()
        .expectation_book
        .expectations
        .get(&expectation_id)
        .cloned()
    else {
        return Ok(false);
    };
    let place = ex
        .places
        .first()
        .cloned()
        .unwrap_or_else(|| PlaceId::new("core:commitments"));
    let soul = core.state().soul_actor_id.clone();
    let emit = |core: &mut Core<S>, detail| {
        core.append_seeded_event(EventRecord::new_root(
            EventKind::ExpectationChanged,
            now,
            soul.clone(),
            place.clone(),
            ex.audience.clone(),
            OriginActor::new(ActorId::new("core")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(detail),
        ))
    };
    if condition.is_some() || due_ms.is_some() || expiry_ms.is_some() {
        emit(
            core,
            monoharness_core::EventDetail::ExpectationRevised {
                expectation_id,
                wake_event_id: expectation_id,
                new_version: ex.version.saturating_add(1),
                condition,
                due_ms,
                expiry_ms,
                places: ex.places.clone(),
                people: ex.people.clone(),
                domain: None,
            },
        )?;
    }
    if let Some(to_state) = to_state {
        emit(
            core,
            monoharness_core::EventDetail::ExpectationTransition {
                expectation_id,
                action_id: None,
                h_act: None,
                from_state: Some(ex.state),
                to_state,
            },
        )?;
    }
    Ok(true)
}

/// Approval resolution against a non-default soul's core+doors (origin
/// routing): mirrors the default-soul arm semantics with doors/budget
/// swapped to the owning bundle for the duration of the resolve.
fn handle_resolve_approval_extra<S: Store, D: DoorController>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &mut OwnerTaskContext<D>,
    wake_by_soul: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    params: ApprovalResolveParams,
    from_in_band_body: Option<BodyId>,
    reply: oneshot::Sender<Result<ApprovalResolveResult, Waist2Error>>,
    soul_id: &str,
) -> bool {
    let Some(SoulBundle::Extra(core, doors_opt, _)) = bundles.get_mut(soul_id) else {
        let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(
            "approval soul bundle unavailable",
        )));
        return false;
    };
    let Some(extra_doors) = doors_opt.take() else {
        let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(
            "approval soul doors unavailable",
        )));
        return false;
    };
    let now = ctx.clock.now();
    let limit = ctx.budget.snapshot(now).1;
    let soul_budget = {
        let mut guard = ctx.soul_budgets.lock_unpoisoned("soul budgets lock");
        guard
            .entry(soul_id.to_owned())
            .or_insert_with(|| DailyBudgetTracker::new(now, limit))
            .clone()
    };
    let saved_budget = std::mem::replace(&mut ctx.budget, soul_budget);
    let saved_doors = std::mem::replace(&mut ctx.doors, DoorsSlot::Extra(Box::new(extra_doors)));
    let (used, _limit) = ctx.budget.snapshot(now);
    let (soul_caps, _) = soul_capability_view(ctx, soul_id);
    ctx.doors
        .sync_runtime_state(core.state().last_seq, now, used, &soul_caps);
    ctx.doors.sync_state_epoch(core.state().epoch);
    let automated_actors = core
        .state()
        .actor_facts
        .iter()
        .filter_map(|(actor, facts)| facts.automated_peer.then_some(actor.clone()))
        .collect();
    ctx.doors.sync_peer_loop_state(
        automated_actors,
        core.state().consecutive_automated_turns_by_place.clone(),
    );
    core.set_model_context_window(
        ctx.model_exec
            .live_model()
            .context_window_for_soul(core.state().soul_actor_id.as_str(), ModelPurpose::Reason),
    );

    let res: Result<ApprovalResolveResult, Waist2Error> = 'resolve: {
        if let Some(bad_body) = from_in_band_body {
            ctx.doors.record_in_band_rejection_audit(
                &params,
                &format!(
                    "approval/resolve rejected from untrusted or in-band body '{}'",
                    bad_body.as_str()
                ),
            );
            persist_door_approval_events(core, ctx);
            break 'resolve Err(Waist2Error::invalid_receipt_transition(
                "approval/resolve rejected from untrusted or in-band chat body",
            ));
        }
        let Some(resolve_res) = ctx.doors.resolve_approval(&params) else {
            break 'resolve Err(Waist2Error {
                code: -32601,
                message: "approval/resolve capability is not wired in this Gateway".to_owned(),
                data: None,
            });
        };
        persist_door_approval_events(core, ctx);
        match resolve_res {
            Err(werr) => Err(werr),
            Ok(ok_res) => {
                if params.approved {
                    if let Some(mut action) = ctx.doors.take_approved_action(&params.action_id) {
                        let door_dec = ctx.doors.action(&mut action);
                        persist_door_approval_events(core, ctx);
                        match door_dec {
                            DoorDecision::Allow | DoorDecision::Strip { .. } => {
                                index_insert(
                                    &mut ctx.action_owners,
                                    action.action_id.clone(),
                                    soul_id,
                                    action.h_act.as_ref().map(|h| h.as_str().to_owned()),
                                );
                                ctx.router
                                    .spawn_dispatch_action(action, Some(soul_id.to_owned()));
                                Ok(ok_res)
                            }
                            DoorDecision::Refuse { reason, .. }
                            | DoorDecision::Hold { reason, .. } => {
                                Err(Waist2Error::invalid_receipt_transition(reason))
                            }
                        }
                    } else {
                        Ok(ok_res)
                    }
                } else {
                    if let Some(receipt) = ctx.doors.take_pending_denial_receipt(&params.action_id)
                    {
                        ctx.stats.enter_step();
                        let step_res = core.step(Input::Receipt(receipt), now, &mut ctx.doors);
                        ctx.stats.exit_step();
                        persist_door_approval_events(core, ctx);
                        if let Ok(effects) = step_res {
                            dispatch_step_effects(
                                core,
                                ctx,
                                wake_by_soul.entry(soul_id.to_owned()).or_default(),
                                effects,
                                None,
                                now,
                            );
                        }
                    }
                    Ok(ok_res)
                }
            }
        }
    };

    let restored = std::mem::replace(&mut ctx.doors, saved_doors);
    match restored {
        DoorsSlot::Extra(d) => *doors_opt = Some(*d),
        _ => unreachable!("extra soul doors swapped back after resolve"),
    }
    ctx.budget = saved_budget;
    if res.is_ok() {
        index_remove_soul(&mut ctx.action_owners, &params.action_id, soul_id);
    }
    let _ = reply.send(res);
    false
}

fn handle_control_command<S: Store, D: DoorController>(
    cmd: ControlCommand,
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
    wake_coord: &mut WakeCoordinator,
) -> bool {
    match cmd {
        ControlCommand::ReadEvents { reply } => {
            trace_await("control-read-events", "");
            let res = core
                .store()
                .read_in_order(None, usize::MAX)
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReadEventsAfter { after, reply } => {
            trace_await("control-read-events-after", "");
            let res = core
                .store()
                .read_in_order(Some(after), usize::MAX)
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::NextDue { reply } => {
            let now_ms = ctx.clock.now().as_millis();
            *ctx.promises_snapshot
                .lock_unpoisoned("promises snapshot lock") =
                promise_list_items(&core.state().expectation_book, now_ms);
            let _ = reply.send(core.next_due());
            false
        }
        ControlCommand::ListPromises { reply } => {
            let now_ms = ctx.clock.now().as_millis();
            let items = promise_list_items(&core.state().expectation_book, now_ms);
            *ctx.promises_snapshot
                .lock_unpoisoned("promises snapshot lock") = items.clone();
            let _ = reply.send(Ok(items));
            false
        }
        ControlCommand::ReadEventsForSoul { soul_id: _, reply } => {
            let res = core
                .store()
                .read_in_order(None, usize::MAX)
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReadEventsAfterSeq {
            soul_id: _,
            after,
            limit,
            reply,
        } => {
            let res = core
                .store()
                .last_seq()
                .and_then(|last| {
                    core.store()
                        .read_after_seq(after, limit)
                        .map(|events| (last.as_u64(), events))
                })
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::LastSeqForSoul { soul_id: _, reply } => {
            let res = core
                .store()
                .last_seq()
                .map(|s| s.as_u64())
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::LastEventAtPlaceForSoul {
            soul_id: _,
            place,
            reply,
        } => {
            const PLACE_KINDS: [EventKind; 5] = [
                EventKind::Percept,
                EventKind::Action,
                EventKind::Receipt,
                EventKind::Verdict,
                EventKind::ExpectationOpened,
            ];
            let res = core
                .store()
                .read_place_tail(&place, &PLACE_KINDS, None, 1)
                .map(|mut rows| rows.pop())
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::GetEventForSoul {
            soul_id: _,
            id,
            reply,
        } => {
            let res = core.store().get(id).map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::HasUnfinishedWork { soul_id: _, reply } => {
            let _ = reply.send(Ok(Some(core.has_unfinished_work())));
            false
        }
        ControlCommand::OpenTurns { soul_id: _, reply } => {
            let _ = reply.send(core.open_turns());
            false
        }
        ControlCommand::TurnReport {
            soul_id: _,
            turn_id,
            reply,
        } => {
            let _ = reply.send(
                core.turn_report(&turn_id)
                    .map_err(|e| GatewayError::Core(e.to_string())),
            );
            false
        }
        ControlCommand::ListPromisesForSoul { soul_id: _, reply } => {
            let now_ms = ctx.clock.now().as_millis();
            let items = promise_list_items(&core.state().expectation_book, now_ms);
            let _ = reply.send(Ok(items));
            false
        }
        ControlCommand::Commitment { op, .. } => {
            handle_commitment_op(Some(core), op, ctx.clock.now());
            false
        }
        ControlCommand::ListLearnedSkillsForSoul { soul_id: _, reply } => {
            let items = crate::skills::collect_learned_skills(&core.state().skill_book);
            let _ = reply.send(Ok(items));
            false
        }
        ControlCommand::SeedSessionMessages {
            soul_id,
            place,
            owner_actor,
            items,
            reply,
        } => {
            let res = seed_session_messages_on_core(core, &soul_id, &place, &owner_actor, &items);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReloadValve { config, reply } => {
            let applied = ctx.doors.reload_valve(config.policy_sections());
            ctx.soul_language = config.soul.language.clone();
            ctx.model_exec.reload_render_config(&config);
            ctx.router.apply_config(config.policy_sections());
            ctx.base_config = *config;
            let _ = reply.send(applied);
            false
        }
        ControlCommand::Shutdown { reply } => {
            let _ = reply.send(());
            true
        }
        ControlCommand::MemoryInventory { actors, reply } => {
            let res = core
                .store()
                .inventory_events(actors.as_deref())
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::AllSoulsMemoryStats { reply } => {
            let mut out = std::collections::BTreeMap::new();
            out.insert(
                core.state().soul_actor_id.as_str().to_owned(),
                core_memory_stats(core),
            );
            let _ = reply.send(out);
            false
        }
        ControlCommand::ListStoreActors { reply } => {
            let res = core.store().store_actors().map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::HardForget {
            actors,
            reason,
            reply,
        } => {
            // Scrub first so the tombstone event appended by the core
            // purge below survives even for an all-actors selector.
            let now = ctx.clock.now();
            let res = core
                .store_mut()
                .hard_forget_actors(&actors, &reason, now)
                .map_err(GatewayError::from)
                .and_then(|report| {
                    core.hard_forget(Vec::new(), actors.clone(), reason.clone(), now)
                        .map_err(GatewayError::from)
                        .map(|_| report)
                });
            let _ = reply.send(res);
            false
        }
        ControlCommand::ResolveApproval {
            params,
            from_in_band_body,
            reply,
        } => {
            let params = *params;
            let now = ctx.clock.now();
            let (used, _limit) = ctx.budget.snapshot(now);
            ctx.doors.sync_runtime_state(
                core.state().last_seq,
                now,
                used,
                &ctx.router.all_capabilities(),
            );
            ctx.doors.sync_state_epoch(core.state().epoch);

            if let Some(bad_body) = from_in_band_body {
                ctx.doors.record_in_band_rejection_audit(
                    &params,
                    &format!(
                        "approval/resolve rejected from untrusted or in-band body '{}'",
                        bad_body.as_str()
                    ),
                );
                persist_door_approval_events(core, ctx);
                let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(
                    "approval/resolve rejected from untrusted or in-band chat body",
                )));
                return false;
            }

            let Some(resolve_res) = ctx.doors.resolve_approval(&params) else {
                let _ = reply.send(Err(Waist2Error {
                    code: -32601,
                    message: "approval/resolve capability is not wired in this Gateway".to_owned(),
                    data: None,
                }));
                return false;
            };

            // Record-first: persist resolution / rejection audit events before any dispatch.
            persist_door_approval_events(core, ctx);

            let res = match resolve_res {
                Err(werr) => Err(werr),
                Ok(ok_res) => {
                    if params.approved {
                        if let Some(mut action) = ctx.doors.take_approved_action(&params.action_id)
                        {
                            let door_dec = ctx.doors.action(&mut action);
                            persist_door_approval_events(core, ctx);
                            match door_dec {
                                DoorDecision::Allow | DoorDecision::Strip { .. } => {
                                    ctx.router.spawn_dispatch_action(
                                        action,
                                        Some(crate::souls::DEFAULT_SOUL_ID.to_owned()),
                                    );
                                    Ok(ok_res)
                                }
                                DoorDecision::Refuse { reason, .. }
                                | DoorDecision::Hold { reason, .. } => {
                                    Err(Waist2Error::invalid_receipt_transition(reason))
                                }
                            }
                        } else {
                            Ok(ok_res)
                        }
                    } else {
                        if let Some(receipt) =
                            ctx.doors.take_pending_denial_receipt(&params.action_id)
                        {
                            ctx.stats.enter_step();
                            let step_res = core.step(Input::Receipt(receipt), now, &mut ctx.doors);
                            ctx.stats.exit_step();
                            persist_door_approval_events(core, ctx);
                            if let Ok(effects) = step_res {
                                dispatch_step_effects(core, ctx, wake_coord, effects, None, now);
                            }
                            index_remove_soul(
                                &mut ctx.action_owners,
                                &params.action_id,
                                crate::souls::DEFAULT_SOUL_ID,
                            );
                        }
                        Ok(ok_res)
                    }
                }
            };
            trace_await("control-resolve-reply", params.action_id.as_str());
            let _ = reply.send(res);
            false
        }
        ControlCommand::LivePendingApprovalIds { reply } => {
            if !ctx.doors.has_live_approval_manager() {
                let _ = reply.send(None);
            } else {
                let out: Vec<String> = ctx
                    .doors
                    .pending_approvals()
                    .into_iter()
                    .map(|(aid, _)| aid.as_str().to_owned())
                    .collect();
                let _ = reply.send(Some(out));
            }
            false
        }
    }
}

const GUEST_REFUSAL_NOTICE_COOLDOWN_MS: u64 = 60_000;

/// Data of `event` when it is the turn marker `expected`.
fn turn_marker(event: &EventRecord, expected: &str) -> Option<serde_json::Value> {
    match &event.detail {
        Some(monoharness_core::EventDetail::Verdict { label, .. }) if label == expected => {
            serde_json::from_slice(event.payload.as_bytes()).ok()
        }
        _ => None,
    }
}

/// The error that a turn names when it gives up in this step: one masked, short line.
fn last_error_of_failed_turn<S: Store, D: DoorController>(
    core: &Core<S>,
    ctx: &OwnerTaskContext<D>,
    new_events: &[EventRecord],
) -> Option<String> {
    let marker = new_events
        .iter()
        .find_map(|event| turn_marker(event, "turn.failed"))?;
    let id = EventId::new(marker["last_receipt"].as_u64()?);
    let receipt = core.store().get(id).ok()??;
    let text = String::from_utf8_lossy(receipt.payload.as_bytes());
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = ctx.diagnostics.redact(&line);
    (!line.is_empty()).then(|| line.chars().take(200).collect())
}

/// Delivers concise, rate-limited user-visible fallback notices on external messaging channels
/// when a guest DM is refused at the inbound door, a model/turn `Failure` occurs, or a Core/Valve
/// door refuses `chat.speak` without any reply being dispatched in that turn.
fn maybe_send_user_visible_fallbacks<D: DoorController>(
    ctx: &OwnerTaskContext<D>,
    last_error: Option<&str>,
    is_digest_turn: bool,
    new_events: &[EventRecord],
    effects: &[Effect],
    now: Time,
    guest_cooldown: &mut std::collections::HashMap<
        (monoharness_protocol::PlaceId, monoharness_protocol::ActorId),
        Time,
    >,
) {
    use monoharness_core::{DoorKind, EventDetail, EventKind};
    use monoharness_protocol::ReceiptOutcome;

    if new_events.is_empty() {
        return;
    }

    let dispatched_speak = effects.iter().any(|e| {
        matches!(
            e,
            Effect::Dispatch(a) if a.capability_id.as_str() == "chat.speak"
        )
    });
    let mut notified_places: std::collections::BTreeSet<monoharness_protocol::PlaceId> =
        std::collections::BTreeSet::new();

    for ev in new_events {
        if !ctx.router.is_external_chat_place(&ev.place) {
            continue;
        }
        let target_actor = ev
            .audience
            .members
            .iter()
            .find(|a| a.as_str() != "soul" && a.as_str() != "core")
            .cloned()
            .unwrap_or_else(|| ev.origin_actor.actor_id().clone());

        match (&ev.kind, &ev.detail) {
            (
                EventKind::DoorVerdict,
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Inbound,
                    verdict,
                    ..
                }),
            ) if (verdict == "refuse: unknown_audience"
                || verdict == "refuse: agent_not_permitted")
                && !ev.place.as_str().contains(":group:") =>
            {
                let key = (ev.place.clone(), target_actor.clone());
                let on_cooldown = guest_cooldown.get(&key).is_some_and(|last| {
                    now.saturating_sub_ms(*last) < GUEST_REFUSAL_NOTICE_COOLDOWN_MS
                });
                if !on_cooldown && notified_places.insert(ev.place.clone()) {
                    guest_cooldown.insert(key, now);
                    let kind = if verdict == "refuse: unknown_audience" {
                        crate::notices::GatewayNoticeKind::GuestDisabled
                    } else {
                        crate::notices::GatewayNoticeKind::GuestNotPermitted
                    };
                    let notice = crate::notices::render_notice(&ctx.soul_language, kind);
                    ctx.router.spawn_direct_reply(
                        ev.place.clone(),
                        target_actor,
                        notice.to_owned(),
                    );
                }
            }
            (EventKind::Failure, Some(EventDetail::Failure { detail, .. }))
                if !dispatched_speak
                    && !is_digest_turn
                    && notified_places.insert(ev.place.clone()) =>
            {
                let kind = if detail.to_ascii_lowercase().contains("budget") {
                    crate::notices::GatewayNoticeKind::BudgetExhausted
                } else {
                    crate::notices::GatewayNoticeKind::ModelFailure
                };
                ctx.router.spawn_direct_reply(
                    ev.place.clone(),
                    target_actor,
                    crate::notices::render_notice(&ctx.soul_language, kind).to_owned(),
                );
            }
            (
                EventKind::Receipt,
                Some(EventDetail::Receipt {
                    capability_id,
                    outcome: ReceiptOutcome::Refused,
                    ..
                }),
            ) if !dispatched_speak
                && ev.actor.as_str() == "core"
                && capability_id.as_str() == "chat.speak"
                && notified_places.insert(ev.place.clone()) =>
            {
                ctx.router.spawn_direct_reply(
                    ev.place.clone(),
                    target_actor,
                    crate::notices::render_notice(
                        &ctx.soul_language,
                        crate::notices::GatewayNoticeKind::DeliveryFailure,
                    )
                    .to_owned(),
                );
            }
            (EventKind::Verdict, _)
                if !dispatched_speak
                    && turn_marker(ev, "turn.failed").is_some_and(|data| {
                        let reason = data["reason"].as_str().unwrap_or_default();
                        reason == "no_progress"
                            || reason.starts_with("repeated_refusal")
                            || reason == "budget_exhausted"
                            || reason == "daily_token_budget_exhausted"
                    })
                    && notified_places.insert(ev.place.clone()) =>
            {
                let is_budget = turn_marker(ev, "turn.failed").is_some_and(|data| {
                    matches!(
                        data["reason"].as_str(),
                        Some("budget_exhausted" | "daily_token_budget_exhausted")
                    )
                });
                let text = if is_budget {
                    crate::notices::render_notice(
                        &ctx.soul_language,
                        crate::notices::GatewayNoticeKind::BudgetExhausted,
                    )
                    .to_owned()
                } else {
                    crate::notices::render_gave_up(&ctx.soul_language, last_error)
                };
                ctx.router
                    .spawn_direct_reply(ev.place.clone(), target_actor, text);
            }
            _ => {}
        }
    }
}

fn seed_budget_from_events(budget: &DailyBudgetTracker, events: &[EventRecord], now: Time) {
    let today = now.as_millis() / 86_400_000;
    let tasks: std::collections::BTreeMap<u64, ActionId> = events
        .iter()
        .filter_map(|ev| Some((ev.id.as_u64(), ev.place.task()?)))
        .collect();
    for ev in events {
        if ev.kind != EventKind::ModelCall {
            continue;
        }
        let Ok(rec) = serde_json::from_slice::<PersistedModelUsage>(ev.payload.as_bytes()) else {
            continue;
        };
        // Cancelled calls never entered the live tracker; failed calls without tokens did not either.
        if rec.timestamp_ms / 86_400_000 != today
            || rec.outcome == "cancelled"
            || (rec.outcome == "failed" && rec.total_tokens == 0)
        {
            continue;
        }
        let purpose = purpose_from_name(&rec.purpose).unwrap_or(ModelPurpose::Reason);
        let usage = TokenUsage {
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cached_tokens: rec.cached_tokens,
            reasoning_tokens: rec.reasoning_tokens,
            total_tokens: rec.total_tokens,
        };
        let _ = budget.record_call(
            Time::from_millis(rec.timestamp_ms),
            purpose,
            &UsedRoute {
                provider: rec.provider,
                alias: rec.model,
                upstream_model: rec.upstream_model,
            },
            Some(usage),
        );
        if let Some(task) = tasks.get(&rec.request_id) {
            budget.charge_task(Time::from_millis(rec.timestamp_ms), task, rec.total_tokens);
        }
    }
}

fn persist_model_usage<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &OwnerTaskContext<D>,
    usage: PersistedModelUsage,
) {
    let Ok(bytes) = serde_json::to_vec(&usage) else {
        return;
    };
    let soul = core.state().soul_actor_id.as_str().to_owned();
    let request = core.store().get(EventId::new(usage.request_id));
    if let Some(task) = request.ok().flatten().and_then(|event| event.place.task()) {
        let budget = {
            let budgets = ctx.soul_budgets.lock_unpoisoned("soul budgets lock");
            budgets.get(&soul).cloned()
        };
        let at = Time::from_millis(usage.timestamp_ms);
        if budget.is_some_and(|b| b.charge_task(at, &task, usage.total_tokens))
            && let Err(err) =
                ctx.ingress
                    .try_submit_for_soul(Some(soul), Input::AskForReport { task }, None)
        {
            ctx.diagnostics.log(
                ctx.clock.now(),
                LogLevel::Warn,
                "gateway.budget",
                &format!("could not ask a task for its report: {err}"),
            );
        }
    }
    let rec = EventRecord::new_root(
        EventKind::ModelCall,
        Time::from_millis(usage.timestamp_ms),
        ActorId::new("gateway"),
        PlaceId::new("gateway:model"),
        Audience::new([core.state().soul_actor_id.clone()]),
        OriginActor::new(core.state().soul_actor_id.clone()),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(bytes),
        Vec::new(),
        None,
    );
    if let Err(err) = core.store_mut().append(rec) {
        ctx.diagnostics.log(
            ctx.clock.now(),
            LogLevel::Error,
            "gateway.budget",
            &format!("failed to persist model usage event: {err}"),
        );
    }
}

/// Per-soul capability view for doors sync: plugin-owned capabilities are
/// visible only when the plugin is in the soul's `plugins` config; pure-body
/// capabilities stay visible. Souls without a `plugins` config see the full
/// global catalog (legacy/default behavior). Fail-closed on unknown soul.
/// Merged capability view for one soul: bodies bound to a different soul are
/// excluded (per-soul plugin instances never leak into another soul's view).
pub(crate) fn capabilities_for_soul_view(
    router: &BodyRouter,
    soul_id: &str,
) -> Vec<monoharness_protocol::CapabilityDescriptor> {
    let by_body = router.capabilities_by_body();
    let mut by_id: std::collections::BTreeMap<
        monoharness_protocol::CapabilityId,
        monoharness_protocol::CapabilityDescriptor,
    > = std::collections::BTreeMap::new();
    for (bid, caps) in &by_body {
        if router
            .body_soul(bid)
            .is_some_and(|bound| bound.as_str() != soul_id)
        {
            continue;
        }
        for cap in caps {
            match by_id.get_mut(&cap.id) {
                Some(existing) => {
                    existing.places.extend(cap.places.iter().cloned());
                    existing.flags = existing.flags.combined_with(cap.flags);
                    if existing.description.trim().is_empty() && !cap.description.trim().is_empty()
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
    let mut out: Vec<monoharness_protocol::CapabilityDescriptor> = by_id.into_values().collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Makes the model of this assistant see the tools in `view` and no others. While a plugin is
/// still starting (not `settled`), the tools of disconnected bodies stay, so that a restart does
/// not take them away for a moment. Ways to speak stay: replies need them.
fn offer_capabilities<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &OwnerTaskContext<D>,
    view: &[monoharness_protocol::CapabilityDescriptor],
    settled: bool,
) {
    let is_active = |id: &monoharness_protocol::CapabilityId| {
        core.state().capability_catalog.get(id).map(|e| e.active)
    };
    let wanted = |id: &monoharness_protocol::CapabilityId| view.iter().any(|c| &c.id == id);
    let mut changed: Vec<_> = view
        .iter()
        .filter(|c| is_active(&c.id) != Some(true))
        .map(|c| (c.clone(), true))
        .collect();
    let connected = ctx.router.all_capabilities();
    let is_connected = |id| connected.iter().any(|c| &c.id == id);
    changed.extend(
        core.state()
            .capability_catalog
            .values()
            .filter(|e| e.active && !e.descriptor.flags.communicative)
            .map(|e| &e.descriptor)
            .filter(|c| !wanted(&c.id) && (settled || is_connected(&c.id)))
            .map(|c| (c.clone(), false)),
    );
    if changed.is_empty() {
        return;
    }
    let indexed = ctx
        .pre_queue_service
        .as_ref()
        .map(|pq| pq.core_capability_catalog())
        .unwrap_or_default();
    for (descriptor, active) in changed {
        let pinned = descriptor.flags.pin_static_core;
        let found = indexed.iter().find(|e| e.descriptor.id == descriptor.id);
        core.register_capability_item(monoharness_core::CapabilityCatalogEntry {
            embedding: found.and_then(|e| e.embedding.clone()),
            descriptor,
            is_static_core: pinned,
            owner_signed: pinned,
            active,
            audience: Audience::default(),
        });
    }
}

/// Capabilities offered to an assistant: those of the plugins that are on for it. The flag says
/// whether all these plugins have started or cannot start.
fn soul_capability_view<D: DoorController>(
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
) -> (Vec<monoharness_protocol::CapabilityDescriptor>, bool) {
    use crate::sync_util::UnpoisonedRwLockExt;
    if ctx.soul_data_root.as_os_str().is_empty() {
        return (capabilities_for_soul_view(&ctx.router, soul_id), false);
    }
    let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
    let record = reg.soul_record(soul_id);
    if record.is_none() && soul_id != crate::souls::DEFAULT_SOUL_ID {
        return (Vec::new(), false);
    }
    let own = record
        .as_ref()
        .and_then(|r| r.config_redacted.get("plugins"));
    let is_on = plugin_is_on(
        &ctx.model_exec,
        &ctx.router,
        &ctx.soul_data_root,
        soul_id,
        own,
    );
    let shared = ctx
        .model_exec
        .plugin_supervisor_handle()
        .read_unpoisoned("plugin supervisor lock")
        .as_ref()
        .map(|s| s.list())
        .unwrap_or_default();
    let own_instances = ctx
        .soul_supervisors
        .lock_unpoisoned("soul supervisors lock")
        .get(soul_id)
        .map(|s| s.list())
        .unwrap_or_default();
    let mut plugin_body_to_id = std::collections::BTreeMap::new();
    let mut enabled = Vec::new();
    let mut settled = true;
    for (plugins, general) in [(shared, true), (own_instances, false)] {
        for p in plugins {
            if is_on(&p.id, general && p.enabled) {
                use crate::supervisor::PluginState::{Starting, Stopped};
                settled &= !matches!(p.state, Starting | Stopped);
                enabled.push(p.id.clone());
            }
            if let Some(body) = p.body_id {
                plugin_body_to_id.insert(BodyId::new(body), p.id);
            }
        }
    }
    let by_body = ctx.router.capabilities_by_body();
    let mut by_id: std::collections::BTreeMap<
        monoharness_protocol::CapabilityId,
        monoharness_protocol::CapabilityDescriptor,
    > = std::collections::BTreeMap::new();
    for (body_id, caps) in &by_body {
        let bound_soul = ctx.router.body_soul(body_id);
        if bound_soul.as_deref().is_some_and(|b| b != soul_id) {
            continue;
        }
        let allowed = match plugin_body_to_id.get(body_id) {
            Some(pid) => enabled.contains(pid),
            None => match bound_soul {
                Some(_) => body_id
                    .as_str()
                    .split('@')
                    .next()
                    .is_some_and(|p| enabled.iter().any(|e| e == p)),
                None => true,
            },
        };
        if !allowed {
            continue;
        }
        for cap in caps {
            match by_id.get_mut(&cap.id) {
                Some(existing) => {
                    existing.places.extend(cap.places.iter().cloned());
                    existing.flags = existing.flags.combined_with(cap.flags);
                }
                None => {
                    by_id.insert(cap.id.clone(), cap.clone());
                }
            }
        }
    }
    let mut out: Vec<monoharness_protocol::CapabilityDescriptor> = by_id.into_values().collect();
    monoharness_protocol::sort_capabilities(&mut out);
    (out, settled)
}

/// Per-dispatch revalidation for non-default souls: the registry record must
/// still exist, be non-tombstoned, and match the live bundle's epoch.
/// Mismatch evicts the bundle and refuses this envelope (fail-closed; the
/// next envelope recreates the bundle fresh via `ensure_soul_bundle`).
fn stop_soul_supervisor(supervisors: &SoulSupervisors, target: &str) {
    let sup = {
        let mut map = supervisors.lock_unpoisoned("soul supervisors lock");
        map.remove(target)
    };
    if let Some(sup) = sup {
        tokio::spawn(async move {
            sup.shutdown().await;
        });
    }
}

fn revalidate_soul_bundle<S: Store>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    data_root: &std::path::Path,
    target: &str,
    supervisors: &SoulSupervisors,
) -> Result<(), String> {
    if target == crate::souls::DEFAULT_SOUL_ID {
        return Ok(());
    }
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    let Some(rec) = reg.soul_record(target) else {
        bundles.remove(target);
        stop_soul_supervisor(supervisors, target);
        return Err(format!("soul not found: {target}"));
    };
    if rec.state == "tombstoned" {
        bundles.remove(target);
        stop_soul_supervisor(supervisors, target);
        return Err(format!("soul tombstoned: {target}"));
    }
    let bundle_epoch = match bundles.get(target) {
        Some(SoulBundle::Extra(_, _, epoch)) => Some(*epoch),
        _ => None,
    };
    if let Some(epoch) = bundle_epoch
        && epoch != rec.epoch
    {
        bundles.remove(target);
        stop_soul_supervisor(supervisors, target);
        return Err(format!(
            "soul epoch stale: bundle {epoch}, registry {}",
            rec.epoch
        ));
    }
    Ok(())
}

/// Static place→soul binding from owner config (registry `places`), if any.
fn place_bound_soul(data_root: &std::path::Path, place: &PlaceId) -> Option<String> {
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    reg.place_bindings().get(place.as_str()).cloned()
}

/// Spoof guard: a percept addressed to a registered soul other than the
/// routed target must never be delivered (in particular not to Mono).
fn spoofed_addressee(
    data_root: &std::path::Path,
    percept: &monoharness_protocol::Percept,
    target: &str,
) -> Option<String> {
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    percept
        .addressees
        .iter()
        .find(|a| a.as_str() != target && reg.soul_record(a.as_str()).is_some())
        .map(|a| a.as_str().to_owned())
}

/// Seeds the ownership index from a live bundle's replayed pending approvals.
fn seed_bundle_owners<S: Store, D: DoorController>(
    bundles: &std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &mut OwnerTaskContext<D>,
    target: &str,
) {
    if let Some(SoulBundle::Extra(_, Some(doors), _)) = bundles.get(target) {
        for (action_id, h_act) in doors.pending_approval_pairs() {
            index_insert(&mut ctx.action_owners, action_id, target, Some(h_act));
        }
    }
}

fn persist_usage_to_bundles<S: Store, D: DoorController>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &OwnerTaskContext<D>,
    usage: PersistedModelUsage,
) {
    let sid = usage
        .soul_id
        .clone()
        .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
    match bundles.get_mut(&sid) {
        Some(SoulBundle::Default(core)) => persist_model_usage(core, ctx, usage),
        Some(SoulBundle::Extra(core, _, _)) => persist_model_usage(core, ctx, usage),
        None => {
            ctx.diagnostics.log(
                ctx.clock.now(),
                LogLevel::Warn,
                "gateway.budget",
                &format!("discarding model usage for unknown soul {sid}"),
            );
        }
    }
}

fn drain_pending_usage<S: Store, D: DoorController>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
    ctx: &mut OwnerTaskContext<D>,
) {
    while let Ok(usage) = ctx.usage_rx.try_recv() {
        persist_usage_to_bundles(bundles, ctx, usage);
    }
}

fn checkpoint_all_bundle_wals<S: Store>(
    bundles: &mut std::collections::BTreeMap<String, SoulBundle<S>>,
) {
    for bundle in bundles.values_mut() {
        match bundle {
            SoulBundle::Default(core) => {
                let _ = core.store_mut().checkpoint_wal();
            }
            SoulBundle::Extra(core, _, _) => {
                let _ = core.store_mut().checkpoint_wal();
            }
        }
    }
}

fn dispatch_step_effects<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
    wake_coord: &mut WakeCoordinator,
    effects: Vec<Effect>,
    finished_wake: Option<EventId>,
    now: Time,
) {
    let finished_key = finished_wake.and_then(|req_id| {
        let key = wake_coord.request_to_key.remove(&req_id)?;
        Some((req_id, key))
    });

    for effect in effects {
        match effect {
            Effect::Model { purpose, plan } => {
                if purpose != ModelPurpose::Reason {
                    spawn_model_effect(core, ctx, purpose, plan);
                    continue;
                }
                let Some(key) = wake_key_for_plan(&plan) else {
                    spawn_model_effect(core, ctx, purpose, plan);
                    continue;
                };
                let should_debounce = ctx.burst_debounce_ms > 0
                    && ctx.router.is_external_chat_place(&key.0)
                    && is_percept_trigger(core, &plan);
                let slot = wake_coord.slots.entry(key.clone()).or_default();
                let is_chain_continuation =
                    finished_key.as_ref().is_some_and(|(fin_id, fin_key)| {
                        fin_key == &key && slot.active_request_id == Some(*fin_id)
                    });
                if is_chain_continuation {
                    slot.active_request_id = plan.trigger_event_id;
                    if let Some(rid) = plan.trigger_event_id {
                        wake_coord.request_to_key.insert(rid, key);
                    }
                    spawn_model_effect(core, ctx, purpose, plan);
                } else if slot.active_request_id.is_some() {
                    // One call at a time for a (place, audience).
                    slot.waiting.push_back(plan);
                } else if should_debounce {
                    slot.waiting.push_back(plan);
                    slot.slide_debounce(ctx.burst_debounce_ms, ctx.burst_max_wait_ms, now);
                } else if slot.waiting.is_empty() {
                    slot.active_request_id = plan.trigger_event_id;
                    if let Some(rid) = plan.trigger_event_id {
                        wake_coord.request_to_key.insert(rid, key);
                    }
                    spawn_model_effect(core, ctx, purpose, plan);
                } else {
                    slot.waiting.push_back(plan);
                    wake_coord.send_next(core, ctx, &key, now);
                }
            }
            Effect::Dispatch(action) => {
                index_insert(
                    &mut ctx.action_owners,
                    action.action_id.clone(),
                    core.state().soul_actor_id.as_str(),
                    action.h_act.as_ref().map(|h| h.as_str().to_owned()),
                );
                let origin_soul = core.state().soul_actor_id.as_str().to_owned();
                ctx.router.spawn_dispatch_action(action, Some(origin_soul));
            }
            Effect::Cancel { action_id } => {
                ctx.doors.withdraw_approval(&action_id);
                ctx.router.spawn_cancel_action(action_id);
            }
            Effect::AskOutcome(actions) => {
                let origin_soul = core.state().soul_actor_id.as_str().to_owned();
                ctx.router.spawn_ask_outcome(actions, origin_soul);
            }
        }
    }

    if let Some((fin_id, key)) = finished_key
        && let Some(slot) = wake_coord.slots.get_mut(&key)
        && slot.active_request_id == Some(fin_id)
    {
        slot.active_request_id = None;
        wake_coord.send_next(core, ctx, &key, now);
    }
}

/// Brings a plan up to date that had to wait. `false` when it must not be sent: its turn has
/// ended, or the context door refuses it now, which ends the turn.
fn refresh_waiting_plan<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
    plan: &mut ContextPlan,
    now: Time,
) -> bool {
    let item_audiences = match core.refresh_waiting_plan(plan, now) {
        Ok(Some(audiences)) => audiences,
        Ok(None) => return false,
        Err(_) => return true,
    };
    ctx.doors.observe_item_audiences(&item_audiences);
    let door_decision = ctx.doors.context(plan);
    plan.refresh_static_prefix_digest();
    match door_decision {
        DoorDecision::Allow => true,
        DoorDecision::Strip { removed_ids, .. } => {
            plan.items.retain(|id| !removed_ids.contains(id));
            for section in [
                &mut plan.sections.recalled,
                &mut plan.sections.transcript,
                &mut plan.sections.coalesced_triggers,
            ] {
                section.retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            }
            plan.refresh_static_prefix_digest();
            true
        }
        DoorDecision::Hold { .. } | DoorDecision::Refuse { .. } => {
            let soul_id = core.state().soul_actor_id.as_str().to_owned();
            fail_request(ctx, &soul_id, plan, "context refused");
            false
        }
    }
}

/// Tells the core that the model is not asked for `plan`.
fn fail_request<D: DoorController>(
    ctx: &OwnerTaskContext<D>,
    soul_id: &str,
    plan: &ContextPlan,
    reason: &str,
) {
    let failure = Input::ModelFailure {
        request_id: plan.trigger_event_id.unwrap_or(EventId::new(0)),
        reason: reason.to_owned(),
    };
    if let Err(err) = ctx
        .ingress
        .try_submit_for_soul(Some(soul_id.to_owned()), failure, None)
    {
        ctx.diagnostics.log(
            ctx.clock.now(),
            LogLevel::Error,
            "gateway.model",
            &format!("failed to enqueue soul model failure into ingress: {err}"),
        );
    }
}

fn derive_wake_hint<S: Store>(
    core: &Core<S>,
    input: &Input,
) -> monoharness_valve::WakeDispatchHint {
    use monoharness_core::TurnCause;
    let state = core.state();
    match input {
        Input::Percept(percept) => {
            let is_automated = state.is_automated_actor(&percept.actor);
            let chain_wakes = if is_automated {
                state
                    .consecutive_automated_turns_by_place
                    .get(&percept.place)
                    .copied()
                    .unwrap_or(0)
            } else {
                0
            };
            monoharness_valve::WakeDispatchHint {
                is_proactive_notification: is_automated,
                is_single_shot_promise: false,
                is_recurrence_monitor: false,
                chain_wakes,
            }
        }
        Input::ModelResult { request_id, .. }
        | Input::ClassifyResult { request_id, .. }
        | Input::ModelFailure { request_id, .. } => {
            match core.turn_cause_and_place_for_request(*request_id) {
                Some((TurnCause::Proactive, _)) => monoharness_valve::WakeDispatchHint {
                    is_proactive_notification: true,
                    is_single_shot_promise: false,
                    is_recurrence_monitor: true,
                    chain_wakes: 0,
                },
                Some((TurnCause::AutomatedPeer, place)) => monoharness_valve::WakeDispatchHint {
                    is_proactive_notification: true,
                    is_single_shot_promise: false,
                    is_recurrence_monitor: false,
                    chain_wakes: state
                        .consecutive_automated_turns_by_place
                        .get(&place)
                        .copied()
                        .unwrap_or(0),
                },
                Some((TurnCause::Requested, _)) => monoharness_valve::WakeDispatchHint {
                    is_proactive_notification: false,
                    is_single_shot_promise: true,
                    is_recurrence_monitor: false,
                    chain_wakes: 0,
                },
                Some((TurnCause::Digest | TurnCause::Person, _)) | None => {
                    monoharness_valve::WakeDispatchHint::default()
                }
            }
        }
        Input::Receipt(_)
        | Input::CancelAction { .. }
        | Input::CancelTurn { .. }
        | Input::AskForReport { .. }
        | Input::RecordTurnView { .. }
        | Input::ResumeTurns { .. }
        | Input::Tick
        | Input::Identity(_)
        | Input::BodyState(_)
        | Input::ActorFacts(_) => monoharness_valve::WakeDispatchHint::default(),
    }
}

fn spawn_model_effect<S: Store, D: DoorController>(
    core: &Core<S>,
    ctx: &OwnerTaskContext<D>,
    purpose: ModelPurpose,
    plan: ContextPlan,
) {
    let soul_id = core.state().soul_actor_id.clone();
    let prepared =
        ctx.model_exec
            .prepare_request_for_soul(soul_id.as_str(), purpose, &plan, core.store());
    let Some(mut req) = prepared else {
        fail_request(ctx, soul_id.as_str(), &plan, "soul model route unavailable");
        return;
    };
    // Only Reason calls inherit the configured reasoning effort; side calls
    // (classify/consolidate) use the lowest level the route offers (omitted when unknown).
    req.reasoning_effort = if purpose == ModelPurpose::Reason {
        ctx.model_exec.configured_reasoning_effort()
    } else {
        ctx.model_exec
            .live_model()
            .lowest_side_call_effort_for_soul(soul_id.as_str(), purpose)
    };
    let exec = ctx.model_exec.clone();
    let result_soul_id = core.state().soul_actor_id.clone();
    let plan_place = plan.place.clone();
    let ingress = ctx.ingress.clone();
    let diagnostics = ctx.diagnostics.clone();
    let clock = Arc::clone(&ctx.clock);
    tokio::spawn(async move {
        // `None`: the owner cancelled; the cancel path already submitted the failure.
        let input_opt = exec
            .execute_prepared_cancellable_for_soul(req, result_soul_id.as_str(), plan_place)
            .await;
        if let Some(input) = input_opt
            && let Err(err) =
                ingress.try_submit_for_soul(Some(result_soul_id.as_str().to_owned()), input, None)
        {
            diagnostics.log(
                clock.now(),
                LogLevel::Error,
                "gateway.model",
                &format!("failed to enqueue model result into ingress: {err}"),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_owner_index_disambiguates_and_fails_closed() {
        let mut owners: std::collections::BTreeMap<ActionId, Vec<ActionOwner>> =
            std::collections::BTreeMap::new();
        let aid = ActionId::new("7");
        index_insert(&mut owners, aid.clone(), "bot-a", Some("ha".to_owned()));
        index_insert(&mut owners, aid.clone(), "bot-b", Some("hb".to_owned()));
        // Same action_id, different h_act: approval lookup disambiguates.
        assert_eq!(
            lookup_approval_soul(&owners, &aid, "ha").as_deref(),
            Some("bot-a")
        );
        assert_eq!(
            lookup_approval_soul(&owners, &aid, "hb").as_deref(),
            Some("bot-b")
        );
        // Receipts carry no h_act: ambiguous across souls -> fail closed.
        assert_eq!(lookup_receipt_soul(&owners, &aid), None);
        // Same (action_id, h_act) claimed by two souls -> fail closed.
        index_insert(&mut owners, aid.clone(), "bot-b", Some("ha".to_owned()));
        assert_eq!(lookup_approval_soul(&owners, &aid, "ha"), None);
        // Unique receipt ownership resolves; removal clears it.
        let aid2 = ActionId::new("9");
        index_insert(&mut owners, aid2.clone(), "bot-a", None);
        assert_eq!(
            lookup_receipt_soul(&owners, &aid2).as_deref(),
            Some("bot-a")
        );
        index_remove_soul(&mut owners, &aid2, "bot-a");
        assert_eq!(lookup_receipt_soul(&owners, &aid2), None);
    }

    #[test]
    fn owner_index_keeps_open_actions_only() {
        let receipt = |id: &str, outcome| {
            EventRecord::new_root(
                monoharness_core::EventKind::Receipt,
                Time::from_millis(1),
                ActorId::new("body"),
                PlaceId::new("room"),
                Audience::new([ActorId::new("owner")]),
                monoharness_protocol::OriginActor::new(ActorId::new("owner")),
                monoharness_protocol::Taint::Trusted,
                monoharness_core::NumericFeatures::default(),
                monoharness_protocol::OpaquePayload::default(),
                Vec::new(),
                Some(monoharness_core::EventDetail::Receipt {
                    action_id: ActionId::new(id),
                    capability_id: monoharness_protocol::CapabilityId::new("tool.work"),
                    outcome,
                    reason_code: None,
                    detail: None,
                    termination_reason: None,
                    progress: None,
                    delivered_units: None,
                    h_act: None,
                }),
            )
        };
        let mut owners = std::collections::BTreeMap::new();
        for id in ["done", "held", "running"] {
            index_insert(&mut owners, ActionId::new(id), "soul", None);
        }
        let events = [
            receipt("done", monoharness_protocol::ReceiptOutcome::Done),
            receipt("held", monoharness_protocol::ReceiptOutcome::Held),
        ];
        forget_settled_owners(&mut owners, "soul", &events);
        let open: Vec<&str> = owners.keys().map(ActionId::as_str).collect();
        assert_eq!(open, ["held", "running"]);
    }

    fn promise_record(
        id: u64,
        kind: ExpectKind,
        state: monoharness_core::ExpectationLifecycleState,
        due_ms: u64,
    ) -> monoharness_core::ExpectationRecord {
        monoharness_core::ExpectationRecord {
            expectation_id: EventId::new(id),
            origin_event_id: EventId::new(id - 1),
            target_event_id: EventId::new(id - 2),
            kind,
            state,
            version: 1,
            places: vec![PlaceId::new("room-1")],
            people: vec![ActorId::new("owner")],
            audience: Audience::new([ActorId::new("owner")]),
            domain: None,
            condition: "kirim laporan".to_owned(),
            condition_embeddings: Vec::new(),
            about_ids: Vec::new(),
            created_at_ms: Time::from_millis(1_000),
            updated_at_ms: Time::from_millis(1_000),
            due_ms: Time::from_millis(due_ms),
            expiry_ms: Time::from_millis(due_ms + 3_600_000),
            recurrence: None,
            promise_meta: None,
            urgency_weight: 0.5,
            is_overdue: false,
            due_woken: false,
            retry_count: 0,
            next_retry_at_ms: None,
            retry_action: None,
            last_action_id: None,
            last_capability_id: None,
            last_h_act: None,
            delivered_units: None,
            termination_reason: None,
            approval_prompt_emitted: false,
            effect_spec: None,
            response_spec: None,
            monitor_spec: None,
            goal_chain_ids: Vec::new(),
            linked_action_ids: Vec::new(),
            linked_expectation_id: None,
        }
    }

    #[test]
    fn promise_list_items_filters_kinds_states_and_sorts_by_due() {
        use monoharness_core::ExpectationLifecycleState;
        let mut book = ExpectationBook::new();
        book.expectations.insert(
            EventId::new(30),
            promise_record(
                30,
                ExpectKind::Promise,
                ExpectationLifecycleState::Open,
                9_000,
            ),
        );
        book.expectations.insert(
            EventId::new(31),
            promise_record(
                31,
                ExpectKind::Promise,
                ExpectationLifecycleState::Open,
                5_000,
            ),
        );
        book.expectations.insert(
            EventId::new(32),
            promise_record(
                32,
                ExpectKind::Response,
                ExpectationLifecycleState::Open,
                1_000,
            ),
        );
        book.expectations.insert(
            EventId::new(33),
            promise_record(
                33,
                ExpectKind::Promise,
                ExpectationLifecycleState::Kept,
                2_000,
            ),
        );
        let items = promise_list_items(&book, 7_000);
        assert_eq!(items.len(), 2, "only active promises: {items:?}");
        assert_eq!(items[0].id, "31", "sorted by due ascending");
        assert!(items[0].overdue, "due 5_000 <= now 7_000 is overdue");
        assert!(!items[1].overdue, "due 9_000 > now 7_000 not overdue");
        assert_eq!(items[0].places, vec!["room-1".to_owned()]);
        assert_eq!(items[0].people, vec!["owner".to_owned()]);
        assert_eq!(items[0].condition, "kirim laporan");
    }

    #[test]
    fn soul_limits_overlay_only_narrows() {
        let mut base = crate::config::GatewayConfig::default();
        base.model.daily_token_budget = Some(1000);
        base.model.max_output_tokens = Some(100);
        let (raised, _) = apply_soul_config_overlay(
            &base,
            "bot-a",
            "Bot A",
            &serde_json::json!({"limits": {"daily_token_budget": 5000, "max_output_tokens": 900}}),
        )
        .expect("overlay");
        assert_eq!(
            raised.model.daily_token_budget,
            Some(1000),
            "soul limit must not raise budget"
        );
        assert_eq!(
            raised.model.max_output_tokens,
            Some(100),
            "soul limit must not raise output cap"
        );
        let (lowered, _) = apply_soul_config_overlay(
            &base,
            "bot-a",
            "Bot A",
            &serde_json::json!({"limits": {"daily_token_budget": 10, "max_output_tokens": 5}}),
        )
        .expect("overlay");
        assert_eq!(lowered.model.daily_token_budget, Some(10));
        assert_eq!(lowered.model.max_output_tokens, Some(5));
    }

    #[test]
    fn soul_rbac_narrowing_intersects_and_never_widens() {
        let mut base = crate::config::GatewayConfig::default();
        let mut rbac = monoharness_valve::RbacConfig::default();
        rbac.roles.insert(
            "member".to_owned(),
            monoharness_valve::RoleDefinition {
                name: "member".to_owned(),
                base: monoharness_valve::RoleTier::Member,
                allow: vec!["chat.speak".to_owned(), "tool.shell".to_owned()],
                deny: Vec::new(),
                approval: None,
                label: None,
                context: None,
            },
        );
        base.rbac = Some(rbac);
        let (eff, _) = apply_soul_config_overlay(
            &base,
            "bot-a",
            "Bot A",
            &serde_json::json!({"rbac": {"allow": ["chat.*"], "deny": ["tool.shell"]}}),
        )
        .expect("overlay");
        let role = &eff.rbac.expect("rbac present").roles["member"];
        assert_eq!(role.allow, vec!["chat.speak".to_owned()]);
        assert_eq!(role.deny, vec!["tool.shell".to_owned()]);

        // Wildcard soul allow retains global allows but grants nothing new.
        let (eff2, _) = apply_soul_config_overlay(
            &base,
            "bot-a",
            "Bot A",
            &serde_json::json!({"rbac": {"allow": ["*"]}}),
        )
        .expect("overlay");
        let role2 = &eff2.rbac.expect("rbac present").roles["member"];
        assert_eq!(role2.allow.len(), 2);
        assert!(role2.deny.is_empty());

        // A soul allow pattern keeps a role entry only when it covers the whole entry: a
        // wildcard keeps itself and its narrower entries, an exact id never keeps a wildcard.
        let narrowed = |role_allow: &[&str], soul_allow: &[&str]| {
            let mut cfg = base.clone();
            if let Some(rbac) = cfg.rbac.as_mut() {
                rbac.roles.get_mut("member").expect("member").allow =
                    role_allow.iter().map(|s| (*s).to_owned()).collect();
            }
            let (eff, _) = apply_soul_config_overlay(
                &cfg,
                "bot-a",
                "Bot A",
                &serde_json::json!({ "rbac": { "allow": soul_allow } }),
            )
            .expect("overlay");
            eff.rbac.expect("rbac present").roles["member"]
                .allow
                .clone()
        };
        assert_eq!(narrowed(&["chat.speak"], &["chat.*"]), vec!["chat.speak"]);
        assert_eq!(narrowed(&["chat.*"], &["chat.*"]), vec!["chat.*"]);
        assert!(narrowed(&["chat.*"], &["chat.speak"]).is_empty());
        assert!(narrowed(&["tool.shell"], &["chat.*"]).is_empty());
    }
}
