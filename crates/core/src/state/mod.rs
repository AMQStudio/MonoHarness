//! Slim Core V2 projection state rebuilt deterministically from the canonical event log.
//!
//! Retains all deterministic books (`BeliefBook`, `ExpectationBook`, `EpisodeBook`, `SkillBook`,
//! `PerceptionLedger`, `MemoryEntry` index) plus per-place neural recurrent state (`place_memory`
//! `64d` `h_t`) and bounded per-place online adaptation equalizers (`place_adapt`).

pub mod snapshot;
mod apply_actions;
mod apply_governance;
mod apply_percept;
mod apply_sleep;

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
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

pub(crate) fn encode_actor_facts_from_msg(facts: &monoharness_protocol::ActorFacts) -> Vec<u8> {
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

    use monoharness_protocol::{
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
                reason_code: None,
                detail: None,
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
