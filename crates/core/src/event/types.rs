//! Canonical event log types, causal provenance, and forward/backward format upcasting.

use core::fmt;

use monoharness_protocol::{
    ActionId, ActorId, AttachmentHandle, Audience, BodyId, BodyStatus, CapabilityDescriptor, CapabilityId, CapabilitySchemaHash, ChannelId, CorrelationId,
    DeclassToken, DomainId, EventId, ExpectKind, FModal, HAct,
    OpaquePayload, OrientScore, OriginActor, OwnerSigned, PlaceId, PromiseMeta, ReceiptOutcome, RecurrenceSpec, TaggedEmbedding, Taint, TerminationReason,
    Time,
};
use serde::{Deserialize, Serialize};

use crate::config::CoreConfig;
use crate::gate::{DecisionReason, DecisionTrace};
use crate::neural::GateArm;
use crate::recall::MemoryBasis;

/// Historical domain transition kind preserved strictly for wire tag `31` log decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainTransitionKind {
    Initial,
    Continued,
    Switched,
    Split,
    Merged,
}

impl DomainTransitionKind {
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Initial => 1,
            Self::Continued => 2,
            Self::Switched => 3,
            Self::Split => 4,
            Self::Merged => 5,
        }
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Initial),
            2 => Some(Self::Continued),
            3 => Some(Self::Switched),
            4 => Some(Self::Split),
            5 => Some(Self::Merged),
            _ => None,
        }
    }
}

/// Historical domain transition record preserved strictly for wire tag `31` log decoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainTransitionRecord {
    pub kind: DomainTransitionKind,
    pub old_domain: Option<DomainId>,
    pub new_domain: Option<DomainId>,
    pub similarity: f64,
}

/// Historical credence rebase record preserved strictly for wire tag `31` log decoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredenceRebaseRecord {
    pub actor: ActorId,
    pub from_domain: DomainId,
    pub to_domain: DomainId,
    pub new_alpha: f64,
    pub new_beta: f64,
    pub alpha_0: f64,
    pub beta_0: f64,
}

/// Monotonic total-order log position assigned by [`crate::ports::Store::append`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct LogSeq(pub u64);

impl LogSeq {
    /// Sentinel unassigned sequence number (`0`). Stores assign `>= 1`.
    pub const ZERO: Self = Self(0);

    /// Creates a `LogSeq` from a numeric position.
    #[must_use]
    pub const fn new(seq: u64) -> Self {
        Self(seq)
    }

    /// Returns the underlying `u64` sequence number.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for LogSeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// All 30 canonical event kinds in `design.md` §4 (`R-12`, `R-34`, `R-40`, Decision 20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Percept,
    Decision,
    WakeStarted,
    ModelCall,
    Thought,
    Withheld,
    Action,
    ActionFeedback,
    Receipt,
    ExpectationOpened,
    ExpectationChanged,
    Verdict,
    MemoryUsed,
    BeliefChanged,
    Evidence,
    EpisodeClosed,
    SleepRun,
    DomainsUpdated,
    VectorReleased,
    TimingUpdated,
    LearningChange,
    Rollback,
    DoorVerdict,
    IdentityChanged,
    BodyState,
    ActorFacts,
    Tick,
    Failure,
    HardForget,
    ConfigLoaded,
}

impl EventKind {
    /// Exhaustive compile-time list of all 30 canonical event kinds.
    pub const ALL: [Self; 30] = [
        Self::Percept,
        Self::Decision,
        Self::WakeStarted,
        Self::ModelCall,
        Self::Thought,
        Self::Withheld,
        Self::Action,
        Self::ActionFeedback,
        Self::Receipt,
        Self::ExpectationOpened,
        Self::ExpectationChanged,
        Self::Verdict,
        Self::MemoryUsed,
        Self::BeliefChanged,
        Self::Evidence,
        Self::EpisodeClosed,
        Self::SleepRun,
        Self::DomainsUpdated,
        Self::VectorReleased,
        Self::TimingUpdated,
        Self::LearningChange,
        Self::Rollback,
        Self::DoorVerdict,
        Self::IdentityChanged,
        Self::BodyState,
        Self::ActorFacts,
        Self::Tick,
        Self::Failure,
        Self::HardForget,
        Self::ConfigLoaded,
    ];

    /// Canonical snake_case format name stored in data.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Percept => "percept",
            Self::Decision => "decision",
            Self::WakeStarted => "wake_started",
            Self::ModelCall => "model_call",
            Self::Thought => "thought",
            Self::Withheld => "withheld",
            Self::Action => "action",
            Self::ActionFeedback => "action_feedback",
            Self::Receipt => "receipt",
            Self::ExpectationOpened => "expectation_opened",
            Self::ExpectationChanged => "expectation_changed",
            Self::Verdict => "verdict",
            Self::MemoryUsed => "memory_used",
            Self::BeliefChanged => "belief_changed",
            Self::Evidence => "evidence",
            Self::EpisodeClosed => "episode_closed",
            Self::SleepRun => "sleep_run",
            Self::DomainsUpdated => "domains_updated",
            Self::VectorReleased => "vector_released",
            Self::TimingUpdated => "timing_updated",
            Self::LearningChange => "learning_change",
            Self::Rollback => "rollback",
            Self::DoorVerdict => "door_verdict",
            Self::IdentityChanged => "identity_changed",
            Self::BodyState => "body_state",
            Self::ActorFacts => "actor_facts",
            Self::Tick => "tick",
            Self::Failure => "failure",
            Self::HardForget => "hard_forget",
            Self::ConfigLoaded => "config_loaded",
        }
    }

    /// Stable numeric wire code for compact binary framing.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::Percept => 1,
            Self::Decision => 2,
            Self::WakeStarted => 3,
            Self::ModelCall => 4,
            Self::Thought => 5,
            Self::Withheld => 6,
            Self::Action => 7,
            Self::ActionFeedback => 8,
            Self::Receipt => 9,
            Self::ExpectationOpened => 10,
            Self::ExpectationChanged => 11,
            Self::Verdict => 12,
            Self::MemoryUsed => 13,
            Self::BeliefChanged => 14,
            Self::Evidence => 15,
            Self::EpisodeClosed => 16,
            Self::SleepRun => 17,
            Self::DomainsUpdated => 18,
            Self::VectorReleased => 19,
            Self::TimingUpdated => 20,
            Self::LearningChange => 21,
            Self::Rollback => 22,
            Self::DoorVerdict => 23,
            Self::IdentityChanged => 24,
            Self::BodyState => 25,
            Self::ActorFacts => 26,
            Self::Tick => 27,
            Self::Failure => 28,
            Self::HardForget => 29,
            Self::ConfigLoaded => 30,
        }
    }

    /// Decodes an [`EventKind`] from its numeric wire code.
    #[must_use]
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::Percept),
            2 => Some(Self::Decision),
            3 => Some(Self::WakeStarted),
            4 => Some(Self::ModelCall),
            5 => Some(Self::Thought),
            6 => Some(Self::Withheld),
            7 => Some(Self::Action),
            8 => Some(Self::ActionFeedback),
            9 => Some(Self::Receipt),
            10 => Some(Self::ExpectationOpened),
            11 => Some(Self::ExpectationChanged),
            12 => Some(Self::Verdict),
            13 => Some(Self::MemoryUsed),
            14 => Some(Self::BeliefChanged),
            15 => Some(Self::Evidence),
            16 => Some(Self::EpisodeClosed),
            17 => Some(Self::SleepRun),
            18 => Some(Self::DomainsUpdated),
            19 => Some(Self::VectorReleased),
            20 => Some(Self::TimingUpdated),
            21 => Some(Self::LearningChange),
            22 => Some(Self::Rollback),
            23 => Some(Self::DoorVerdict),
            24 => Some(Self::IdentityChanged),
            25 => Some(Self::BodyState),
            26 => Some(Self::ActorFacts),
            27 => Some(Self::Tick),
            28 => Some(Self::Failure),
            29 => Some(Self::HardForget),
            30 => Some(Self::ConfigLoaded),
            _ => None,
        }
    }

    /// Minimum supported stored format version for this kind.
    #[must_use]
    pub const fn min_supported_version(self) -> u16 {
        let _ = self;
        1
    }

    /// Current format version for this kind (`v2` supports `v1 -> v2` upcasting).
    #[must_use]
    pub const fn current_version(self) -> u16 {
        let _ = self;
        2
    }

    /// Returns the current [`EventFormat`] descriptor for this kind.
    #[must_use]
    pub const fn current_format(self) -> EventFormat {
        EventFormat {
            kind: self,
            version: self.current_version(),
        }
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Format identifier and schema version carried by every stored event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EventFormat {
    pub kind: EventKind,
    pub version: u16,
}

impl EventFormat {
    /// Creates an [`EventFormat`] for `kind` at `version`.
    #[must_use]
    pub const fn new(kind: EventKind, version: u16) -> Self {
        Self { kind, version }
    }
}

impl fmt::Display for EventFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.v{}", self.kind.as_str(), self.version)
    }
}

/// Errors produced when decoding or upcasting a stored event format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventFormatError {
    UnsupportedFutureVersion {
        format: EventFormat,
        supported_version: u16,
    },
    UnsupportedLegacyVersion {
        format: EventFormat,
        min_supported: u16,
    },
    MalformedRecord(String),
}

impl fmt::Display for EventFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFutureVersion {
                format,
                supported_version,
            } => write!(
                f,
                "unsupported event format '{}' version {} (supported up to {})",
                format.kind.as_str(),
                format.version,
                supported_version
            ),
            Self::UnsupportedLegacyVersion {
                format,
                min_supported,
            } => write!(
                f,
                "unsupported legacy event format '{}' version {} (minimum supported {})",
                format.kind.as_str(),
                format.version,
                min_supported
            ),
            Self::MalformedRecord(detail) => write!(f, "malformed event record: {detail}"),
        }
    }
}

impl std::error::Error for EventFormatError {}

/// Numeric feature slots carried on an event without reading raw payload bytes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NumericFeatures {
    pub f_modal: Option<FModal>,
    pub orient: Vec<OrientScore>,
    pub deg_soul: Option<f32>,
    pub dialogue_act_gap: Option<f32>,
    pub delta_obs: Option<f64>,
    pub length: Option<u64>,
    pub negative_flag: Option<bool>,
    pub repair: Option<bool>,
    pub continued_attention: Option<bool>,
    pub slots: Vec<f64>,
}

/// Which of the three Gateway doors produced a [`EventKind::DoorVerdict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoorKind {
    Inbound,
    Context,
    Action,
}

impl DoorKind {
    pub(super) const fn code(self) -> u8 {
        match self {
            Self::Inbound => 1,
            Self::Context => 2,
            Self::Action => 3,
        }
    }

    pub(super) const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Inbound),
            2 => Some(Self::Context),
            3 => Some(Self::Action),
            _ => None,
        }
    }
}

/// Gate decision outcome recorded on [`EventKind::Decision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOutcome {
    Go,
    Note,
    Silent,
    DoorBlocked,
    Processed,
}

impl DecisionOutcome {
    pub(super) const fn code(self) -> u8 {
        match self {
            Self::Go => 1,
            Self::Note => 2,
            Self::Silent => 3,
            Self::DoorBlocked => 4,
            Self::Processed => 5,
        }
    }

    pub(super) const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Go),
            2 => Some(Self::Note),
            3 => Some(Self::Silent),
            4 => Some(Self::DoorBlocked),
            5 => Some(Self::Processed),
            _ => None,
        }
    }
}

/// Lifecycle state for expectations and `PendingApproval` transitions (`R-42`, `R-46`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectationLifecycleState {
    Open,
    PendingApproval,
    Approved,
    Rejected,
    Kept,
    KeptLate,
    Renegotiated,
    Released,
    Failed,
    Cancelled,
    Answered,
    Reached,
    Expired,
}

impl ExpectationLifecycleState {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Open => 1,
            Self::PendingApproval => 2,
            Self::Approved => 3,
            Self::Rejected => 4,
            Self::Kept => 5,
            Self::KeptLate => 6,
            Self::Renegotiated => 7,
            Self::Released => 8,
            Self::Failed => 9,
            Self::Cancelled => 10,
            Self::Answered => 11,
            Self::Reached => 12,
            Self::Expired => 13,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Open),
            2 => Some(Self::PendingApproval),
            3 => Some(Self::Approved),
            4 => Some(Self::Rejected),
            5 => Some(Self::Kept),
            6 => Some(Self::KeptLate),
            7 => Some(Self::Renegotiated),
            8 => Some(Self::Released),
            9 => Some(Self::Failed),
            10 => Some(Self::Cancelled),
            11 => Some(Self::Answered),
            12 => Some(Self::Reached),
            13 => Some(Self::Expired),
            _ => None,
        }
    }
}

/// Typed structured metadata attached to specific canonical [`EventKind`] records.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "detail_kind", rename_all = "snake_case")]
pub enum EventDetail {
    Decision {
        target_event_id: EventId,
        outcome: DecisionOutcome,
        salience: f64,
        threshold: f64,
        probability: f64,
        draw: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<DecisionReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trace: Option<Box<DecisionTrace>>,
    },
    PerceptMeta {
        addressees: Vec<ActorId>,
        named: Vec<ActorId>,
        reply_to: Option<EventId>,
        correlation_id: Option<CorrelationId>,
        embeddings: Vec<TaggedEmbedding>,
        is_dyadic_chat: bool,
        answered: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<ChannelId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_expertise_margin: Option<f32>,
    },
    Withheld {
        target_event_id: EventId,
        raw_confidence_0_20: u8,
        calibrated_confidence: f64,
        report_threshold: f64,
        reason: String,
    },
    Action {
        action_id: ActionId,
        capability_id: CapabilityId,
        h_act: Option<HAct>,
        correlation_id: Option<CorrelationId>,
    },
    ActionFeedback {
        action_id: ActionId,
        correlation_id: Option<CorrelationId>,
        progress: Option<f32>,
        delivered_units: Option<u64>,
        note: Option<String>,
    },
    Receipt {
        action_id: ActionId,
        capability_id: CapabilityId,
        outcome: ReceiptOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        termination_reason: Option<TerminationReason>,
        progress: Option<f32>,
        delivered_units: Option<u64>,
        h_act: Option<HAct>,
    },
    ExpectationTransition {
        expectation_id: EventId,
        action_id: Option<ActionId>,
        h_act: Option<HAct>,
        from_state: Option<ExpectationLifecycleState>,
        to_state: ExpectationLifecycleState,
    },
    Verdict {
        target_event_id: EventId,
        label: String,
    },
    DoorVerdict {
        door: DoorKind,
        target_event_id: Option<EventId>,
        rule: String,
        verdict: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed_ids: Vec<EventId>,
    },
    Failure {
        target_event_id: Option<EventId>,
        component: String,
        detail: String,
    },
    HardForget {
        target_event_ids: Vec<EventId>,
        target_actor_ids: Vec<ActorId>,
        epoch: u64,
        reason: String,
    },
    ExpectationOpened {
        expectation_id: EventId,
        target_event_id: EventId,
        kind: ExpectKind,
        place: PlaceId,
        sender: ActorId,
        medium: ChannelId,
        due_ms: Time,
        expiry_ms: Time,
    },
    MemoryUsed {
        used_ids: Vec<EventId>,
    },
    DeclassGranted {
        signed_token: OwnerSigned<DeclassToken>,
    },
    ExpectationRecordOpened {
        expectation_id: EventId,
        origin_event_id: EventId,
        target_event_id: EventId,
        kind: ExpectKind,
        places: Vec<PlaceId>,
        people: Vec<ActorId>,
        domain: Option<DomainId>,
        condition: String,
        condition_embeddings: Vec<TaggedEmbedding>,
        due_ms: Time,
        expiry_ms: Time,
        recurrence: Option<RecurrenceSpec>,
        promise_meta: Option<PromiseMeta>,
        urgency_weight: f64,
        action_id: Option<ActionId>,
        capability_id: Option<CapabilityId>,
        channel: Option<ChannelId>,
        lat_min_ms: u64,
        lat_max_ms: u64,
        delta_pred: Option<f64>,
        sigma_channel: Option<f64>,
        correlation_id: Option<CorrelationId>,
        declared_sensor: bool,
        act_embeddings: Vec<TaggedEmbedding>,
        expected_reply_embeddings: Vec<TaggedEmbedding>,
        is_judged_silence: bool,
        silence_propensity: Option<f64>,
        silence_sender: Option<ActorId>,
        stakes: f64,
        medium: Option<ChannelId>,
        about_ids: Vec<EventId>,
        accept_done_receipt: bool,
        expected_latency_ms: u64,
    },
    ExpectationRevised {
        expectation_id: EventId,
        wake_event_id: EventId,
        new_version: u32,
        condition: Option<String>,
        due_ms: Option<Time>,
        expiry_ms: Option<Time>,
        places: Vec<PlaceId>,
        people: Vec<ActorId>,
        domain: Option<DomainId>,
    },
    BodyCapabilities {
        body_id: BodyId,
        status: BodyStatus,
        capabilities: Vec<CapabilityDescriptor>,
    },
    ConditionVerdict {
        expectation_id: EventId,
        target_event_id: EventId,
        similarity: f64,
        met: bool,
        label: String,
    },
    ContentMiss {
        expectation_id: EventId,
        reply_event_id: EventId,
        who: ActorId,
        timing_delta_ms: i64,
        distance: f64,
        usual_distance: f64,
        z_score: f64,
    },
    SilenceJudged {
        expectation_id: EventId,
        target_event_id: EventId,
        missed: bool,
        reason: String,
        propensity: f64,
    },
    ConflictFlagged {
        proposed_expectation_id: Option<EventId>,
        conflicting_expectation_id: EventId,
        conflict_key: Option<String>,
        overlapping_places: Vec<PlaceId>,
    },
    ExpectationRetryScheduled {
        expectation_id: EventId,
        action_id: ActionId,
        retry_count: u32,
        next_retry_at_ms: Time,
    },
    MonitorFired {
        expectation_id: EventId,
        fired_at_ms: Time,
        next_due_ms: Time,
        coalesced: bool,
        skipped_slots: u64,
    },
    ExpectationLinked {
        expectation_id: EventId,
        linked_event_id: EventId,
        action_id: Option<ActionId>,
    },
    BeliefChanged {
        belief_id: EventId,
        claim_key: String,
        requested_basis: MemoryBasis,
        basis: MemoryBasis,
        basis_downgraded: bool,
        source_actor: Option<ActorId>,
        domain: DomainId,
        source_event_ids: Vec<EventId>,
        taint: Taint,
        valid_from_ms: Time,
        valid_to_ms: Option<Time>,
        replaced_by: Option<EventId>,
        alpha_0: f64,
        beta_0: f64,
        is_mind_inference: bool,
    },
    Evidence {
        target_id: EventId,
        source_actor: Option<ActorId>,
        domain: DomainId,
        positive: f64,
        negative: f64,
        is_convention: bool,
        place: Option<PlaceId>,
        pattern_id: Option<String>,
        cited_ids: Vec<EventId>,
    },
    EpisodeClosed {
        episode_id: EventId,
        place: PlaceId,
        state_label: String,
        event_ids: Vec<EventId>,
        gist_id: Option<EventId>,
        superseded_gist_id: Option<EventId>,
        merged_from: Vec<EventId>,
    },
    SleepRun {
        snapshot_ms: Time,
        snapshot_seq: LogSeq,
        covered_event_ids: Vec<EventId>,
        produced_ids: Vec<EventId>,
        tokens_used: u64,
        completed: bool,
    },
    DomainsUpdated {
        centroids: Vec<(DomainId, TaggedEmbedding)>,
        transitions: Vec<DomainTransitionRecord>,
        credence_rebased: Vec<CredenceRebaseRecord>,
    },
    VectorReleased {
        event_id: EventId,
        base_level_b: f64,
        fade_threshold: f64,
    },
    LessonRecorded {
        lesson_id: EventId,
        pattern: String,
        failure_signature: String,
        failure_ids: Vec<EventId>,
        contrastive_success_ids: Vec<EventId>,
        domain: Option<DomainId>,
    },
    ProcedureUpdated {
        procedure_id: EventId,
        name: String,
        steps: Vec<String>,
        required_cap_ids: Vec<CapabilityId>,
        capability_schema_hash: CapabilitySchemaHash,
        domain: Option<DomainId>,
        state_code: u8,
        reason: Option<String>,
    },
    LearningUpdate {
        epoch_id: u64,
        source_event_id: EventId,
        outcome_code: u8,
        delta_w: [f64; 6],
        delta_theta_0: f64,
        ips_weight: f64,
        signed_error: f64,
    },
    WeightRollback {
        restored_epoch_id: u64,
        reason: String,
    },
    SelfCardRecalibrated {
        degraded_capabilities: Vec<CapabilityId>,
        calibration_samples: u64,
        budget_headroom_ratio: f64,
        contradiction_flags: u64,
        reason: String,
    },
    CalibrationRecorded {
        conf_0_20: u8,
        correct: bool,
    },
    BudgetUpdated {
        used: f64,
        limit: f64,
    },
    ConfigLoaded {
        config: Box<CoreConfig>,
        config_blake3: [u8; 32],
    },
    AdaptFeedbackApplied {
        place: PlaceId,
        arm: GateArm,
        reward: f32,
        is_delayed_one_sided: bool,
        context_hint: [f32; 2],
        source_taint: Taint,
    },
    /// Three-factor Hebbian synaptic feedback applied along normalized presynaptic context features (`V3`).
    SynapticFeedbackApplied {
        place: PlaceId,
        arm: GateArm,
        reward: f32,
        is_delayed_one_sided: bool,
        context_features: [f32; crate::neural::SYNAPTIC_DIM],
        context_hint: [f32; 2],
        source_taint: Taint,
    },
}

/// Legacy Phase-0 (`v1`) event record layout supported for backward-compatible upcasting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRecordV1 {
    pub id: EventId,
    pub kind: EventKind,
    pub format_version: u16,
    pub timestamp_ms: Time,
    pub actor: ActorId,
    pub place: PlaceId,
    pub audience: Audience,
    pub origin_actor: OriginActor,
    pub taint: Taint,
    pub caused_by: Option<EventId>,
    pub payload: OpaquePayload,
}

/// Canonical recorded log entry stored and retrieved through [`crate::ports::Store`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: EventId,
    pub seq: LogSeq,
    pub kind: EventKind,
    pub format_version: u16,
    pub timestamp_ms: Time,
    pub actor: ActorId,
    pub place: PlaceId,
    pub audience: Audience,
    pub origin_actor: OriginActor,
    pub taint: Taint,
    pub caused_by: Vec<EventId>,
    pub numeric_features: NumericFeatures,
    pub payload: OpaquePayload,
    pub attachments: Vec<AttachmentHandle>,
    pub detail: Option<EventDetail>,
}

