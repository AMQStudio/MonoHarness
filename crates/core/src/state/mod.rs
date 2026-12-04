//! Slim Core V2 projection state rebuilt deterministically from the canonical event log.
//!
//! Retains all deterministic books (`BeliefBook`, `ExpectationBook`, `EpisodeBook`, `SkillBook`,
//! `PerceptionLedger`, `MemoryEntry` index) plus per-place neural recurrent state (`place_memory`
//! `64d` `h_t`) and bounded per-place online adaptation equalizers (`place_adapt`).

pub mod snapshot;

use std::collections::{BTreeMap, BTreeSet};

use monoagens_protocol::{
    ActionId, ActorId, Audience, BodyId, BodyStatus, CapabilityDescriptor, CapabilityId,
    ChannelId, DeclassToken, DomainId, EventId, ExpectKind, HAct, OpaquePayload, OwnerSigned,
    PlaceId, Percept, Receipt, ReceiptOutcome, Taint, TerminationReason, Time, VisibleScope,
};
use serde::{Deserialize, Serialize};

use crate::activation::{ActivationTrace, MS_PER_HOUR};
use crate::beliefs::{BeliefBook, BeliefLogEntry};
use crate::config::CoreConfig;
use crate::consolidation::{
    EpisodeAdmitParams, EpisodeBook, EpisodeState, PendingSleepRun, ProcedureLifecycleState,
    SkillBook, TrackedProcedure,
};
use crate::context::{
    AutoRecallTriggerState, CapabilityCatalogEntry, CoreSelfCard, IdentityAnchor,
    PrincipleDescriptor, ProcedureEntry,
};
use crate::event::{
    DecisionOutcome, EventDetail, EventKind, EventRecord, ExpectationLifecycleState, LogSeq,
};
use crate::expectations::{
    EffectPredictionSpec, ExpectationBook, ExpectationRecord, MonitorState, ResponsePredictionSpec,
    is_terminal_state, max_matching_cosine,
};
use crate::gate::{
    CandidateMemory, CommitmentInputs, DecisionReason, DecisionTrace, ExpectationCue,
    FrozenDialogueActHead, GateOutcome, OpenWait, PlaceHistoryEntry, PromiseSummary,
};
use crate::gate::decide::decide_gate_with_actor;
use crate::ledger::PerceptionLedger;
use crate::neural::{
    AdaptConfig, AdaptFeedback, ComputeTier, DEFAULT_H_DIM, NeuralModel, PlaceAdaptState,
    PlaceCosBaseline, PlaceTurnPerceptionState, RECENT_SOUL_REPAIR_WINDOW_MS, SynapticTrace,
    USER_CORRECTION_REPAIR_THRESHOLD, canonical_audience_hash, extract_embedding_for_model,
    extract_embedding_for_model_config, extract_features_v3_from_state,
    extract_visible_repair_context, forward_step_with_actor, max_visible_memory_cosine,
    synaptic_features_from_x_num,
};
use crate::privacy::build_visible_scope;
use crate::recall::{ImportanceInputs, MemoryBasis, MemoryEntry};

const MAX_PLACE_HISTORY_ENTRIES: usize = 64;
const MAX_TALK_TURNS_PER_PLACE: usize = 512;
pub(crate) const DEFAULT_DEG_ALLOC_THRESHOLD: f64 = 0.50;
const DEFAULT_LATENCY_DECAY_RHO: f64 = 0.995;

/// Per-`(PlaceId, CanonicalAudienceHash)` cap on tracked per-participant `h_actor` slots (`K_ACTORS`).
pub const MAX_ACTOR_MEMORY_PER_SCOPE: usize = 32;

/// Audience-scoped per-participant recurrent working vector (`h_actor`, `Delta_NI = 0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActorMemorySlot {
    pub vector: Vec<f32>,
    pub last_active_ms: Time,
}

/// Optional V2.2 per-decision hints propagated into wake [`crate::ports::ContextPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DecisionV22Hints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_tier: Option<ComputeTier>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_context_ids: Vec<EventId>,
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
    pub terminal_receipts: BTreeMap<ActionId, Receipt>,
    pub unconsumed_inputs: BTreeMap<EventId, EventRecord>,

    pub soul_actor_id: ActorId,
    pub place_presence: BTreeMap<PlaceId, ActivationTrace>,
    pub actor_exchanges: BTreeMap<ActorId, ActivationTrace>,
    pub place_history: BTreeMap<PlaceId, Vec<PlaceHistoryEntry>>,
    pub place_participants: BTreeMap<PlaceId, BTreeSet<ActorId>>,
    pub talk_turns: BTreeMap<PlaceId, Vec<(Time, bool)>>,

    /// Per-place `64d` recurrent neural working memory `h_t`.
    pub place_memory: BTreeMap<PlaceId, Vec<f32>>,
    /// Audience-scoped per-participant recurrent working memory `h_actor` (`Delta_NI = 0`).
    #[serde(default)]
    pub actor_memory: BTreeMap<(PlaceId, [u8; 32], ActorId), ActorMemorySlot>,
    /// Per-place bounded Warm-Start UCB online adaptation equalizer state.
    pub place_adapt: BTreeMap<PlaceId, PlaceAdaptState>,
    /// Per-place content-blind EWMA cosine baseline for homeostatic surprise (`V3`).
    #[serde(default)]
    pub place_cos_baseline: BTreeMap<PlaceId, PlaceCosBaseline>,
    /// Per-place short-term predictive perception memory (`V3`).
    #[serde(default)]
    pub place_perception: BTreeMap<PlaceId, PlaceTurnPerceptionState>,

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
    pub auto_recall_states: BTreeMap<EventId, AutoRecallTriggerState>,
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
    #[serde(default)]
    pub decision_neural_hints: BTreeMap<EventId, (Option<f32>, Option<f32>)>,
    /// V2.2 per-decision `compute_tier` and Loop A `repair_context_ids` hints for wake assembly.
    #[serde(default)]
    pub decision_v22_hints: BTreeMap<EventId, DecisionV22Hints>,
    /// Per-place count of consecutive automated-actor/soul turns (resets to 0 on non-automated turn).
    #[serde(default)]
    pub consecutive_automated_turns_by_place: BTreeMap<PlaceId, u32>,
}

impl Default for CoreState {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreState {
    /// Creates an empty initial V2 projection state.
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
            terminal_receipts: BTreeMap::new(),
            unconsumed_inputs: BTreeMap::new(),
            soul_actor_id: ActorId::new("soul"),
            place_presence: BTreeMap::new(),
            actor_exchanges: BTreeMap::new(),
            place_history: BTreeMap::new(),
            place_participants: BTreeMap::new(),
            talk_turns: BTreeMap::new(),
            place_memory: BTreeMap::new(),
            actor_memory: BTreeMap::new(),
            place_adapt: BTreeMap::new(),
            place_cos_baseline: BTreeMap::new(),
            place_perception: BTreeMap::new(),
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
            auto_recall_states: BTreeMap::new(),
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
            decision_neural_hints: BTreeMap::new(),
            decision_v22_hints: BTreeMap::new(),
            consecutive_automated_turns_by_place: BTreeMap::new(),
        }
    }

    /// Reads the audience-scoped per-participant `h_actor` vector for `(place, audience, actor)`,
    /// returning a zero-initialized vector of length `expected_dim` when absent or mismatched.
    #[must_use]
    pub fn get_actor_memory(
        &self,
        place: &PlaceId,
        audience: &Audience,
        actor: &ActorId,
        expected_dim: usize,
    ) -> Vec<f32> {
        if expected_dim == 0 {
            return Vec::new();
        }
        let key = (place.clone(), canonical_audience_hash(audience), actor.clone());
        self.actor_memory
            .get(&key)
            .filter(|slot| slot.vector.len() == expected_dim)
            .map(|slot| slot.vector.clone())
            .unwrap_or_else(|| vec![0.0_f32; expected_dim])
    }

    /// Inserts/updates `h_actor` under `(place, canonical_audience_hash(audience), actor)` and
    /// enforces the `MAX_ACTOR_MEMORY_PER_SCOPE = 32` cap per `(place, audience_hash)` via
    /// deterministic `(last_active_ms, ActorId)` LRU eviction.
    pub fn upsert_actor_memory(
        &mut self,
        place: &PlaceId,
        audience: &Audience,
        actor: &ActorId,
        vector: Vec<f32>,
        now_ms: Time,
    ) {
        if vector.is_empty() || !vector.iter().all(|v| v.is_finite()) {
            return;
        }
        let aud_hash = canonical_audience_hash(audience);
        self.actor_memory.insert(
            (place.clone(), aud_hash, actor.clone()),
            ActorMemorySlot {
                vector,
                last_active_ms: now_ms,
            },
        );
        loop {
            let mut scope_count = 0usize;
            let mut victim: Option<(Time, ActorId)> = None;
            for ((p, h, a), slot) in &self.actor_memory {
                if p == place && *h == aud_hash {
                    scope_count += 1;
                    let is_older = match &victim {
                        None => true,
                        Some((v_ms, v_actor)) => {
                            slot.last_active_ms < *v_ms
                                || (slot.last_active_ms == *v_ms && a < v_actor)
                        }
                    };
                    if is_older {
                        victim = Some((slot.last_active_ms, a.clone()));
                    }
                }
            }
            if scope_count <= MAX_ACTOR_MEMORY_PER_SCOPE {
                break;
            }
            if let Some((_, victim_actor)) = victim {
                self.actor_memory
                    .remove(&(place.clone(), aud_hash, victim_actor));
            } else {
                break;
            }
        }
    }

    /// Looks up V2.2 wake hints (`compute_tier`, `repair_context_ids`) for `trigger_id` or its causes.
    #[must_use]
    pub fn lookup_v22_hints(
        &self,
        trigger_id: EventId,
        caused_by: &[EventId],
    ) -> DecisionV22Hints {
        self.decision_v22_hints
            .get(&trigger_id)
            .cloned()
            .or_else(|| {
                caused_by
                    .iter()
                    .find_map(|cid| self.decision_v22_hints.get(cid).cloned())
            })
            .unwrap_or_default()
    }

    /// Computes Loop A targeted repair IDs (`[last_soul_event_id, prior_user_event_id]`) strictly
    /// post-[`VisibleScope`] (`Delta_NI = 0`) when a recent visible soul act exists at `place`.
    #[must_use]
    pub fn find_recent_repair_context_ids(
        &self,
        place: &PlaceId,
        audience: &Audience,
        sender: &ActorId,
        now: Time,
        exclude_event_id: Option<EventId>,
    ) -> Vec<EventId> {
        let scope = self.visible_scope_for(audience.clone(), Some(place.clone()), now);
        let repair =
            extract_visible_repair_context(self, place, &scope, sender, now, exclude_event_id);
        let Some(last_soul_id) = repair.last_soul_event_id else {
            return Vec::new();
        };
        let is_recent = repair
            .last_soul_ms
            .is_some_and(|ts| now.saturating_sub_ms(ts) <= RECENT_SOUL_REPAIR_WINDOW_MS);
        if !is_recent {
            return Vec::new();
        }
        let mut ids = vec![last_soul_id];
        if let Some(prior_user_id) = repair.last_sender_event_id
            && prior_user_id != last_soul_id
        {
            ids.push(prior_user_id);
        }
        ids
    }

    /// Returns the effective [`AdaptConfig`] projected from the latest `ConfigLoaded` record
    /// (or [`AdaptConfig::default`] before any config event has been applied).
    #[must_use]
    pub fn effective_adapt_config(&self) -> AdaptConfig {
        self.recorded_config
            .as_ref()
            .map_or_else(AdaptConfig::default, CoreConfig::effective_adapt_config)
    }

    /// Computes a deterministic bounded 2-scalar numeric `context_hint` in `[-1.0, 1.0]` for
    /// FiLM online adaptation from observable place participants and talk turns (`C-3`).
    #[must_use]
    pub fn compute_place_context_hint(&self, place: &PlaceId) -> [f32; 2] {
        let non_soul_count = self
            .place_participants
            .get(place)
            .map_or(1usize, |set| {
                set.iter().filter(|a| *a != &self.soul_actor_id).count()
            });
        let dyadic_vs_group = if non_soul_count <= 1 {
            0.8_f32
        } else {
            -((1.0_f32 - 1.0_f32 / (non_soul_count as f32)).clamp(0.2, 1.0))
        };

        let soul_share_centered = match self.talk_turns.get(place) {
            Some(turns) if !turns.is_empty() => {
                let soul_turns = turns.iter().filter(|(_, is_soul)| *is_soul).count() as f32;
                let total = turns.len() as f32;
                let share = (soul_turns / total).clamp(0.0, 1.0);
                // Shift by 0.4 instead of 0.5 so balanced 50/50 conversations also emit non-zero signal.
                ((share - 0.4) * 2.0).clamp(-1.0, 1.0)
            }
            _ => -0.5_f32,
        };

        [dyadic_vs_group, soul_share_centered]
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

    /// Returns `true` if `actor` is the soul itself or an edge-attested `automated_peer`.
    #[must_use]
    pub fn is_automated_actor(&self, actor: &ActorId) -> bool {
        actor == &self.soul_actor_id
            || self
                .actor_facts
                .get(actor)
                .is_some_and(|entry| entry.automated_peer)
    }

    /// Returns `true` when `actor` is an `automated_peer` and the place has already seen
    /// `consecutive_automated_turns >= 2`, suppressing unconditional `turn_allocated` bypass.
    #[must_use]
    pub fn is_peer_turn_allocation_suppressed(&self, actor: &ActorId, place: &PlaceId) -> bool {
        let is_peer = self
            .actor_facts
            .get(actor)
            .is_some_and(|entry| entry.automated_peer);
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
                (1.0 - (self.daily_budget_used / self.daily_budget_limit)).clamp(0.0, 1.0);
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
        build_visible_scope(
            audience,
            target_place,
            &self.logged_declass_tokens,
            expected_owner,
            now_ms,
        )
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

    /// Evaluates the V2 Neural Cognitive Controller gate for a recorded `Percept` event WITHOUT
    /// mutating `self` (strictly reading pre-event `VisibleScope`-filtered state).
    #[must_use]
    pub fn appraise_percept_record(
        &self,
        percept: &EventRecord,
        config: &CoreConfig,
        model: Option<&NeuralModel>,
        backlog_queue_depth: usize,
    ) -> GateOutcome {
        let (addressees, named, reply_to, embeddings, peer_expertise_margin) = match &percept.detail {
            Some(EventDetail::PerceptMeta {
                addressees,
                named,
                reply_to,
                embeddings,
                peer_expertise_margin,
                ..
            }) => (
                addressees.as_slice(),
                named.as_slice(),
                *reply_to,
                embeddings.as_slice(),
                *peer_expertise_margin,
            ),
            _ => (
                &[][..],
                &[][..],
                percept.caused_by.first().copied(),
                &[][..],
                None,
            ),
        };

        let visible_scope = self.visible_scope_for(
            percept.audience.clone(),
            Some(percept.place.clone()),
            percept.timestamp_ms,
        );

        let deg_soul = percept
            .numeric_features
            .deg_soul
            .or_else(|| {
                percept
                    .numeric_features
                    .orient
                    .iter()
                    .find(|o| o.actor == self.soul_actor_id)
                    .map(|o| o.score)
            })
            .unwrap_or(0.0);

        let turn_allocated = (f64::from(deg_soul) >= DEFAULT_DEG_ALLOC_THRESHOLD
            || addressees.contains(&self.soul_actor_id))
            && !self.is_peer_turn_allocation_suppressed(&percept.actor, &percept.place);
        let answers_cue = self.expectation_cues.iter().any(|c| {
            c.answers_event
                && visible_scope.allows(&c.audience, c.expectation_id, percept.timestamp_ms)
        });
        let answers_response = self
            .expectation_book
            .matches_any_response_prediction(percept, &self.soul_actor_id, reply_to)
            .is_some();
        let matches_goal = self.expectation_book.matches_goal_chain(percept).is_some();
        let matches_upper_condition =
            self.expectation_book
                .wake_gate
                .wake_gate_hi
                .is_some_and(|hi| {
                    self.expectation_book.expectations.values().any(|exp| {
                        exp.is_active()
                            && !exp.condition_embeddings.is_empty()
                            && percept.timestamp_ms <= exp.expiry_ms
                            && max_matching_cosine(embeddings, &exp.condition_embeddings)
                                .is_some_and(|s| s >= hi)
                    })
                });
        let fires_or_answers_expectation =
            answers_cue || answers_response || matches_goal || matches_upper_condition;
        let continues_active_chain = reply_to.is_some_and(|id| self.active_chains.contains(&id))
            || percept
                .caused_by
                .iter()
                .any(|id| self.active_chains.contains(id));

        let commitments = CommitmentInputs {
            turn_allocated,
            fires_or_answers_expectation,
            continues_active_chain,
        };

        let mut synthetic_percept = Percept::minimal(
            percept.actor.clone(),
            percept.place.clone(),
            percept.audience.clone(),
            percept.timestamp_ms,
            percept.payload.clone(),
        );
        synthetic_percept.taint = percept.taint;
        synthetic_percept.origin_actor = Some(percept.origin_actor.clone());
        synthetic_percept.addressees = addressees.to_vec();
        synthetic_percept.named = named.to_vec();
        synthetic_percept.reply_to = reply_to;
        synthetic_percept.embeddings = embeddings.to_vec();
        synthetic_percept.f_modal = percept.numeric_features.f_modal;
        synthetic_percept.dialogue_act_gap = percept.numeric_features.dialogue_act_gap;
        synthetic_percept.peer_expertise_margin = peer_expertise_margin;

        let x_num = extract_features_v3_from_state(
            self,
            &synthetic_percept,
            percept.timestamp_ms,
            backlog_queue_depth,
        );
        let d_emb = model.map_or(256, |m| m.config.d_in_emb);
        let e_256 = match model {
            Some(m) => extract_embedding_for_model_config(&synthetic_percept, &m.config),
            None => extract_embedding_for_model(&synthetic_percept, d_emb),
        };
        let h_dim = model.map_or(DEFAULT_H_DIM, |m| m.config.h_dim);
        let h_prev = self
            .place_memory
            .get(&percept.place)
            .filter(|v| v.len() == h_dim)
            .cloned()
            .unwrap_or_else(|| vec![0.0_f32; h_dim]);
        let h_actor_prev = model.and_then(|m| {
            if m.config.h_actor_dim > 0 {
                Some(self.get_actor_memory(
                    &percept.place,
                    &percept.audience,
                    &percept.actor,
                    m.config.h_actor_dim,
                ))
            } else {
                None
            }
        });
        let adapt_cfg = config.effective_adapt_config();
        let decayed_adapt = self
            .place_adapt
            .get(&percept.place)
            .map(|st| st.decayed_at(percept.timestamp_ms, &adapt_cfg));

        decide_gate_with_actor(
            self.draw_key(percept.id),
            config,
            model,
            &e_256,
            &x_num,
            &h_prev,
            h_actor_prev.as_deref(),
            decayed_adapt.as_ref(),
            commitments,
        )
    }

    /// Computes a non-waking recurrent memory step (`h_next`) for a `SelfCaused` percept (`C-9`)
    /// when a neural model is loaded, returning `None` under neutral fallback (`model = None`).
    #[must_use]
    pub fn step_self_caused_neural(
        &self,
        percept: &EventRecord,
        model: Option<&NeuralModel>,
    ) -> Option<DecisionTrace> {
        let m = model?;
        let (embeddings, peer_expertise_margin) = match &percept.detail {
            Some(EventDetail::PerceptMeta {
                embeddings,
                peer_expertise_margin,
                ..
            }) => (embeddings.as_slice(), *peer_expertise_margin),
            _ => (&[][..], None),
        };
        let mut synthetic_percept = Percept::minimal(
            percept.actor.clone(),
            percept.place.clone(),
            percept.audience.clone(),
            percept.timestamp_ms,
            percept.payload.clone(),
        );
        synthetic_percept.taint = percept.taint;
        synthetic_percept.origin_actor = Some(percept.origin_actor.clone());
        synthetic_percept.embeddings = embeddings.to_vec();
        synthetic_percept.f_modal = percept.numeric_features.f_modal;
        synthetic_percept.dialogue_act_gap = percept.numeric_features.dialogue_act_gap;
        synthetic_percept.peer_expertise_margin = peer_expertise_margin;

        let x_num = extract_features_v3_from_state(self, &synthetic_percept, percept.timestamp_ms, 0);
        let e_256 = extract_embedding_for_model_config(&synthetic_percept, &m.config);
        let h_dim = m.config.h_dim;
        let h_prev = self
            .place_memory
            .get(&percept.place)
            .filter(|v| v.len() == h_dim)
            .cloned()
            .unwrap_or_else(|| vec![0.0_f32; h_dim]);
        let h_actor_prev = if m.config.h_actor_dim > 0 {
            Some(self.get_actor_memory(
                &percept.place,
                &percept.audience,
                &percept.actor,
                m.config.h_actor_dim,
            ))
        } else {
            None
        };

        let neural =
            forward_step_with_actor(Some(m), &e_256, &x_num, &h_prev, h_actor_prev.as_deref(), None)
                .ok()?;
        Some(DecisionTrace {
            neural,
            model_blake3: Some(m.blake3),
            feature_schema_version: m.config.feature_schema_version,
            online_adaptation_applied: false,
            commitment_bypass: false,
            self_caused: true,
            draw: 0.0,
            probability: 0.0,
            outcome: DecisionOutcome::Processed,
            reason: DecisionReason::SelfCaused,
        })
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
            EventKind::Percept => {
                if record.id.as_u64() != 0 {
                    self.event_authors.insert(record.id, record.actor.clone());
                }
                self.last_global_activity_ms = Some(
                    self.last_global_activity_ms
                        .map_or(record.timestamp_ms, |p| p.max(record.timestamp_ms)),
                );
                self.unconsolidated_count = self.unconsolidated_count.saturating_add(1);
            }
            EventKind::Decision => {
                if let Some(EventDetail::Decision {
                    target_event_id,
                    outcome,
                    reason,
                    trace: Some(tr),
                    ..
                }) = &record.detail
                {
                    if (!matches!(outcome, DecisionOutcome::DoorBlocked | DecisionOutcome::Processed)
                        || *reason == Some(DecisionReason::SelfCaused))
                        && !tr.neural.h_next.is_empty()
                        && tr.neural.h_next.iter().all(|v| v.is_finite())
                    {
                        self.place_memory
                            .insert(record.place.clone(), tr.neural.h_next.clone());
                    }
                    if (!matches!(outcome, DecisionOutcome::DoorBlocked | DecisionOutcome::Processed)
                        || *reason == Some(DecisionReason::SelfCaused))
                        && !tr.neural.h_actor_next.is_empty()
                        && tr.neural.h_actor_next.iter().all(|v| v.is_finite())
                        && let Some(sender) = self.event_authors.get(target_event_id).cloned()
                    {
                        self.upsert_actor_memory(
                            &record.place,
                            &record.audience,
                            &sender,
                            tr.neural.h_actor_next.clone(),
                            record.timestamp_ms,
                        );
                    }
                    if !tr.neural.is_neutral_fallback
                        && (tr.neural.p_verify.is_some() || tr.neural.p_uncertainty.is_some())
                    {
                        self.decision_neural_hints.insert(
                            *target_event_id,
                            (tr.neural.p_verify, tr.neural.p_uncertainty),
                        );
                    }
                    if !tr.neural.is_neutral_fallback {
                        let repair_context_ids = if tr
                            .neural
                            .p_user_correction
                            .is_some_and(|p| p.is_finite() && p >= USER_CORRECTION_REPAIR_THRESHOLD)
                            && let Some(sender) = self.event_authors.get(target_event_id).cloned()
                            && sender != self.soul_actor_id
                        {
                            self.find_recent_repair_context_ids(
                                &record.place,
                                &record.audience,
                                &sender,
                                record.timestamp_ms,
                                Some(*target_event_id),
                            )
                        } else {
                            Vec::new()
                        };
                        if tr.neural.compute_tier.is_some() || !repair_context_ids.is_empty() {
                            self.decision_v22_hints.insert(
                                *target_event_id,
                                DecisionV22Hints {
                                    compute_tier: tr.neural.compute_tier,
                                    repair_context_ids,
                                },
                            );
                        }
                    }
                }
            }
            EventKind::Action => {
                if let Some(EventDetail::Action {
                    action_id,
                    capability_id,
                    ..
                }) = &record.detail
                {
                    self.in_flight_actions.insert(
                        action_id.clone(),
                        InFlightAction {
                            action_id: action_id.clone(),
                            capability_id: capability_id.clone(),
                            places: vec![record.place.clone()],
                            dispatched_at_ms: record.timestamp_ms,
                            event_id: record.id,
                        },
                    );
                    self.next_action_seq = self.next_action_seq.saturating_add(1).max(1);
                    if capability_id.as_str() != "memory.recall" {
                        let count = self
                            .consecutive_automated_turns_by_place
                            .entry(record.place.clone())
                            .or_insert(0);
                        *count = count.saturating_add(1);
                    }
                }
                if record.id.as_u64() != 0 {
                    self.event_authors
                        .insert(record.id, self.soul_actor_id.clone());
                    self.active_chains.insert(record.id);
                }
                for &cid in &record.caused_by {
                    self.active_chains.insert(cid);
                }
                self.place_presence
                    .entry(record.place.clone())
                    .or_default()
                    .record(record.timestamp_ms);
                self.record_talk_turn(&record.place, record.timestamp_ms, true);
                for recipient in record
                    .audience
                    .members
                    .iter()
                    .filter(|a| *a != &self.soul_actor_id)
                {
                    self.actor_exchanges
                        .entry(recipient.clone())
                        .or_default()
                        .record(record.timestamp_ms);
                }
            }
            EventKind::Receipt => {
                if let Some(EventDetail::Receipt {
                    action_id,
                    capability_id,
                    outcome,
                    termination_reason,
                    progress,
                    delivered_units,
                    h_act,
                }) = &record.detail
                {
                    // A refusal recorded by the core itself (door or guard) has no `Action`
                    // event, so the id it used must still be consumed: otherwise the next real
                    // action is allocated the same id and its receipt is a duplicate.
                    if !self.in_flight_actions.contains_key(action_id)
                        && let Some(n) = action_id
                            .as_str()
                            .strip_prefix("act-")
                            .and_then(|n| n.parse::<u64>().ok())
                    {
                        self.next_action_seq = self.next_action_seq.max(n.saturating_add(1));
                    }
                    let receipt = Receipt {
                        action_id: action_id.clone(),
                        capability_id: capability_id.clone(),
                        outcome: *outcome,
                        reason_code: None,
                        detail: None,
                        termination_reason: *termination_reason,
                        progress: *progress,
                        delivered_units: *delivered_units,
                        h_act: h_act.clone(),
                        timestamp_ms: record.timestamp_ms,
                    };
                    if *outcome == ReceiptOutcome::Held {
                        self.in_flight_actions.remove(action_id);
                        self.pending_approvals.insert(
                            action_id.clone(),
                            PendingApprovalEntry {
                                action_id: action_id.clone(),
                                capability_id: capability_id.clone(),
                                h_act: h_act.clone(),
                                held_at_ms: record.timestamp_ms,
                            },
                        );
                        self.push_receipt_cue(format!(
                            "held:{}:{}",
                            capability_id.as_str(),
                            action_id.as_str()
                        ));
                    } else {
                        let latency_ms = self.in_flight_actions.get(action_id).map(|inflight| {
                            record
                                .timestamp_ms
                                .as_millis()
                                .saturating_sub(inflight.dispatched_at_ms.as_millis())
                        });
                        if let Some(elapsed) = latency_ms {
                            if *outcome == ReceiptOutcome::Done {
                                self.reliability_alpha += 1.0;
                                self.latency_samples_ms.push(elapsed);
                                if self.latency_samples_ms.len() > 64 {
                                    let drain = self.latency_samples_ms.len() - 64;
                                    self.latency_samples_ms.drain(0..drain);
                                }
                            } else if *outcome == ReceiptOutcome::Refused {
                                self.reliability_beta += 1.0;
                                let detail_snippet = String::from_utf8_lossy(record.payload.as_bytes());
                                let trimmed = detail_snippet.trim();
                                let cue = if trimmed.is_empty() {
                                    format!("refused:{}:{}", capability_id.as_str(), action_id.as_str())
                                } else {
                                    let capped: String = trimmed.chars().take(240).collect();
                                    format!(
                                        "refused:{}:{}:{}",
                                        capability_id.as_str(),
                                        action_id.as_str(),
                                        capped
                                    )
                                };
                                self.push_receipt_cue(cue);
                            } else if *outcome == ReceiptOutcome::Failed {
                                let non_fault = matches!(
                                    termination_reason,
                                    Some(
                                        TerminationReason::PreemptedExternal
                                            | TerminationReason::CanceledByCore
                                    )
                                );
                                if !non_fault {
                                    self.reliability_beta += 1.0;
                                    let detail_snippet =
                                        String::from_utf8_lossy(record.payload.as_bytes());
                                    let trimmed = detail_snippet.trim();
                                    if !trimmed.is_empty() {
                                        let capped: String = trimmed.chars().take(240).collect();
                                        self.push_receipt_cue(format!(
                                            "failed:{}:{}:{}",
                                            capability_id.as_str(),
                                            action_id.as_str(),
                                            capped
                                        ));
                                    }
                                }
                            }
                        }
                        // Core/Valve guard refusals (actor `core`) never reached a body, so they
                        // say nothing about the capability's health and must not degrade it.
                        let gate_refusal = record.actor.as_str() == "core";
                        if !self.terminal_receipts.contains_key(action_id) {
                            let status_changed = !gate_refusal
                                && self.ledger.record_capability_receipt(
                                    capability_id.clone(),
                                    *outcome,
                                    *termination_reason,
                                    latency_ms,
                                    record.timestamp_ms,
                                );
                            if status_changed {
                                self.recalibration_pending = true;
                            }
                            if let Some(&proc_id) = self.procedure_links.get(action_id) {
                                self.skill_book.monitor_procedure_outcome(
                                    proc_id,
                                    *outcome,
                                    *termination_reason,
                                    record.timestamp_ms,
                                );
                                if let Some(tp) = self.skill_book.procedures.get(&proc_id) {
                                    self.procedures.insert(proc_id, tp.to_context_entry());
                                }
                            }
                            self.in_flight_actions.remove(action_id);
                            self.pending_approvals.remove(action_id);
                            self.terminal_receipts.insert(action_id.clone(), receipt);
                        }
                    }
                }
            }
            EventKind::ExpectationOpened => match &record.detail {
                Some(EventDetail::ExpectationOpened {
                    expectation_id,
                    target_event_id,
                    kind: ExpectKind::Wait,
                    place,
                    sender,
                    medium,
                    due_ms,
                    ..
                }) => {
                    self.open_waits.insert(
                        *expectation_id,
                        OpenWait {
                            expectation_id: *expectation_id,
                            target_event_id: *target_event_id,
                            place: place.clone(),
                            sender: sender.clone(),
                            medium: medium.clone(),
                            audience: record.audience.clone(),
                            opened_at_ms: record.timestamp_ms,
                            due_ms: *due_ms,
                        },
                    );
                }
                Some(EventDetail::ExpectationRecordOpened {
                    expectation_id,
                    origin_event_id,
                    target_event_id,
                    kind,
                    places,
                    people,
                    domain,
                    condition,
                    condition_embeddings,
                    due_ms,
                    expiry_ms,
                    recurrence,
                    promise_meta,
                    urgency_weight,
                    action_id,
                    capability_id,
                    channel,
                    lat_min_ms,
                    lat_max_ms,
                    delta_pred,
                    sigma_channel,
                    correlation_id,
                    declared_sensor,
                    act_embeddings,
                    expected_reply_embeddings,
                    is_judged_silence,
                    silence_propensity,
                    silence_sender,
                    stakes,
                    medium,
                    about_ids,
                    accept_done_receipt,
                    expected_latency_ms,
                }) => {
                    let effect_spec = if *kind == ExpectKind::Effect {
                        Some(EffectPredictionSpec {
                            action_id: action_id.clone().unwrap_or_else(|| ActionId::new("")),
                            capability_id: capability_id
                                .clone()
                                .unwrap_or_else(|| CapabilityId::new("")),
                            channel: channel.clone().unwrap_or_else(|| ChannelId::new("default")),
                            lat_min_ms: *lat_min_ms,
                            lat_max_ms: *lat_max_ms,
                            delta_pred: delta_pred.unwrap_or(0.0),
                            sigma_channel: sigma_channel.unwrap_or(0.0),
                            correlation_id: correlation_id.clone(),
                            declared_sensor: *declared_sensor,
                        })
                    } else {
                        None
                    };
                    let response_spec = if *kind == ExpectKind::Response {
                        Some(ResponsePredictionSpec {
                            action_id: action_id.clone(),
                            medium: medium.clone().unwrap_or_else(|| ChannelId::new("chat")),
                            addressees: people.clone(),
                            accept_done_receipt: *accept_done_receipt,
                            act_embeddings: act_embeddings.clone(),
                            expected_reply_embeddings: expected_reply_embeddings.clone(),
                            is_judged_silence: *is_judged_silence,
                            silence_sample_propensity: *silence_propensity,
                            silence_sender: silence_sender.clone(),
                            awaiting_reask_classify: false,
                            pending_reask_event_id: None,
                            stakes: *stakes,
                            expected_latency_ms: *expected_latency_ms,
                        })
                    } else {
                        None
                    };
                    let monitor_spec = if *kind == ExpectKind::Monitor {
                        Some(MonitorState::default())
                    } else {
                        None
                    };
                    let rec = ExpectationRecord {
                        expectation_id: *expectation_id,
                        origin_event_id: *origin_event_id,
                        target_event_id: *target_event_id,
                        kind: *kind,
                        state: ExpectationLifecycleState::Open,
                        version: 1,
                        places: places.clone(),
                        people: people.clone(),
                        audience: record.audience.clone(),
                        domain: domain.clone(),
                        condition: condition.clone(),
                        condition_embeddings: condition_embeddings.clone(),
                        about_ids: about_ids.clone(),
                        created_at_ms: record.timestamp_ms,
                        updated_at_ms: record.timestamp_ms,
                        due_ms: *due_ms,
                        expiry_ms: *expiry_ms,
                        recurrence: recurrence.clone(),
                        promise_meta: promise_meta.clone(),
                        urgency_weight: *urgency_weight,
                        is_overdue: *due_ms <= record.timestamp_ms && *kind == ExpectKind::Promise,
                        due_woken: false,
                        retry_count: 0,
                        next_retry_at_ms: None,
                        retry_action: None,
                        last_action_id: action_id.clone(),
                        last_capability_id: capability_id.clone(),
                        last_h_act: None,
                        delivered_units: None,
                        termination_reason: None,
                        approval_prompt_emitted: false,
                        effect_spec,
                        response_spec,
                        monitor_spec,
                        goal_chain_ids: if *kind == ExpectKind::Goal {
                            let mut ids = vec![*expectation_id, *target_event_id];
                            for &aid in about_ids {
                                if !ids.contains(&aid) {
                                    ids.push(aid);
                                }
                            }
                            ids
                        } else {
                            Vec::new()
                        },
                        linked_action_ids: action_id.iter().cloned().collect(),
                        linked_expectation_id: None,
                    };
                    let id = *expectation_id;
                    self.expectation_book.expectations.insert(id, rec);
                    self.sync_expectation_entry(id);
                }
                _ => {}
            },
            EventKind::ExpectationChanged => match &record.detail {
                Some(EventDetail::ExpectationTransition {
                    expectation_id,
                    action_id,
                    h_act,
                    to_state,
                    ..
                }) => {
                    if let Some(aid) = action_id
                        && matches!(
                            to_state,
                            ExpectationLifecycleState::Approved
                                | ExpectationLifecycleState::Rejected
                                | ExpectationLifecycleState::Cancelled
                                | ExpectationLifecycleState::Expired
                        )
                    {
                        self.pending_approvals.remove(aid);
                    }
                    if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                        exp.state = *to_state;
                        exp.updated_at_ms = record.timestamp_ms;
                        if let Some(aid) = action_id {
                            exp.last_action_id = Some(aid.clone());
                        }
                        if let Some(h) = h_act {
                            exp.last_h_act = Some(h.clone());
                        }
                        if *to_state == ExpectationLifecycleState::PendingApproval {
                            exp.kind = ExpectKind::PendingApproval;
                            exp.approval_prompt_emitted = true;
                            exp.next_retry_at_ms = None;
                        }
                        if is_terminal_state(*to_state) {
                            exp.next_retry_at_ms = None;
                            exp.retry_action = None;
                            if exp.kind == ExpectKind::Response
                                && let Some(rs) = &exp.response_spec
                            {
                                let elapsed =
                                    record.timestamp_ms.saturating_sub_ms(exp.created_at_ms);
                                let place = exp
                                    .places
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| record.place.clone());
                                match to_state {
                                    ExpectationLifecycleState::Answered => {
                                        self.expectation_book.response_latency.observe_response(
                                            &place,
                                            &rs.medium,
                                            elapsed,
                                            DEFAULT_LATENCY_DECAY_RHO,
                                        );
                                    }
                                    ExpectationLifecycleState::Expired
                                    | ExpectationLifecycleState::Failed => {
                                        self.expectation_book.response_latency.observe_censored(
                                            &place,
                                            &rs.medium,
                                            elapsed,
                                            DEFAULT_LATENCY_DECAY_RHO,
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    self.sync_expectation_entry(*expectation_id);

                    if is_terminal_state(*to_state) {
                        self.open_promises.remove(expectation_id);
                        self.open_waits.remove(expectation_id);
                    }
                }
                Some(EventDetail::ExpectationRevised {
                    expectation_id,
                    new_version,
                    condition,
                    due_ms,
                    expiry_ms,
                    places,
                    people,
                    domain,
                    ..
                }) => {
                    if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                        exp.version = *new_version;
                        exp.updated_at_ms = record.timestamp_ms;
                        if let Some(cond) = condition {
                            exp.condition = cond.clone();
                        }
                        if let Some(due) = due_ms {
                            exp.due_ms = *due;
                            exp.due_woken = false;
                            exp.is_overdue = *due <= record.timestamp_ms;
                        }
                        if let Some(expiry) = expiry_ms {
                            exp.expiry_ms = *expiry;
                        }
                        if !places.is_empty() {
                            exp.places = places.clone();
                        }
                        if !people.is_empty() {
                            exp.people = people.clone();
                        }
                        if domain.is_some() {
                            exp.domain = domain.clone();
                        }
                    }
                    self.sync_expectation_entry(*expectation_id);
                }
                Some(EventDetail::ExpectationRetryScheduled {
                    expectation_id,
                    action_id,
                    retry_count,
                    next_retry_at_ms,
                }) => {
                    if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                        exp.last_action_id = Some(action_id.clone());
                        exp.retry_count = *retry_count;
                        exp.next_retry_at_ms = Some(*next_retry_at_ms);
                        exp.updated_at_ms = record.timestamp_ms;
                    }
                }
                Some(EventDetail::MonitorFired {
                    expectation_id,
                    fired_at_ms,
                    next_due_ms,
                    coalesced,
                    skipped_slots,
                }) => {
                    if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                        exp.due_ms = *next_due_ms;
                        exp.updated_at_ms = record.timestamp_ms;
                        let ms = exp.monitor_spec.get_or_insert_with(MonitorState::default);
                        if *coalesced || *skipped_slots == 0 {
                            ms.last_fired_ms = Some(*fired_at_ms);
                            if *coalesced {
                                ms.catchup_fired_count = ms.catchup_fired_count.saturating_add(1);
                            }
                        }
                        ms.skipped_slots = ms.skipped_slots.saturating_add(*skipped_slots);
                    }
                    self.sync_expectation_entry(*expectation_id);
                }
                Some(EventDetail::ExpectationLinked {
                    expectation_id,
                    linked_event_id,
                    action_id,
                }) => {
                    if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                        if !exp.goal_chain_ids.contains(linked_event_id) {
                            exp.goal_chain_ids.push(*linked_event_id);
                        }
                        if let Some(aid) = action_id
                            && !exp.linked_action_ids.contains(aid)
                        {
                            exp.linked_action_ids.push(aid.clone());
                        }
                    }
                }
                _ => {}
            },
            EventKind::MemoryUsed => {
                let mut used = BTreeSet::new();
                for &cid in &record.caused_by {
                    used.insert(cid);
                }
                if let Some(EventDetail::MemoryUsed { used_ids }) = &record.detail {
                    for &uid in used_ids {
                        used.insert(uid);
                    }
                }
                for uid in used {
                    if let Some(entry) = self.memory_entries.get_mut(&uid) {
                        entry.activation.record(record.timestamp_ms);
                    }
                    for cand in &mut self.memory_candidates {
                        if cand.event_id == uid {
                            cand.activation.record(record.timestamp_ms);
                        }
                    }
                }
            }
            EventKind::DoorVerdict => {
                if let Some(EventDetail::DeclassGranted { signed_token }) = &record.detail
                    && !self
                        .logged_declass_tokens
                        .iter()
                        .any(|t| t.payload.token_id == signed_token.payload.token_id)
                {
                    self.logged_declass_tokens.push(signed_token.clone());
                } else if matches!(
                    &record.detail,
                    Some(EventDetail::SelfCardRecalibrated { .. })
                ) {
                    self.ledger.mark_recalibrated(record.timestamp_ms);
                    self.recalibration_pending = false;
                }
            }
            EventKind::VectorReleased => {
                for &cid in &record.caused_by {
                    if let Some(entry) = self.memory_entries.get_mut(&cid) {
                        entry.embeddings.clear();
                    }
                    self.memory_candidates.retain(|c| c.event_id != cid);
                }
                if let Some(EventDetail::Verdict {
                    target_event_id, ..
                }) = &record.detail
                {
                    if let Some(entry) = self.memory_entries.get_mut(target_event_id) {
                        entry.embeddings.clear();
                    }
                    self.memory_candidates
                        .retain(|c| &c.event_id != target_event_id);
                }
                if let Some(EventDetail::VectorReleased { event_id, .. }) = &record.detail {
                    if let Some(entry) = self.memory_entries.get_mut(event_id) {
                        entry.embeddings.clear();
                    }
                    self.memory_candidates.retain(|c| &c.event_id != event_id);
                }
            }
            EventKind::Verdict => match &record.detail {
                Some(EventDetail::ConditionVerdict {
                    expectation_id,
                    target_event_id,
                    similarity,
                    met,
                    ..
                }) => {
                    self.expectation_book.wake_gate.record_verdict(
                        *target_event_id,
                        *expectation_id,
                        *similarity,
                        *met,
                    );
                    self.expectation_book
                        .pending_classify
                        .remove(target_event_id);
                }
                Some(EventDetail::CalibrationRecorded { conf_0_20, correct }) => {
                    self.ledger.record_calibration_outcome(*conf_0_20, *correct);
                    self.calibration_samples = self.ledger.calibration.samples;
                    self.calibration_brier_sum = self.ledger.calibration.brier_sum;
                }
                Some(EventDetail::BudgetUpdated { used, limit }) => {
                    self.daily_budget_used = *used;
                    self.daily_budget_limit = *limit;
                    if self.ledger.update_budget(*used, *limit) {
                        self.recalibration_pending = true;
                    }
                }
                Some(EventDetail::AdaptFeedbackApplied {
                    place,
                    arm,
                    reward,
                    is_delayed_one_sided,
                    context_hint,
                    source_taint,
                }) => {
                    let adapt_cfg = self.effective_adapt_config();
                    if adapt_cfg.online_adaptation
                        && !(*source_taint == Taint::Untrusted
                            && (*reward < 0.0 || *is_delayed_one_sided))
                    {
                        let st = self.place_adapt.entry(place.clone()).or_default();
                        st.record_feedback_at(
                            AdaptFeedback {
                                arm: *arm,
                                reward: *reward,
                                is_delayed_one_sided: *is_delayed_one_sided,
                                context_hint: *context_hint,
                            },
                            &adapt_cfg,
                            Some(record.timestamp_ms),
                            *source_taint,
                        );
                    }
                }
                Some(EventDetail::SynapticFeedbackApplied {
                    place,
                    arm,
                    reward,
                    is_delayed_one_sided,
                    context_features,
                    context_hint,
                    source_taint,
                }) => {
                    let adapt_cfg = self.effective_adapt_config();
                    if adapt_cfg.online_adaptation
                        && !(*source_taint == Taint::Untrusted
                            && (*reward < 0.0 || *is_delayed_one_sided))
                    {
                        let st = self.place_adapt.entry(place.clone()).or_default();
                        st.record_synaptic_feedback_at(
                            *arm,
                            *reward,
                            *is_delayed_one_sided,
                            context_features,
                            *context_hint,
                            &adapt_cfg,
                            Some(record.timestamp_ms),
                            *source_taint,
                        );
                    }
                }
                _ => {}
            },
            EventKind::BodyState => {
                if let Some(EventDetail::BodyCapabilities {
                    body_id,
                    status,
                    capabilities,
                }) = &record.detail
                {
                    self.body_states.insert(body_id.clone(), *status);
                    for cap in capabilities {
                        let merged_desc = match self.capability_descriptors.get_mut(&cap.id) {
                            Some(existing) => {
                                merge_capability_descriptor(existing, cap);
                                existing.clone()
                            }
                            None => {
                                let mut fresh = cap.clone();
                                fresh.places.sort();
                                fresh.places.dedup();
                                self.capability_descriptors
                                    .insert(cap.id.clone(), fresh.clone());
                                fresh
                            }
                        };
                        let pin_static = merged_desc.flags.pin_static_core;
                        self.capability_catalog
                            .entry(cap.id.clone())
                            .and_modify(|e| {
                                e.descriptor = merged_desc.clone();
                                e.active = true;
                                if pin_static {
                                    e.is_static_core = true;
                                    e.owner_signed = true;
                                }
                            })
                            .or_insert_with(|| CapabilityCatalogEntry {
                                descriptor: merged_desc,
                                is_static_core: pin_static,
                                owner_signed: pin_static,
                                active: true,
                                audience: Audience::default(),
                                embedding: None,
                            });
                    }
                    let retired_ids = self.skill_book.invalidate_procedures_on_schema_change(
                        Some(body_id),
                        &self.capability_catalog,
                        record.timestamp_ms,
                    );
                    for pid in retired_ids {
                        if let Some(tp) = self.skill_book.procedures.get(&pid) {
                            self.procedures.insert(pid, tp.to_context_entry());
                        }
                    }
                    self.recalibration_pending = true;
                } else if let Ok(status) = snapshot::parse_body_status(record.payload.as_bytes()) {
                    let body_id = BodyId::new(record.actor.as_str());
                    self.body_states.insert(body_id, status);
                    self.recalibration_pending = true;
                }
            }
            EventKind::ActorFacts => {
                if let Ok(entry) = snapshot::decode_actor_facts(record.payload.as_bytes()) {
                    self.belief_book.set_actor_prior(
                        record.actor.clone(),
                        entry.alpha_0,
                        entry.beta_0,
                    );
                    self.ledger.set_actor_facts(
                        record.actor.clone(),
                        entry.alpha_0,
                        entry.beta_0,
                        entry.trusted_origin,
                    );
                    self.actor_facts.insert(record.actor.clone(), entry);
                }
            }
            EventKind::BeliefChanged => {
                if let Some(EventDetail::BeliefChanged {
                    belief_id,
                    claim_key,
                    requested_basis,
                    basis,
                    basis_downgraded,
                    source_actor,
                    domain,
                    source_event_ids,
                    taint,
                    valid_from_ms,
                    valid_to_ms,
                    replaced_by,
                    alpha_0,
                    beta_0,
                    is_mind_inference,
                }) = &record.detail
                {
                    let log_entry = BeliefLogEntry::BeliefRecorded {
                        event_id: if belief_id.as_u64() != 0 {
                            *belief_id
                        } else {
                            record.id
                        },
                        timestamp_ms: record.timestamp_ms,
                        seq: record.seq,
                        claim_key: claim_key.clone(),
                        requested_basis: *requested_basis,
                        basis: *basis,
                        basis_downgraded: *basis_downgraded,
                        source_actor: source_actor.clone(),
                        domain: domain.clone(),
                        audience: record.audience.clone(),
                        source_event_ids: source_event_ids.clone(),
                        taint: *taint,
                        valid_from_ms: *valid_from_ms,
                        valid_to_ms: *valid_to_ms,
                        replaced_by: *replaced_by,
                        alpha_0: *alpha_0,
                        beta_0: *beta_0,
                        is_mind_inference: *is_mind_inference,
                    };
                    self.belief_book.apply_log_entry(log_entry, true);
                    if let Some(src) = source_actor
                        && *basis == MemoryBasis::Told
                        && src != &self.soul_actor_id
                    {
                        let eid = if belief_id.as_u64() != 0 {
                            *belief_id
                        } else {
                            record.id
                        };
                        self.ledger.record_told_claim(
                            src,
                            eid,
                            claim_key.clone(),
                            record.timestamp_ms,
                        );
                    }
                }
            }
            EventKind::Evidence => {
                if let Some(EventDetail::Evidence {
                    target_id,
                    source_actor,
                    domain,
                    positive,
                    negative,
                    is_convention,
                    place,
                    pattern_id,
                    cited_ids,
                }) = &record.detail
                {
                    let targets: Vec<EventId> = if cited_ids.is_empty() {
                        vec![*target_id]
                    } else {
                        cited_ids.clone()
                    };
                    for tid in targets {
                        let log_entry = BeliefLogEntry::EvidenceApplied {
                            event_id: record.id,
                            timestamp_ms: record.timestamp_ms,
                            seq: record.seq,
                            target_id: tid,
                            source_actor: source_actor.clone(),
                            domain: domain.clone(),
                            positive: *positive,
                            negative: *negative,
                            is_convention: *is_convention,
                            place: place.clone(),
                            pattern_id: pattern_id.clone(),
                        };
                        self.belief_book.apply_log_entry(log_entry, true);
                        if !*is_convention
                            && let Some(b) = self.belief_book.beliefs.get(&tid)
                            && let Some(orig_src) = &b.source_actor
                            && orig_src != &self.soul_actor_id
                        {
                            if *positive > *negative {
                                self.ledger.resolve_told_claim(
                                    orig_src,
                                    tid,
                                    &b.claim_key,
                                    true,
                                    record.timestamp_ms,
                                );
                            } else if *negative > *positive {
                                self.ledger.resolve_told_claim(
                                    orig_src,
                                    tid,
                                    &b.claim_key,
                                    false,
                                    record.timestamp_ms,
                                );
                            }
                        }
                    }
                }
            }
            EventKind::EpisodeClosed => {
                if let Some(EventDetail::EpisodeClosed {
                    episode_id,
                    state_label,
                    gist_id,
                    superseded_gist_id,
                    ..
                }) = &record.detail
                {
                    if let Some(old_gist) = superseded_gist_id
                        && let Some(new_gist) = gist_id
                    {
                        self.supersede_memory(*old_gist, *new_gist);
                    }
                    if let Some(parsed) = EpisodeState::parse(state_label) {
                        if let Some(ep) = self.episode_book.episodes.get_mut(episode_id) {
                            ep.state = parsed;
                        }
                        if matches!(parsed, EpisodeState::Provisional | EpisodeState::Sealed)
                            && let Some(gid) = gist_id
                        {
                            self.episode_book
                                .mark_episode_consolidated(*episode_id, *gid);
                        }
                    }
                    self.unconsolidated_count = self.episode_book.unconsolidated_events.len();
                }
            }
            EventKind::IdentityChanged => {
                if let Ok(signed) = snapshot::decode_identity_payload(record.payload.as_bytes()) {
                    self.identity_anchor = Some(IdentityAnchor::from_owner_signed(&signed));
                    self.identity = Some(signed);
                }
            }
            EventKind::SleepRun => match &record.detail {
                Some(EventDetail::SleepRun {
                    completed: false, ..
                }) => {
                    self.last_sleep_seq = record.seq;
                }
                _ => {
                    self.pending_sleep_run = None;
                    self.last_sleep_ms = Some(record.timestamp_ms);
                    self.last_sleep_seq = record.seq;
                    self.anchor_check_pending_post_sleep = true;
                    self.unconsolidated_count = self.episode_book.unconsolidated_events.len();
                }
            },
            EventKind::HardForget => {
                if let Some(EventDetail::HardForget {
                    target_event_ids,
                    target_actor_ids,
                    epoch,
                    ..
                }) = &record.detail
                {
                    let next_epoch = (*epoch).max(self.epoch.saturating_add(1));
                    self.epoch = next_epoch;

                    let mut tainted_places = BTreeSet::new();
                    for ev in target_event_ids {
                        if let Some(mem) = self.memory_entries.get(ev) {
                            tainted_places.insert(mem.place.clone());
                        }
                        self.unconsumed_inputs.remove(ev);
                        self.event_authors.remove(ev);
                        self.active_chains.remove(ev);
                        self.open_promises.remove(ev);
                        self.open_waits
                            .retain(|exp_id, w| exp_id != ev && &w.target_event_id != ev);
                        self.memory_entries.remove(ev);
                        self.active_wake_snapshots.remove(ev);
                        self.auto_recall_states.remove(ev);
                        self.decision_neural_hints.remove(ev);
                        self.decision_v22_hints.remove(ev);
                        self.procedures.remove(ev);
                    }
                    for hints in self.decision_v22_hints.values_mut() {
                        hints
                            .repair_context_ids
                            .retain(|id| !target_event_ids.contains(id));
                    }
                    for (place, hist) in &self.place_history {
                        if hist.iter().any(|h| {
                            target_event_ids.contains(&h.event_id)
                                || target_actor_ids.contains(&h.actor)
                                || target_actor_ids.iter().any(|a| h.audience.contains(a))
                        }) {
                            tainted_places.insert(place.clone());
                        }
                    }
                    for place in &tainted_places {
                        self.place_memory.remove(place);
                        self.place_adapt.remove(place);
                        self.consecutive_automated_turns_by_place.remove(place);
                    }
                    self.actor_memory.retain(|(place, _, actor), _| {
                        !tainted_places.contains(place) && !target_actor_ids.contains(actor)
                    });

                    self.memory_candidates
                        .retain(|m| !target_event_ids.contains(&m.event_id));
                    self.expectation_cues.retain(|c| {
                        c.expectation_id
                            .is_none_or(|eid| !target_event_ids.contains(&eid))
                    });
                    for tok in &mut self.logged_declass_tokens {
                        tok.payload
                            .scope
                            .retain(|id| !target_event_ids.contains(id));
                    }
                    self.logged_declass_tokens
                        .retain(|tok| !tok.payload.scope.is_empty());

                    for actor in target_actor_ids {
                        self.actor_facts.remove(actor);
                        self.actor_exchanges.remove(actor);
                        self.open_waits.retain(|_, w| &w.sender != actor);
                        self.memory_entries.retain(|_, m| {
                            &m.actor != actor
                                && m.origin_actor.actor_id() != actor
                                && !m.audience.contains(actor)
                        });
                        for set in self.place_participants.values_mut() {
                            set.remove(actor);
                        }
                        for hist in self.place_history.values_mut() {
                            hist.retain(|h| &h.actor != actor && !h.audience.contains(actor));
                        }
                        self.memory_candidates
                            .retain(|m| !m.audience.contains(actor));
                        self.expectation_cues.retain(|c| {
                            c.counterparty.as_ref() != Some(actor) && !c.audience.contains(actor)
                        });
                        self.skill_book.remove_actor(actor);
                        self.ledger.remove_actor(actor);
                    }
                    for entry in self.memory_entries.values_mut() {
                        if entry.erased
                            || entry
                                .source_ids
                                .iter()
                                .any(|sid| target_event_ids.contains(sid))
                        {
                            entry.embeddings.clear();
                        }
                    }
                    self.memory_candidates.retain(|c| {
                        self.memory_entries
                            .get(&c.event_id)
                            .is_some_and(|e| !e.erased && !e.embeddings.is_empty())
                    });
                    self.expectation_book
                        .forget(target_event_ids, target_actor_ids);
                    self.open_promises = self.expectation_book.promise_summaries();
                    self.procedures
                        .retain(|_, p| !target_actor_ids.iter().any(|a| p.audience.contains(a)));
                    self.skill_book.forget(target_event_ids, target_actor_ids);
                    self.episode_book.forget(target_event_ids, target_actor_ids);
                    self.episode_book
                        .recompute_centroids_from_entries(&self.memory_entries);
                    self.belief_book
                        .recompute_after_forget(target_event_ids, target_actor_ids);
                    self.unconsolidated_count = self.episode_book.unconsolidated_events.len();
                    if let Some(run) = &mut self.pending_sleep_run {
                        run.covered_event_ids
                            .retain(|id| !target_event_ids.contains(id));
                        run.pending_episode_ids
                            .retain(|id| !target_event_ids.contains(id));
                        run.completed_episode_ids
                            .retain(|id| !target_event_ids.contains(id));
                        run.produced_gist_ids
                            .retain(|id| !target_event_ids.contains(id));
                    }
                }
            }
            EventKind::LearningChange => match &record.detail {
                Some(EventDetail::LessonRecorded {
                    lesson_id,
                    pattern,
                    failure_signature,
                    failure_ids,
                    contrastive_success_ids,
                    domain,
                }) => {
                    if !self.skill_book.lessons.contains_key(lesson_id) {
                        let _ = self.skill_book.record_consolidated_lesson(
                            crate::consolidation::RecordLessonParams {
                                lesson_id: Some(*lesson_id),
                                pattern: pattern.clone(),
                                failure_signature: failure_signature.clone(),
                                failure_ids: failure_ids.clone(),
                                contrastive_success_ids: contrastive_success_ids.clone(),
                                domain: domain.clone(),
                                audience: record.audience.clone(),
                                taint: record.taint,
                                now_ms: record.timestamp_ms,
                            },
                        );
                    }
                }
                Some(EventDetail::ProcedureUpdated {
                    procedure_id,
                    name,
                    steps,
                    required_cap_ids,
                    capability_schema_hash,
                    domain,
                    state_code,
                    reason,
                }) => {
                    let parsed_state = ProcedureLifecycleState::from_code(*state_code)
                        .unwrap_or(ProcedureLifecycleState::Active);
                    if let Some(existing) = self.skill_book.procedures.get_mut(procedure_id) {
                        existing.state = parsed_state;
                        if reason.is_some() {
                            existing.retired_reason = reason.clone();
                        }
                        if parsed_state == ProcedureLifecycleState::Retired
                            && existing.retired_at_ms.is_none()
                        {
                            existing.retired_at_ms = Some(record.timestamp_ms);
                        }
                        existing.updated_at_ms = record.timestamp_ms;
                        self.procedures
                            .insert(*procedure_id, existing.to_context_entry());
                    } else {
                        let tp = TrackedProcedure {
                            procedure_id: *procedure_id,
                            name: name.clone(),
                            steps: steps.clone(),
                            required_cap_ids: required_cap_ids.clone(),
                            capability_schema_hash: capability_schema_hash.clone(),
                            domain: domain.clone(),
                            places: Vec::new(),
                            actors: Vec::new(),
                            audience: record.audience.clone(),
                            owner_signed: false,
                            embedding: None,
                            source_goal_id: None,
                            source_event_ids: record.caused_by.clone(),
                            taint: record.taint,
                            state: parsed_state,
                            retired_reason: reason.clone(),
                            retired_at_ms: (parsed_state == ProcedureLifecycleState::Retired)
                                .then_some(record.timestamp_ms),
                            created_at_ms: record.timestamp_ms,
                            updated_at_ms: record.timestamp_ms,
                            alpha: 1.0,
                            beta: 1.0,
                            trial_count: 0,
                            success_count: 0,
                            cusum_baseline_p0: None,
                            cusum_stat: 0.0,
                            warn_count: 0,
                        };
                        self.procedures.insert(*procedure_id, tp.to_context_entry());
                        self.skill_book.procedures.insert(*procedure_id, tp);
                    }
                }
                _ => {}
            },
            EventKind::ConfigLoaded => {
                self.config_loaded_count = self.config_loaded_count.saturating_add(1);
                if let Some(EventDetail::ConfigLoaded { config, .. }) = &record.detail {
                    self.recorded_config = Some((**config).clone());
                    self.sync_config(config);
                }
            }
            _ => {}
        }
    }

    fn record_self_caused_percept(&mut self, percept: &EventRecord) {
        if percept.id.as_u64() != 0 {
            let embeddings = match &percept.detail {
                Some(EventDetail::PerceptMeta { embeddings, .. }) => embeddings.clone(),
                _ => Vec::new(),
            };
            let mut act_trace = ActivationTrace::default();
            act_trace.record(percept.timestamp_ms);
            let entry = MemoryEntry {
                event_id: percept.id,
                source_ids: vec![percept.id],
                is_gist: false,
                timestamp_ms: percept.timestamp_ms,
                place: percept.place.clone(),
                actor: percept.actor.clone(),
                origin_actor: percept.origin_actor.clone(),
                basis: MemoryBasis::SelfCaused,
                taint: percept.taint,
                audience: percept.audience.clone(),
                attachments: percept.attachments.clone(),
                activation: act_trace,
                importance: ImportanceInputs::default(),
                embeddings,
                concepts: Vec::new(),
                superseded_by: None,
                erased: false,
            };
            self.upsert_memory_entry(entry);
        }
    }

    fn apply_completed_percept(
        &mut self,
        percept: &EventRecord,
        trace: Option<&DecisionTrace>,
    ) {
        if let Some(tr) = trace
            && let Some(enc_imp) = tr.neural.p_encode_importance
            && enc_imp.is_finite()
            && let Some(entry) = self.memory_entries.get_mut(&percept.id)
        {
            entry.importance.i_surprise = entry
                .importance
                .i_surprise
                .max(f64::from(enc_imp.clamp(0.0, 1.0)));
        }
        if percept.audience.contains(&self.soul_actor_id) || percept.actor == self.soul_actor_id {
            self.place_presence
                .entry(percept.place.clone())
                .or_default()
                .record(percept.timestamp_ms);
        }

        if percept.actor != self.soul_actor_id && percept.id.as_u64() != 0 {
            self.ledger.record_witnessed(
                &percept.actor,
                percept.id,
                percept.place.clone(),
                percept.timestamp_ms,
            );
        }
        let participants = self
            .place_participants
            .entry(percept.place.clone())
            .or_default();
        participants.insert(percept.actor.clone());
        for member in &percept.audience.members {
            participants.insert(member.clone());
        }

        self.record_talk_turn(
            &percept.place,
            percept.timestamp_ms,
            percept.actor == self.soul_actor_id,
        );
        if self.is_automated_actor(&percept.actor) {
            let count = self
                .consecutive_automated_turns_by_place
                .entry(percept.place.clone())
                .or_insert(0);
            *count = count.saturating_add(1);
        } else {
            self.consecutive_automated_turns_by_place
                .insert(percept.place.clone(), 0);
        }

        let mut deg_by_actor = BTreeMap::new();
        if let Some(ds) = percept.numeric_features.deg_soul {
            deg_by_actor.insert(self.soul_actor_id.clone(), f64::from(ds));
        }
        if percept.actor != self.soul_actor_id {
            self.actor_exchanges
                .entry(percept.actor.clone())
                .or_default()
                .record(percept.timestamp_ms);
        }
        let hist = self.place_history.entry(percept.place.clone()).or_default();
        hist.push(PlaceHistoryEntry {
            event_id: percept.id,
            actor: percept.actor.clone(),
            audience: percept.audience.clone(),
            timestamp_ms: percept.timestamp_ms,
            deg_by_actor,
        });
        if hist.len() > MAX_PLACE_HISTORY_ENTRIES {
            let drain = hist.len() - MAX_PLACE_HISTORY_ENTRIES;
            hist.drain(0..drain);
        }

        let (addressees, named, embeddings, reply_to, peer_expertise_margin) = match &percept.detail
        {
            Some(EventDetail::PerceptMeta {
                addressees,
                named,
                embeddings,
                reply_to,
                peer_expertise_margin,
                ..
            }) => (
                addressees.clone(),
                named.clone(),
                embeddings.clone(),
                *reply_to,
                *peer_expertise_margin,
            ),
            _ => (Vec::new(), Vec::new(), Vec::new(), None, None),
        };

        let adapt_cfg = self.effective_adapt_config();
        if adapt_cfg.online_adaptation
            && percept.taint != Taint::Untrusted
            && let Some(tr) = trace
            && !tr.commitment_bypass
            && !tr.neural.is_neutral_fallback
        {
            let mut syn_percept = Percept::minimal(
                percept.actor.clone(),
                percept.place.clone(),
                percept.audience.clone(),
                percept.timestamp_ms,
                percept.payload.clone(),
            );
            syn_percept.taint = percept.taint;
            syn_percept.origin_actor = Some(percept.origin_actor.clone());
            syn_percept.addressees = addressees;
            syn_percept.named = named;
            syn_percept.reply_to = reply_to;
            syn_percept.embeddings = embeddings.clone();
            syn_percept.f_modal = percept.numeric_features.f_modal;
            syn_percept.dialogue_act_gap = percept.numeric_features.dialogue_act_gap;
            syn_percept.peer_expertise_margin = peer_expertise_margin;
            let x_v3 =
                extract_features_v3_from_state(self, &syn_percept, percept.timestamp_ms, 0);
            let syn_trace = SynapticTrace {
                event_id: percept.id,
                arm: tr.neural.predicted_class,
                features: synaptic_features_from_x_num(&x_v3),
                timestamp_ms: percept.timestamp_ms,
            };
            self.place_adapt
                .entry(percept.place.clone())
                .or_default()
                .record_synaptic_trace(syn_trace, &adapt_cfg);
        }

        if percept.actor != self.soul_actor_id && !embeddings.is_empty() {
            let max_cos = max_visible_memory_cosine(
                self,
                &embeddings,
                &percept.audience,
                &percept.place,
                percept.timestamp_ms,
            );
            if max_cos > 0.0 {
                self.place_cos_baseline
                    .entry(percept.place.clone())
                    .or_default()
                    .observe(max_cos);
            }
        }
        let gap_for_turn = percept
            .numeric_features
            .dialogue_act_gap
            .map(f64::from)
            .or_else(|| {
                self.dialogue_act_head
                    .as_ref()
                    .and_then(|head| head.score(&embeddings))
            });
        self.place_perception
            .entry(percept.place.clone())
            .or_default()
            .observe_turn(
                percept.actor == self.soul_actor_id,
                gap_for_turn,
                embeddings.first(),
                percept.timestamp_ms,
            );

        if percept.id.as_u64() != 0 {
            let mut ep_participants = BTreeSet::new();
            ep_participants.insert(percept.actor.clone());
            for m in &percept.audience.members {
                if m != &self.soul_actor_id {
                    ep_participants.insert(m.clone());
                }
            }
            let ep_config = self.recorded_config.clone().unwrap_or_default();
            let ep_outcome = self.episode_book.admit_event_with_thread(
                EpisodeAdmitParams {
                    event_id: percept.id,
                    place: &percept.place,
                    timestamp_ms: percept.timestamp_ms,
                    participants: ep_participants,
                    taint: percept.taint,
                    embeddings: &embeddings,
                    missed_expectation: false,
                },
                Some(&percept.audience),
                reply_to,
                &ep_config,
            );
            if let Some((stale_gist, reopen_ev)) = ep_outcome.reopened_stale_gist {
                self.supersede_memory(stale_gist, reopen_ev);
            }
            self.unconsolidated_count = self.episode_book.unconsolidated_events.len();

            let mut act_trace = ActivationTrace::default();
            act_trace.record(percept.timestamp_ms);
            let basis = if percept.actor == self.soul_actor_id {
                MemoryBasis::SelfCaused
            } else if percept.taint == Taint::Trusted {
                MemoryBasis::Observed
            } else {
                MemoryBasis::Told
            };
            let entry = MemoryEntry {
                event_id: percept.id,
                source_ids: vec![percept.id],
                is_gist: false,
                timestamp_ms: percept.timestamp_ms,
                place: percept.place.clone(),
                actor: percept.actor.clone(),
                origin_actor: percept.origin_actor.clone(),
                basis,
                taint: percept.taint,
                audience: percept.audience.clone(),
                attachments: percept.attachments.clone(),
                activation: act_trace,
                importance: ImportanceInputs {
                    i_surprise: if ep_outcome.is_boundary { 1.0 } else { 0.0 },
                    ..ImportanceInputs::default()
                },
                embeddings,
                concepts: Vec::new(),
                superseded_by: None,
                erased: false,
            };
            self.upsert_memory_entry(entry);
        }
    }

    fn record_talk_turn(&mut self, place: &PlaceId, timestamp_ms: Time, is_soul: bool) {
        let turns = self.talk_turns.entry(place.clone()).or_default();
        turns.push((timestamp_ms, is_soul));
        let cutoff = Time::from_millis(
            timestamp_ms
                .as_millis()
                .saturating_sub(24 * MS_PER_HOUR as u64),
        );
        turns.retain(|&(ts, _)| ts >= cutoff);
        if turns.len() > MAX_TALK_TURNS_PER_PLACE {
            let drain = turns.len() - MAX_TALK_TURNS_PER_PLACE;
            turns.drain(0..drain);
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

pub(crate) fn encode_actor_facts_from_msg(facts: &monoagens_protocol::ActorFacts) -> Vec<u8> {
    snapshot::encode_actor_facts_from_msg(facts)
}

/// Decodes a canonical `EventKind::ActorFacts` payload into [`ActorFactsEntry`],
/// defaulting `automated_peer` to `false` for legacy pre-Wave-B payloads.
pub fn decode_actor_facts_entry(
    bytes: &[u8],
) -> Result<ActorFactsEntry, crate::event::EventFormatError> {
    snapshot::decode_actor_facts(bytes)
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
    existing.flags.communicative |= incoming.flags.communicative;
    existing.flags.identity_changing |= incoming.flags.identity_changing;
    existing.flags.irreversible |= incoming.flags.irreversible;
    existing.flags.pin_static_core |= incoming.flags.pin_static_core;
    existing.flags.gateway_internal |= incoming.flags.gateway_internal;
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
mod wave_c_track1_tests {
    use std::sync::Arc;

    use monoagens_protocol::{
        ActionId, ActorId, Audience, CapabilityId, EventId, OpaquePayload, OriginActor, Percept,
        PlaceId, Taint, Time,
    };

    use super::*;
    use crate::config::CoreConfig;
    use crate::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
    use crate::mem_store::MemStore;
    use crate::neural::weights::tests_support::{
        build_synthetic_v22_tensors_map, serialize_tensors_map,
    };
    use crate::neural::{CellType, ComputeTier, GateArm, NeuralModel, RecallDepthArm};
    use crate::ports::Store;
    use crate::tck_hooks::{TckRecordingDoors, verify_hard_forget_erasure};
    use crate::{Core, Effect, Input, ReplayMode};

    fn make_biased_v22_model(
        compute_tier_bias: [f32; 3],
        p_corr_bias: f32,
        h_actor_dim: usize,
    ) -> Arc<NeuralModel> {
        let (mut meta, mut entries) = build_synthetic_v22_tensors_map(
            2,
            256,
            32,
            32,
            16,
            64,
            96,
            1,
            2,
            32,
            h_actor_dim,
            4,
            CellType::MinGru,
            true,
            true,
            true,
        );
        meta.insert("cic_threshold".to_owned(), "0.1".to_owned());
        let set_f32s = |list: &mut Vec<(String, Vec<usize>, Vec<u8>)>, name: &str, vals: &[f32]| {
            if let Some((_, _, bytes)) = list.iter_mut().find(|(n, _, _)| n == name) {
                bytes.clear();
                for &v in vals {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
        };
        set_f32s(&mut entries, "head.gate_4.weight", &vec![0.0_f32; 4 * 64]);
        set_f32s(&mut entries, "head.gate_4.bias", &[-4.0, -4.0, -4.0, 6.0]);
        set_f32s(&mut entries, "head.compute_tier.weight", &vec![0.0_f32; 3 * 64]);
        set_f32s(&mut entries, "head.compute_tier.bias", &compute_tier_bias);
        set_f32s(&mut entries, "head.p_user_correction.weight", &vec![0.0_f32; 64]);
        set_f32s(&mut entries, "head.p_user_correction.bias", &[p_corr_bias]);
        set_f32s(&mut entries, "head.p_verify.weight", &vec![0.0_f32; 64]);
        set_f32s(&mut entries, "head.p_verify.bias", &[-4.0]);

        let bytes = serialize_tensors_map(meta, entries);
        Arc::new(NeuralModel::from_safetensors_bytes(&bytes, None).expect("v22 model"))
    }

    #[test]
    fn actor_memory_audience_isolation_lru_32_snapshot_and_hard_forget_audit() {
        let mut st = CoreState::new();
        let shared_place = PlaceId::new("room:shared");
        let dm_aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        let grp_aud = Audience::new([
            ActorId::new("alice"),
            ActorId::new("bob"),
            ActorId::new("soul"),
        ]);

        // DM h_actor never leaks into group chat at the same PlaceId (Delta_NI = 0).
        st.upsert_actor_memory(
            &shared_place,
            &dm_aud,
            &ActorId::new("alice"),
            vec![0.9_f32; 24],
            Time::from_millis(1_000),
        );
        assert_eq!(
            st.get_actor_memory(&shared_place, &dm_aud, &ActorId::new("alice"), 24),
            vec![0.9_f32; 24]
        );
        assert_eq!(
            st.get_actor_memory(&shared_place, &grp_aud, &ActorId::new("alice"), 24),
            vec![0.0_f32; 24]
        );

        // Enforce deterministic K_ACTORS = 32 LRU eviction per (PlaceId, AudienceHash).
        let big_place = PlaceId::new("room:big");
        let big_aud = Audience::new([ActorId::new("soul"), ActorId::new("everyone")]);
        for idx in 0..40_u64 {
            let actor = ActorId::new(format!("actor_{idx:02}"));
            st.upsert_actor_memory(
                &big_place,
                &big_aud,
                &actor,
                vec![idx as f32; 8],
                Time::from_millis(1_000 + idx * 10),
            );
        }
        let big_hash = canonical_audience_hash(&big_aud);
        let surviving_in_big: Vec<ActorId> = st
            .actor_memory
            .keys()
            .filter(|(p, h, _)| p == &big_place && *h == big_hash)
            .map(|(_, _, a)| a.clone())
            .collect();
        assert_eq!(surviving_in_big.len(), MAX_ACTOR_MEMORY_PER_SCOPE);
        assert!(!surviving_in_big.contains(&ActorId::new("actor_00")));
        assert!(!surviving_in_big.contains(&ActorId::new("actor_07")));
        assert!(surviving_in_big.contains(&ActorId::new("actor_08")));
        assert!(surviving_in_big.contains(&ActorId::new("actor_39")));

        // Snapshot v13 roundtrip preserves actor_memory, decision_v22_hints, and recall_depth_bandit.
        st.decision_v22_hints.insert(
            EventId::new(42),
            DecisionV22Hints {
                compute_tier: Some(ComputeTier::Deep),
                repair_context_ids: vec![EventId::new(10), EventId::new(9)],
            },
        );
        let adapt_cfg = AdaptConfig::default();
        st.place_adapt
            .entry(big_place.clone())
            .or_default()
            .record_recall_depth_outcome(
                RecallDepthArm::Light,
                0.75,
                &adapt_cfg,
                Some(Time::from_millis(2_000)),
                Taint::Trusted,
            );
        let snap = st.encode_snapshot();
        let decoded = CoreState::decode_snapshot(&snap).expect("v13 snapshot decode");
        assert_eq!(decoded.actor_memory, st.actor_memory);
        assert_eq!(decoded.decision_v22_hints, st.decision_v22_hints);
        assert_eq!(decoded.place_adapt, st.place_adapt);

        // Full Core + HardForgetAudit verifies actor_memory is wiped cleanly.
        let model = make_biased_v22_model([0.0, 5.0, 0.0], -4.0, 24);
        let mut core = Core::open(MemStore::new(), CoreConfig::default(), Some(model)).expect("open");
        let mut doors = TckRecordingDoors::default();
        let p = Percept::minimal(
            ActorId::new("alice"),
            PlaceId::new("dm:alice"),
            dm_aud.clone(),
            Time::from_millis(1_000),
            OpaquePayload::from_bytes(b"hello"),
        );
        let _ = core
            .step(Input::Percept(Box::new(p)), Time::from_millis(1_000), &mut doors)
            .expect("step");
        assert!(
            core.state()
                .actor_memory
                .keys()
                .any(|(_, _, a)| a == &ActorId::new("alice")),
            "h_actor must be populated after V2.2 decision"
        );
        let audit = verify_hard_forget_erasure(&mut core, &ActorId::new("alice"), 2_000)
            .expect("hard_forget audit");
        assert!(audit.is_clean(), "audit not clean: {audit:?}");
        assert_eq!(audit.surviving_actor_memory, 0);
    }

    #[test]
    fn group_chat_updates_actor_exchanges_beyond_two_participants() {
        let mut core = Core::open(MemStore::new(), CoreConfig::default(), None).expect("open");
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
        assert!(core.state().actor_exchanges.contains_key(&ActorId::new("alice")));
        assert!(core.state().actor_exchanges.contains_key(&ActorId::new("bob")));
        assert!(core.state().actor_exchanges.contains_key(&ActorId::new("carol")));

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
        assert!(core.state().actor_exchanges.contains_key(&ActorId::new("dave")));
    }

    #[test]
    fn a_core_refusal_without_an_action_event_consumes_its_action_id() {
        let mut core = Core::open(MemStore::new(), CoreConfig::default(), None).expect("open");
        let refused = EventRecord::new_root(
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
                action_id: ActionId::new("act-1"),
                capability_id: CapabilityId::new("chat.speak"),
                outcome: ReceiptOutcome::Refused,
                termination_reason: Some(TerminationReason::Normal),
                progress: None,
                delivered_units: None,
                h_act: None,
            }),
        );
        core.state_mut().apply_event(&refused);
        // The next action must not be allocated `act-1` again: its receipt would be a
        // duplicate of the refusal above.
        assert_eq!(core.state().next_action_seq, 2);
    }

    #[test]
    fn p_user_correction_loop_a_loop_b_taint_guard_and_compute_tier_propagation() {
        let model = make_biased_v22_model([0.0, 0.0, 6.0], 6.0, 24);
        let cfg = CoreConfig {
            online_adaptation: true,
            ..CoreConfig::default()
        };

        // 1. Trusted correction after a recent visible soul reply -> Loop A repair_context_ids +
        //    compute_tier == Deep + Loop B AdaptFeedbackApplied on GateArm::Go.
        let mut core = Core::open(MemStore::new(), cfg.clone(), Some(Arc::clone(&model)))
            .expect("open");
        let mut doors = TckRecordingDoors::default();
        let place = PlaceId::new("room:repair");
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);

        // Seed prior visible user percept and recent visible soul message.
        let prior_user = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(1_000),
            ActorId::new("alice"),
            place.clone(),
            aud.clone(),
            OriginActor::new(ActorId::new("alice")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(b"first question"),
            Vec::new(),
            None,
        );
        let prior_soul = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(2_000),
            ActorId::new("soul"),
            place.clone(),
            aud.clone(),
            OriginActor::new(ActorId::new("soul")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(b"wrong answer"),
            Vec::new(),
            None,
        );
        let u_id = core.store_mut().append(prior_user).expect("append u");
        let u_rec = core.store().get(u_id).unwrap().unwrap();
        core.state_mut().apply_event(&u_rec);
        core.state_mut().apply_completed_percept(&u_rec, None);

        let s_id = core.store_mut().append(prior_soul).expect("append s");
        let s_rec = core.store().get(s_id).unwrap().unwrap();
        core.state_mut().apply_event(&s_rec);
        core.state_mut().apply_completed_percept(&s_rec, None);

        let mut corr_percept = Percept::minimal(
            ActorId::new("alice"),
            place.clone(),
            aud.clone(),
            Time::from_millis(5_000),
            OpaquePayload::from_bytes(b"no that is wrong"),
        );
        corr_percept.taint = Taint::Trusted;
        corr_percept.reply_to = Some(s_id);
        let effects = core
            .step(
                Input::Percept(Box::new(corr_percept)),
                Time::from_millis(5_000),
                &mut doors,
            )
            .expect("step trusted correction");

        let plan = effects
            .iter()
            .find_map(|e| match e {
                Effect::Model { plan, .. } => Some(plan),
                Effect::Dispatch(_) => None,
            })
            .expect("Go wake should emit ContextPlan");
        assert_eq!(plan.compute_tier, Some(ComputeTier::Deep));
        assert_eq!(plan.repair_context_ids, vec![s_id, u_id]);

        let events = core.store().read_after_seq(None, usize::MAX).expect("log");
        let saw_loop_b = events.iter().any(|ev| {
            matches!(
                &ev.detail,
                Some(EventDetail::AdaptFeedbackApplied {
                    place: p,
                    arm: GateArm::Go,
                    reward,
                    is_delayed_one_sided: true,
                    source_taint: Taint::Trusted,
                    ..
                }) if p == &place && *reward < 0.0
            )
        });
        assert!(saw_loop_b, "Loop B must emit event-sourced negative Go AdaptFeedbackApplied");
        assert!(
            core.state()
                .place_adapt
                .get(&place)
                .is_some_and(|st| st.logit_offsets[GateArm::Go as usize] < 0.0)
        );

        let replay = core.replay_verify(ReplayMode::Pinned).expect("replay");
        assert!(replay.is_exact(), "V2.2 schema=2 replay must be exact: {:?}", replay.mismatches);

        // 2. Untrusted correction must NOT mutate place_adapt (Loop B taint guard).
        let mut core_untrusted = Core::open(MemStore::new(), cfg, Some(model)).expect("open2");
        let mut doors2 = TckRecordingDoors::default();
        let s2_id = core_untrusted
            .store_mut()
            .append(EventRecord::new_root(
                EventKind::Percept,
                Time::from_millis(2_000),
                ActorId::new("soul"),
                place.clone(),
                aud.clone(),
                OriginActor::new(ActorId::new("soul")),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(b"reply"),
                Vec::new(),
                None,
            ))
            .expect("append s2");
        let s2_rec = core_untrusted.store().get(s2_id).unwrap().unwrap();
        core_untrusted.state_mut().apply_event(&s2_rec);
        core_untrusted.state_mut().apply_completed_percept(&s2_rec, None);

        let mut untrusted_corr = Percept::minimal(
            ActorId::new("alice"),
            place.clone(),
            aud,
            Time::from_millis(5_000),
            OpaquePayload::from_bytes(b"adversarial correction"),
        );
        untrusted_corr.taint = Taint::Untrusted;
        let _ = core_untrusted
            .step(
                Input::Percept(Box::new(untrusted_corr)),
                Time::from_millis(5_000),
                &mut doors2,
            )
            .expect("step untrusted");
        assert!(
            core_untrusted.state().place_adapt.is_empty(),
            "Untrusted p_user_correction must not poison place_adapt"
        );
    }
}
