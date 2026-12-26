//! Expectations, promises, recurring monitors, approvals, grounding, agency, and judged silence.
//!
//! All lifecycle transitions, retries, conflict checks, dependency ordering, response/effect
//! predictions, judged silences, content-miss detection, and free-text condition gates run
//! deterministically in code without model calls (`R-07`..`R-10`, `R-18`, `R-19`, `R-36`,
//! `R-42`, `R-46`, `R-49`).

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, CapabilityId, ChannelId, CorrelationId, DomainId, EventId,
    ExpectKind, HAct, PlaceId, PromiseMeta, RecurrenceSchedule, RecurrenceSpec, ResolveOutcome,
    TaggedEmbedding, TerminationReason, Time,
};
use serde::{Deserialize, Serialize};

use crate::event::{EventDetail, EventRecord, ExpectationLifecycleState};
use crate::gate::{ExpectationCue, PromiseSummary, cosine_similarity};
use crate::state::TurnCause;

/// Fixed cosine similarity threshold for free-text condition classification wake-ups.
pub const DEFAULT_WAKE_GATE_LO: f64 = 0.35;
/// Prefix marking commitment-book entries created for proactive messages held until digest.
pub const DIGEST_CONDITION_PREFIX: &str = "digest:";
const DEFAULT_AGENCY_TOLERANCE_K: f64 = 2.5;

/// Physical/sensor effect prediction metadata attached to an [`ExpectKind::Effect`] record (`R-09`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectPredictionSpec {
    pub action_id: ActionId,
    pub capability_id: CapabilityId,
    pub channel: ChannelId,
    pub lat_min_ms: u64,
    pub lat_max_ms: u64,
    pub delta_pred: f64,
    pub sigma_channel: f64,
    pub correlation_id: Option<CorrelationId>,
    /// `true` when the capability or act declared a physical `SensedEffect`;
    /// `false` for echo-only tracking on communicative actions.
    pub declared_sensor: bool,
}

/// Grounding or judged-silence prediction metadata attached to an [`ExpectKind::Response`] record (`R-08`, `R-18`, `R-19`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponsePredictionSpec {
    pub action_id: Option<ActionId>,
    pub medium: ChannelId,
    pub addressees: Vec<ActorId>,
    pub accept_done_receipt: bool,
    pub act_embeddings: Vec<TaggedEmbedding>,
    pub expected_reply_embeddings: Vec<TaggedEmbedding>,
    pub is_judged_silence: bool,
    pub silence_sample_propensity: Option<f64>,
    pub silence_sender: Option<ActorId>,
    pub awaiting_reask_classify: bool,
    pub pending_reask_event_id: Option<EventId>,
    pub stakes: f64,
    pub expected_latency_ms: u64,
}

/// Recurrence tracking metadata attached to an [`ExpectKind::Monitor`] record (`R-46`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MonitorState {
    pub last_fired_ms: Option<Time>,
    pub catchup_fired_count: u64,
    pub skipped_slots: u64,
}

/// Typed expectation record inside Core's `expectations` book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpectationRecord {
    pub expectation_id: EventId,
    pub origin_event_id: EventId,
    pub target_event_id: EventId,
    pub kind: ExpectKind,
    pub state: ExpectationLifecycleState,
    pub version: u32,
    pub places: Vec<PlaceId>,
    pub people: Vec<ActorId>,
    pub audience: Audience,
    pub domain: Option<DomainId>,
    pub condition: String,
    pub condition_embeddings: Vec<TaggedEmbedding>,
    pub about_ids: Vec<EventId>,
    pub created_at_ms: Time,
    pub updated_at_ms: Time,
    pub due_ms: Time,
    pub expiry_ms: Time,
    pub recurrence: Option<RecurrenceSpec>,
    pub promise_meta: Option<PromiseMeta>,
    pub urgency_weight: f64,
    pub is_overdue: bool,
    pub due_woken: bool,
    pub retry_count: u32,
    pub next_retry_at_ms: Option<Time>,
    pub retry_action: Option<Action>,
    pub last_action_id: Option<ActionId>,
    pub last_capability_id: Option<CapabilityId>,
    pub last_h_act: Option<HAct>,
    pub delivered_units: Option<u64>,
    pub termination_reason: Option<TerminationReason>,
    pub approval_prompt_emitted: bool,
    pub effect_spec: Option<EffectPredictionSpec>,
    pub response_spec: Option<ResponsePredictionSpec>,
    pub monitor_spec: Option<MonitorState>,
    pub goal_chain_ids: Vec<EventId>,
    pub linked_action_ids: Vec<ActionId>,
    pub linked_expectation_id: Option<EventId>,
}

impl ExpectationRecord {
    /// Returns `true` if this expectation is in a terminal lifecycle state.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        is_terminal_state(self.state)
    }

    /// Returns `true` if this expectation is still active (`Open` or `PendingApproval`).
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !self.is_terminal()
    }

    /// Why a turn starts when this entry comes due. A time that somebody chose counts as asked
    /// for, also when it lies in the quiet hours; what runs all the time does not.
    #[must_use]
    pub(crate) fn turn_cause(&self) -> TurnCause {
        if self.condition.starts_with(DIGEST_CONDITION_PREFIX) {
            return TurnCause::Digest;
        }
        match &self.recurrence {
            Some(recurrence) if !is_at_set_hours(&recurrence.schedule) => TurnCause::Proactive,
            _ => TurnCause::Requested,
        }
    }

    /// Returns the next timer wake timestamp (`due`, retry, or `expiry`), if any.
    ///
    /// `PendingApproval` and terminal states return `None` so timers never emit duplicate prompts.
    #[must_use]
    pub fn next_timer_ms(&self) -> Option<Time> {
        if !self.is_active() || self.state == ExpectationLifecycleState::PendingApproval {
            return None;
        }
        match self.kind {
            ExpectKind::Promise => {
                if let Some(retry_at) = self.next_retry_at_ms {
                    return Some(retry_at);
                }
                if !self.due_woken {
                    return Some(self.due_ms);
                }
                if self.expiry_ms > self.due_ms {
                    return Some(self.expiry_ms);
                }
                None
            }
            ExpectKind::Monitor => Some(self.due_ms),
            ExpectKind::Effect | ExpectKind::Response | ExpectKind::Goal | ExpectKind::Wait => {
                Some(self.expiry_ms)
            }
            ExpectKind::PendingApproval => None,
        }
    }

    /// Converts this record to a [`PromiseSummary`] for `promise_debt` calculation.
    #[must_use]
    pub fn to_promise_summary(&self) -> Option<PromiseSummary> {
        match self.kind {
            ExpectKind::Promise | ExpectKind::PendingApproval => Some(PromiseSummary {
                due_ms: self.due_ms,
                urgency_weight: self.urgency_weight,
                is_recurring_monitor: false,
                active: self.is_active(),
            }),
            ExpectKind::Monitor => Some(PromiseSummary {
                due_ms: self.due_ms,
                urgency_weight: 0.0,
                is_recurring_monitor: true,
                active: self.is_active(),
            }),
            _ => None,
        }
    }
}

/// Returns `true` if `state` is terminal.
#[must_use]
pub const fn is_terminal_state(state: ExpectationLifecycleState) -> bool {
    matches!(
        state,
        ExpectationLifecycleState::Rejected
            | ExpectationLifecycleState::Kept
            | ExpectationLifecycleState::KeptLate
            | ExpectationLifecycleState::Renegotiated
            | ExpectationLifecycleState::Released
            | ExpectationLifecycleState::Failed
            | ExpectationLifecycleState::Cancelled
            | ExpectationLifecycleState::Answered
            | ExpectationLifecycleState::Reached
            | ExpectationLifecycleState::Expired
    )
}

/// Returns `true` if `state` represents successful completion that unblocks `depends_on` dependents.
#[must_use]
pub const fn is_fulfilled_state(state: ExpectationLifecycleState) -> bool {
    matches!(
        state,
        ExpectationLifecycleState::Kept
            | ExpectationLifecycleState::KeptLate
            | ExpectationLifecycleState::Answered
            | ExpectationLifecycleState::Reached
            | ExpectationLifecycleState::Approved
    )
}

/// Maps a protocol [`ResolveOutcome`] to [`ExpectationLifecycleState`], distinguishing `KeptLate`.
#[must_use]
pub fn map_resolve_outcome(
    outcome: ResolveOutcome,
    due_ms: Time,
    now_ms: Time,
    kind: ExpectKind,
) -> ExpectationLifecycleState {
    match outcome {
        ResolveOutcome::Kept => {
            if kind == ExpectKind::Promise && now_ms > due_ms {
                ExpectationLifecycleState::KeptLate
            } else {
                ExpectationLifecycleState::Kept
            }
        }
        ResolveOutcome::KeptLate => ExpectationLifecycleState::KeptLate,
        ResolveOutcome::Renegotiated => ExpectationLifecycleState::Renegotiated,
        ResolveOutcome::Released => ExpectationLifecycleState::Released,
        ResolveOutcome::Failed => ExpectationLifecycleState::Failed,
        ResolveOutcome::Cancelled => ExpectationLifecycleState::Cancelled,
        ResolveOutcome::Answered => ExpectationLifecycleState::Answered,
        ResolveOutcome::Reached => ExpectationLifecycleState::Reached,
    }
}

/// Conflict detected before committing a new `PromiseMeta` obligation (`R-49`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromiseConflict {
    pub conflicting_expectation_id: EventId,
    pub conflict_key: Option<String>,
    pub overlapping_places: Vec<PlaceId>,
}

/// Action deferred until its `depends_on` expectation resolves (`R-49`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeferredDependentAct {
    pub expectation_id: EventId,
    pub depends_on: EventId,
    pub thought_event_id: EventId,
    pub action: Action,
    pub people: Vec<ActorId>,
    pub stakes: f64,
    pub act_embeddings: Vec<TaggedEmbedding>,
    pub expected_reply_embeddings: Vec<TaggedEmbedding>,
}

/// Pending classification request issued by free-text conditions, judged silence, or goal attribution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PendingClassifyKind {
    Condition {
        expectation_id: EventId,
        similarity: f64,
    },
    SilenceReask {
        expectation_id: EventId,
    },
    GoalAttribution {
        expectation_id: EventId,
        similarity: f64,
    },
    GistVerification {
        gist_id: EventId,
        source_ids: Vec<EventId>,
    },
}

/// Complete `expectations` book state projected deterministically from the event log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ExpectationBook {
    pub expectations: BTreeMap<EventId, ExpectationRecord>,
    pub deferred_acts: Vec<DeferredDependentAct>,
    pub pending_classify: BTreeMap<EventId, PendingClassifyKind>,
}

impl ExpectationBook {
    /// Creates an empty `ExpectationBook`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the earliest pending timer across all open expectations, if any.
    #[must_use]
    pub fn next_due(&self) -> Option<Time> {
        self.expectations
            .values()
            .filter_map(ExpectationRecord::next_timer_ms)
            .min()
    }

    /// Rebuilds the `open_promises` summary map for `promise_debt`.
    #[must_use]
    pub fn promise_summaries(&self) -> BTreeMap<EventId, PromiseSummary> {
        let mut out = BTreeMap::new();
        for (&id, exp) in &self.expectations {
            if exp.is_active()
                && let Some(summary) = exp.to_promise_summary()
            {
                out.insert(id, summary);
            }
        }
        out
    }

    /// Rebuilds active [`ExpectationCue`]s for pre-Step-5 `VisibleScope` and relevance scoring.
    ///
    /// Passive cues carry `answers_event = false` so they raise `relevance` without unconditionally
    /// firing the commitment breaker on unrelated events.
    #[must_use]
    pub fn expectation_cues(&self) -> Vec<ExpectationCue> {
        let mut cues = Vec::new();
        for exp in self.expectations.values() {
            if !exp.is_active() {
                continue;
            }
            if exp.condition_embeddings.is_empty() && exp.people.is_empty() {
                continue;
            }
            cues.push(ExpectationCue {
                expectation_id: Some(exp.expectation_id),
                audience: exp.audience.clone(),
                counterparty: exp.people.first().cloned(),
                answers_event: false,
                embeddings: exp.condition_embeddings.clone(),
            });
        }
        cues
    }

    /// Checks whether a candidate promise with `(places, meta)` conflicts with any active promise.
    #[must_use]
    pub fn check_conflict(
        &self,
        places: &[PlaceId],
        meta: Option<&PromiseMeta>,
        exclude_id: Option<EventId>,
    ) -> Option<PromiseConflict> {
        let candidate_key = meta.and_then(|m| m.conflict_key.as_deref());
        let has_exclusive_meta = meta.is_some();

        for (&eid, existing) in &self.expectations {
            if Some(eid) == exclude_id || !existing.is_active() {
                continue;
            }
            if !matches!(
                existing.kind,
                ExpectKind::Promise | ExpectKind::PendingApproval
            ) {
                continue;
            }
            let existing_key = existing
                .promise_meta
                .as_ref()
                .and_then(|m| m.conflict_key.as_deref());
            if let (Some(k1), Some(k2)) = (candidate_key, existing_key)
                && k1 == k2
            {
                let overlapping_places: Vec<PlaceId> = places
                    .iter()
                    .filter(|p| existing.places.contains(p))
                    .cloned()
                    .collect();
                return Some(PromiseConflict {
                    conflicting_expectation_id: eid,
                    conflict_key: Some(k1.to_owned()),
                    overlapping_places,
                });
            }

            if has_exclusive_meta && existing.promise_meta.is_some() {
                let overlapping_places: Vec<PlaceId> = places
                    .iter()
                    .filter(|p| existing.places.contains(p))
                    .cloned()
                    .collect();
                if !overlapping_places.is_empty()
                    && candidate_key.is_some()
                    && existing_key.is_none()
                {
                    return Some(PromiseConflict {
                        conflicting_expectation_id: eid,
                        conflict_key: candidate_key.map(str::to_owned),
                        overlapping_places,
                    });
                }
            }
        }
        None
    }

    /// Returns `true` if `exp` has a `depends_on` link whose target expectation is still open/unfulfilled.
    #[must_use]
    pub fn has_open_dependency(&self, exp: &ExpectationRecord) -> bool {
        let Some(dep_id) = exp.promise_meta.as_ref().and_then(|m| m.depends_on) else {
            return false;
        };
        self.is_dependency_open(dep_id)
    }

    /// Returns `true` if `dep_id` exists in the book and has not yet reached a fulfilled state.
    #[must_use]
    pub fn is_dependency_open(&self, dep_id: EventId) -> bool {
        match self.expectations.get(&dep_id) {
            Some(dep) => !is_fulfilled_state(dep.state),
            None => false,
        }
    }

    /// Returns `true` if an incoming percept matches any open `Effect` prediction (`self_caused`).
    ///
    /// An event answering an open `Response` prediction (from a distinct addressee, without
    /// matching `correlation_id` or `soul_actor_id`) is NEVER marked `self_caused`.
    #[must_use]
    pub fn match_self_caused_effect(
        &self,
        percept: &EventRecord,
        soul_id: &ActorId,
    ) -> Option<EventId> {
        let (corr_id, channel, reply_to) = match &percept.detail {
            Some(EventDetail::PerceptMeta {
                correlation_id,
                channel,
                reply_to,
                ..
            }) => (correlation_id.as_ref(), channel.as_ref(), *reply_to),
            _ => (None, None, percept.caused_by.first().copied()),
        };

        // Check strong self-signals first: correlation_id or self-actor echo.
        for (&eid, exp) in &self.expectations {
            if exp.kind != ExpectKind::Effect || !exp.is_active() {
                continue;
            }
            if percept.timestamp_ms > exp.expiry_ms {
                continue;
            }
            let Some(spec) = &exp.effect_spec else {
                continue;
            };
            let place_ok = exp.places.is_empty() || exp.places.contains(&percept.place);
            if !place_ok {
                continue;
            }
            if let Some(c) = corr_id
                && spec.correlation_id.as_ref() == Some(c)
            {
                return Some(eid);
            }
            if &percept.actor == soul_id {
                return Some(eid);
            }
        }

        // If this percept answers an open Response prediction (e.g., an addressee reply),
        // it must NEVER be marked self-caused.
        if self
            .matches_any_response_prediction(percept, soul_id, reply_to)
            .is_some()
        {
            return None;
        }

        // Physical sensor comparator: (channel, [lat_min, lat_max], |Δ_obs - Δ_pred| <= k * σ_channel).
        let delta_obs = percept.numeric_features.delta_obs?;
        if !delta_obs.is_finite() {
            return None;
        }
        let k_tol = DEFAULT_AGENCY_TOLERANCE_K;
        for (&eid, exp) in &self.expectations {
            if exp.kind != ExpectKind::Effect || !exp.is_active() {
                continue;
            }
            let Some(spec) = &exp.effect_spec else {
                continue;
            };
            if !spec.declared_sensor {
                continue;
            }
            let place_ok = exp.places.is_empty() || exp.places.contains(&percept.place);
            if !place_ok {
                continue;
            }
            if channel != Some(&spec.channel) {
                continue;
            }
            let t_min = exp.created_at_ms.saturating_add_ms(spec.lat_min_ms);
            let t_max = exp.created_at_ms.saturating_add_ms(spec.lat_max_ms);
            if percept.timestamp_ms < t_min || percept.timestamp_ms > t_max {
                continue;
            }
            let tol = k_tol * spec.sigma_channel.max(0.0);
            if (delta_obs - spec.delta_pred).abs() <= tol {
                return Some(eid);
            }
        }

        None
    }

    /// Finds an active non-silence `Response` prediction answered by `percept`.
    #[must_use]
    pub fn matches_any_response_prediction(
        &self,
        percept: &EventRecord,
        soul_id: &ActorId,
        reply_to: Option<EventId>,
    ) -> Option<EventId> {
        if &percept.actor == soul_id {
            return None;
        }
        let addressees: &[ActorId] = match &percept.detail {
            Some(EventDetail::PerceptMeta { addressees, .. }) => addressees.as_slice(),
            _ => &[],
        };

        for (&eid, exp) in &self.expectations {
            if exp.kind != ExpectKind::Response || !exp.is_active() {
                continue;
            }
            if percept.timestamp_ms > exp.expiry_ms {
                continue;
            }
            let Some(spec) = &exp.response_spec else {
                continue;
            };
            if spec.is_judged_silence {
                continue;
            }
            if !exp.places.is_empty() && !exp.places.contains(&percept.place) {
                continue;
            }
            let from_expected_person =
                spec.addressees.contains(&percept.actor) || exp.people.contains(&percept.actor);
            let reply_linked = reply_to == Some(exp.target_event_id)
                || reply_to == Some(exp.origin_event_id)
                || percept.caused_by.contains(&exp.target_event_id);
            let addressed_to_soul = addressees.contains(soul_id);
            let cont_attn = percept.numeric_features.continued_attention == Some(true)
                && (from_expected_person || spec.addressees.is_empty());

            if from_expected_person
                || reply_linked
                || (addressed_to_soul && spec.addressees.is_empty())
                || cont_attn
            {
                return Some(eid);
            }
        }
        None
    }

    /// Returns `true` if `percept` links to an active `Goal` chain via `reply_to`, `caused_by`, or `expectation_id`.
    #[must_use]
    pub fn matches_goal_chain(&self, percept: &EventRecord) -> Option<EventId> {
        let reply_to = match &percept.detail {
            Some(EventDetail::PerceptMeta { reply_to, .. }) => *reply_to,
            _ => None,
        };
        for (&eid, exp) in &self.expectations {
            if exp.kind != ExpectKind::Goal || !exp.is_active() {
                continue;
            }
            if percept.timestamp_ms > exp.expiry_ms {
                continue;
            }
            if reply_to.is_some_and(|r| r == eid || exp.goal_chain_ids.contains(&r))
                || percept
                    .caused_by
                    .iter()
                    .any(|c| *c == eid || exp.goal_chain_ids.contains(c))
            {
                return Some(eid);
            }
        }
        None
    }

    /// Finds an active promise or goal linked to `action_id` or `h_act`.
    #[must_use]
    pub fn find_by_action(&self, action_id: &ActionId) -> Option<EventId> {
        for (&eid, exp) in &self.expectations {
            if !exp.is_active() {
                continue;
            }
            if exp.last_action_id.as_ref() == Some(action_id)
                || exp.linked_action_ids.contains(action_id)
            {
                return Some(eid);
            }
        }
        None
    }

    /// Finds an active `Response` or `Effect` prediction tied to `action_id`.
    #[must_use]
    pub fn find_predictions_for_action(&self, action_id: &ActionId) -> Vec<EventId> {
        self.expectations
            .iter()
            .filter(|(_, exp)| {
                exp.is_active()
                    && (exp
                        .effect_spec
                        .as_ref()
                        .is_some_and(|s| &s.action_id == action_id)
                        || exp
                            .response_spec
                            .as_ref()
                            .is_some_and(|s| s.action_id.as_ref() == Some(action_id)))
            })
            .map(|(&id, _)| id)
            .collect()
    }

    /// Removes references to erased events or actors on `HardForget` (`R-34`).
    pub fn forget(&mut self, event_ids: &[EventId], actor_ids: &[ActorId]) {
        self.expectations.retain(|eid, exp| {
            !event_ids.contains(eid)
                && !event_ids.contains(&exp.target_event_id)
                && !event_ids.contains(&exp.origin_event_id)
                && !actor_ids
                    .iter()
                    .any(|a| exp.people.contains(a) || exp.audience.contains(a))
        });
        self.deferred_acts.retain(|d| {
            !event_ids.contains(&d.expectation_id) && !event_ids.contains(&d.depends_on)
        });
        self.pending_classify.retain(|k, _| !event_ids.contains(k));
    }
}

/// Computes maximum cosine similarity across matching `(embed_model_ver, dim_d, prompt_regime_id)` tags.
#[must_use]
pub fn max_matching_cosine(a: &[TaggedEmbedding], b: &[TaggedEmbedding]) -> Option<f64> {
    let mut best: Option<f64> = None;
    for ea in a {
        for eb in b {
            if ea.tag == eb.tag
                && let Some(sim) = cosine_similarity(&ea.values, &eb.values)
            {
                best = Some(best.map_or(sim, |prev| prev.max(sim)));
            }
        }
    }
    best
}

/// Evaluates whether a classifier verdict label is affirmative/met.
#[must_use]
pub fn is_positive_verdict_label(label: &str) -> bool {
    matches!(
        label.trim().to_ascii_lowercase().as_str(),
        "met"
            | "true"
            | "yes"
            | "positive"
            | "confirmed"
            | "missed"
            | "related"
            | "match"
            | "matched"
    )
}

/// Local calendar fields (`minute`, `hour`, `dom`, `month`, `dow`) returned by a host
/// timezone mapper for a given IANA `timezone` and epoch milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalCronFields {
    pub minute: u32,
    pub hour: u32,
    pub dom: u32,
    pub month: u32,
    pub dow: u32,
    /// The clock shows this minute for the second time today, because it was set back.
    pub repeated: bool,
    /// Minutes that the clock left out right before this one, because it was set forward.
    pub skipped: u32,
}

/// Host-supplied pure function mapping `(timezone, epoch_ms)` -> `LocalCronFields`
/// (e.g. backed by `jiff::tz::TimeZone` in `monoharness-gateway`), keeping `monoharness-core`
/// strictly dependency-free (`protocol` + `serde` only).
#[derive(Debug, Clone, Copy)]
pub struct LocalCronMapper(pub fn(&str, i64) -> Option<LocalCronFields>);

impl PartialEq for LocalCronMapper {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Advances a [`RecurrenceSchedule`] from `due_ms` past `now_ms` in `"UTC"`, returning `(next_due_ms, due_slot_count)`.
///
/// `due_slot_count == 0` when `due_ms > now_ms` (never fires early).
#[must_use]
pub fn advance_recurrence_schedule(
    schedule: &RecurrenceSchedule,
    due_ms: Time,
    now_ms: Time,
) -> (Time, u64) {
    advance_recurrence_schedule_with_tz(schedule, due_ms, now_ms, "UTC", None)
}

/// Advances a [`RecurrenceSchedule`] from `due_ms` past `now_ms` using the supplied
/// IANA `timezone` and optional `mapper` (falling back to UTC if `mapper` is `None` or
/// `timezone` is unknown), returning `(next_due_ms, due_slot_count)`.
///
/// `due_slot_count == 0` when `due_ms > now_ms` (never fires early).
#[must_use]
pub fn advance_recurrence_schedule_with_tz(
    schedule: &RecurrenceSchedule,
    due_ms: Time,
    now_ms: Time,
    timezone: &str,
    mapper: Option<LocalCronMapper>,
) -> (Time, u64) {
    if due_ms > now_ms {
        return (due_ms, 0);
    }
    match schedule {
        RecurrenceSchedule::IntervalMs(raw_iv) => {
            let iv = (*raw_iv).max(1);
            let elapsed = now_ms.saturating_sub_ms(due_ms);
            let slots = elapsed / iv + 1;
            let next_due = due_ms.saturating_add_ms(slots.saturating_mul(iv));
            (next_due, slots)
        }
        RecurrenceSchedule::Cron(expr) => {
            advance_cron_with_tz(expr, due_ms, now_ms, timezone, mapper)
        }
    }
}

/// Validates a 5-field cron expression (or `@hourly` / `@daily` / `@weekly`).
pub fn validate_cron_expr(expr: &str) -> Result<(), String> {
    ParsedCron::parse(expr).map(|_| ()).map_err(|()| {
        format!("invalid cron expression '{expr}' (expected 5 fields: min hour dom month dow)")
    })
}

/// Computes the next matching cron timestamp strictly after `after_ms` in `timezone` (falling back to UTC).
pub fn next_cron_due_ms_with_tz(
    expr: &str,
    after_ms: Time,
    timezone: &str,
    mapper: Option<LocalCronMapper>,
) -> Result<Time, String> {
    let cron = ParsedCron::parse(expr).map_err(|()| {
        format!("invalid cron expression '{expr}' (expected 5 fields: min hour dom month dow)")
    })?;
    const MIN_MS: u64 = 60_000;
    let mut next_m = (after_ms.as_millis() / MIN_MS).saturating_add(1);
    let limit = next_m.saturating_add(527_040);
    while next_m <= limit {
        if cron.matches_epoch_minute_with_tz(next_m, timezone, mapper) {
            return Ok(Time::from_millis(next_m.saturating_mul(MIN_MS)));
        }
        next_m += 1;
    }
    Ok(Time::from_millis(
        (after_ms.as_millis() / MIN_MS)
            .saturating_add(60)
            .saturating_mul(MIN_MS),
    ))
}

/// Deterministic timezone-aware 5-field cron evaluator (`min hour dom month dow`).
fn advance_cron_with_tz(
    expr: &str,
    due_ms: Time,
    now_ms: Time,
    timezone: &str,
    mapper: Option<LocalCronMapper>,
) -> (Time, u64) {
    let Ok(cron) = ParsedCron::parse(expr) else {
        // Fallback: treat malformed cron safely as 1-hour interval to avoid infinite loop.
        return advance_recurrence_schedule_with_tz(
            &RecurrenceSchedule::IntervalMs(3_600_000),
            due_ms,
            now_ms,
            timezone,
            mapper,
        );
    };
    const MIN_MS: u64 = 60_000;
    let start_min = due_ms.as_millis() / MIN_MS;
    let now_min = now_ms.as_millis() / MIN_MS;

    // Count missed/due slots in [start_min, now_min] (capped at 10_080 mins = 7 days for safety).
    let mut slots = 0u64;
    let scan_end = now_min.min(start_min.saturating_add(10_080));
    if now_min > scan_end {
        // Fast approximate count if outage > 7 days without unbounded loop.
        slots = 1 + (now_min - scan_end) / 60;
    }
    let mut m = start_min;
    while m <= scan_end {
        if cron.matches_epoch_minute_with_tz(m, timezone, mapper) {
            slots = slots.saturating_add(1);
        }
        m += 1;
    }
    if slots == 0 {
        slots = 1;
    }

    // Find next matching minute strictly > now_min (search up to 366 days = 527_040 mins).
    let mut next_m = now_min.saturating_add(1);
    let limit = next_m.saturating_add(527_040);
    while next_m <= limit {
        if cron.matches_epoch_minute_with_tz(next_m, timezone, mapper) {
            return (Time::from_millis(next_m.saturating_mul(MIN_MS)), slots);
        }
        next_m += 1;
    }
    (
        Time::from_millis(now_min.saturating_add(60).saturating_mul(MIN_MS)),
        slots,
    )
}

#[derive(Debug, Clone)]
struct ParsedCron {
    minutes: BTreeSet<u32>,
    hours: BTreeSet<u32>,
    doms: BTreeSet<u32>,
    months: BTreeSet<u32>,
    dows: BTreeSet<u32>,
}

impl ParsedCron {
    fn parse(expr: &str) -> Result<Self, ()> {
        let normalized = match expr.trim() {
            "@hourly" => "0 * * * *",
            "@daily" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            other => other,
        };
        let parts: Vec<&str> = normalized.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(());
        }
        Ok(Self {
            minutes: parse_cron_field(parts[0], 0, 59)?,
            hours: parse_cron_field(parts[1], 0, 23)?,
            doms: parse_cron_field(parts[2], 1, 31)?,
            months: parse_cron_field(parts[3], 1, 12)?,
            dows: parse_cron_field(parts[4], 0, 6)?,
        })
    }

    fn matches_epoch_minute_with_tz(
        &self,
        epoch_min: u64,
        timezone: &str,
        mapper: Option<LocalCronMapper>,
    ) -> bool {
        if let Some(map_fn) = mapper
            && let Ok(ms) = i64::try_from(epoch_min.saturating_mul(60_000))
            && let Some(fields) = (map_fn.0)(timezone, ms)
        {
            // What runs at set hours runs once a day, also on a day whose clock is changed: not
            // again in the hour that comes twice, and right after one that is left out.
            let set_hours = self.hours.len() < 24;
            let now = fields.hour * 60 + fields.minute;
            let earliest = now.saturating_sub(if set_hours { fields.skipped } else { 0 });
            return !(set_hours && fields.repeated)
                && (earliest..=now).any(|at| {
                    self.hours.contains(&(at / 60)) && self.minutes.contains(&(at % 60))
                })
                && self.dows.contains(&fields.dow)
                && self.months.contains(&fields.month)
                && self.doms.contains(&fields.dom);
        }
        let min = (epoch_min % 60) as u32;
        if !self.minutes.contains(&min) {
            return false;
        }
        let total_hours = epoch_min / 60;
        let hour = (total_hours % 24) as u32;
        if !self.hours.contains(&hour) {
            return false;
        }
        let days = (total_hours / 24) as i64;
        // 1970-01-01 was Thursday (dow = 4 in 0=Sun..6=Sat).
        let dow = ((days + 4).rem_euclid(7)) as u32;
        if !self.dows.contains(&dow) {
            return false;
        }
        let (_year, month, dom) = civil_from_days(days);
        self.months.contains(&month) && self.doms.contains(&dom)
    }
}

fn parse_cron_field(field: &str, min_val: u32, max_val: u32) -> Result<BTreeSet<u32>, ()> {
    let mut out = BTreeSet::new();
    for part in field.split(',') {
        let (range_part, step) = if let Some((lhs, rhs)) = part.split_once('/') {
            let s: u32 = rhs.parse().map_err(|_| ())?;
            if s == 0 {
                return Err(());
            }
            (lhs, s)
        } else {
            (part, 1)
        };
        let (start, end) = if range_part == "*" {
            (min_val, max_val)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let s: u32 = a.parse().map_err(|_| ())?;
            let e: u32 = b.parse().map_err(|_| ())?;
            if s < min_val || e > max_val || s > e {
                return Err(());
            }
            (s, e)
        } else {
            let v: u32 = range_part.parse().map_err(|_| ())?;
            if v < min_val || v > max_val {
                return Err(());
            }
            if step == 1 { (v, v) } else { (v, max_val) }
        };
        let mut cur = start;
        while cur <= end {
            out.insert(cur);
            cur += step;
        }
    }
    if out.is_empty() { Err(()) } else { Ok(out) }
}

/// Howard Hinnant civil-from-days UTC algorithm: days since 1970-01-01 -> `(year, month 1..=12, day 1..=31)`.
const fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

/// Whether `schedule` names the hours it runs at (`0 7,23 * * *`). One that runs all the time
/// (`*/15 * * * *`, every hour, every 10 minutes) names none.
fn is_at_set_hours(schedule: &RecurrenceSchedule) -> bool {
    matches!(schedule, RecurrenceSchedule::Cron(expression) if cron_names_its_hours(expression))
}

/// Whether a cron expression says at which hours it runs, so that somebody chose them.
#[must_use]
pub fn cron_names_its_hours(expression: &str) -> bool {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    // The hour comes before day, month and weekday, with or without a field for seconds.
    let hour = fields.len().checked_sub(4).and_then(|at| fields.get(at));
    hour.is_some_and(|hour| hour.split(',').all(|part| part.parse::<u8>().is_ok()))
}

#[cfg(test)]
mod tests {
    use super::{advance_recurrence_schedule, is_at_set_hours};
    use monoharness_protocol::{RecurrenceSchedule, Time};

    #[test]
    fn a_schedule_with_named_hours_is_told_apart_from_one_that_runs_all_the_time() {
        let cron = |text: &str| RecurrenceSchedule::Cron(text.to_owned());
        for named in ["0 23 * * *", "35 7,23 * * 1-5", "0 0 23 * * *"] {
            assert!(is_at_set_hours(&cron(named)), "{named}");
        }
        for always in [
            "*/15 * * * *",
            "0 */2 * * *",
            "0 * * * *",
            "0 9-17 * * *",
            "",
        ] {
            assert!(!is_at_set_hours(&cron(always)), "{always}");
        }
        assert!(!is_at_set_hours(&RecurrenceSchedule::IntervalMs(60_000)));
    }

    #[test]
    fn interval_and_cron_recurrence_advance_without_storms() {
        let (next, slots) = advance_recurrence_schedule(
            &RecurrenceSchedule::IntervalMs(1_000),
            Time::from_millis(10_000),
            Time::from_millis(15_500),
        );
        assert_eq!(slots, 6);
        assert_eq!(next, Time::from_millis(16_000));

        // Before due -> zero slots, unchanged due.
        let (early_next, early_slots) = advance_recurrence_schedule(
            &RecurrenceSchedule::IntervalMs(1_000),
            Time::from_millis(10_000),
            Time::from_millis(9_999),
        );
        assert_eq!(early_slots, 0);
        assert_eq!(early_next, Time::from_millis(10_000));

        // Cron: "0 * * * *" (hourly at minute 0)
        // Due at 01:00 (3_600_000 ms), now at 04:15 (15_300_000 ms) -> 4 missed/due slots (01,02,03,04), next = 05:00 (18_000_000 ms)
        let (cron_next, cron_slots) = advance_recurrence_schedule(
            &RecurrenceSchedule::Cron("0 * * * *".to_owned()),
            Time::from_millis(3_600_000),
            Time::from_millis(15_300_000),
        );
        assert_eq!(cron_slots, 4);
        assert_eq!(cron_next, Time::from_millis(18_000_000));

        // Timezone-aware cron with host mapper (+7h offset for "Asia/Jakarta").
        fn plus7_mapper(tz: &str, ms: i64) -> Option<super::LocalCronFields> {
            let off_ms: i64 = if tz == "Asia/Jakarta" {
                7 * 3_600_000
            } else {
                0
            };
            let local_min = ((ms + off_ms) / 60_000) as u64;
            let minute = (local_min % 60) as u32;
            let total_hours = local_min / 60;
            let hour = (total_hours % 24) as u32;
            let days = (total_hours / 24) as i64;
            let dow = ((days + 4).rem_euclid(7)) as u32;
            let (_y, month, dom) = super::civil_from_days(days);
            Some(super::LocalCronFields {
                minute,
                hour,
                dom,
                month,
                dow,
                repeated: false,
                skipped: 0,
            })
        }
        let (jkt_next, jkt_slots) = super::advance_recurrence_schedule_with_tz(
            &RecurrenceSchedule::Cron("0 8 * * *".to_owned()),
            Time::from_millis(0),
            Time::from_millis(0),
            "Asia/Jakarta",
            Some(super::LocalCronMapper(plus7_mapper)),
        );
        assert_eq!(jkt_slots, 1);
        assert_eq!(jkt_next, Time::from_millis(3_600_000));

        // Unknown/unmapped timezone falls back safely to UTC (08:00 UTC == 28_800_000 ms).
        let (utc_fb_next, _) = super::advance_recurrence_schedule_with_tz(
            &RecurrenceSchedule::Cron("0 8 * * *".to_owned()),
            Time::from_millis(0),
            Time::from_millis(0),
            "UTC",
            Some(super::LocalCronMapper(plus7_mapper)),
        );
        assert_eq!(utc_fb_next, Time::from_millis(28_800_000));
    }
}
