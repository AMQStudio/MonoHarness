//! Gateway handle, bounded 3-class ingress queue, and control commands.

use super::*;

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

pub(crate) enum ControlCommand {
    ReadEvents {
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    /// Events for a specific soul (live bundle or cold store).
    ReadEventsForSoul {
        soul_id: String,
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
    /// The last events recorded at `place` for `soul_id` (indexed, never scans the full log).
    PlaceTailForSoul {
        soul_id: String,
        place: PlaceId,
        kinds: Vec<monoharness_core::EventKind>,
        before: Option<monoharness_core::LogSeq>,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    /// Single event lookup by id for `soul_id` (O(1) indexed get).
    GetEventForSoul {
        soul_id: String,
        id: EventId,
        reply: oneshot::Sender<Result<Option<EventRecord>, GatewayError>>,
    },
    /// Read-only preview of whether `soul_id`'s inbound door would answer `percept` right now.
    WouldAnswerInbound {
        soul_id: Option<String>,
        percept: Box<monoharness_protocol::Percept>,
        reply: oneshot::Sender<bool>,
    },
    /// Whether an open bundle has unfinished work left from restart (O(1)).
    HasUnfinishedWork {
        soul_id: String,
        reply: oneshot::Sender<Result<Option<bool>, GatewayError>>,
    },
    /// Markers that started the turns of a live soul which have not ended.
    OpenTurns {
        soul_id: String,
        /// Opens an assistant that is closed; otherwise it counts as one without a turn.
        opens: bool,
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
    SearchMessages {
        query: String,
        owner_actor: ActorId,
        of_soul: Option<String>,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<MessageSearchHit>, GatewayError>>,
    },
    AppendChannelLink {
        soul_id: String,
        place: String,
        owner_actor: ActorId,
        linked_place: String,
        linked_title: String,
        text: String,
        timestamp_ms: u64,
        reply: oneshot::Sender<Result<u64, GatewayError>>,
    },
    RetractEvents {
        soul_id: String,
        place: String,
        owner_actor: ActorId,
        event_ids: Vec<EventId>,
        timestamp_ms: u64,
        reply: oneshot::Sender<Result<Option<EventId>, GatewayError>>,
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
    TakeoverStatus {
        soul_id: Option<String>,
        place: String,
        reply: oneshot::Sender<TakeoverSnapshot>,
    },
    TakeoverStart {
        soul_id: String,
        place: String,
        duration_minutes: Option<u32>,
        source: monoharness_valve::TakeoverSource,
        reply: oneshot::Sender<Result<TakeoverSnapshot, GatewayError>>,
    },
    TakeoverReturn {
        soul_id: String,
        place: String,
        reply: oneshot::Sender<Result<(TakeoverSnapshot, bool), GatewayError>>,
    },
    RecordOwnerReply {
        soul_id: String,
        place: String,
        owner_actor: ActorId,
        text: String,
        timestamp_ms: u64,
        reply: oneshot::Sender<Result<(u64, TakeoverSnapshot), GatewayError>>,
    },
    ReloadValve {
        config: Box<GatewayConfig>,
        reply: oneshot::Sender<bool>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// Live owner-takeover snapshot for a conversation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TakeoverSnapshot {
    pub place: String,
    pub active: bool,
    /// Either `"owner"` or `"assistant"`.
    pub holder: String,
    pub expires_at_ms: Option<u64>,
    pub remaining_seconds: u64,
    pub duration_minutes: u32,
    pub can_reply: bool,
    pub started_at_ms: Option<u64>,
    /// Either `"explicit"`, `"owner_reply"`, or `None` when inactive.
    pub source: Option<String>,
}

/// One full-text message search hit across hot storage and archived shards.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MessageSearchHit {
    pub place: String,
    pub message_id: u64,
    /// `"person"` for owner percepts or the speaking assistant's soul id.
    pub soul_id: String,
    pub text: String,
    pub timestamp_ms: u64,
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

/// Cloneable handle to interact with a running [`GatewayRuntime`].
#[derive(Clone)]
pub struct GatewayHandle {
    pub(super) ingress: IngressQueue,
    pub(super) control_tx: mpsc::Sender<ControlCommand>,
    pub(super) router: BodyRouter,
    pub(super) diagnostics: DiagnosticSink,
    pub(super) cues: CueRecorder,
    pub(super) budget: DailyBudgetTracker,
    pub(super) usage_tx: mpsc::Sender<PersistedModelUsage>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) seams: GatewaySeams,
    pub(super) ownership_stats: OwnershipStats,
    pub(super) shutdown_grace_ms: u64,
    pub(super) turns: TurnRegistry,
    pub(super) live_model: LiveModel,
    pub(super) preview: crate::preview::PreviewHub,
    pub(super) last_wake_stats: Arc<Mutex<Option<LastWakeContextStats>>>,
    pub(super) watches: crate::provider::Watches,
    pub(super) apps_to_have: crate::provider::AppsToHave,
    pub(super) plugin_supervisor:
        Arc<std::sync::RwLock<Option<crate::supervisor::PluginSupervisor>>>,
    pub(super) discovery_cache:
        Arc<std::sync::RwLock<Option<Arc<monoharness_reason::DiscoveryCache>>>>,
    pub(super) user_memory: Option<Arc<crate::user_memory::UserMemoryStore>>,
    pub(super) data_root: std::path::PathBuf,
    pub(super) provider_secrets: Arc<std::sync::RwLock<monoharness_reason::ProviderSecrets>>,
    pub(super) soul_supervisors: SoulSupervisors,
    pub(super) soul_budgets: SoulBudgets,
    pub(super) event_seqs:
        Arc<Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>>,
    pub(super) souls_changed: tokio::sync::watch::Sender<u64>,
    pub(super) board_changed: tokio::sync::broadcast::Sender<(String, String)>,
    pub(super) channels: Arc<Mutex<crate::channels::ChannelStore>>,
    pub(super) soul_health: crate::provider::SoulHealthTracker,
    pub(super) forgets: Arc<std::sync::atomic::AtomicU64>,
}

impl GatewayHandle {
    /// What `soul_id` cost since the gateway started, in dollars.
    #[must_use]
    pub fn total_cost_usd_for_soul(&self, soul_id: &str) -> f64 {
        self.soul_health.since_start(soul_id)
    }

    /// Shared gateway-owned channel and pair store.
    #[must_use]
    pub fn channels(&self) -> &Arc<Mutex<crate::channels::ChannelStore>> {
        &self.channels
    }

    pub async fn retract_events(
        &self,
        soul_id: &str,
        place: &str,
        owner_actor: ActorId,
        event_ids: Vec<EventId>,
        timestamp_ms: u64,
    ) -> Result<Option<EventId>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::RetractEvents {
                soul_id: soul_id.to_owned(),
                place: place.to_owned(),
                owner_actor,
                event_ids,
                timestamp_ms,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Searches messages (`percept` and `chat.speak` actions) newest-first across all
    /// hot and archived FTS5 shards visible to `owner_actor`; `of_soul` looks only at the chats of
    /// that assistant and gives longer pieces, as it reads them itself.
    pub async fn search_messages(
        &self,
        query: &str,
        owner_actor: ActorId,
        of_soul: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MessageSearchHit>, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::SearchMessages {
                query: query.to_owned(),
                owner_actor,
                of_soul: of_soul.map(ToOwned::to_owned),
                limit: limit.clamp(1, 50),
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Appends a quiet `channel.link` verdict pointing `place` to `linked_place`.
    #[allow(clippy::too_many_arguments)]
    pub async fn append_channel_link(
        &self,
        soul_id: &str,
        place: &str,
        owner_actor: ActorId,
        linked_place: &str,
        linked_title: &str,
        text: &str,
        timestamp_ms: u64,
    ) -> Result<u64, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::AppendChannelLink {
                soul_id: soul_id.to_owned(),
                place: place.to_owned(),
                owner_actor,
                linked_place: linked_place.to_owned(),
                linked_title: linked_title.to_owned(),
                text: text.to_owned(),
                timestamp_ms,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }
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

    /// Which chats each assistant watches, so that its prompt says so.
    pub(crate) fn set_watches(&self, watches: std::collections::BTreeMap<String, Vec<String>>) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self.watches.write_unpoisoned("watches lock") = watches;
    }

    /// What the catalog offers, so that an assistant can propose an app that is not here yet.
    pub(crate) fn set_apps_to_have(&self, apps: Vec<(String, String)>) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self.apps_to_have.write_unpoisoned("apps to have lock") = apps;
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
            .connect_ndjson_stream_for_soul(reader, writer, expected_body_id, soul_id, None)
            .await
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

    /// Returns up to `limit` events of `kinds` recorded at `place` before `before` (or the last
    /// ones), oldest first, via the `(place, seq)` index.
    pub async fn place_tail_for_soul(
        &self,
        soul_id: Option<&str>,
        place: PlaceId,
        kinds: &[monoharness_core::EventKind],
        before: Option<monoharness_core::LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, GatewayError> {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::PlaceTailForSoul {
                soul_id: sid,
                place,
                kinds: kinds.to_vec(),
                before,
                limit,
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
    /// With `opens` also those of an assistant that is closed, as all are just after a start.
    pub(crate) async fn open_turns(
        &self,
        soul_id: &str,
        opens: bool,
    ) -> Result<Vec<EventId>, GatewayError> {
        let (reply, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::OpenTurns {
                soul_id: soul_id.to_owned(),
                opens,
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

    /// Notifies SSE listeners that the living room Board for `(soul_id, place)` changed.
    pub fn notify_board_changed(&self, soul_id: &str, place: &str) {
        let _ = self
            .board_changed
            .send((soul_id.to_owned(), place.to_owned()));
    }

    /// Subscribes to `(soul_id, place)` notifications for living room Board mutations.
    #[must_use]
    pub fn subscribe_board_changed(&self) -> tokio::sync::broadcast::Receiver<(String, String)> {
        self.board_changed.subscribe()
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

    /// Counts erasures. What was derived from the log before one of them may hold erased words.
    #[must_use]
    pub fn forgets(&self) -> u64 {
        self.forgets.load(std::sync::atomic::Ordering::Acquire)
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
        let report = rx.await.map_err(|_| GatewayError::OwnerExited)?;
        self.forgets
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        report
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

    /// Reads the live takeover status for `place` under `soul_id`.
    pub async fn takeover_status(
        &self,
        soul_id: Option<&str>,
        place: &str,
    ) -> Result<TakeoverSnapshot, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::TakeoverStatus {
                soul_id: soul_id.map(str::to_owned),
                place: place.to_owned(),
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)
    }

    /// Activates or extends owner takeover on `place` under `soul_id`.
    pub async fn takeover_start(
        &self,
        soul_id: &str,
        place: &str,
        duration_minutes: Option<u32>,
        source: monoharness_valve::TakeoverSource,
    ) -> Result<TakeoverSnapshot, GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::TakeoverStart {
                soul_id: soul_id.to_owned(),
                place: place.to_owned(),
                duration_minutes,
                source,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Clears owner takeover on `place` immediately and triggers catch-up reading if needed.
    /// Returns `(new_snapshot, catchup_triggered)`.
    pub async fn takeover_return(
        &self,
        soul_id: &str,
        place: &str,
    ) -> Result<(TakeoverSnapshot, bool), GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::TakeoverReturn {
                soul_id: soul_id.to_owned(),
                place: place.to_owned(),
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
    }

    /// Persists an owner reply sent from the WebUI, cancels any active assistant turn at `place`,
    /// and starts/extends takeover. Returns `(event_id, takeover_snapshot)`.
    pub async fn record_owner_reply(
        &self,
        soul_id: &str,
        place: &str,
        owner_actor: ActorId,
        text: &str,
        timestamp_ms: u64,
    ) -> Result<(u64, TakeoverSnapshot), GatewayError> {
        let (tx, rx) = oneshot::channel();
        self.control_tx
            .send(ControlCommand::RecordOwnerReply {
                soul_id: soul_id.to_owned(),
                place: place.to_owned(),
                owner_actor,
                text: text.to_owned(),
                timestamp_ms,
                reply: tx,
            })
            .await
            .map_err(|_| GatewayError::OwnerExited)?;
        rx.await.map_err(|_| GatewayError::OwnerExited)?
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

    /// Returns the shared per-soul health and USD usage tracker.
    #[must_use]
    pub fn soul_health(&self) -> &crate::provider::SoulHealthTracker {
        &self.soul_health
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

    /// Stops the plugins of an assistant that is gone, so that its accounts hear nothing more.
    pub(crate) fn stop_plugins_of(&self, soul_id: &str) {
        super::soul::stop_soul_supervisor(&self.soul_supervisors, soul_id);
    }

    /// What runs plugins: the shared one first, then that of each assistant with its own.
    #[must_use]
    pub fn all_supervisors(&self) -> Vec<crate::supervisor::PluginSupervisor> {
        use crate::sync_util::UnpoisonedRwLockExt;
        let shared = self
            .plugin_supervisor
            .read_unpoisoned("plugin supervisor lock")
            .clone();
        let own = self
            .soul_supervisors
            .lock_unpoisoned("soul supervisors lock");
        (shared.into_iter())
            .chain(own.values().map(|own| own.as_ref().clone()))
            .collect()
    }

    /// Updates cached provider secrets used when instantiating or refreshing soul routes.
    pub fn set_provider_secrets(&self, secrets: &monoharness_reason::ProviderSecrets) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self
            .provider_secrets
            .write_unpoisoned("provider secrets lock") = secrets.clone();
    }

    /// Returns the per-soul [`DailyBudgetTracker`] (distinct from the whole-app tracker).
    #[must_use]
    pub fn budget_for_soul(&self, soul_id: Option<&str>) -> DailyBudgetTracker {
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let mut guard = self.soul_budgets.lock_unpoisoned("soul budgets lock");
        guard
            .entry(sid.to_owned())
            .or_insert_with(|| DailyBudgetTracker::new(self.clock.now(), None))
            .clone()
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
            self.budget_for_soul(Some(crate::souls::DEFAULT_SOUL_ID)),
            self.soul_health.clone(),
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
            self.budget_for_soul(Some(sid)),
            self.soul_health.clone(),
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
        self.live_model.set_model_prices(config);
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
