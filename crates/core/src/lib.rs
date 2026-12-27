//! Sans-IO cognitive core of MonoHarness (`monoharness-core`).
//! May call: `monoharness-protocol` and `serde` only; no filesystem, network, clock or process IO.
//! Invariants: knows only opaque ids, numbers and descriptions, never raw content or labels; the
//! gate has one deterministic path; no hard-coded word lists; changes only with Lab evidence.

#![forbid(unsafe_code)]

use core::fmt;

use monoharness_protocol::{
    Action, ActionId, ActorFacts, ActorId, Audience, BodyState, CapabilityId,
    ClassificationVerdict, CorrelationId, DeclassToken, DomainId, EventId, OpaquePayload,
    OriginActor, OwnerSigned, Percept, PlaceId, ProtocolError, Receipt, Taint, TerminationReason,
    ThoughtAct, Time,
};
use serde::{Deserialize, Serialize};

pub mod activation;
pub mod beliefs;
pub mod blake3;
pub mod config;
pub mod consolidation;
pub mod context;
pub mod event;
pub mod expectations;
pub mod gate;
pub mod ledger;
pub mod r#loop;
pub mod mem_store;
pub mod ports;
pub mod privacy;
pub mod recall;
pub use recall as memory;
pub(crate) mod mini_json;
pub mod replay;
pub mod rng;
pub mod state;
#[cfg(any(test, feature = "tck-hooks"))]
pub mod tck_hooks;
pub mod turn;
pub mod working_memory;

pub use activation::{
    ActivationTrace, DEFAULT_PETROV_D, MIN_AGE_HOURS, closeness_from_trace, context_base_level,
    decay_exponent, petrov_from_timestamps, petrov_summary, place_familiarity, sigmoid,
};
pub use beliefs::{
    BeliefBook, BeliefLogEntry, BeliefRecord, BetaCredence, DEFAULT_DOMAIN_ID, parse_basis_str,
    verify_claimed_basis,
};
pub use config::{CURRENT_CORE_CONFIG_VERSION, ConfigError, CoreConfig};
pub use consolidation::{
    EpisodeAdmitParams, EpisodeBook, EpisodeEventOutcome, EpisodeRecord, EpisodeState,
    ExtractProcedureParams, FadeCandidate, FailureEpisodeRecord, LessonEntry,
    MAX_SIM_ATTEMPTS_PER_PROBLEM, MAX_SIM_PROBLEMS, PendingSleepRun, ProcedureLifecycleState,
    ProcedureMonitorOutcome, RecordLessonParams, RecordSimAttemptParams, RegisterProcedureParams,
    SimAttemptOutcome, SimAttemptRecord, SimModelCondition, SimProblemEntry, SkillBook,
    SleepTriggerStatus, SuccessEpisodeRecord, TrackedProcedure, compute_procedure_schema_hash,
    evaluate_sleep_trigger, join_episode_taint, participant_jaccard,
    remaining_unconsolidated_episodes, schema_matches_catalog, select_fade_candidates,
};
pub use context::{
    BeforeEnd, CapabilityCatalogEntry, CommitmentSlotItem, ContextSections, ContextSegment,
    ContextSlotKind, CoreSelfCard, CoreSelfSnapshot, DroppedContextItem, FailingCapability,
    IdentityAnchor, ModelTask, PrincipleDescriptor, PrincipleSeverity, ProcedureEntry, RunningTask,
    SelectedToolSet, SelfGuideTemplateEntry, SimLessonContextItem, SourceLedgerCard, TaskActivity,
    ToolSelectionBudget, TrustSegmentKind, TurnNote, ValveSelfSnapshot, VisibleScopeSummary,
    calibrate_confidence_0_20, classify_trust_segment, compute_report_threshold,
    compute_static_prefix_digest, enforce_context_budget, estimate_record_bytes,
    segment_from_event, segment_from_recalled, select_tools_for_context, self_guide_template_table,
};
pub use event::{
    CredenceRebaseRecord, DecisionOutcome, DomainTransitionKind, DomainTransitionRecord, DoorKind,
    EventDetail, EventFormat, EventFormatError, EventKind, EventRecord, ExpectationLifecycleState,
    LogSeq, NumericFeatures,
};
pub use expectations::{
    DEFAULT_WAKE_GATE_LO, DeferredDependentAct, EffectPredictionSpec, ExpectationBook,
    ExpectationRecord, LocalCronFields, LocalCronMapper, MonitorState, PendingClassifyKind,
    PromiseConflict, ResponsePredictionSpec, advance_recurrence_schedule,
    advance_recurrence_schedule_with_tz, cron_names_its_hours, is_fulfilled_state,
    is_positive_verdict_label, is_terminal_state, map_resolve_outcome, next_cron_due_ms_with_tz,
    validate_cron_expr,
};
pub use gate::{
    BacklogEventInput, BacklogScheduleResult, CandidateMemory, CommitmentInputs, DecisionReason,
    DecisionTrace, ExpectationCue, FrozenDialogueActHead, GateOutcome, MAX_CHUNKS_PER_WAKE,
    OPEN_WAIT_PEER_JITTER_MAX_MS, OpenWait, PlaceBacklogChunk, PlaceHistoryEntry, PromiseSummary,
    chunk_place_backlog, compute_open_wait_jitter_ms, cosine_similarity, decide_gate,
    is_backlog_event, schedule_backlog_chunks,
};
pub use ledger::{
    ActorCard, CapabilityHealthStats, FalseBeliefFlag, OpenRequestItem, PerceptionLedger,
    SelfCalibrationStats, ToldLedgerItem, WitnessedFactSummary,
};
pub use r#loop::{
    CLASS_A_CAPACITY, CLASS_B_CAPACITY, CLASS_C_CAPACITY, QueueClass, QueueOverflow,
    ThreeClassQueue,
};
pub use mem_store::MemStore;
pub use ports::{
    CALL_ARGUMENTS, ContextPlan, DoorDecision, Doors, HardForgetReport, ModelPurpose, NoopDoors,
    SnapshotCheckpoint, Store, StoreError,
};
pub use recall::{
    ContextMatchTag, ImportanceInputs, MemoryBasis, MemoryEntry, RecallQuery, RecallResult,
    RecalledItem, RecollectionConstraint, SourceEventFact, classify_context_match,
    compute_importance, evaluate_familiarity, format_indexed_event_text, format_utc_date,
    run_recall, verify_recollection,
};
pub use replay::{
    RecordedDecisionValue, ReplayMismatch, ReplayMode, ReplayReport, replay_from_checkpoint,
    replay_log,
};
pub use rng::SeededRng;
pub use state::without_member;
pub use state::{
    ARTIFACT_READ_MAX_BYTES, ActorFactsEntry, CoreState, InFlightAction,
    MAX_RECEIPT_ARTIFACT_BYTES, MAX_RECEIPT_ARTIFACTS, MAX_RECENT_TOOL_FINGERPRINTS,
    PendingApprovalEntry, RECEIPT_SPILLOVER_THRESHOLD_BYTES, ReceiptArtifact, ToolCallFingerprint,
    ToolErrorStreak, TurnCause, WakeSnapshotRecord,
};
pub use turn::recorded_percept;
pub use turn::{
    TurnExitReason, UNREAD_MESSAGE, build_fallback_task_report, core_tool_flags,
    door_refusal_detail, ensure_night_sleep_monitor, has_unfinished_work,
    ingest_task_report_lessons,
};
pub use working_memory::{
    PlanStep, PlanStepStatus, TouchedArtifact, VerificationEntry, VerificationStatus,
    WorkingMemoryState, WorkingMemoryUpdate, extract_working_memory_update_from_receipt,
    parse_working_memory_update_json, reads_the_web, runs_commands,
};

/// All synchronous inputs admitted into [`Core::step`] and [`Core::enqueue`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Input {
    Percept(Box<Percept>),
    Receipt(Receipt),
    CancelAction {
        action_id: ActionId,
        termination_reason: TerminationReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// Marks the logical turn identified by `correlation_id` terminal (user Stop).
    CancelTurn {
        correlation_id: CorrelationId,
    },
    /// The task that the action `task` started has used its share of the budget: its next step
    /// can only report. A thought that is under way is not cut off.
    AskForReport {
        task: ActionId,
    },
    /// Keeps what a client was shown of an ended turn. Core stores `view` unread, next to the
    /// turn's other markers, so replay shows it again and a hard forget erases it.
    RecordTurnView {
        correlation_id: CorrelationId,
        view: OpaquePayload,
    },
    /// Continues what the previous process left unfinished. Send it once per soul, when the
    /// plugins are connected. `approved` are the held actions the owner had approved, so that
    /// they may have run; other held actions keep waiting.
    ResumeTurns {
        approved: Vec<ActionId>,
    },
    ModelResult {
        request_id: EventId,
        acts: Vec<ThoughtAct>,
    },
    ClassifyResult {
        request_id: EventId,
        verdict: ClassificationVerdict,
    },
    ModelFailure {
        request_id: EventId,
        reason: String,
    },
    Tick,
    Identity(OwnerSigned<OpaquePayload>),
    BodyState(BodyState),
    ActorFacts(ActorFacts),
}

/// Synchronous effects returned by [`Core::step`] for the Gateway to execute.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Effect {
    Model {
        purpose: ModelPurpose,
        plan: ContextPlan,
    },
    Dispatch(Action),
    /// Whoever runs `action_id` has to stop it. Core has already settled the action, or it
    /// settled earlier and left a background job that the turn was waiting for.
    Cancel {
        action_id: ActionId,
    },
    /// These actions were running when the previous process stopped. Whoever ran them has to say
    /// what became of each one, in this order; they must never be dispatched again.
    AskOutcome(Vec<OpenAction>),
}

/// Reason code of the `unknown` receipt of an action whose outcome was lost in a restart.
pub const OUTCOME_LOST_IN_RESTART: &str = "interrupted_by_restart";

/// An action without a final receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAction {
    pub action_id: ActionId,
    pub capability_id: CapabilityId,
    /// Where it was running; empty for one that is held.
    #[serde(default)]
    pub places: Vec<PlaceId>,
}

/// Work the previous process left unfinished, found by [`Core::open`] and continued by
/// [`Input::ResumeTurns`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Interrupted {
    /// Ids of the turns that have not ended.
    pub turns: Vec<String>,
    /// Actions without a final receipt, held ones included.
    pub actions: Vec<OpenAction>,
    /// Addressed messages that nobody started to answer.
    pub messages: Vec<EventId>,
}

impl Interrupted {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.turns.is_empty() && self.actions.is_empty() && self.messages.is_empty()
    }
}

/// Summary of crash recovery performed during [`Core::open`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub snapshot_cursor: Option<LogSeq>,
    pub replayed_events: usize,
    /// Recorded inputs that need no answer and were closed while opening.
    pub resumed_inputs: Vec<EventId>,
    pub interrupted: Interrupted,
}

/// Errors produced by [`Core::open`], [`Core::enqueue`], or [`Core::step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    Store(StoreError),
    Protocol(ProtocolError),
    EventFormat(EventFormatError),
    Config(ConfigError),
    QueueOverflow(QueueOverflow),
    DuplicateReceipt(ActionId),
    MissingSourceEvent(EventId),
    SnapshotChecksumMismatch {
        snapshot_id: String,
        expected: String,
        actual: String,
    },
    NotImplemented(&'static str),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "{err}"),
            Self::Protocol(err) => write!(f, "{err}"),
            Self::EventFormat(err) => write!(f, "{err}"),
            Self::Config(err) => write!(f, "{err}"),
            Self::QueueOverflow(err) => write!(f, "{err}"),
            Self::DuplicateReceipt(action_id) => {
                write!(f, "duplicate terminal receipt for action '{action_id}'")
            }
            Self::MissingSourceEvent(event_id) => {
                write!(f, "missing source event '{event_id}'")
            }
            Self::SnapshotChecksumMismatch {
                snapshot_id,
                expected,
                actual,
            } => write!(
                f,
                "snapshot '{snapshot_id}' blake3 checksum mismatch: expected {expected}, got {actual}"
            ),
            Self::NotImplemented(msg) => write!(f, "not implemented yet: {msg}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<StoreError> for CoreError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<ProtocolError> for CoreError {
    fn from(err: ProtocolError) -> Self {
        Self::Protocol(err)
    }
}

impl From<EventFormatError> for CoreError {
    fn from(err: EventFormatError) -> Self {
        Self::EventFormat(err)
    }
}

impl From<ConfigError> for CoreError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err)
    }
}

impl From<QueueOverflow> for CoreError {
    fn from(err: QueueOverflow) -> Self {
        Self::QueueOverflow(err)
    }
}

/// Sans-IO deterministic state machine driving the cognitive loop.
#[derive(Debug)]
pub struct Core<S: Store> {
    store: S,
    config: CoreConfig,
    state: CoreState,
    queue: ThreeClassQueue<Input>,
    recovery_report: RecoveryReport,
    model_context_window: Option<u64>,
    group_prefixes: Vec<String>,
}

impl<S: Store> Core<S> {
    /// Opens a `Core` over `store` with validated [`CoreConfig`].
    pub fn open(store: S, config: CoreConfig) -> Result<Self, CoreError> {
        turn::open_core(store, config)
    }

    pub(crate) fn from_parts(
        store: S,
        config: CoreConfig,
        state: CoreState,
        recovery_report: RecoveryReport,
    ) -> Self {
        Self {
            store,
            config,
            state,
            queue: ThreeClassQueue::new(),
            recovery_report,
            model_context_window: None,
            group_prefixes: Vec::new(),
        }
    }

    /// Names the places that are groups; messages said in one stay out of the others.
    pub fn set_group_prefixes(&mut self, prefixes: &[&str]) {
        self.group_prefixes = prefixes.iter().map(|&p| p.to_owned()).collect();
    }

    /// How the names of places begin that are groups, whoever is in them.
    #[must_use]
    pub fn group_prefixes(&self) -> &[String] {
        &self.group_prefixes
    }

    /// Updates the active reasoning model's context window (in tokens) used for recall scaling
    /// and the emergency transcript cut budget.
    pub fn set_model_context_window(&mut self, window: Option<u64>) {
        self.model_context_window = window.filter(|&w| w > 0);
    }

    /// Returns the active reasoning model's context window (in tokens), when known.
    #[must_use]
    pub fn model_context_window(&self) -> Option<u64> {
        self.model_context_window
    }

    /// Enqueues an [`Input`] into its default bounded priority class (`A > B > C`).
    pub fn enqueue(&mut self, input: Input) -> Result<QueueClass, CoreError> {
        let class = input.queue_class();
        self.queue.push(class, input)?;
        Ok(class)
    }

    /// Enqueues `input` and executes one turn of the loop (draining the highest-priority queued item).
    pub fn step(
        &mut self,
        input: Input,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let class = input.queue_class();
        self.queue.push(class, input)?;
        let Some((_drained_class, next_input)) = self.queue.pop() else {
            return Ok(Vec::new());
        };
        turn::execute_turn(self, next_input, now, doors)
    }

    /// Persists a `blake3`-checksummed state snapshot at the current [`LogSeq`] cursor.
    pub fn take_snapshot(
        &mut self,
        snapshot_id: impl Into<String>,
    ) -> Result<SnapshotCheckpoint, CoreError> {
        turn::take_snapshot(self, snapshot_id)
    }

    /// Returns the earliest scheduled due timestamp across open waits, expectations, and sleep, if any.
    #[must_use]
    pub fn next_due(&self) -> Option<Time> {
        self.next_due_with_sleep_floor(Time::from_millis(0))
    }

    /// Returns the earliest scheduled due timestamp, clamping `sleep_due` to at least
    /// `sleep_not_before` while leaving open waits and expectations immediate.
    #[must_use]
    pub fn next_due_with_sleep_floor(&self, sleep_not_before: Time) -> Option<Time> {
        let wait_due = self.state.open_waits.values().map(|w| w.due_ms).min();
        let exp_due = self.state.expectation_book.next_due();
        let sleep_due = if let Some(run) = &self.state.pending_sleep_run {
            Some(run.quiet_until.max(sleep_not_before))
        } else if self.state.unconsolidated_count >= self.config.sleep_min_episodes {
            self.state.last_global_activity_ms.map(|last_act| {
                let raw = last_act.saturating_add_ms(self.config.sleep_idle_ms);
                if raw < sleep_not_before {
                    sleep_not_before
                } else {
                    raw
                }
            })
        } else {
            None
        };
        [wait_due, exp_due, sleep_due].into_iter().flatten().min()
    }

    /// Runs coalesced downtime startup recovery explicitly (also triggered automatically on first `Tick` after `Core::open`).
    pub fn recover_startup(
        &mut self,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        turn::run_startup_recovery(self, now, doors)
    }

    /// Executes hybrid `VisibleScope`-filtered memory recall against the underlying [`Store`]
    /// and projected [`CoreState`], optionally recording `MemoryUsed` ONLY for visible returned items.
    pub fn recall(&mut self, query: &RecallQuery, now: Time) -> Result<RecallResult, CoreError> {
        let result = run_recall(&self.store, &self.state, query, now, &self.config)?;
        if query.record_uses && !result.used_event_ids.is_empty() {
            let place = query
                .wake_place
                .clone()
                .unwrap_or_else(|| PlaceId::new("core:recall"));
            let mut rec = EventRecord::new_root(
                EventKind::MemoryUsed,
                now,
                ActorId::new("core"),
                place,
                query.visible_scope.audience.clone(),
                monoharness_protocol::OriginActor::new(self.state.soul_actor_id.clone()),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::MemoryUsed {
                    used_ids: result.used_event_ids.clone(),
                }),
            );
            rec.caused_by = result.used_event_ids.clone();
            let id = self.store.append(rec.clone())?;
            if let Some(persisted) = self.store.get(id)? {
                self.state.apply_event(&persisted);
            } else {
                rec.id = id;
                rec.seq = LogSeq::new(self.state.last_seq.as_u64().saturating_add(1));
                self.state.apply_event(&rec);
            }
        }
        Ok(result)
    }

    /// Logs an owner-signed [`DeclassToken`] in the event log and updates Core's active scope state.
    pub fn log_declass_token(
        &mut self,
        signed_token: OwnerSigned<DeclassToken>,
        now: Time,
    ) -> Result<EventId, CoreError> {
        let place = signed_token
            .payload
            .target_place
            .clone()
            .unwrap_or_else(|| PlaceId::new("core:declass"));
        let mut aud = signed_token.payload.target_audience.clone();
        if aud.is_empty() {
            aud = Audience::new([signed_token.signer.clone()]);
        }
        let mut rec = EventRecord::new_root(
            EventKind::DoorVerdict,
            now,
            signed_token.signer.clone(),
            place,
            aud,
            monoharness_protocol::OriginActor::new(signed_token.signer.clone()),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::DeclassGranted { signed_token }),
        );
        let id = self.store.append(rec.clone())?;
        if let Some(persisted) = self.store.get(id)? {
            self.state.apply_event(&persisted);
        } else {
            rec.id = id;
            rec.seq = LogSeq::new(self.state.last_seq.as_u64().saturating_add(1));
            self.state.apply_event(&rec);
        }
        Ok(id)
    }

    /// Appends a pre-built historical event (e.g., session fork or untrusted external transcript
    /// import) directly to the append-only store and projects it into [`CoreState`] without
    /// enqueuing a live reasoning wake.
    pub fn append_seeded_event(&mut self, mut rec: EventRecord) -> Result<EventId, CoreError> {
        let id = self.store.append(rec.clone())?;
        if let Some(persisted) = self.store.get(id)? {
            self.state.apply_event(&persisted);
        } else {
            rec.id = id;
            rec.seq = LogSeq::new(self.state.last_seq.as_u64().saturating_add(1));
            self.state.apply_event(&rec);
        }
        Ok(id)
    }

    /// Registers or updates a provenance-bearing [`MemoryEntry`] in Core's state projection.
    pub fn register_memory_entry(&mut self, entry: MemoryEntry) {
        if !entry.erased {
            for emb in &entry.embeddings {
                let _ = self.store.index_vector(entry.event_id, emb.clone());
            }
        }
        self.state.upsert_memory_entry(entry);
    }

    /// Marks `old_event_id` as superseded by `new_event_id`.
    pub fn supersede_memory(&mut self, old_event_id: EventId, new_event_id: EventId) {
        self.state.supersede_memory(old_event_id, new_event_id);
    }

    /// Returns a shared reference to the underlying store.
    #[must_use]
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Returns a mutable reference to the underlying store.
    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Returns the active [`CoreConfig`].
    #[must_use]
    pub fn config(&self) -> &CoreConfig {
        &self.config
    }

    /// Returns the deterministic PRNG root seed.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.config.seed
    }

    /// Returns the projected [`CoreState`].
    #[must_use]
    pub fn state(&self) -> &CoreState {
        &self.state
    }

    pub(crate) fn state_mut(&mut self) -> &mut CoreState {
        &mut self.state
    }

    /// Returns the bounded 3-class ingress queue.
    #[must_use]
    pub fn queue(&self) -> &ThreeClassQueue<Input> {
        &self.queue
    }

    /// Returns the recovery report from [`Core::open`].
    #[must_use]
    pub fn recovery_report(&self) -> &RecoveryReport {
        &self.recovery_report
    }

    /// Hands out the unfinished work once: it is continued at most once per [`Core::open`].
    pub(crate) fn take_interrupted(&mut self) -> Interrupted {
        std::mem::take(&mut self.recovery_report.interrupted)
    }

    /// Whether the interrupted work recorded at [`Core::open`] is non-empty.
    #[must_use]
    pub fn has_unfinished_work(&self) -> bool {
        !self.recovery_report.interrupted.is_empty()
    }

    /// The markers that started the turns which have not ended.
    #[must_use]
    pub fn open_turns(&self) -> Vec<EventId> {
        let turns = self.state.turns.values();
        turns.filter(|t| t.open).map(|t| t.started).collect()
    }

    /// The newest message of a person that turn `turn_id` answers.
    pub fn newest_message_of_turn(&self, turn_id: &str) -> Result<Option<EventRecord>, CoreError> {
        turn::newest_words(self, turn_id)
    }

    /// Report of turn `turn_id`, or `None` while it is still open.
    pub fn turn_report(
        &self,
        turn_id: &str,
    ) -> Result<Option<monoharness_protocol::TaskReport>, CoreError> {
        turn::turn_report(self, turn_id)
    }

    /// Appends a `context.compacted` marker covering `source_event_ids` with the exact
    /// intersection audience and lowest (`Taint::join_min`) taint of its sources.
    ///
    /// Derives `through_seq` from the maximum effective sequence across `source_event_ids`
    /// (for a source that is itself a `context.compacted` marker, uses that marker's
    /// `through_seq` rather than its own append sequence so newer kept turns are never hidden).
    /// `kept_event_ids` lists events with `seq <= through_seq` that stay visible directly after
    /// the marker (e.g. a running turn's request). Returns an error if any source event is missing.
    pub fn record_context_compaction(
        &mut self,
        place: PlaceId,
        source_event_ids: Vec<EventId>,
        kept_event_ids: Vec<EventId>,
        summary: Option<&str>,
        now: Time,
    ) -> Result<Option<EventId>, CoreError> {
        if source_event_ids.is_empty() {
            return Ok(None);
        }
        let mut audiences = Vec::with_capacity(source_event_ids.len());
        let mut taints = Vec::with_capacity(source_event_ids.len());
        let mut max_seq = LogSeq::ZERO;
        let mut target_id = None;
        for &eid in &source_event_ids {
            let Some(ev) = self.store().get(eid)? else {
                return Err(CoreError::MissingSourceEvent(eid));
            };
            target_id = Some(ev.id);
            let effective_seq = if let Some(marker) = self.state().compacted_summaries.get(&eid) {
                marker.through_seq
            } else if matches!(
                &ev.detail,
                Some(EventDetail::Verdict { label, .. })
                    if label == context::CONTEXT_COMPACTED_LABEL
            ) {
                crate::mini_json::parse(&String::from_utf8_lossy(ev.payload.as_bytes()))
                    .and_then(|v| {
                        v.get("through_seq")
                            .and_then(crate::mini_json::Value::as_u64)
                            .map(LogSeq::new)
                    })
                    .unwrap_or(ev.seq)
            } else {
                ev.seq
            };
            if effective_seq > max_seq {
                max_seq = effective_seq;
            }
            taints.push(ev.taint);
            audiences.push(ev.audience);
        }
        let Some(target_event_id) = target_id else {
            return Ok(None);
        };
        let audience = context::compaction_summary_audience(&audiences);
        if audience.is_empty() {
            return Ok(None);
        }
        let taint = Taint::join_min(taints);
        let mut fields = vec![
            ("through_seq".into(), crate::mini_json::u(max_seq.as_u64())),
            (
                "source_event_ids".into(),
                crate::mini_json::Value::Arr(
                    source_event_ids
                        .iter()
                        .map(|id| crate::mini_json::u(id.as_u64()))
                        .collect(),
                ),
            ),
        ];
        if !kept_event_ids.is_empty() {
            fields.push((
                "kept_event_ids".into(),
                crate::mini_json::Value::Arr(
                    kept_event_ids
                        .iter()
                        .map(|id| crate::mini_json::u(id.as_u64()))
                        .collect(),
                ),
            ));
        }
        match summary {
            Some(text) => fields.push(("summary".into(), crate::mini_json::s(text))),
            None => fields.push(("truncated".into(), crate::mini_json::Value::Bool(true))),
        }
        let payload = crate::mini_json::obj(fields);
        let rec = EventRecord::new_root(
            EventKind::Verdict,
            now,
            self.state().soul_actor_id.clone(),
            place,
            audience,
            OriginActor::new(self.state().soul_actor_id.clone()),
            taint,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
            Vec::new(),
            Some(EventDetail::Verdict {
                target_event_id,
                label: context::CONTEXT_COMPACTED_LABEL.to_owned(),
            }),
        );
        let id = self.store.append(rec)?;
        if let Some(stored) = self.store.get(id)? {
            self.state.apply_event(&stored);
        }
        Ok(Some(id))
    }

    /// Appends a quiet `channel.link` verdict pointing `place` to another conversation.
    pub fn record_channel_link(
        &mut self,
        place: PlaceId,
        audience: Audience,
        payload_json: &str,
        now: Time,
    ) -> Result<EventId, CoreError> {
        let soul_actor = self.state().soul_actor_id.clone();
        let rec = EventRecord::new_root(
            EventKind::Verdict,
            now,
            soul_actor.clone(),
            place,
            audience,
            OriginActor::new(soul_actor),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(payload_json.as_bytes()),
            Vec::new(),
            Some(EventDetail::Verdict {
                target_event_id: EventId::new(0),
                label: "channel.link".to_owned(),
            }),
        );
        let id = self.store.append(rec)?;
        if let Some(stored) = self.store.get(id)? {
            self.state.apply_event(&stored);
        }
        Ok(id)
    }

    /// Marks `event_ids` as retracted (hidden from future prompts and replayable) without
    /// deleting raw audit records. Used when the owner redirects a message to another assistant.
    pub fn record_retracted_events(
        &mut self,
        place: PlaceId,
        audience: Audience,
        event_ids: Vec<EventId>,
        now: Time,
    ) -> Result<Option<EventId>, CoreError> {
        if event_ids.is_empty() {
            return Ok(None);
        }
        let target_event_id = event_ids[0];
        let soul_actor = self.state().soul_actor_id.clone();
        let payload = crate::mini_json::obj(vec![(
            "event_ids".into(),
            crate::mini_json::Value::Arr(
                event_ids
                    .iter()
                    .map(|id| crate::mini_json::u(id.as_u64()))
                    .collect(),
            ),
        )]);
        let rec = EventRecord::new_root(
            EventKind::Verdict,
            now,
            soul_actor.clone(),
            place,
            audience,
            OriginActor::new(soul_actor),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
            Vec::new(),
            Some(EventDetail::Verdict {
                target_event_id,
                label: "message.retracted".to_owned(),
            }),
        );
        let id = self.store.append(rec)?;
        if let Some(stored) = self.store.get(id)? {
            self.state.apply_event(&stored);
        }
        Ok(Some(id))
    }

    /// Persists a proactive message held for quiet hours or the daily cap inside Core's
    /// commitment book so restart recovery and the normal timer deliver it once at
    /// `scheduled_at_ms`, and `HardForget` of any source event removes it.
    #[allow(clippy::too_many_arguments)]
    pub fn record_held_digest(
        &mut self,
        action_id: ActionId,
        place: PlaceId,
        audience: Audience,
        capability_id: CapabilityId,
        payload: OpaquePayload,
        scheduled_at_ms: Time,
        reason: &str,
        caused_by: Vec<EventId>,
        now: Time,
    ) -> Result<EventId, CoreError> {
        let origin_event_id = caused_by.first().copied().unwrap_or(EventId::new(0));
        let exp_id = EventId::new(self.state.last_seq.as_u64().saturating_add(1).max(1));
        let expiry_ms =
            Time::from_millis(scheduled_at_ms.as_millis().saturating_add(7 * 86_400_000));
        let people: Vec<ActorId> = audience
            .members
            .iter()
            .filter(|a| *a != &self.state.soul_actor_id)
            .cloned()
            .collect();
        let rec = EventRecord::new_root(
            EventKind::ExpectationOpened,
            now,
            self.state.soul_actor_id.clone(),
            place.clone(),
            audience,
            OriginActor::new(self.state.soul_actor_id.clone()),
            Taint::Trusted,
            NumericFeatures::default(),
            payload,
            Vec::new(),
            Some(EventDetail::ExpectationRecordOpened {
                expectation_id: exp_id,
                origin_event_id,
                target_event_id: origin_event_id,
                kind: monoharness_protocol::ExpectKind::Promise,
                places: vec![place],
                people,
                domain: None,
                condition: format!("{}{reason}", expectations::DIGEST_CONDITION_PREFIX),
                condition_embeddings: Vec::new(),
                due_ms: scheduled_at_ms,
                expiry_ms,
                recurrence: None,
                promise_meta: None,
                urgency_weight: 0.0,
                action_id: Some(action_id),
                capability_id: Some(capability_id),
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
                about_ids: caused_by,
                accept_done_receipt: false,
                expected_latency_ms: 0,
            }),
        );
        let id = self.store.append(rec)?;
        if let Some(stored) = self.store.get(id)? {
            self.state.apply_event(&stored);
        }
        Ok(id)
    }

    /// Returns the recorded [`TurnCause`] and place of the turn that issued `request_id`.
    #[must_use]
    pub fn turn_cause_and_place_for_request(
        &self,
        request_id: EventId,
    ) -> Option<(TurnCause, PlaceId)> {
        turn::logical::turn_cause_and_place_for_request(self, request_id)
    }

    /// The turn whose model asked for `action_id`, while the action is held or running.
    #[must_use]
    pub fn turn_of_action(
        &self,
        action_id: &monoharness_protocol::ActionId,
    ) -> Option<turn::logical::ActionTurn> {
        turn::logical::turn_of_action(self, action_id)
    }

    /// Brings a plan up to date that the shell held back: messages that joined its turn since
    /// and the newest events of its place. Returns item audiences for the context door, or
    /// `None` when the turn has ended and the plan must not be sent.
    pub fn refresh_waiting_plan(
        &mut self,
        plan: &mut ContextPlan,
        now: Time,
    ) -> Result<Option<Vec<(EventId, Audience)>>, CoreError> {
        turn::refresh_waiting_plan(self, plan, now)
    }

    /// Configures the opaque [`ActorId`] representing the soul itself (default `"soul"`).
    pub fn set_soul_actor_id(&mut self, actor_id: ActorId) {
        self.state.soul_actor_id = actor_id;
    }

    /// Configures the soul's IANA timezone and optional host-provided timezone mapper
    /// (`jiff::tz::TimeZone`) used for cron/recurrence schedule evaluation (default `"UTC"`).
    pub fn set_soul_timezone(&mut self, timezone: &str, mapper: Option<LocalCronMapper>) {
        let trimmed = timezone.trim();
        self.state.soul_timezone = if trimmed.is_empty() {
            "UTC".to_owned()
        } else {
            trimmed.to_owned()
        };
        self.state.local_cron_mapper = mapper;
    }

    /// Sets the daily budget usage and limit (`budget_used_ratio = (used / limit).clamp(0, 1)`).
    pub fn set_daily_budget(&mut self, used: f64, limit: f64) {
        self.state.daily_budget_used = used;
        self.state.daily_budget_limit = limit;
        if self.state.ledger.update_budget(used, limit) {
            self.state.recalibration_pending = true;
        }
    }

    /// Registers an owner-signed [`PrincipleDescriptor`] for `[ANCHOR_CHECK]` and `PrincipleAudit`.
    pub fn register_principle(&mut self, principle: OwnerSigned<PrincipleDescriptor>) {
        self.state.register_principle(principle);
    }

    /// Registers or updates a tool capability item with its static-core flag and optional `OwnerSigned` descriptor.
    pub fn register_capability_item(&mut self, entry: CapabilityCatalogEntry) {
        self.state.register_capability_item(entry);
    }

    /// Registers or updates a distilled procedural skill entry (`Tool RAG` procedure store).
    pub fn register_procedure(&mut self, proc_entry: ProcedureEntry) {
        self.state.register_procedure(proc_entry);
    }

    /// Runs Trace-Pinned Replay verification over the underlying store from the latest snapshot.
    pub fn replay_verify(&self, mode: ReplayMode) -> Result<ReplayReport, CoreError> {
        let ckpt = self.store.latest_checkpoint()?;
        replay::replay_from_checkpoint(&self.store, ckpt.as_ref(), mode)
    }

    /// Records a belief with basis verification (`Observed` -> `Inferred` downgrade if ungrounded),
    /// absolute validity timestamps, and `told`/source-prior credence initialization (`10.1`, `10.3`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_belief(
        &mut self,
        claim_key: impl Into<String>,
        requested_basis: MemoryBasis,
        source_actor: Option<ActorId>,
        domain: Option<DomainId>,
        source_event_ids: Vec<EventId>,
        taint: Taint,
        is_mind_inference: bool,
        now: Time,
    ) -> Result<EventId, CoreError> {
        turn::record_belief_event(
            self,
            claim_key.into(),
            requested_basis,
            source_actor,
            domain,
            source_event_ids,
            taint,
            is_mind_inference,
            now,
        )
    }

    /// Records cited outcome evidence (`10.1`), updating ONLY `cited_ids` (never uncited context items).
    #[allow(clippy::too_many_arguments)]
    pub fn record_cited_outcome(
        &mut self,
        cited_ids: &[EventId],
        _uncited_context_ids: &[EventId],
        positive: bool,
        weight: f64,
        source_actor: Option<ActorId>,
        domain: Option<DomainId>,
        now: Time,
    ) -> Result<Vec<EventId>, CoreError> {
        turn::record_cited_outcome_events(
            self,
            cited_ids,
            positive,
            weight,
            source_actor,
            domain,
            now,
        )
    }

    /// Executes an authorized `hard_forget` erasure inside `Core`, releasing vectors,
    /// cleanly recomputing surviving `(alpha, beta)` projections, and saving a clean snapshot (`10.4`).
    pub fn hard_forget(
        &mut self,
        target_event_ids: Vec<EventId>,
        target_actor_ids: Vec<ActorId>,
        reason: impl Into<String>,
        now: Time,
    ) -> Result<EventId, CoreError> {
        turn::execute_hard_forget_in_core(
            self,
            target_event_ids,
            target_actor_ids,
            reason.into(),
            now,
        )
    }

    /// Runs snapshot-isolated sleep consolidation if `unconsolidated >= N_min` and `idle >= T_idle_eff`
    /// (or resumes an interrupted sleep run).
    pub fn run_sleep_if_due(
        &mut self,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        turn::run_sleep_if_due(self, now, doors)
    }

    /// Clusters failure episodes matching `>= lesson_min_episodes` against `<= lesson_max_contrasts`
    /// successful traces (`14.1`), logging a `LessonRecorded` event for each extracted lesson.
    pub fn cluster_contrastive_lessons(
        &mut self,
        now: Time,
    ) -> Result<Vec<LessonEntry>, CoreError> {
        let mut extracted = self.state.skill_book.cluster_contrastive_lessons(now);
        for lesson in &mut extracted {
            if !lesson.audience.is_empty() && !lesson.audience.contains(&self.state.soul_actor_id) {
                let mut members = lesson.audience.members.clone();
                members.insert(self.state.soul_actor_id.clone());
                lesson.audience = Audience::new(members);
                if let Some(stored_lesson) =
                    self.state.skill_book.lessons.get_mut(&lesson.lesson_id)
                {
                    stored_lesson.audience = lesson.audience.clone();
                }
            }
            let event_audience = if lesson.audience.is_empty() {
                Audience::new([self.state.soul_actor_id.clone()])
            } else {
                lesson.audience.clone()
            };
            let mut rec = EventRecord::new_root(
                EventKind::LearningChange,
                now,
                ActorId::new("core"),
                PlaceId::new("core:skills"),
                event_audience,
                OriginActor::new(self.state.soul_actor_id.clone()),
                lesson.taint,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::LessonRecorded {
                    lesson_id: lesson.lesson_id,
                    pattern: lesson.pattern.clone(),
                    failure_signature: lesson.failure_signature.clone(),
                    failure_ids: lesson.failure_ids.clone(),
                    contrastive_success_ids: lesson.contrastive_success_ids.clone(),
                    domain: lesson.domain.clone(),
                }),
            );
            let id = self.store.append(rec.clone())?;
            rec.id = id;
            self.state.apply_event(&rec);
        }
        Ok(extracted)
    }

    /// Records a failure episode observation for future contrastive lesson clustering (`14.1`).
    pub fn record_failure_episode(&mut self, rec: FailureEpisodeRecord) {
        self.state.skill_book.record_failure_episode(rec);
    }

    /// Records a success episode observation for future contrastive lesson pairing (`14.1`).
    pub fn record_success_episode(&mut self, rec: SuccessEpisodeRecord) {
        self.state.skill_book.record_success_episode(rec);
    }

    /// Extracts a cross-place procedure from a goal chain (`14.2`).
    pub fn extract_procedure_from_goal_chain(
        &mut self,
        params: ExtractProcedureParams,
    ) -> Option<TrackedProcedure> {
        let tp = self
            .state
            .skill_book
            .extract_procedure_from_goal_chain(params, &self.state.capability_catalog)?;
        self.state.register_procedure(tp.to_context_entry());
        Some(tp)
    }

    /// Updates CUSUM / Beta reliability monitoring for `procedure_id` from a terminal outcome (`14.3`).
    pub fn monitor_procedure_outcome(
        &mut self,
        procedure_id: EventId,
        outcome: monoharness_protocol::ReceiptOutcome,
        termination_reason: Option<TerminationReason>,
        now: Time,
    ) -> ProcedureMonitorOutcome {
        let res = self.state.skill_book.monitor_procedure_outcome(
            procedure_id,
            outcome,
            termination_reason,
            now,
        );
        if let Some(tp) = self.state.skill_book.procedures.get(&procedure_id) {
            self.state
                .procedures
                .insert(procedure_id, tp.to_context_entry());
        }
        res
    }

    /// Records an actor-attributed `told` claim in `PerceptionLedger` (`15.1`).
    pub fn record_told_claim(
        &mut self,
        source_actor: &ActorId,
        belief_id: EventId,
        predicate: impl Into<String>,
        timestamp_ms: Time,
    ) {
        self.state.ledger.record_told_claim(
            source_actor,
            belief_id,
            predicate.into(),
            timestamp_ms,
        );
    }

    /// Resolves a `told` claim in `PerceptionLedger` and flags refuted claims (`15.1`).
    pub fn resolve_told_claim(
        &mut self,
        source_actor: &ActorId,
        belief_id: EventId,
        predicate: &str,
        supported: bool,
        timestamp_ms: Time,
    ) {
        self.state.ledger.resolve_told_claim(
            source_actor,
            belief_id,
            predicate,
            supported,
            timestamp_ms,
        );
    }

    /// Builds `source_cards` for the given `participants`.
    #[must_use]
    pub fn build_source_cards(&self, participants: &[ActorId]) -> Vec<SourceLedgerCard> {
        self.state.ledger.build_source_cards(
            participants,
            &self.state.expectation_book,
            &self.state.soul_actor_id,
            |_| 0.0,
        )
    }

    /// Records a 2x5 metacognitive calibration observation (`[0, 20]` confidence vs boolean correctness)
    /// strictly as an audited [`EventKind::Verdict`] event (`15.2`).
    pub fn record_calibration_outcome(
        &mut self,
        conf_0_20: u8,
        correct: bool,
        now: Time,
    ) -> Result<EventId, CoreError> {
        let mut rec = EventRecord::new_root(
            EventKind::Verdict,
            now,
            ActorId::new("core"),
            PlaceId::new("core:self_card"),
            Audience::new([self.state.soul_actor_id.clone()]),
            OriginActor::new(self.state.soul_actor_id.clone()),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::CalibrationRecorded { conf_0_20, correct }),
        );
        let id = self.store.append(rec.clone())?;
        rec.id = id;
        self.state.apply_event(&rec);
        Ok(id)
    }

    /// Records an audited budget update verdict driving Pillar 3 of `self_card` (`15.2`).
    pub fn record_budget_event(
        &mut self,
        used: f64,
        limit: f64,
        now: Time,
    ) -> Result<EventId, CoreError> {
        let mut rec = EventRecord::new_root(
            EventKind::Verdict,
            now,
            ActorId::new("core"),
            PlaceId::new("core:self_card"),
            Audience::new([self.state.soul_actor_id.clone()]),
            OriginActor::new(self.state.soul_actor_id.clone()),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::BudgetUpdated { used, limit }),
        );
        let id = self.store.append(rec.clone())?;
        rec.id = id;
        self.state.apply_event(&rec);
        Ok(id)
    }

    /// Returns recalibrated `[0, 1]` confidence adjusted by shrunk empirical calibration bias (`15.2`).
    #[must_use]
    pub fn recalibrated_confidence(&self, raw_conf_0_20: u8) -> f64 {
        self.state
            .ledger
            .calibration
            .recalibrated_confidence(raw_conf_0_20)
    }
}
