//! Single-owner Core task, bounded 3-class `IngressQueue`, `next_due()` timer driver,
//! and clean lifecycle management.

use crate::sync_util::{DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt};
use core::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use monoharness_core::neural::{ComputeTier, NeuralModel};
use monoharness_core::{
    ContextPlan, ContextSegment, ContextSlotKind, Core, CoreConfig, CoreError, DoorDecision,
    Effect, EventKind, EventRecord, ExpectationBook, Input, ModelPurpose, NumericFeatures,
    QueueClass, QueueOverflow, Store, StoreError, ThreeClassQueue, enforce_context_budget,
    segment_from_event,
};
use monoharness_protocol::{
    ActorId, ApprovalResolveParams, ApprovalResolveResult, Audience, BodyId, EventId, ExpectKind,
    OpaquePayload, OriginActor, PlaceId, Taint, Time, Waist2Error,
};
use monoharness_reason::{
    InfoGapClassifier, ModelProvider, ReasoningEffort, SecretString, TokenUsage,
};
use monoharness_store::{ConfigLoadError, SegmentedStore, StoreConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::clock::Clock;
use crate::commands::CommandRegistry;
use crate::config::{
    BodyPluginConfig, BodyTransportConfig, EmbedBackendKind, GatewayConfig, PluginConfig,
};
use crate::cues::CueRecorder;
use crate::identity::IdentityResolver;
use crate::logging::{DiagnosticSink, LogLevel};
use crate::plugins::{
    PluginEnvContext, PluginStartupReport, SkippedPlugin, build_plugin_env,
    resolve_plugin_boot_order,
};
use crate::prequeue::{PreQueueService, build_embedder_from_config_async};
use crate::provider::{
    DailyBudgetTracker, GatewayModelExecutor, LastWakeContextStats, LiveModel, PersistedModelUsage,
    TurnRegistry, build_model_routes_async, purpose_from_name,
};
use crate::seams::{DoorController, GatewaySeams};
use crate::waist2::{BodyRouter, BodyRpcError};

/// Outcome returned when submitting an [`Input`] with [`GatewayHandle::submit_and_wait`].
#[derive(Debug, Clone, PartialEq)]
pub struct TurnOutcome {
    pub effects_spawned: usize,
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
    NeuralModel(String),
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
            Self::NeuralModel(msg) => write!(f, "neural model error: {msg}"),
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
        q.push(class, IngressEnvelope { input, ack })?;
        drop(q);
        self.notify.notify_one();
        Ok(class)
    }

    /// Pops the highest-priority item (`A > B > C`).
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

pub(crate) enum ControlCommand {
    ReadEvents {
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    /// Events strictly after `after` (cursor read; O(new events)).
    ReadEventsAfter {
        after: monoharness_protocol::EventId,
        reply: oneshot::Sender<Result<Vec<EventRecord>, GatewayError>>,
    },
    NextDue {
        reply: oneshot::Sender<Option<Time>>,
    },
    ListPromises {
        reply: oneshot::Sender<Result<Vec<PromiseListItem>, GatewayError>>,
    },
    MemoryInventory {
        actors: Option<Vec<ActorId>>,
        reply: oneshot::Sender<Result<u64, GatewayError>>,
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
    ReloadValve {
        config: Box<GatewayConfig>,
        reply: oneshot::Sender<bool>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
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
}

impl GatewayHandle {
    /// Attaches the live [`crate::supervisor::PluginSupervisor`] so owner-scoped `[RUNTIME]`
    /// prompt cards include live plugin states and zero-secret readiness reasons.
    pub fn attach_plugin_supervisor(&self, supervisor: crate::supervisor::PluginSupervisor) {
        use crate::sync_util::UnpoisonedRwLockExt;
        *self
            .plugin_supervisor
            .write_unpoisoned("plugin supervisor lock") = Some(supervisor);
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

    /// Resolves plugin dependencies, injects plugin-owned config/state env paths, and connects
    /// enabled plugins in topological boot order with crash isolation.
    pub async fn connect_configured_plugins(
        &self,
        plugins: &[PluginConfig],
        env_ctx: &PluginEnvContext,
    ) -> PluginStartupReport {
        self.diagnostics
            .register_secret_values(env_ctx.plugin_env.values().map(SecretString::expose));
        let builtin_features: &[&str] = if env_ctx.rbac_enabled { &["rbac"] } else { &[] };
        let plan = resolve_plugin_boot_order(plugins, builtin_features);
        let mut report = PluginStartupReport {
            connected: Vec::new(),
            failed: Vec::new(),
            skipped: plan.skipped,
        };

        for skip in &report.skipped {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.plugin",
                &format!("skipped plugin '{}': {}", skip.id, skip.reason),
            );
        }

        let mut failed_ids = std::collections::BTreeSet::new();
        for plugin in plan.ordered {
            if let Some(missing_req) = plugin
                .dependencies
                .iter()
                .find(|dep| failed_ids.contains(dep.as_str()))
            {
                let reason = format!("required dependency '{missing_req}' failed to connect");
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.plugin",
                    &format!("skipped plugin '{}': {reason}", plugin.id),
                );
                failed_ids.insert(plugin.id.clone());
                report.skipped.push(SkippedPlugin {
                    id: plugin.id,
                    reason,
                });
                continue;
            }

            let result = match &plugin.transport {
                BodyTransportConfig::Stdio { command, args } => {
                    let extra_envs = build_plugin_env(&plugin.id, env_ctx);
                    self.connect_stdio_body_with_env(command, args, &extra_envs)
                        .await
                }
                BodyTransportConfig::UnixSocket { path } => self.connect_unix_body(path).await,
            };

            match result {
                Ok(body_id) => {
                    report.connected.push(BodyConnectOutcome {
                        config_id: plugin.id,
                        result: Ok(body_id),
                    });
                }
                Err(err) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.plugin",
                        &format!("failed to connect configured plugin '{}': {err}", plugin.id),
                    );
                    failed_ids.insert(plugin.id.clone());
                    report.failed.push(BodyConnectOutcome {
                        config_id: plugin.id,
                        result: Err(err),
                    });
                }
            }
        }

        report
    }

    /// Returns the shared [`CommandRegistry`] on the router.
    #[must_use]
    pub fn command_registry(&self) -> Arc<Mutex<CommandRegistry>> {
        self.router.command_registry()
    }

    /// Connects all configured external body plugins with crash isolation: one failing
    /// plugin logs a `Warn` diagnostic and never aborts startup of sibling bodies.
    pub async fn connect_configured_bodies(
        &self,
        bodies: &[BodyPluginConfig],
    ) -> Vec<BodyConnectOutcome> {
        let mut outcomes = Vec::with_capacity(bodies.len());
        for body in bodies {
            let result = match &body.transport {
                BodyTransportConfig::Stdio { command, args } => {
                    self.connect_stdio_body(command, args).await
                }
                BodyTransportConfig::UnixSocket { path } => self.connect_unix_body(path).await,
            };
            if let Err(ref err) = result {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.body",
                    &format!("failed to connect configured body '{}': {err}", body.id),
                );
            }
            outcomes.push(BodyConnectOutcome {
                config_id: body.id.clone(),
                result,
            });
        }
        outcomes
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

    /// The owner-only draft preview hub: the TUI subscribes here (never an adapter or body).
    #[must_use]
    pub fn preview(&self) -> &crate::preview::PreviewHub {
        &self.preview
    }

    /// The swappable provider routes (main and per-purpose) of this gateway.
    #[must_use]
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

    /// Rebuilds the main and per-purpose providers from `config` + `secrets` and swaps them in
    /// live: the next model request uses them, in-flight calls finish on the old provider.
    /// On error the previous routes stay in place.
    pub async fn rebuild_model(
        &self,
        config: &GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
    ) -> Result<(), crate::provider::ProviderInitError> {
        let routes = build_model_routes_async(config, secrets, None).await?;
        self.live_model.replace(routes);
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
        if self
            .control_tx
            .send(ControlCommand::Shutdown { reply: tx })
            .await
            .is_ok()
        {
            let _ = rx.await;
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
        let neural_model = load_neural_model_at_edge(&config, &core_config)?;
        options.diagnostics.register_secrets(secrets);

        if options.seams.identity.is_none() {
            let log_path = config
                .data_dir
                .as_ref()
                .map(|d| d.join("identity_events.jsonl"));
            let resolver = IdentityResolver::from_gateway_config(&config, log_path)
                .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;
            options.seams.identity = Some(Arc::new(resolver));
        }

        if options.seams.pre_queue_service.is_none()
            && options.seams.pre_queue_index.is_none()
            && config.embed.backend != EmbedBackendKind::None
        {
            let embedder = build_embedder_from_config_async(&config, secrets)
                .await
                .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;
            let info_gap = neural_model.as_ref().and_then(|m| {
                m.info_gap.as_ref().and_then(|ig| {
                    InfoGapClassifier::from_weights(
                        ig.w_gap.clone(),
                        ig.b_gap,
                        ig.expected_tag.clone(),
                    )
                    .ok()
                })
            });
            let service = Arc::new(PreQueueService::new(
                embedder,
                info_gap,
                None,
                options.diagnostics.clone(),
                Arc::clone(&options.clock),
                config.embed.timeout_ms,
            ));
            options.seams.pre_queue_service = Some(service);
        }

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
        model_exec.attach_router(router.clone());

        let (control_tx, control_rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        router.set_control_tx(control_tx.clone());
        router.set_command_context(crate::percept_commands::CommandContext::from_config(
            &config,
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

        let owner_ctx = OwnerTaskContext {
            doors,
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
        };

        let owner_join = tokio::spawn(async move {
            run_core_owner_task(open_store, core_config, neural_model, owner_ctx, ready_tx).await;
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

    /// Starts the Gateway loading `[soul] core_config` and `[soul] model_path` at the edge,
    /// failing startup on invalid config, missing `.safetensors`, or `BLAKE3` mismatch.
    pub async fn start_with_configured_core<S, F, D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        open_store: F,
        doors: D,
        options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        S: Store + Send + 'static,
        F: FnOnce() -> Result<S, StoreError> + Send + 'static,
        D: DoorController + 'static,
    {
        let loaded_cfg = config.load_core_config()?;
        Self::start(
            config,
            secrets,
            open_store,
            loaded_cfg.config,
            doors,
            options,
        )
        .await
    }

    /// Convenience starter opening a durable [`SegmentedStore`] rooted at `store_dir` and
    /// loading `[soul] core_config` + optional `.safetensors` weights at the edge.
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
        if let Some(join) = self.owner_join.take() {
            let _ = join.await;
        }
    }
}

struct OwnerTaskContext<D: DoorController> {
    doors: D,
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
    promises_snapshot: Arc<Mutex<Vec<PromiseListItem>>>,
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
    let mut members: Vec<ActorId> = plan
        .visible_scope
        .as_ref()
        .map(|s| s.audience.members.iter().cloned().collect())
        .unwrap_or_default();
    members.sort();
    members.dedup();
    Some((place, members))
}

#[derive(Default)]
struct WakeSlot {
    active_request_id: Option<EventId>,
    pending_plan: Option<ContextPlan>,
    /// Chronologically ordered trigger segments buffered for the pending wake (Level 1 in-flight
    /// batching or Level 2 pre-wake debounce).
    pending_triggers: Vec<ContextSegment>,
    /// Arrival timestamp of the first bubble in an idle pre-wake debounce batch.
    debounce_first_at: Option<Time>,
    /// Sliding deadline (`min(now + burst_debounce_ms, first_at + burst_max_wait_ms)`) for an
    /// idle pre-wake debounce batch.
    debounce_deadline: Option<Time>,
}

impl WakeSlot {
    fn buffer_plan(&mut self, plan: ContextPlan) {
        for seg in plan
            .sections
            .coalesced_triggers
            .iter()
            .chain(plan.sections.trigger.iter())
        {
            let already_buffered = seg.event_id.is_some_and(|eid| {
                self.pending_triggers
                    .iter()
                    .any(|existing| existing.event_id == Some(eid))
            });
            if !already_buffered {
                self.pending_triggers.push(seg.clone());
            }
        }
        self.pending_plan = Some(plan);
    }

    fn take_batched_plan(&mut self) -> Option<ContextPlan> {
        self.debounce_first_at = None;
        self.debounce_deadline = None;
        let mut plan = self.pending_plan.take()?;
        let mut triggers = std::mem::take(&mut self.pending_triggers);
        if let Some(last) = triggers.pop() {
            if let Some(eid) = last.event_id {
                plan.trigger_event_id = Some(eid);
            }
            plan.sections.coalesced_triggers = triggers;
            plan.sections.trigger = Some(last);
        }
        Some(plan)
    }

    fn clear_pending(&mut self) {
        self.pending_plan = None;
        self.pending_triggers.clear();
        self.debounce_first_at = None;
        self.debounce_deadline = None;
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
            let mut spawn_batched: Option<ContextPlan> = None;
            let mut remove_slot = false;
            if let Some(slot) = self.slots.get_mut(&key)
                && slot.active_request_id.is_none()
            {
                if let Some(mut batched) = slot.take_batched_plan() {
                    if refresh_coalesced_plan(core, ctx, &mut batched, now) {
                        slot.active_request_id = batched.trigger_event_id;
                        if let Some(rid) = batched.trigger_event_id {
                            self.request_to_key.insert(rid, key.clone());
                        }
                        spawn_batched = Some(batched);
                    } else if slot.pending_plan.is_none() {
                        remove_slot = true;
                    }
                } else {
                    remove_slot = true;
                }
            }
            if remove_slot {
                self.slots.remove(&key);
            }
            if let Some(plan) = spawn_batched {
                spawn_model_effect(core, ctx, ModelPurpose::Reason, plan);
            }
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

fn load_neural_model_at_edge(
    gateway_cfg: &GatewayConfig,
    core_cfg: &CoreConfig,
) -> Result<Option<Arc<NeuralModel>>, GatewayError> {
    let model_path = gateway_cfg
        .soul
        .model_path
        .clone()
        .or_else(|| core_cfg.model_path.as_ref().map(std::path::PathBuf::from));
    let Some(path) = model_path else {
        return Ok(None);
    };
    let expected = match &gateway_cfg.soul.expected_blake3 {
        Some(hex) => Some(
            GatewayConfig::parse_blake3_hex(hex)
                .map_err(|e| GatewayError::NeuralModel(e.to_string()))?,
        ),
        None => core_cfg.expected_blake3,
    };
    let bytes = std::fs::read(&path).map_err(|e| {
        GatewayError::NeuralModel(format!(
            "failed to read safetensors model '{}': {e}",
            path.display()
        ))
    })?;
    let model = NeuralModel::from_safetensors_bytes(&bytes, expected)
        .map_err(|e| GatewayError::NeuralModel(e.to_string()))?;
    Ok(Some(Arc::new(model)))
}

async fn run_core_owner_task<S, F, D>(
    open_store: F,
    core_config: CoreConfig,
    neural_model: Option<Arc<NeuralModel>>,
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

    let mut core = match Core::open(store, core_config, neural_model) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(GatewayError::Core(err.to_string())));
            return;
        }
    };

    let startup_now = ctx.clock.now();
    let startup_events = core
        .store()
        .read_in_order(None, usize::MAX)
        .unwrap_or_default();
    seed_budget_from_events(&ctx.budget, &startup_events, startup_now);

    let (used, limit) = ctx.budget.snapshot(startup_now);
    core.set_daily_budget(used as f64, limit as f64);
    if let Some(ig) = core.neural_model().and_then(|m| m.info_gap.as_ref()) {
        core.set_dialogue_act_head(Some(ig.to_frozen_head()));
    }

    ctx.doors.replay_from_store_events(&startup_events);
    ctx.doors.sync_state_epoch(core.state().epoch);

    let mut wake_coord = WakeCoordinator::default();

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
                dispatch_step_effects(&mut core, &mut ctx, &mut wake_coord, effects, None, now);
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
    let mut last_fired_due: Option<Time> = None;
    let mut guest_notice_cooldown: std::collections::HashMap<
        (monoharness_protocol::PlaceId, monoharness_protocol::ActorId),
        Time,
    > = std::collections::HashMap::new();

    loop {
        // 1. Drain all pending ingress items in strict A > B > C order.
        while let Some((_class, env)) = ctx.ingress.try_pop() {
            let now = ctx.clock.now();
            let (used, limit) = ctx.budget.snapshot(now);
            core.set_daily_budget(used as f64, limit as f64);
            ctx.doors.sync_runtime_state(
                core.state().last_seq,
                now,
                used,
                &ctx.router.all_capabilities(),
            );
            ctx.doors.sync_state_epoch(core.state().epoch);

            let prev_seq = core.state().last_seq;
            let is_tick = matches!(env.input, Input::Tick);
            let is_body_state = matches!(env.input, Input::BodyState(_));
            let finished_wake = match &env.input {
                Input::ModelResult { request_id, .. } => Some((*request_id, false)),
                Input::ModelFailure { request_id, reason } => {
                    Some((*request_id, reason == crate::provider::CANCELLED_BY_OWNER))
                }
                _ => None,
            };
            ctx.stats.enter_step();
            let step_res = core.step(env.input, now, &mut ctx.doors);
            ctx.stats.exit_step();
            persist_door_approval_events(&mut core, &mut ctx);
            let new_events = if core.state().last_seq > prev_seq {
                core.store()
                    .read_after_seq(Some(prev_seq), usize::MAX)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if !new_events.is_empty() {
                ctx.doors.sync_item_audiences(&new_events);
            }

            match step_res {
                Ok(effects) => {
                    if is_body_state && let Some(pq) = &ctx.pre_queue_service {
                        for entry in pq.core_capability_catalog() {
                            core.register_capability_item(entry);
                        }
                    }
                    maybe_send_user_visible_fallbacks(
                        &ctx,
                        &new_events,
                        &effects,
                        now,
                        &mut guest_notice_cooldown,
                    );
                    let effects_spawned = effects.len();
                    dispatch_step_effects(
                        &mut core,
                        &mut ctx,
                        &mut wake_coord,
                        effects,
                        finished_wake,
                        now,
                    );
                    if !is_tick {
                        last_fired_due = None;
                    }
                    if let Some(ack) = env.ack {
                        let _ = ack.send(Ok(TurnOutcome {
                            effects_spawned,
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
                        dispatch_step_effects(
                            &mut core,
                            &mut ctx,
                            &mut wake_coord,
                            Vec::new(),
                            Some(finished),
                            now,
                        );
                    }
                    if let Some(ack) = env.ack {
                        let _ = ack.send(Err(GatewayError::Core(msg)));
                    }
                }
            }
        }

        // 2. Drain pending model usage events, non-blocking control commands, and expired burst
        //    debounce batches before sleeping.
        drain_pending_usage(&mut core, &mut ctx);
        while let Ok(cmd) = ctx.control_rx.try_recv() {
            if handle_control_command(cmd, &mut core, &mut ctx, &mut wake_coord) {
                return;
            }
        }
        let flush_now = ctx.clock.now();
        wake_coord.flush_expired_debounces(&mut core, &mut ctx, flush_now);

        // 3. Compute nearest due time from Core, deferring overdue idle sleep consolidation
        //    until the freshly started daemon has been idle for `sleep_idle_ms`.
        let next_due = core.next_due_with_sleep_floor(sleep_not_before);
        let active_due = next_due.filter(|due| last_fired_due != Some(*due));
        if next_due != last_fired_due {
            last_fired_due = None;
        }
        let debounce_due = wake_coord.earliest_debounce_deadline();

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
                        if handle_control_command(c, &mut core, &mut ctx, &mut wake_coord) {
                            return;
                        }
                    }
                    None => {
                        drain_pending_usage(&mut core, &mut ctx);
                        return;
                    }
                }
            }
            Some(usage) = ctx.usage_rx.recv() => {
                persist_model_usage(&mut core, &ctx, usage);
                drain_pending_usage(&mut core, &mut ctx);
            }
            _ = ctx.ingress.notified() => {}
            _ = debounce_fut => {
                let flush_now = ctx.clock.now();
        wake_coord.flush_expired_debounces(&mut core, &mut ctx, flush_now);
            }
            _ = due_fut => {
                if let Some(due_time) = active_due {
                    last_fired_due = Some(due_time);
                    if let Err(err) = ctx.ingress.try_submit(Input::Tick) {
                        ctx.diagnostics.log(
                            ctx.clock.now(),
                            LogLevel::Warn,
                            "gateway.timer",
                            &format!("failed to enqueue scheduled Tick: {err}"),
                        );
                    }
                }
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

        if let Some((prompt_place, audience, req)) = held_prompt {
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

fn handle_control_command<S: Store, D: DoorController>(
    cmd: ControlCommand,
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
    wake_coord: &mut WakeCoordinator,
) -> bool {
    match cmd {
        ControlCommand::ReadEvents { reply } => {
            let res = core
                .store()
                .read_in_order(None, usize::MAX)
                .map_err(GatewayError::from);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReadEventsAfter { after, reply } => {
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
        ControlCommand::MemoryInventory { actors, reply } => {
            let res = core
                .store()
                .inventory_events(actors.as_deref())
                .map_err(GatewayError::from);
            let _ = reply.send(res);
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
                                    ctx.router.spawn_dispatch_action(action);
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
                        }
                        Ok(ok_res)
                    }
                }
            };
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReloadValve { config, reply } => {
            let applied = ctx.doors.reload_valve(&config);
            ctx.soul_language = config.soul.language.clone();
            ctx.model_exec.reload_render_config(&config);
            ctx.router.apply_config(&config);
            let _ = reply.send(applied);
            false
        }
        ControlCommand::Shutdown { reply } => {
            drain_pending_usage(core, ctx);
            let _ = reply.send(());
            true
        }
    }
}

/// Maps a V2.2 neural [`ComputeTier`] to a per-request OpenAI-compatible [`ReasoningEffort`].
#[must_use]
pub const fn map_compute_tier_to_reasoning_effort(tier: ComputeTier) -> ReasoningEffort {
    match tier {
        ComputeTier::Fast => ReasoningEffort::Low,
        ComputeTier::Standard => ReasoningEffort::Medium,
        ComputeTier::Deep => ReasoningEffort::High,
    }
}

const GUEST_REFUSAL_NOTICE_COOLDOWN_MS: u64 = 60_000;

/// Delivers concise, rate-limited user-visible fallback notices on external messaging channels
/// when a guest DM is refused at the inbound door, a model/turn `Failure` occurs, or a Core/Valve
/// door refuses `chat.speak` without any reply being dispatched in that turn.
fn maybe_send_user_visible_fallbacks<D: DoorController>(
    ctx: &OwnerTaskContext<D>,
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
                if !dispatched_speak && notified_places.insert(ev.place.clone()) =>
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
            _ => {}
        }
    }
}

fn seed_budget_from_events(budget: &DailyBudgetTracker, events: &[EventRecord], now: Time) {
    let today = now.as_millis() / 86_400_000;
    for ev in events {
        if ev.kind != EventKind::ModelCall {
            continue;
        }
        let Ok(rec) = serde_json::from_slice::<PersistedModelUsage>(ev.payload.as_bytes()) else {
            continue;
        };
        if rec.timestamp_ms / 86_400_000 != today {
            continue;
        }
        let purpose = purpose_from_name(&rec.purpose).unwrap_or(ModelPurpose::Reason);
        let usage = TokenUsage {
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cached_tokens: rec.cached_tokens,
            reasoning_tokens: None,
            total_tokens: rec.total_tokens,
        };
        let _ = budget.record_call(
            Time::from_millis(rec.timestamp_ms),
            purpose,
            &rec.provider,
            &rec.model,
            Some(usage),
        );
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

fn drain_pending_usage<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
) {
    while let Ok(usage) = ctx.usage_rx.try_recv() {
        persist_model_usage(core, ctx, usage);
    }
}

fn dispatch_step_effects<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
    wake_coord: &mut WakeCoordinator,
    effects: Vec<Effect>,
    finished_wake: Option<(EventId, bool)>,
    now: Time,
) {
    let finished_key = finished_wake.and_then(|(req_id, cancelled)| {
        let key = wake_coord.request_to_key.remove(&req_id);
        if cancelled
            && let Some(ref k) = key
            && let Some(slot) = wake_coord.slots.get_mut(k)
        {
            slot.clear_pending();
        }
        key.map(|k| (req_id, k))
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
                    slot.debounce_first_at = None;
                    slot.debounce_deadline = None;
                    slot.active_request_id = plan.trigger_event_id;
                    if let Some(rid) = plan.trigger_event_id {
                        wake_coord.request_to_key.insert(rid, key);
                    }
                    spawn_model_effect(core, ctx, purpose, plan);
                } else if slot.active_request_id.is_some() {
                    // Level 1: another wake is already in-flight for this (place, audience).
                    // Buffer every incoming bubble chronologically for one follow-up wake.
                    slot.buffer_plan(plan);
                    slot.debounce_first_at = None;
                    slot.debounce_deadline = None;
                } else if should_debounce {
                    // Level 2: sliding pre-wake debounce on external chat adapters for multi-bubble typing.
                    slot.buffer_plan(plan);
                    let first_at = *slot.debounce_first_at.get_or_insert(now);
                    let max_wait = ctx.burst_max_wait_ms.max(ctx.burst_debounce_ms);
                    let sliding = now.saturating_add_ms(ctx.burst_debounce_ms);
                    let cap = first_at.saturating_add_ms(max_wait);
                    slot.debounce_deadline = Some(sliding.min(cap));
                } else {
                    let plan_to_spawn = if slot.pending_plan.is_some() {
                        slot.buffer_plan(plan);
                        slot.take_batched_plan().and_then(|mut merged| {
                            refresh_coalesced_plan(core, ctx, &mut merged, now).then_some(merged)
                        })
                    } else {
                        Some(plan)
                    };
                    if let Some(plan) = plan_to_spawn {
                        slot.active_request_id = plan.trigger_event_id;
                        if let Some(rid) = plan.trigger_event_id {
                            wake_coord.request_to_key.insert(rid, key);
                        }
                        spawn_model_effect(core, ctx, purpose, plan);
                    }
                }
            }
            Effect::Dispatch(action) => {
                ctx.router.spawn_dispatch_action(action);
            }
        }
    }

    if let Some((fin_id, key)) = finished_key {
        let mut spawn_coalesced: Option<ContextPlan> = None;
        let mut remove_slot = false;
        if let Some(slot) = wake_coord.slots.get_mut(&key)
            && slot.active_request_id == Some(fin_id)
        {
            slot.active_request_id = None;
            if let Some(mut coalesced) = slot.take_batched_plan() {
                if refresh_coalesced_plan(core, ctx, &mut coalesced, now) {
                    slot.active_request_id = coalesced.trigger_event_id;
                    if let Some(rid) = coalesced.trigger_event_id {
                        wake_coord.request_to_key.insert(rid, key.clone());
                    }
                    spawn_coalesced = Some(coalesced);
                } else if slot.pending_plan.is_none() {
                    remove_slot = true;
                }
            } else {
                remove_slot = true;
            }
        }
        if remove_slot {
            wake_coord.slots.remove(&key);
        }
        if let Some(plan) = spawn_coalesced {
            spawn_model_effect(core, ctx, ModelPurpose::Reason, plan);
        }
    }
}

fn refresh_coalesced_plan<S: Store, D: DoorController>(
    core: &mut Core<S>,
    ctx: &mut OwnerTaskContext<D>,
    plan: &mut ContextPlan,
    now: Time,
) -> bool {
    const PLACE_TAIL_LIMIT: usize = 16;

    let Some(place) = plan
        .place
        .as_ref()
        .or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        })
        .cloned()
    else {
        return true;
    };
    let Some(scope) = plan.visible_scope.clone() else {
        return true;
    };
    let Some(trigger_id) = plan.trigger_event_id else {
        return true;
    };

    let all_records = core
        .store()
        .read_after_seq(None, usize::MAX)
        .unwrap_or_default();
    let soul_id = core.state().soul_actor_id.clone();

    let mut trigger_ids: std::collections::BTreeSet<EventId> = plan
        .sections
        .coalesced_triggers
        .iter()
        .chain(plan.sections.trigger.iter())
        .filter_map(|s| s.event_id)
        .collect();
    trigger_ids.insert(trigger_id);

    // Never bury or duplicate batched trigger bubbles inside `[RECALLED]` or `plan.items`.
    plan.sections
        .recalled
        .retain(|s| s.event_id.is_none_or(|id| !trigger_ids.contains(&id)));

    let recalled_set: std::collections::BTreeSet<EventId> = plan
        .sections
        .recalled
        .iter()
        .filter_map(|s| s.event_id)
        .collect();
    let trigger_thread = core
        .state()
        .episode_book
        .thread_for_event(trigger_id)
        .or_else(|| {
            core.store().get(trigger_id).ok().flatten().and_then(|t| {
                t.caused_by
                    .iter()
                    .find_map(|cid| core.state().episode_book.thread_for_event(*cid))
            })
        });

    let candidates: Vec<&EventRecord> = all_records
        .iter()
        .filter(|rec| {
            !trigger_ids.contains(&rec.id)
                && rec.place == place
                && !recalled_set.contains(&rec.id)
                && matches!(rec.kind, EventKind::Percept | EventKind::Action)
                && !rec.payload.is_empty()
                && !core
                    .state()
                    .memory_entries
                    .get(&rec.id)
                    .is_some_and(|m| m.erased)
                && scope.allows(&rec.audience, Some(rec.id), now)
        })
        .collect();

    let selected: Vec<&EventRecord> = if let Some(tid) = trigger_thread {
        if candidates.len() <= PLACE_TAIL_LIMIT {
            candidates
        } else {
            let mut same_thread: Vec<&EventRecord> = Vec::new();
            let mut off_thread: Vec<&EventRecord> = Vec::new();
            for rec in candidates {
                if core.state().episode_book.thread_for_event(rec.id) == Some(tid) {
                    same_thread.push(rec);
                } else {
                    off_thread.push(rec);
                }
            }
            let same_start = same_thread.len().saturating_sub(PLACE_TAIL_LIMIT);
            let mut out: Vec<&EventRecord> = same_thread[same_start..].to_vec();
            let remaining = PLACE_TAIL_LIMIT.saturating_sub(out.len());
            if remaining > 0 {
                let off_start = off_thread.len().saturating_sub(remaining);
                out.extend_from_slice(&off_thread[off_start..]);
            }
            out.sort_by_key(|r| (r.timestamp_ms, r.seq, r.id));
            out
        }
    } else {
        let start = candidates.len().saturating_sub(PLACE_TAIL_LIMIT);
        candidates[start..].to_vec()
    };

    plan.sections.place_tail = selected
        .into_iter()
        .map(|rec| {
            let basis = core.state().memory_entries.get(&rec.id).map(|m| m.basis);
            let is_same_thread = trigger_thread.is_some()
                && core.state().episode_book.thread_for_event(rec.id) == trigger_thread;
            segment_from_event(
                ContextSlotKind::PlaceTail,
                rec,
                &soul_id,
                basis,
                false,
                if is_same_thread {
                    "place_tail_thread"
                } else {
                    "place_tail"
                },
            )
        })
        .collect();
    plan.sections.now_ms = now;
    plan.dropped_items = enforce_context_budget(&mut plan.sections);

    let mut item_ids: std::collections::BTreeSet<EventId> = plan.items.iter().copied().collect();
    for seg in plan
        .sections
        .recalled
        .iter()
        .chain(plan.sections.working_set.iter())
        .chain(plan.sections.place_tail.iter())
        .chain(plan.sections.coalesced_triggers.iter())
        .chain(plan.sections.trigger.iter())
    {
        if let Some(eid) = seg.event_id {
            item_ids.insert(eid);
        }
    }
    let item_audiences: Vec<(EventId, Audience)> = item_ids
        .iter()
        .filter_map(|&id| {
            all_records
                .iter()
                .find(|r| r.id == id)
                .map(|r| (id, r.audience.clone()))
        })
        .collect();
    ctx.doors.observe_item_audiences(&item_audiences);
    let door_decision = ctx.doors.context(plan);
    plan.refresh_static_prefix_digest();
    match door_decision {
        DoorDecision::Allow => true,
        DoorDecision::Strip { removed_ids, .. } => {
            plan.items.retain(|id| !removed_ids.contains(id));
            plan.sections
                .recalled
                .retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            plan.sections
                .working_set
                .retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            plan.sections
                .place_tail
                .retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            plan.sections
                .coalesced_triggers
                .retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            plan.refresh_static_prefix_digest();
            true
        }
        DoorDecision::Hold { .. } | DoorDecision::Refuse { .. } => false,
    }
}

fn spawn_model_effect<S: Store, D: DoorController>(
    core: &Core<S>,
    ctx: &OwnerTaskContext<D>,
    purpose: ModelPurpose,
    plan: ContextPlan,
) {
    let mut req = ctx.model_exec.prepare_request(purpose, &plan, core.store());
    req.reasoning_effort = ctx
        .model_exec
        .configured_reasoning_effort()
        .or_else(|| plan.compute_tier.map(map_compute_tier_to_reasoning_effort));
    let exec = ctx.model_exec.clone();
    let ingress = ctx.ingress.clone();
    let diagnostics = ctx.diagnostics.clone();
    let clock = Arc::clone(&ctx.clock);
    tokio::spawn(async move {
        // `None`: the owner cancelled; the cancel path already submitted the failure.
        if let Some(input) = exec.execute_prepared_cancellable(req).await
            && let Err(err) = ingress.try_submit(input)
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
    fn compute_tier_maps_cleanly_to_reasoning_effort() {
        assert_eq!(
            map_compute_tier_to_reasoning_effort(ComputeTier::Fast),
            ReasoningEffort::Low
        );
        assert_eq!(
            map_compute_tier_to_reasoning_effort(ComputeTier::Standard),
            ReasoningEffort::Medium
        );
        assert_eq!(
            map_compute_tier_to_reasoning_effort(ComputeTier::Deep),
            ReasoningEffort::High
        );
    }

    #[test]
    fn info_gap_head_converts_cleanly_to_reason_classifier_and_core_head() {
        let head = monoharness_core::neural::InfoGapHeadWeights {
            w_gap: vec![0.5, -0.25, 0.1],
            b_gap: -0.4,
            expected_tag: Some(monoharness_protocol::EmbeddingTag {
                embed_model_ver: "egemma2-256".to_owned(),
                dim_d: 3,
                prompt_regime_id: "t_clf".to_owned(),
            }),
        };
        let clf = InfoGapClassifier::from_weights(
            head.w_gap.clone(),
            head.b_gap,
            head.expected_tag.clone(),
        )
        .expect("valid info gap head");
        let core_head = head.to_frozen_head();
        assert_eq!(core_head.w_gap, clf.w_gap());
        assert_eq!(core_head.b_gap, clf.b_gap());
        assert!((clf.neutral_prior_score() - 0.401_312_34).abs() < 1e-5);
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
}
