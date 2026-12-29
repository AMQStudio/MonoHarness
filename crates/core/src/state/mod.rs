//! Projection state rebuilt deterministically from the canonical event log.
//!
//! Retains all deterministic books (`BeliefBook`, `ExpectationBook`, `EpisodeBook`, `SkillBook`,
//! `PerceptionLedger`, `MemoryEntry` index).

mod apply_actions;
mod apply_governance;
mod apply_percept;
mod apply_sleep;
pub mod snapshot;

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    ActionId, ActorId, Audience, BodyId, BodyStatus, CapabilityDescriptor, CapabilityId, ChannelId,
    DeclassToken, DomainId, EventId, ExpectKind, HAct, HistoryStart, OpaquePayload, OriginActor,
    OwnerSigned, PlaceId, Receipt, ReceiptOutcome, Taint, TerminationReason, Time, VisibleScope,
};
use serde::{Deserialize, Serialize};

use crate::activation::{ActivationTrace, MS_PER_HOUR};
use crate::beliefs::{BeliefBook, BeliefLogEntry};
use crate::config::CoreConfig;
use crate::consolidation::{
    EpisodeAdmitParams, EpisodeBook, EpisodeState, PendingSleepRun, ProcedureLifecycleState,
    RecordSimAttemptParams, SimAttemptOutcome, SimModelCondition, SkillBook, TrackedProcedure,
};
use crate::context::{
    BeforeEnd, CapabilityCatalogEntry, CoreSelfCard, FailingCapability, IdentityAnchor,
    PrincipleDescriptor, ProcedureEntry,
};
use crate::event::{
    DecisionOutcome, EventDetail, EventKind, EventRecord, ExpectationLifecycleState, LogSeq,
};
use crate::expectations::{
    EffectPredictionSpec, ExpectationBook, ExpectationRecord, MonitorState, ResponsePredictionSpec,
    is_terminal_state,
};
use crate::gate::{
    CandidateMemory, CommitmentInputs, DecisionReason, DecisionTrace, ExpectationCue,
    FrozenDialogueActHead, GateOutcome, OpenWait, PlaceHistoryEntry, PromiseSummary, decide_gate,
};
use crate::ledger::PerceptionLedger;
use crate::privacy::build_visible_scope;
use crate::recall::{ImportanceInputs, MemoryBasis, MemoryEntry};
use crate::working_memory::WorkingMemoryState;

/// Actor id of the soul when the host names none.
const DEFAULT_SOUL_ACTOR_ID: &str = "soul";
const MAX_PLACE_HISTORY_ENTRIES: usize = 64;
const MAX_TALK_TURNS_PER_PLACE: usize = 512;
pub(crate) const DEFAULT_DEG_ALLOC_THRESHOLD: f64 = 0.50;
/// Maximum number of content-addressed receipt artifacts kept in [`CoreState`].
pub const MAX_RECEIPT_ARTIFACTS: usize = 64;
/// Maximum stored bytes per [`ReceiptArtifact`] (256 KiB).
pub const MAX_RECEIPT_ARTIFACT_BYTES: usize = 256 * 1024;
/// Threshold above which tool receipt text spills over into [`CoreState::receipt_artifacts`].
pub const RECEIPT_SPILLOVER_THRESHOLD_BYTES: usize = 16_384;
/// Maximum bytes returned by a single internal `receipt.read` slice.
pub const ARTIFACT_READ_MAX_BYTES: usize = 32_768;
/// Maximum recent tool-call fingerprints retained per place for loop detection.
pub const MAX_RECENT_TOOL_FINGERPRINTS: usize = 16;

/// Content-addressed spillover artifact for oversized tool receipt payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptArtifact {
    pub hash_hex: String,
    pub capability_id: CapabilityId,
    pub action_id: ActionId,
    pub audience: Audience,
    pub taint: Taint,
    pub total_bytes: usize,
    pub total_lines: usize,
    pub content: String,
    pub created_at_ms: Time,
    #[serde(default)]
    pub source_event_ids: Vec<EventId>,
}

impl ReceiptArtifact {
    /// Whether a reader in `scope` may open this artifact.
    #[must_use]
    pub fn visible_in(&self, scope: &VisibleScope, now: Time) -> bool {
        let predates_link = self
            .source_event_ids
            .iter()
            .max()
            .is_some_and(|event| scope.predates_link(*event, None));
        !predates_link && scope.allows(&self.audience, None, now)
    }
}

/// Compact fingerprint `(capability_id, blake3(args))` for per-place tool-loop detection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallFingerprint {
    pub capability_id: CapabilityId,
    pub args_hash: [u8; 32],
}

/// Repeated identical `(capability_id, target, reason_code)` failure counter for error doom-loop braking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolErrorStreak {
    pub capability_id: CapabilityId,
    pub target: String,
    pub reason_code: String,
    pub count: u32,
}

/// Tracked in-flight action awaiting a terminal receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlightAction {
    pub action_id: ActionId,
    pub capability_id: CapabilityId,
    pub places: Vec<PlaceId>,
    pub dispatched_at_ms: Time,
    pub event_id: EventId,
}

/// Non-retrying approval state bound to `H_act` when an action returns `held` (`R-42`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApprovalEntry {
    pub action_id: ActionId,
    pub capability_id: CapabilityId,
    pub h_act: Option<HAct>,
    pub held_at_ms: Time,
    pub event_id: EventId,
}

/// Per-actor reliability prior and teacher weight supplied by Gateway.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActorFactsEntry {
    pub alpha_0: f64,
    pub beta_0: f64,
    pub teacher_weight: f64,
    pub trusted_origin: bool,
    #[serde(default)]
    pub automated_peer: bool,
}

/// Per-wake projection snapshot recorded at wake start for deterministic crash/tail consistency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeSnapshotRecord {
    pub visible_ids: BTreeSet<EventId>,
    pub visible_scope: VisibleScope,
    pub disclosed_capabilities: BTreeSet<CapabilityId>,
    pub turn_allocated: bool,
    pub wake_place: PlaceId,
    pub anchor_check_due: bool,
}

/// Folded progress of one logical turn, updated as each `turn.*` marker is applied.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnProgress {
    pub terminal: bool,
    pub question: Option<String>,
    pub opening: bool,
    pub speech: BTreeSet<String>,
    pub plan_pending: bool,
    pub final_action: Option<String>,
    pub actions: BTreeMap<String, EventId>,
    /// Non-tool speech actions (opening/progress/final), tracked so a speech-only
    /// receipt can wake the turn to continue instead of stalling.
    pub speech_actions: BTreeSet<String>,
    pub settled: BTreeSet<String>,
    /// Those of `actions` that started a task. The turn can go on before they report.
    pub tasks: BTreeSet<String>,
    /// For the turn of a task: all it may use. `None` for every other turn.
    pub task_tools: Option<BTreeSet<CapabilityId>>,
    /// The marker since which the task can only report: its share of the budget is used.
    pub report_now: Option<EventId>,
    /// The task waits until fewer others run.
    pub queued: bool,
    /// Something untrusted is part of the turn.
    pub untrusted: bool,
    /// The marker that closed the turn.
    pub ended: Option<EventId>,
    pub jobs: BTreeMap<String, String>,
    pub completed_jobs: BTreeSet<String>,
    pub evidence: Vec<EventId>,
    pub stalled: usize,
    pub recoveries: usize,
    /// Restarts since the turn last got something done.
    pub restarts: usize,
    /// The process stopped at least once during this turn.
    pub restarted: bool,
    /// Messages and job results that no prompt of the turn has shown yet. The turn does not
    /// complete while there are any.
    pub pending_input: Vec<EventId>,
    /// Messages that joined the turn and were shown.
    pub messages: Vec<EventId>,
    /// The turn works on a message while a background job of it still runs.
    pub attending: bool,
    /// The answer of the model that the last actions came from.
    pub step: Option<EventId>,
    /// Those actions only spoke to someone, and none of them failed.
    pub step_only_spoke: bool,
    /// Failures per capability since it last succeeded.
    pub failing: BTreeMap<String, FailingCapability>,
    /// The last failure on each capability and target that nothing has succeeded on since.
    pub unresolved: BTreeMap<String, FailingCapability>,
    /// Hash of the last result of each call, and how often it came in a row.
    pub results: BTreeMap<String, (String, u32)>,
    pub empty_answers: u32,
    /// The one extra step before the end was used.
    pub checked: bool,
    /// The marker of that step and what it shows, until the model acts on it.
    pub before_end: Option<(EventId, BeforeEnd)>,
    /// State-changing capabilities that succeeded since the turn last spoke or reacted here.
    #[serde(default)]
    pub changed_since_reply: Vec<CapabilityId>,
    /// Speech actions marked as `opening` or `progress` (said before tool results were known).
    #[serde(default)]
    pub preliminary_speech: BTreeSet<String>,
    /// Door refusals in this turn as `(capability|rule, explanation)`.
    pub refusals: Vec<(String, String)>,
}

/// Recorded `context.compacted` transcript summary or cut marker tracked for visibility and hard-forget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactedSummaryEntry {
    pub event_id: EventId,
    pub place: PlaceId,
    pub through_seq: LogSeq,
    pub audience: Audience,
    pub source_event_ids: Vec<EventId>,
    /// Events with `seq <= through_seq` kept visible verbatim directly after this marker
    /// (for example, the running turn's request during in-turn compaction).
    #[serde(default)]
    pub kept_event_ids: Vec<EventId>,
    #[serde(default)]
    pub truncated: bool,
    pub erased: bool,
}

/// Why a logical turn started, recorded on `turn.started` and folded into [`TurnEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCause {
    /// A person's message.
    #[default]
    Person,
    /// A message from an automated peer.
    AutomatedPeer,
    /// Something a person asked for (reminder, single-shot promise, approval, goal/effect).
    Requested,
    /// A monitor or anything nobody directly asked for.
    Proactive,
    /// A scheduled digest delivering already-held proactive items.
    Digest,
}

impl TurnCause {
    /// Canonical lowercase marker string stored on `turn.started`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::AutomatedPeer => "automated_peer",
            Self::Requested => "requested",
            Self::Proactive => "proactive",
            Self::Digest => "digest",
        }
    }

    /// Parses the canonical marker string back into [`TurnCause`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "person" => Some(Self::Person),
            "automated_peer" => Some(Self::AutomatedPeer),
            "requested" => Some(Self::Requested),
            "proactive" => Some(Self::Proactive),
            "digest" => Some(Self::Digest),
            _ => None,
        }
    }
}

/// Where a logical turn starts in the log, whether it is open, and its folded progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEntry {
    /// The marker that started the turn.
    pub started: EventId,
    /// The percept that initiated the turn.
    pub root: EventId,
    pub place: PlaceId,
    pub audience: Audience,
    pub origin_actor: OriginActor,
    #[serde(default)]
    pub cause: TurnCause,
    /// Held `digest:` expectation ids delivered by this turn when `cause == TurnCause::Digest`.
    #[serde(default)]
    pub digest_ids: Vec<EventId>,
    pub open: bool,
    pub progress: TurnProgress,
}

/// Complete deterministic projection state rebuilt from snapshot + event tail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreState {
    pub last_seq: LogSeq,
    pub epoch: u64,
    pub next_action_seq: u64,
    pub last_timestamp_ms: Option<Time>,
    pub identity: Option<OwnerSigned<OpaquePayload>>,
    pub body_states: BTreeMap<BodyId, BodyStatus>,
    pub actor_facts: BTreeMap<ActorId, ActorFactsEntry>,
    pub in_flight_actions: BTreeMap<ActionId, InFlightAction>,
    pub pending_approvals: BTreeMap<ActionId, PendingApprovalEntry>,
    /// Every logical turn by its id, so that finding one needs no walk through the log.
    #[serde(default)]
    pub turns: BTreeMap<String, TurnEntry>,
    pub terminal_receipts: BTreeMap<ActionId, Receipt>,
    pub unconsumed_inputs: BTreeMap<EventId, EventRecord>,

    pub soul_actor_id: ActorId,
    pub soul_timezone: String,
    #[serde(skip)]
    pub local_cron_mapper: Option<crate::expectations::LocalCronMapper>,
    pub place_presence: BTreeMap<PlaceId, ActivationTrace>,
    pub actor_exchanges: BTreeMap<ActorId, ActivationTrace>,
    pub place_history: BTreeMap<PlaceId, Vec<PlaceHistoryEntry>>,
    pub place_participants: BTreeMap<PlaceId, BTreeSet<ActorId>>,
    /// Places whose latest sender is an account linked without sharing earlier history.
    pub place_history_start: BTreeMap<PlaceId, HistoryStart>,
    pub talk_turns: BTreeMap<PlaceId, Vec<(Time, bool)>>,

    pub memory_candidates: Vec<CandidateMemory>,
    pub open_promises: BTreeMap<EventId, PromiseSummary>,
    pub expectation_cues: Vec<ExpectationCue>,
    pub event_authors: BTreeMap<EventId, ActorId>,
    pub active_chains: BTreeSet<EventId>,
    pub dialogue_act_head: Option<FrozenDialogueActHead>,
    pub daily_budget_used: f64,
    pub daily_budget_limit: f64,
    pub unconsolidated_count: usize,
    pub last_sleep_ms: Option<Time>,

    pub open_waits: BTreeMap<EventId, OpenWait>,
    pub memory_entries: BTreeMap<EventId, MemoryEntry>,
    pub logged_declass_tokens: Vec<OwnerSigned<DeclassToken>>,

    pub expectation_book: ExpectationBook,
    pub capability_descriptors: BTreeMap<CapabilityId, CapabilityDescriptor>,
    pub startup_recovery_pending: bool,

    pub identity_anchor: Option<OwnerSigned<IdentityAnchor>>,
    pub principles: Vec<OwnerSigned<PrincipleDescriptor>>,
    pub capability_catalog: BTreeMap<CapabilityId, CapabilityCatalogEntry>,
    pub procedures: BTreeMap<EventId, ProcedureEntry>,
    pub knowledge_cutoff: Option<String>,
    pub domain_calibration_offsets: BTreeMap<DomainId, f64>,
    pub active_wake_snapshots: BTreeMap<EventId, WakeSnapshotRecord>,
    pub recent_receipt_cues: Vec<String>,
    pub wake_count_since_anchor_check: u64,
    pub anchor_check_pending_post_sleep: bool,
    pub last_sleep_seq: LogSeq,

    pub reliability_alpha: f64,
    pub reliability_beta: f64,
    pub latency_samples_ms: Vec<u64>,
    pub turn_allocated_by_trigger: BTreeMap<EventId, bool>,
    pub calibration_samples: u64,
    pub calibration_brier_sum: f64,
    pub principle_alpha: f64,
    pub principle_beta: f64,
    pub contradiction_flags: u64,

    pub belief_book: BeliefBook,
    pub episode_book: EpisodeBook,
    pub pending_sleep_run: Option<PendingSleepRun>,
    pub last_global_activity_ms: Option<Time>,

    pub skill_book: SkillBook,
    pub ledger: PerceptionLedger,
    pub procedure_links: BTreeMap<ActionId, EventId>,
    pub recalibration_pending: bool,

    pub recorded_config: Option<CoreConfig>,
    pub config_loaded_count: u64,
    /// Per-place count of consecutive automated-actor/soul turns (resets to 0 on non-automated turn).
    #[serde(default)]
    pub consecutive_automated_turns_by_place: BTreeMap<PlaceId, u32>,
    /// Event-sourced, per-soul structured Working Memory state.
    #[serde(default)]
    pub working_memory: BTreeMap<PlaceId, WorkingMemoryState>,
    /// Bounded content-addressed spillover store for oversized tool receipts.
    #[serde(default)]
    pub receipt_artifacts: BTreeMap<String, ReceiptArtifact>,
    /// Per-place bounded ring (cap 16) of recent non-communicative tool call fingerprints.
    #[serde(default)]
    pub recent_tool_fingerprints: BTreeMap<PlaceId, Vec<ToolCallFingerprint>>,
    /// Per-place bounded list of consecutive identical tool errors (`>= 3` trips doom loop).
    #[serde(skip)]
    pub recent_tool_errors: BTreeMap<PlaceId, Vec<ToolErrorStreak>>,
    /// Compacted transcript summaries keyed by their `Verdict` event id.
    #[serde(default)]
    pub compacted_summaries: BTreeMap<EventId, CompactedSummaryEntry>,
    /// Event ids explicitly erased by `HardForget` (also hides records still present in `MemStore`).
    #[serde(default)]
    pub erased_event_ids: BTreeSet<EventId>,
}

impl Default for CoreState {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreState {
    /// Creates an empty initial projection state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            last_seq: LogSeq::ZERO,
            epoch: 0,
            next_action_seq: 1,
            last_timestamp_ms: None,
            identity: None,
            body_states: BTreeMap::new(),
            actor_facts: BTreeMap::new(),
            in_flight_actions: BTreeMap::new(),
            pending_approvals: BTreeMap::new(),
            turns: BTreeMap::new(),
            terminal_receipts: BTreeMap::new(),
            unconsumed_inputs: BTreeMap::new(),
            soul_actor_id: ActorId::new(DEFAULT_SOUL_ACTOR_ID),
            soul_timezone: "UTC".to_owned(),
            local_cron_mapper: None,
            place_presence: BTreeMap::new(),
            actor_exchanges: BTreeMap::new(),
            place_history: BTreeMap::new(),
            place_participants: BTreeMap::new(),
            place_history_start: BTreeMap::new(),
            talk_turns: BTreeMap::new(),
            memory_candidates: Vec::new(),
            open_promises: BTreeMap::new(),
            expectation_cues: Vec::new(),
            event_authors: BTreeMap::new(),
            active_chains: BTreeSet::new(),
            dialogue_act_head: None,
            daily_budget_used: 0.0,
            daily_budget_limit: 1.0,
            unconsolidated_count: 0,
            last_sleep_ms: None,
            open_waits: BTreeMap::new(),
            memory_entries: BTreeMap::new(),
            logged_declass_tokens: Vec::new(),
            expectation_book: ExpectationBook::new(),
            capability_descriptors: BTreeMap::new(),
            startup_recovery_pending: false,
            identity_anchor: None,
            principles: Vec::new(),
            capability_catalog: BTreeMap::new(),
            procedures: BTreeMap::new(),
            knowledge_cutoff: None,
            domain_calibration_offsets: BTreeMap::new(),
            active_wake_snapshots: BTreeMap::new(),
            recent_receipt_cues: Vec::new(),
            wake_count_since_anchor_check: 0,
            anchor_check_pending_post_sleep: false,
            last_sleep_seq: LogSeq::ZERO,
            reliability_alpha: 1.0,
            reliability_beta: 1.0,
            latency_samples_ms: Vec::new(),
            turn_allocated_by_trigger: BTreeMap::new(),
            calibration_samples: 0,
            calibration_brier_sum: 0.0,
            principle_alpha: 1.0,
            principle_beta: 1.0,
            contradiction_flags: 0,
            belief_book: BeliefBook::new(),
            episode_book: EpisodeBook::new(),
            pending_sleep_run: None,
            last_global_activity_ms: None,
            skill_book: SkillBook::new(),
            ledger: PerceptionLedger::new(),
            procedure_links: BTreeMap::new(),
            recalibration_pending: false,
            recorded_config: None,
            config_loaded_count: 0,
            consecutive_automated_turns_by_place: BTreeMap::new(),
            working_memory: BTreeMap::new(),
            receipt_artifacts: BTreeMap::new(),
            recent_tool_fingerprints: BTreeMap::new(),
            recent_tool_errors: BTreeMap::new(),
            compacted_summaries: BTreeMap::new(),
            erased_event_ids: BTreeSet::new(),
        }
    }

    /// Maps a log [`EventId`] to the key used for `(seed, event_id)` seeded draws, subtracting
    /// bookkeeping `config_loaded_count` so config records never shift RNG sequences.
    #[must_use]
    pub const fn draw_key(&self, rec_id: EventId) -> EventId {
        EventId::new(rec_id.as_u64().saturating_sub(self.config_loaded_count))
    }

    /// Synchronizes structural limits from [`CoreConfig`].
    pub fn sync_config(&mut self, config: &CoreConfig) {
        self.daily_budget_limit = config.daily_budget_limit;
    }

    /// Registers or replaces an owner-signed behavioral [`PrincipleDescriptor`].
    pub fn register_principle(&mut self, principle: OwnerSigned<PrincipleDescriptor>) {
        if let Some(existing) = self
            .principles
            .iter_mut()
            .find(|p| p.payload.id == principle.payload.id)
        {
            *existing = principle;
        } else {
            self.principles.push(principle);
        }
    }

    /// Registers or updates a capability catalog entry (`Tool RAG` disclosure store).
    ///
    /// When multiple bodies advertise the same `CapabilityId`, their `places` are unioned so
    /// connecting one body never clobbers another body's places for shared capabilities like
    /// `chat.speak`.
    pub fn register_capability_item(&mut self, mut entry: CapabilityCatalogEntry) {
        if let Some(existing_desc) = self.capability_descriptors.get_mut(&entry.descriptor.id) {
            merge_capability_descriptor(existing_desc, &entry.descriptor);
            entry.descriptor = existing_desc.clone();
        } else {
            entry.descriptor.places.sort();
            entry.descriptor.places.dedup();
            self.capability_descriptors
                .insert(entry.descriptor.id.clone(), entry.descriptor.clone());
        }
        match self.capability_catalog.get_mut(&entry.descriptor.id) {
            Some(existing) => {
                merge_capability_descriptor(&mut existing.descriptor, &entry.descriptor);
                existing.is_static_core |= entry.is_static_core;
                existing.owner_signed |= entry.owner_signed;
                existing.active = entry.active;
                if entry.embedding.is_some() {
                    existing.embedding = entry.embedding;
                }
                if !entry.audience.is_empty() {
                    existing.audience = entry.audience;
                }
            }
            None => {
                self.capability_catalog
                    .insert(entry.descriptor.id.clone(), entry);
            }
        }
    }

    /// Registers or updates a procedural skill entry for progressive `Tool RAG`.
    pub fn register_procedure(&mut self, proc_entry: ProcedureEntry) {
        self.procedures.insert(proc_entry.procedure_id, proc_entry);
    }

    pub(crate) fn push_receipt_cue(&mut self, cue: String) {
        self.recent_receipt_cues.push(cue);
        if self.recent_receipt_cues.len() > 16 {
            let drain = self.recent_receipt_cues.len() - 16;
            self.recent_receipt_cues.drain(0..drain);
        }
    }

    /// Inserts or refreshes a content-addressed [`ReceiptArtifact`] with bounded LRU eviction.
    pub(crate) fn store_receipt_artifact(&mut self, mut artifact: ReceiptArtifact) {
        if artifact.content.len() > MAX_RECEIPT_ARTIFACT_BYTES {
            let mut end = MAX_RECEIPT_ARTIFACT_BYTES;
            while end > 0 && !artifact.content.is_char_boundary(end) {
                end -= 1;
            }
            artifact.content.truncate(end);
            artifact.total_lines = artifact.content.lines().count().max(1);
            artifact.hash_hex =
                crate::blake3::to_hex(&crate::blake3::hash(artifact.content.as_bytes()));
        }
        if let Some(existing) = self.receipt_artifacts.get_mut(&artifact.hash_hex) {
            if existing.audience == artifact.audience {
                existing.created_at_ms = existing.created_at_ms.max(artifact.created_at_ms);
                existing.taint = existing.taint.combine(artifact.taint);
                for eid in artifact.source_event_ids {
                    if !existing.source_event_ids.contains(&eid) {
                        existing.source_event_ids.push(eid);
                    }
                }
            }
            return;
        }
        while self.receipt_artifacts.len() >= MAX_RECEIPT_ARTIFACTS {
            let lru_key = self
                .receipt_artifacts
                .iter()
                .min_by(|(ka, a), (kb, b)| {
                    a.created_at_ms
                        .as_millis()
                        .cmp(&b.created_at_ms.as_millis())
                        .then_with(|| ka.cmp(kb))
                })
                .map(|(k, _)| k.clone());
            if let Some(key) = lru_key {
                self.receipt_artifacts.remove(&key);
            } else {
                break;
            }
        }
        self.receipt_artifacts
            .insert(artifact.hash_hex.clone(), artifact);
    }

    /// Looks up a [`ReceiptArtifact`] by full or prefix hex hash strictly within `scope` (`Δ_NI = 0`).
    #[must_use]
    pub(crate) fn find_visible_receipt_artifact(
        &self,
        hash_query: &str,
        scope: &VisibleScope,
        now_ms: Time,
    ) -> Option<&ReceiptArtifact> {
        let stripped = hash_query
            .trim()
            .strip_prefix("blake3:")
            .unwrap_or(hash_query.trim())
            .to_ascii_lowercase();
        if stripped.len() < 8 {
            return None;
        }
        let candidate = self.receipt_artifacts.get(&stripped).or_else(|| {
            self.receipt_artifacts
                .iter()
                .find(|(k, _)| k.starts_with(&stripped))
                .map(|(_, v)| v)
        })?;
        candidate.visible_in(scope, now_ms).then_some(candidate)
    }

    /// Number of identical prior fingerprints for `fp` in `place`'s recent ring.
    #[must_use]
    pub(crate) fn identical_tool_fingerprint_count(
        &self,
        place: &PlaceId,
        fp: &ToolCallFingerprint,
    ) -> usize {
        self.recent_tool_fingerprints
            .get(place)
            .map_or(0, |window| {
                window.iter().filter(|existing| *existing == fp).count()
            })
    }

    /// Appends a tool call fingerprint to `place`'s bounded ring of 16.
    pub(crate) fn record_tool_fingerprint(&mut self, place: &PlaceId, fp: ToolCallFingerprint) {
        let ring = self
            .recent_tool_fingerprints
            .entry(place.clone())
            .or_default();
        ring.push(fp);
        if ring.len() > MAX_RECENT_TOOL_FINGERPRINTS {
            let drain = ring.len() - MAX_RECENT_TOOL_FINGERPRINTS;
            ring.drain(0..drain);
        }
    }

    /// Clears recorded identical-call fingerprints for `capability_id` in `place`
    /// (used for `workspace.bg_status` polling while a job is still `running: true`).
    pub(crate) fn clear_tool_fingerprints_for_cap(
        &mut self,
        place: &PlaceId,
        capability_id: &CapabilityId,
    ) {
        if let Some(ring) = self.recent_tool_fingerprints.get_mut(place) {
            ring.retain(|fp| fp.capability_id != *capability_id);
        }
    }

    /// Returns the repeated `reason_code` if `(capability_id, target)` failed/refused `>= 5`
    /// times consecutively with the same error code (OpenCode-style `ERR_EDIT_FAILED` doom-loop guard).
    /// Successful calls never trip this guard: only identical failing receipts count.
    #[must_use]
    pub(crate) fn would_trip_error_doom_loop(
        &self,
        place: &PlaceId,
        capability_id: &CapabilityId,
        target: &str,
    ) -> Option<&str> {
        self.recent_tool_errors.get(place).and_then(|entries| {
            entries
                .iter()
                .find(|e| {
                    e.capability_id == *capability_id
                        && e.target == target
                        && e.count
                            >= if e.reason_code == "ERR_INVALID_PAYLOAD" {
                                2
                            } else {
                                5
                            }
                })
                .map(|e| e.reason_code.as_str())
        })
    }

    /// Updates error streak on tool receipt; `reason_code = Some(...)` increments or resets on code change,
    /// while `None` (Done) clears streaks for `(capability_id, target)`.
    pub(crate) fn record_tool_receipt_outcome(
        &mut self,
        place: &PlaceId,
        capability_id: &CapabilityId,
        target: &str,
        error_code: Option<&str>,
    ) {
        let Some(code) = error_code.map(str::trim).filter(|c| !c.is_empty()) else {
            if let Some(entries) = self.recent_tool_errors.get_mut(place) {
                entries.retain(|e| !(e.capability_id == *capability_id && e.target == target));
            }
            return;
        };
        if code == "tool_loop_brake" {
            return;
        }
        let entries = self.recent_tool_errors.entry(place.clone()).or_default();
        if let Some(existing) = entries
            .iter_mut()
            .find(|e| e.capability_id == *capability_id && e.target == target)
        {
            if existing.reason_code == code {
                existing.count = existing.count.saturating_add(1);
            } else {
                existing.reason_code = code.to_owned();
                existing.count = 1;
            }
        } else {
            entries.push(ToolErrorStreak {
                capability_id: capability_id.clone(),
                target: target.to_owned(),
                reason_code: code.to_owned(),
                count: 1,
            });
            if entries.len() > MAX_RECENT_TOOL_FINGERPRINTS {
                let drain = entries.len() - MAX_RECENT_TOOL_FINGERPRINTS;
                entries.drain(0..drain);
            }
        }
    }

    /// Returns `true` if `actor` is the soul itself or an edge-attested `automated_peer`.
    #[must_use]
    pub fn is_automated_actor(&self, actor: &ActorId) -> bool {
        actor == &self.soul_actor_id
            || self
                .actor_facts
                .get(actor)
                .is_some_and(|entry| entry.automated_peer)
    }

    /// Id for the next action. Every soul numbers its own actions, while bodies, plugins and
    /// the gateway see the actions of all souls, so the id names the soul: `act-7` for the
    /// default soul, `act-{soul}-7` for any other.
    pub(crate) fn next_action_id(&self) -> ActionId {
        let seq = self.next_action_seq.max(1);
        match self.soul_actor_id.as_str() {
            DEFAULT_SOUL_ACTOR_ID => ActionId::new(format!("act-{seq}")),
            soul => ActionId::new(format!("act-{soul}-{seq}")),
        }
    }

    /// Returns `true` when `actor` is an `automated_peer` of somebody else (assistants of the same
    /// owner have a trusted origin, and the host limits what they say to each other) and the place has already seen
    /// `consecutive_automated_turns >= 2`, suppressing unconditional `turn_allocated` bypass.
    #[must_use]
    pub fn is_peer_turn_allocation_suppressed(&self, actor: &ActorId, place: &PlaceId) -> bool {
        let is_peer = self
            .actor_facts
            .get(actor)
            .is_some_and(|entry| entry.automated_peer && !entry.trusted_origin);
        if !is_peer {
            return false;
        }
        self.consecutive_automated_turns_by_place
            .get(place)
            .copied()
            .unwrap_or(0)
            >= 2
    }

    /// Looks up whether `cause` (or any of its `caused_by` ancestors) was marked `turn_allocated`.
    #[must_use]
    pub fn lookup_turn_allocated(&self, cause: &EventRecord) -> bool {
        if let Some(&alloc) = self.turn_allocated_by_trigger.get(&cause.id) {
            return alloc;
        }
        for &cid in &cause.caused_by {
            if let Some(&alloc) = self.turn_allocated_by_trigger.get(&cid) {
                return alloc;
            }
        }
        true
    }

    /// Returns all registered capability catalog entries, synthesizing defaults for body-only descriptors.
    #[must_use]
    pub fn effective_capability_catalog(&self) -> Vec<CapabilityCatalogEntry> {
        let mut out = Vec::new();
        for (id, desc) in &self.capability_descriptors {
            if let Some(entry) = self.capability_catalog.get(id) {
                out.push(entry.clone());
            } else {
                out.push(CapabilityCatalogEntry {
                    descriptor: desc.clone(),
                    is_static_core: false,
                    owner_signed: false,
                    active: true,
                    audience: Audience::default(),
                    embedding: None,
                });
            }
        }
        for (id, entry) in &self.capability_catalog {
            if !self.capability_descriptors.contains_key(id) {
                out.push(entry.clone());
            }
        }
        out
    }

    /// Builds Core's derived 4-pillar `self_card` snapshot (`7.1`).
    #[must_use]
    pub fn build_self_card(&self) -> CoreSelfCard {
        let mut card = self.ledger.build_self_card();
        if self.ledger.capabilities.is_empty()
            && (self.reliability_alpha > 1.0 || self.reliability_beta > 1.0)
        {
            card.reliability_alpha = self.reliability_alpha;
            card.reliability_beta = self.reliability_beta;
        }
        if card.mean_delivery_latency_ms == 0 && !self.latency_samples_ms.is_empty() {
            card.mean_delivery_latency_ms = self.latency_samples_ms.iter().sum::<u64>()
                / (self.latency_samples_ms.len() as u64);
        }
        if self.ledger.calibration.samples == 0 && self.calibration_samples > 0 {
            card.calibration_samples = self.calibration_samples;
            card.calibration_brier = self.calibration_brier_sum / (self.calibration_samples as f64);
        }
        if self.ledger.daily_budget_limit == 0.0 && self.daily_budget_limit > 0.0 {
            card.budget_headroom_ratio =
                Some((1.0 - (self.daily_budget_used / self.daily_budget_limit)).clamp(0.0, 1.0));
        }
        if self.ledger.principle_alpha <= 1.0
            && self.ledger.principle_beta <= 1.0
            && (self.principle_alpha > 1.0 || self.principle_beta > 1.0)
        {
            card.principle_alpha = self.principle_alpha;
            card.principle_beta = self.principle_beta;
        }
        card.contradiction_flags = card.contradiction_flags.max(self.contradiction_flags);
        card
    }

    pub(crate) fn sync_expectation_entry(&mut self, exp_id: EventId) {
        if let Some(exp) = self.expectation_book.expectations.get(&exp_id) {
            if exp.is_active() {
                if let Some(summary) = exp.to_promise_summary() {
                    self.open_promises.insert(exp_id, summary);
                } else {
                    self.open_promises.remove(&exp_id);
                }
            } else {
                self.open_promises.remove(&exp_id);
            }
            self.expectation_cues
                .retain(|c| c.expectation_id != Some(exp_id));
            if exp.is_active() && (!exp.condition_embeddings.is_empty() || !exp.people.is_empty()) {
                self.expectation_cues.push(ExpectationCue {
                    expectation_id: Some(exp_id),
                    audience: exp.audience.clone(),
                    counterparty: exp.people.first().cloned(),
                    answers_event: false,
                    embeddings: exp.condition_embeddings.clone(),
                });
            }
        } else {
            self.open_promises.remove(&exp_id);
            self.expectation_cues
                .retain(|c| c.expectation_id != Some(exp_id));
        }
        self.ledger.sync_open_requests(&self.expectation_book);
    }

    /// Builds a [`VisibleScope`] populated with valid, active, owner-signed logged [`DeclassToken`]s.
    #[must_use]
    pub fn visible_scope_for(
        &self,
        audience: Audience,
        target_place: Option<PlaceId>,
        now_ms: Time,
    ) -> VisibleScope {
        let expected_owner = self.identity.as_ref().map(|id| &id.signer);
        let history_start = target_place
            .as_ref()
            .and_then(|place| self.place_history_start.get(place))
            .copied();
        let mut scope = build_visible_scope(
            audience,
            target_place,
            &self.logged_declass_tokens,
            expected_owner,
            now_ms,
        );
        scope.history_start = history_start;
        scope
    }

    /// Inserts or updates a provenance-bearing [`MemoryEntry`] in Core's memory projection.
    pub fn upsert_memory_entry(&mut self, entry: MemoryEntry) {
        if !entry.embeddings.is_empty() && !entry.erased {
            if let Some(existing) = self
                .memory_candidates
                .iter_mut()
                .find(|c| c.event_id == entry.event_id)
            {
                existing.audience = entry.audience.clone();
                existing.activation = entry.activation;
                existing.importance = entry.importance_score();
                existing.embeddings = entry.embeddings.clone();
            } else {
                self.memory_candidates.push(CandidateMemory {
                    event_id: entry.event_id,
                    audience: entry.audience.clone(),
                    activation: entry.activation,
                    importance: entry.importance_score(),
                    embeddings: entry.embeddings.clone(),
                });
            }
        }
        self.memory_entries.insert(entry.event_id, entry);
    }

    /// Marks `old_event_id` as superseded by `new_event_id`.
    pub fn supersede_memory(&mut self, old_event_id: EventId, new_event_id: EventId) {
        if let Some(entry) = self.memory_entries.get_mut(&old_event_id) {
            entry.superseded_by = Some(new_event_id);
        }
    }

    /// Deterministic projection of a single canonical log record onto `self`.
    pub fn apply_event(&mut self, record: &EventRecord) {
        if record.seq > self.last_seq {
            self.last_seq = record.seq;
        }
        self.last_timestamp_ms = Some(
            self.last_timestamp_ms
                .map_or(record.timestamp_ms, |prev| prev.max(record.timestamp_ms)),
        );

        if matches!(&record.detail, Some(EventDetail::Verdict { label, .. })
            if record.kind == EventKind::Verdict && label.starts_with("turn."))
        {
            crate::turn::logical::index_marker(&mut self.turns, record);
            return;
        }
        if matches!(&record.detail, Some(EventDetail::Verdict { label, .. })
            if record.kind == EventKind::Verdict
                && label == crate::context::CONTEXT_COMPACTED_LABEL)
        {
            if let Some(data) =
                crate::mini_json::parse(&String::from_utf8_lossy(record.payload.as_bytes()))
            {
                let through_seq = data
                    .get("through_seq")
                    .and_then(crate::mini_json::Value::as_u64)
                    .map_or(LogSeq::ZERO, LogSeq::new);
                let source_event_ids = data
                    .get("source_event_ids")
                    .and_then(crate::mini_json::Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(crate::mini_json::Value::as_u64)
                            .map(EventId::new)
                            .collect()
                    })
                    .unwrap_or_default();
                let kept_event_ids = data
                    .get("kept_event_ids")
                    .and_then(crate::mini_json::Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(crate::mini_json::Value::as_u64)
                            .map(EventId::new)
                            .collect()
                    })
                    .unwrap_or_default();
                let truncated = data
                    .get("truncated")
                    .and_then(crate::mini_json::Value::as_bool)
                    .unwrap_or(false);
                self.compacted_summaries.insert(
                    record.id,
                    CompactedSummaryEntry {
                        event_id: record.id,
                        place: record.place.clone(),
                        through_seq,
                        audience: record.audience.clone(),
                        source_event_ids,
                        kept_event_ids,
                        truncated,
                        erased: false,
                    },
                );
            }
            return;
        }

        if matches!(
            &record.detail,
            Some(EventDetail::Verdict { label, .. }) if label == "message.retracted"
        ) {
            if let Some(data) =
                crate::mini_json::parse(&String::from_utf8_lossy(record.payload.as_bytes()))
                && let Some(arr) = data
                    .get("event_ids")
                    .and_then(crate::mini_json::Value::as_array)
            {
                for item in arr {
                    if let Some(id) = item.as_u64() {
                        self.erased_event_ids.insert(EventId::new(id));
                    }
                }
            }
            return;
        }

        match record.kind {
            EventKind::Percept
            | EventKind::Receipt
            | EventKind::Thought
            | EventKind::BodyState
            | EventKind::ActorFacts
            | EventKind::IdentityChanged
            | EventKind::Tick => {
                if record.id.as_u64() != 0 {
                    self.unconsumed_inputs.insert(record.id, record.clone());
                }
            }
            EventKind::Decision
            | EventKind::Verdict
            | EventKind::DoorVerdict
            | EventKind::Failure => {
                if let Some(EventDetail::Decision {
                    target_event_id,
                    outcome,
                    reason,
                    trace,
                    ..
                }) = &record.detail
                    && *outcome != DecisionOutcome::DoorBlocked
                    && let Some(percept) = self.unconsumed_inputs.get(target_event_id).cloned()
                    && percept.kind == EventKind::Percept
                {
                    if *reason == Some(DecisionReason::SelfCaused) {
                        self.record_self_caused_percept(&percept);
                    } else if *outcome != DecisionOutcome::Processed {
                        self.apply_completed_percept(&percept, trace.as_deref());
                    }
                }

                for cause_id in &record.caused_by {
                    self.unconsumed_inputs.remove(cause_id);
                }
                if let Some(
                    EventDetail::Decision {
                        target_event_id, ..
                    }
                    | EventDetail::Verdict {
                        target_event_id, ..
                    }
                    | EventDetail::DoorVerdict {
                        target_event_id: Some(target_event_id),
                        ..
                    }
                    | EventDetail::Failure {
                        target_event_id: Some(target_event_id),
                        ..
                    },
                ) = &record.detail
                {
                    self.unconsumed_inputs.remove(target_event_id);
                }
            }
            _ => {}
        }

        match record.kind {
            EventKind::Percept => self.apply_percept_event(record),
            EventKind::Decision => self.apply_decision_event(record),
            EventKind::Action => self.apply_action_event(record),
            EventKind::Receipt => self.apply_receipt_event(record),
            EventKind::ExpectationOpened => self.apply_expectation_opened_event(record),
            EventKind::ExpectationChanged => self.apply_expectation_changed_event(record),
            EventKind::MemoryUsed => self.apply_memory_used_event(record),
            EventKind::DoorVerdict => self.apply_door_verdict_event(record),
            EventKind::VectorReleased => self.apply_vector_released_event(record),
            EventKind::Verdict => self.apply_verdict_event(record),
            EventKind::BodyState => self.apply_body_state_event(record),
            EventKind::ActorFacts => self.apply_actor_facts_event(record),
            EventKind::BeliefChanged => self.apply_belief_changed_event(record),
            EventKind::Evidence => self.apply_evidence_event(record),
            EventKind::EpisodeClosed => self.apply_episode_closed_event(record),
            EventKind::IdentityChanged => self.apply_identity_changed_event(record),
            EventKind::SleepRun => self.apply_sleep_run_event(record),
            EventKind::HardForget => self.apply_hard_forget_event(record),
            EventKind::LearningChange => self.apply_learning_change_event(record),
            EventKind::ConfigLoaded => self.apply_config_loaded_event(record),
            _ => {}
        }
    }

    /// Encodes `self` deterministically into snapshot bytes for checksummed persistence.
    #[must_use]
    pub fn encode_snapshot(&self) -> Vec<u8> {
        snapshot::encode_snapshot(self)
    }

    /// Decodes a snapshot payload produced by [`Self::encode_snapshot`].
    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, crate::event::EventFormatError> {
        snapshot::decode_snapshot(bytes)
    }
}

/// Formats canonical receipt text from optional `reason_code` and `detail`.
#[must_use]
pub(crate) fn format_receipt_text(
    reason_code: Option<&str>,
    detail: Option<&str>,
) -> Option<String> {
    let detail = detail.map(|text| without_member(text, "display"));
    let detail = detail.as_deref();
    match (
        reason_code.map(str::trim).filter(|s| !s.is_empty()),
        detail.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(code), Some(det)) => Some(format!("{code}: {det}")),
        (Some(code), None) => Some(code.to_owned()),
        (None, Some(det)) => Some(det.to_owned()),
        (None, None) => None,
    }
}

/// The JSON object `detail` without `member`, which the model does not read.
#[must_use]
pub fn without_member<'a>(detail: &'a str, member: &str) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let wanted = format!("\"{member}\"");
    if !detail.trim_start().starts_with('{') || !detail.contains(&wanted) {
        return Cow::Borrowed(detail);
    }
    let bytes = detail.as_bytes();
    let (mut depth, mut i, mut found) = (0usize, 0usize, None);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                let name = detail.get(start..=i);
                let rest = detail.get(i + 1..).unwrap_or_default().trim_start();
                if depth == 1 && name == Some(wanted.as_str()) && rest.starts_with(':') {
                    found = Some(start);
                }
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth > 1 => depth -= 1,
            end @ (b',' | b'}') if depth == 1 => {
                if let Some(start) = found {
                    let (before, after) = (&detail[..start], &detail[i..]);
                    let text = if end == b',' {
                        format!("{before}{}", &after[1..])
                    } else {
                        format!("{}{after}", before.trim_end().trim_end_matches(','))
                    };
                    return Cow::Owned(text);
                }
                if end == b'}' {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    Cow::Borrowed(detail)
}

/// Spillover computation result for oversized tool receipt outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceiptSpilloverResult {
    pub(crate) hash_hex: String,
    pub(crate) total_bytes: usize,
    pub(crate) total_lines: usize,
    pub(crate) stored_content: String,
    pub(crate) summary: String,
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut idx = max_bytes.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary_from_end(s: &str, max_tail_bytes: usize) -> usize {
    let mut start = s.len().saturating_sub(max_tail_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    start
}

/// Computes content-addressed spillover content (`<= 256 KiB`) and a deterministic
/// `<= 4,096`-byte head (~1,800B) + tail (~1,800B) summary with a `receipt.read` pointer.
#[must_use]
pub(crate) fn build_receipt_spillover(full_text: &str) -> ReceiptSpilloverResult {
    let stored_end = floor_char_boundary(full_text, MAX_RECEIPT_ARTIFACT_BYTES);
    let stored_content = full_text[..stored_end].to_owned();
    let hash_hex = crate::blake3::to_hex(&crate::blake3::hash(stored_content.as_bytes()));
    let short_hash = &hash_hex[..16];
    let total_bytes = full_text.len();
    let total_lines = stored_content.lines().count().max(1);

    let mut head_budget = 1_800usize;
    let mut tail_budget = 1_800usize;
    let mut summary = String::new();
    for _ in 0..4 {
        let head_end = floor_char_boundary(&stored_content, head_budget);
        let tail_start = ceil_char_boundary_from_end(&stored_content, tail_budget).max(head_end);
        let head = &stored_content[..head_end];
        let tail = &stored_content[tail_start..];
        let truncated = total_bytes.saturating_sub(head.len() + tail.len());
        let pointer = format!(
            "[artifact:blake3:{short_hash} bytes={total_bytes} lines={total_lines} truncated={truncated} — call receipt.read(hash=\"{short_hash}\") to read up to 32 KB (pass offset_bytes/limit_bytes for more, or query to grep)]"
        );
        summary = format!("{head}\n...\n{pointer}\n...\n{tail}");
        if summary.len() <= RECEIPT_SPILLOVER_THRESHOLD_BYTES {
            break;
        }
        let excess = summary.len() - RECEIPT_SPILLOVER_THRESHOLD_BYTES;
        let half = (excess / 2).saturating_add(16);
        head_budget = head_budget.saturating_sub(half);
        tail_budget = tail_budget.saturating_sub(half);
    }
    if summary.len() > RECEIPT_SPILLOVER_THRESHOLD_BYTES {
        let end = floor_char_boundary(&summary, RECEIPT_SPILLOVER_THRESHOLD_BYTES);
        summary.truncate(end);
    }

    ReceiptSpilloverResult {
        hash_hex,
        total_bytes,
        total_lines,
        stored_content,
        summary,
    }
}

pub(crate) fn encode_actor_facts_from_msg(facts: &monoharness_protocol::ActorFacts) -> Vec<u8> {
    snapshot::encode_actor_facts_from_msg(facts)
}

pub(crate) fn encode_identity_payload(signed: &OwnerSigned<OpaquePayload>) -> Vec<u8> {
    snapshot::encode_identity_payload(signed)
}

pub(crate) fn encode_body_status(status: BodyStatus) -> u8 {
    snapshot::encode_body_status(status)
}

fn merge_capability_descriptor(
    existing: &mut CapabilityDescriptor,
    incoming: &CapabilityDescriptor,
) {
    existing.places.extend(incoming.places.iter().cloned());
    existing.places.sort();
    existing.places.dedup();
    existing.flags = existing.flags.combined_with(incoming.flags);
    if !incoming.description.trim().is_empty() {
        existing.description = incoming.description.clone();
    }
    if !incoming.capability_schema_hash.as_str().is_empty() {
        existing.capability_schema_hash = incoming.capability_schema_hash.clone();
    }
    existing.typical_latency_ms = incoming.typical_latency_ms;
    if incoming.sensed_effect.is_some() {
        existing.sensed_effect = incoming.sensed_effect.clone();
    }
}

#[cfg(test)]
mod display_text {
    use super::{format_receipt_text, without_member};

    #[test]
    fn the_model_does_not_read_what_is_shown_to_people() {
        for (detail, read) in [
            (r#"{"a":1.5,"display":[{"x":"],}\""}]}"#, r#"{"a":1.5}"#),
            (
                r#"{"display":[{"type":"diff"}],"b":"display"}"#,
                r#"{"b":"display"}"#,
            ),
            (
                r#"{ "a": 1, "display" : [], "b": 2 }"#,
                r#"{ "a": 1,  "b": 2 }"#,
            ),
            (r#"{"display":[]}"#, "{}"),
            (r#"{"a":{"display":1}}"#, r#"{"a":{"display":1}}"#),
            (r#"{"display":["#, r#"{"display":["#),
            (r#"the "display" is on"#, r#"the "display" is on"#),
        ] {
            assert_eq!(without_member(detail, "display"), read);
        }
        let read = format_receipt_text(Some("CODE"), Some(r#"{"a":1,"display":[]}"#));
        assert_eq!(read.as_deref(), Some(r#"CODE: {"a":1}"#));
    }
}

#[cfg(test)]
mod wave_c_track1_tests {
    use monoharness_protocol::{
        ActionId, ActorId, Audience, CapabilityId, OpaquePayload, OriginActor, Percept, PlaceId,
        Taint, Time,
    };

    use super::*;
    use crate::config::CoreConfig;
    use crate::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
    use crate::mem_store::MemStore;
    use crate::tck_hooks::TckRecordingDoors;
    use crate::{Core, Input};

    #[test]
    fn group_chat_updates_actor_exchanges_beyond_two_participants() {
        let mut core = Core::open(MemStore::new(), CoreConfig::default()).expect("open");
        let mut doors = TckRecordingDoors::default();
        let group_aud = Audience::new([
            ActorId::new("alice"),
            ActorId::new("bob"),
            ActorId::new("carol"),
            ActorId::new("dave"),
            ActorId::new("soul"),
        ]);
        for (idx, sender) in ["alice", "bob", "carol"].iter().enumerate() {
            let p = Percept::minimal(
                ActorId::new(*sender),
                PlaceId::new("room:group"),
                group_aud.clone(),
                Time::from_millis(1_000 + (idx as u64) * 500),
                OpaquePayload::from_bytes(b"group msg"),
            );
            let _ = core
                .step(
                    Input::Percept(Box::new(p)),
                    Time::from_millis(1_000 + (idx as u64) * 500),
                    &mut doors,
                )
                .expect("step");
        }
        assert!(
            core.state()
                .actor_exchanges
                .contains_key(&ActorId::new("alice"))
        );
        assert!(
            core.state()
                .actor_exchanges
                .contains_key(&ActorId::new("bob"))
        );
        assert!(
            core.state()
                .actor_exchanges
                .contains_key(&ActorId::new("carol"))
        );

        // Soul action in a >3 recipient room also updates actor_exchanges for all recipients.
        let act_rec = EventRecord::new_root(
            EventKind::Action,
            Time::from_millis(3_000),
            ActorId::new("soul"),
            PlaceId::new("room:group"),
            group_aud,
            OriginActor::new(ActorId::new("soul")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(b"reply"),
            Vec::new(),
            Some(EventDetail::Action {
                action_id: ActionId::new("act-1"),
                capability_id: CapabilityId::new("chat.speak"),
                h_act: None,
                correlation_id: None,
            }),
        );
        core.state_mut().apply_event(&act_rec);
        assert!(
            core.state()
                .actor_exchanges
                .contains_key(&ActorId::new("dave"))
        );
    }

    #[test]
    fn a_core_refusal_without_an_action_event_consumes_its_action_id() {
        for (soul, first, second) in [
            ("soul", "act-1", "act-2"),
            ("bot-2", "act-bot-2-1", "act-bot-2-2"),
        ] {
            let mut core = Core::open(MemStore::new(), CoreConfig::default()).expect("open");
            core.set_soul_actor_id(ActorId::new(soul));
            let action_id = core.state().next_action_id();
            assert_eq!(action_id.as_str(), first);
            core.state_mut().apply_event(&refused_receipt(action_id));
            // The next action must not be allocated the same id again: its receipt would be
            // a duplicate of the refusal above.
            assert_eq!(core.state().next_action_id().as_str(), second);
        }
    }

    fn refused_receipt(action_id: ActionId) -> EventRecord {
        EventRecord::new_root(
            EventKind::Receipt,
            Time::from_millis(1_000),
            ActorId::new("core"),
            PlaceId::new("room:a"),
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            OriginActor::new(ActorId::new("core")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::Receipt {
                action_id,
                capability_id: CapabilityId::new("chat.speak"),
                outcome: ReceiptOutcome::Refused,
                reason_code: None,
                detail: None,
                termination_reason: Some(TerminationReason::Normal),
                progress: None,
                delivered_units: None,
                h_act: None,
            }),
        )
    }
}
