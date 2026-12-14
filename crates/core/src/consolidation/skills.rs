//! Contrastive lesson extraction (`A-10`), cross-place procedure extraction (`A-11`, `R-38`),
//! and CUSUM / schema-drift procedure lifecycle monitoring (`R-40`).

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    ActorId, Audience, BodyId, CapabilityId, CapabilitySchemaHash, DomainId, EventId, PlaceId,
    ReceiptOutcome, TaggedEmbedding, Taint, TerminationReason, Time, VisibleScope,
};
use serde::{Deserialize, Serialize};

use crate::beliefs::BetaCredence;
use crate::context::{CapabilityCatalogEntry, ProcedureEntry};
use crate::expectations::max_matching_cosine;

const LESSON_MIN_EPISODES: usize = 2;
const LESSON_MAX_CONTRASTS: usize = 3;
const CREDENCE_LAMBDA_DOMAIN: f64 = 0.98;
const CREDENCE_PERIOD_MS: u64 = 86_400_000;
const PROC_GAMMA_BETA: f64 = 0.95;
const PROC_CUSUM_N_MIN_LOCK: u64 = 5;
const PROC_CUSUM_K_DRIFT: f64 = 0.1;
const PROC_CUSUM_H_WARN: f64 = 2.0;
const PROC_CUSUM_H_RETIRE: f64 = 4.0;
const PROC_THETA_RETIRE: f64 = 0.35;
const PROC_TRIAL_MIN_PROMOTE: u64 = 2;
const PROC_TRIAL_THETA_PROMOTE: f64 = 0.65;
const PROC_STABLE_MIN_TRIALS: u64 = 5;
const PROC_STABLE_THETA_PROMOTE: f64 = 0.80;

/// Maximum attempts retained per [`SimProblemEntry`] (preserving both positive and negative carry-over).
pub const MAX_SIM_ATTEMPTS_PER_PROBLEM: usize = 12;
/// Maximum [`SimProblemEntry`] records retained in [`SkillBook`].
pub const MAX_SIM_PROBLEMS: usize = 256;

/// Default exploration constant `c` for Bayesian UCB procedure ranking (`SkillForge`).
pub const DEFAULT_PROC_UCB_C: f64 = 0.5;

/// Applicability scope of a recorded SIM improvement attempt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "model", rename_all = "snake_case")]
pub enum SimModelCondition {
    Universal,
    ModelSpecific(String),
}

/// Evaluation outcome of a SIM improvement attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimAttemptOutcome {
    Succeeded,
    Failed,
    Rejected,
}

impl SimAttemptOutcome {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Succeeded => 1,
            Self::Failed => 2,
            Self::Rejected => 3,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Succeeded),
            2 => Some(Self::Failed),
            3 => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// Individual attempt (proven fix or negative carry-over warning) within a [`SimProblemEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimAttemptRecord {
    pub attempt_id: u64,
    pub what: String,
    pub predicted: Option<String>,
    pub outcome: SimAttemptOutcome,
    pub accepted: bool,
    pub model_condition: SimModelCondition,
    pub taint: Taint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_event_id: Option<EventId>,
    pub timestamp_ms: Time,
}

/// Root-cause-grouped SIM skill problem entry preserving both proven fixes and failed attempts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimProblemEntry {
    pub problem_id: EventId,
    pub root_cause: String,
    pub domain: Option<DomainId>,
    pub capability_id: Option<CapabilityId>,
    pub audience: Audience,
    pub taint: Taint,
    pub opened_at_ms: Time,
    pub updated_at_ms: Time,
    pub attempts: Vec<SimAttemptRecord>,
    pub embedding: Option<TaggedEmbedding>,
}

/// Parameters for [`SkillBook::record_sim_attempt`].
#[derive(Debug, Clone)]
pub struct RecordSimAttemptParams {
    pub problem_id: Option<EventId>,
    pub root_cause: String,
    pub domain: Option<DomainId>,
    pub capability_id: Option<CapabilityId>,
    pub audience: Audience,
    pub taint: Taint,
    pub what: String,
    pub predicted: Option<String>,
    pub outcome: SimAttemptOutcome,
    pub accepted: bool,
    pub model_condition: SimModelCondition,
    pub embedding: Option<TaggedEmbedding>,
    pub source_event_id: Option<EventId>,
    pub timestamp_ms: Time,
}

/// Lifecycle state of an extracted skill procedure (`R-40`, `SkillForge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcedureLifecycleState {
    Active,
    Warned,
    Retired,
    Trial,
    Stable,
}

impl ProcedureLifecycleState {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Active => 1,
            Self::Warned => 2,
            Self::Retired => 3,
            Self::Trial => 4,
            Self::Stable => 5,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Active),
            2 => Some(Self::Warned),
            3 => Some(Self::Retired),
            4 => Some(Self::Trial),
            5 => Some(Self::Stable),
            _ => None,
        }
    }
}

/// Recorded failure episode used for contrastive lesson clustering (`A-10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureEpisodeRecord {
    pub episode_id: EventId,
    pub signature_key: String,
    pub domain: Option<DomainId>,
    pub capability_id: Option<CapabilityId>,
    pub place: PlaceId,
    pub actors: Vec<ActorId>,
    pub taint: Taint,
    pub timestamp_ms: Time,
}

/// Recorded successful episode eligible as a contrast example (`A-10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuccessEpisodeRecord {
    pub episode_id: EventId,
    pub signature_key: String,
    pub domain: Option<DomainId>,
    pub capability_id: Option<CapabilityId>,
    pub place: PlaceId,
    pub actors: Vec<ActorId>,
    pub taint: Taint,
    pub timestamp_ms: Time,
}

/// Extracted contrastive lesson backed by Beta credence (`A-10`, `tasks.md 14.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LessonEntry {
    pub lesson_id: EventId,
    pub pattern: String,
    pub failure_signature: String,
    pub domain: Option<DomainId>,
    pub failure_ids: Vec<EventId>,
    pub contrastive_success_ids: Vec<EventId>,
    pub actors: Vec<ActorId>,
    #[serde(default)]
    pub audience: Audience,
    pub credence: BetaCredence,
    pub taint: Taint,
    pub created_at_ms: Time,
    pub updated_at_ms: Time,
    pub active: bool,
}

/// Monitored skill procedure with discounted Beta reliability and downward Bernoulli CUSUM (`A-11`, `R-38`, `R-40`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedProcedure {
    pub procedure_id: EventId,
    pub name: String,
    pub steps: Vec<String>,
    pub required_cap_ids: Vec<CapabilityId>,
    pub capability_schema_hash: CapabilitySchemaHash,
    pub domain: Option<DomainId>,
    pub places: Vec<PlaceId>,
    pub actors: Vec<ActorId>,
    pub audience: Audience,
    pub owner_signed: bool,
    pub embedding: Option<TaggedEmbedding>,
    pub source_goal_id: Option<EventId>,
    pub source_event_ids: Vec<EventId>,
    pub taint: Taint,
    pub state: ProcedureLifecycleState,
    pub retired_reason: Option<String>,
    pub retired_at_ms: Option<Time>,
    pub created_at_ms: Time,
    pub updated_at_ms: Time,
    /// Discounted Beta `(alpha, beta)` reliability counts (base prior `(1, 1)`).
    pub alpha: f64,
    pub beta: f64,
    /// Total non-canceled execution observations recorded.
    pub trial_count: u64,
    pub success_count: u64,
    /// Baseline success probability locked once `trial_count >= proc_cusum_n_min_lock`.
    pub cusum_baseline_p0: Option<f64>,
    /// One-sided downward CUSUM accumulator.
    pub cusum_stat: f64,
    pub warn_count: u32,
}

impl TrackedProcedure {
    /// Posterior reliability estimate `alpha / (alpha + beta)`.
    #[must_use]
    pub fn posterior_mean(&self) -> f64 {
        let denom = self.alpha + self.beta;
        if denom > 0.0 && denom.is_finite() {
            (self.alpha / denom).clamp(0.0, 1.0)
        } else {
            0.5
        }
    }

    /// Deterministic Bayesian UCB score (`SkillForge`):
    /// `posterior_mean() + ucb_c * sqrt(ln(total_trials + 2) / (trial_count + 1))`.
    #[must_use]
    pub fn ucb_score(&self, total_trials: u64, ucb_c: f64) -> f64 {
        let mean = self.posterior_mean();
        let c = if ucb_c.is_finite() && ucb_c >= 0.0 {
            ucb_c
        } else {
            0.0
        };
        let num = ((total_trials.saturating_add(2)) as f64).ln().max(0.0);
        let den = (self.trial_count.saturating_add(1)) as f64;
        let score = mean + c * (num / den).sqrt();
        if score.is_finite() { score } else { mean }
    }

    /// Converts into a [`ProcedureEntry`] for progressive `Tool RAG` disclosure (`R-38`).
    #[must_use]
    pub fn to_context_entry(&self) -> ProcedureEntry {
        let retired = self.state == ProcedureLifecycleState::Retired;
        ProcedureEntry {
            procedure_id: self.procedure_id,
            name: self.name.clone(),
            steps: self.steps.clone(),
            required_cap_ids: self.required_cap_ids.clone(),
            capability_schema_hash: self.capability_schema_hash.clone(),
            audience: self.audience.clone(),
            domain: self.domain.clone(),
            active: !retired,
            retired,
            owner_signed: self.owner_signed,
            embedding: self.embedding.clone(),
        }
    }
}

/// Outcome of recording a procedure execution receipt.
#[derive(Debug, Clone, PartialEq)]
pub enum ProcedureMonitorOutcome {
    IgnoredCanceledOrPreempted,
    IgnoredNotFound,
    IgnoredAlreadyRetired,
    Updated {
        procedure_id: EventId,
        previous_state: ProcedureLifecycleState,
        new_state: ProcedureLifecycleState,
        posterior_mean: f64,
        cusum_stat: f64,
        reason: Option<String>,
    },
}

/// State book for contrastive lessons, monitored procedures, and SIM problem entries.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SkillBook {
    pub failure_episodes: Vec<FailureEpisodeRecord>,
    pub success_episodes: Vec<SuccessEpisodeRecord>,
    pub lessons: BTreeMap<EventId, LessonEntry>,
    pub procedures: BTreeMap<EventId, TrackedProcedure>,
    #[serde(default)]
    pub sim_problems: BTreeMap<EventId, SimProblemEntry>,
    pub next_synthetic_id: u64,
}

/// Parameters for [`SkillBook::record_consolidated_lesson`].
#[derive(Debug, Clone)]
pub struct RecordLessonParams {
    pub lesson_id: Option<EventId>,
    pub pattern: String,
    pub failure_signature: String,
    pub failure_ids: Vec<EventId>,
    pub contrastive_success_ids: Vec<EventId>,
    pub domain: Option<DomainId>,
    pub audience: Audience,
    pub taint: Taint,
    pub now_ms: Time,
}

/// Parameters for [`SkillBook::extract_procedure_from_goal_chain`].
#[derive(Debug, Clone)]
pub struct ExtractProcedureParams {
    pub procedure_id: Option<EventId>,
    pub source_goal_id: Option<EventId>,
    pub name: String,
    pub steps: Vec<String>,
    pub required_cap_ids: Vec<CapabilityId>,
    pub capability_schema_hash: CapabilitySchemaHash,
    pub places: Vec<PlaceId>,
    pub actors: Vec<ActorId>,
    pub audience: Audience,
    pub domain: Option<DomainId>,
    pub source_event_ids: Vec<EventId>,
    pub taint: Taint,
    pub now_ms: Time,
}

/// Parameters for [`SkillBook::register_consolidated_procedure`].
#[derive(Debug, Clone)]
pub struct RegisterProcedureParams {
    pub procedure_id: Option<EventId>,
    pub name: String,
    pub steps: Vec<String>,
    pub required_cap_ids: Vec<CapabilityId>,
    pub capability_schema_hash: CapabilitySchemaHash,
    pub audience: Audience,
    pub domain: Option<DomainId>,
    pub taint: Taint,
    pub now_ms: Time,
}

impl SkillBook {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether chat-habit bypass is permitted (`false` by default).
    #[must_use]
    pub const fn chat_habit_bypass_allowed() -> bool {
        false
    }

    fn alloc_id(&mut self, hint: Option<EventId>) -> EventId {
        if let Some(id) = hint
            && id.as_u64() != 0
        {
            self.next_synthetic_id = self.next_synthetic_id.max(id.as_u64());
            return id;
        }
        self.next_synthetic_id = self.next_synthetic_id.saturating_add(1).max(9_000_000);
        EventId::new(self.next_synthetic_id)
    }

    /// Records a failure episode observation for future contrastive lesson extraction (`A-10`).
    pub fn record_failure_episode(&mut self, rec: FailureEpisodeRecord) {
        if self
            .failure_episodes
            .iter()
            .any(|existing| existing.episode_id == rec.episode_id)
        {
            return;
        }
        self.failure_episodes.push(rec);
    }

    /// Records a success episode observation eligible for contrastive pairing (`A-10`).
    pub fn record_success_episode(&mut self, rec: SuccessEpisodeRecord) {
        if self
            .success_episodes
            .iter()
            .any(|existing| existing.episode_id == rec.episode_id)
        {
            return;
        }
        self.success_episodes.push(rec);
    }

    /// Extracts contrastive lessons from clustered failure episodes + bounded contrasts (`A-10`, `14.1`).
    ///
    /// Requires at least `prior.lesson_min_episodes` matching failures with the same
    /// normalized error signature (`single error` never produces a lesson), and attaches
    /// at most `prior.lesson_max_contrasts` matching success contrasts.
    pub fn cluster_contrastive_lessons(&mut self, now_ms: Time) -> Vec<LessonEntry> {
        let mut by_sig: BTreeMap<String, Vec<FailureEpisodeRecord>> = BTreeMap::new();
        for f in &self.failure_episodes {
            if f.signature_key.trim().is_empty() {
                continue;
            }
            by_sig
                .entry(f.signature_key.clone())
                .or_default()
                .push(f.clone());
        }

        let mut created = Vec::new();
        let success_snapshot = self.success_episodes.clone();
        for (sig, mut failures) in by_sig {
            failures.sort_by_key(|f| (f.timestamp_ms.as_millis(), f.episode_id.as_u64()));
            if failures.len() < LESSON_MIN_EPISODES {
                continue;
            }
            let failure_ids: Vec<EventId> = failures.iter().map(|f| f.episode_id).collect();
            if self
                .lessons
                .values()
                .any(|l| l.active && l.failure_signature == sig && l.failure_ids == failure_ids)
            {
                continue;
            }

            let mut contrasts: Vec<&SuccessEpisodeRecord> = success_snapshot
                .iter()
                .filter(|s| {
                    s.signature_key == sig
                        || failures.first().is_some_and(|f| {
                            (f.capability_id.is_some() && f.capability_id == s.capability_id)
                                || (f.domain.is_some() && f.domain == s.domain)
                        })
                })
                .collect();
            contrasts.sort_by_key(|s| (s.timestamp_ms.as_millis(), s.episode_id.as_u64()));
            contrasts.truncate(LESSON_MAX_CONTRASTS);

            let mut taint = Taint::Trusted;
            let mut actor_set: BTreeSet<ActorId> = BTreeSet::new();
            let mut common_actors: Option<BTreeSet<ActorId>> = None;
            for f in &failures {
                taint = taint.combine(f.taint);
                let mut ep_actors = BTreeSet::new();
                for a in &f.actors {
                    actor_set.insert(a.clone());
                    ep_actors.insert(a.clone());
                }
                common_actors = Some(match common_actors {
                    None => ep_actors,
                    Some(prev) => prev.intersection(&ep_actors).cloned().collect(),
                });
            }
            let mut contrastive_success_ids = Vec::with_capacity(contrasts.len());
            for c in &contrasts {
                taint = taint.combine(c.taint);
                contrastive_success_ids.push(c.episode_id);
                let mut ep_actors = BTreeSet::new();
                for a in &c.actors {
                    actor_set.insert(a.clone());
                    ep_actors.insert(a.clone());
                }
                common_actors = Some(match common_actors {
                    None => ep_actors,
                    Some(prev) => prev.intersection(&ep_actors).cloned().collect(),
                });
            }
            let lesson_audience = Audience::new(common_actors.unwrap_or_default());

            let mut credence = BetaCredence::from_prior(1.0, 1.0, now_ms);
            let supporting = failures.len() + contrastive_success_ids.len();
            credence.alpha = 1.0 + (supporting as f64);
            credence.last_updated_ms = now_ms;

            let domain = failures.iter().find_map(|f| f.domain.clone());
            let lesson_id = self.alloc_id(failures.first().map(|f| {
                // Keep synthetic lesson id distinct from episode id if possible.
                EventId::new(f.episode_id.as_u64().saturating_add(100_000_000))
            }));
            let entry = LessonEntry {
                lesson_id,
                pattern: format!("avoid_or_guard:{sig}"),
                failure_signature: sig,
                domain,
                failure_ids,
                contrastive_success_ids,
                actors: actor_set.into_iter().collect(),
                audience: lesson_audience,
                credence,
                taint,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                active: true,
            };
            self.lessons.insert(lesson_id, entry.clone());
            created.push(entry);
        }
        created
    }

    /// Records a lesson explicitly proposed by `ThoughtAct::Consolidate { output: Lesson { .. } }`,
    /// enforcing the minimum-failure-episodes and bounded-contrasts invariants (`14.1`).
    pub fn record_consolidated_lesson(
        &mut self,
        params: RecordLessonParams,
    ) -> Option<LessonEntry> {
        let RecordLessonParams {
            lesson_id,
            pattern,
            failure_signature,
            failure_ids,
            mut contrastive_success_ids,
            domain,
            audience,
            taint,
            now_ms,
        } = params;
        if failure_ids.len() < LESSON_MIN_EPISODES {
            return None;
        }
        contrastive_success_ids.truncate(LESSON_MAX_CONTRASTS);
        let id = self.alloc_id(lesson_id);
        let mut credence = BetaCredence::from_prior(1.0, 1.0, now_ms);
        credence.alpha = 1.0 + ((failure_ids.len() + contrastive_success_ids.len()) as f64);
        credence.last_updated_ms = now_ms;
        let entry = LessonEntry {
            lesson_id: id,
            pattern,
            failure_signature,
            domain,
            failure_ids,
            contrastive_success_ids,
            actors: Vec::new(),
            audience,
            credence,
            taint,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            active: true,
        };
        self.lessons.insert(id, entry.clone());
        Some(entry)
    }

    /// Updates a lesson's Beta credence from later outcome evidence.
    pub fn update_lesson_credence(
        &mut self,
        lesson_id: EventId,
        supported: bool,
        weight: f64,
        now_ms: Time,
    ) -> Option<f64> {
        let lesson = self.lessons.get_mut(&lesson_id)?;
        if !weight.is_finite() || weight <= 0.0 {
            return Some(lesson.credence.expected());
        }
        let (pos, neg) = if supported {
            (weight, 0.0)
        } else {
            (0.0, weight)
        };
        lesson.credence.apply_evidence(
            pos,
            neg,
            now_ms,
            CREDENCE_LAMBDA_DOMAIN,
            CREDENCE_PERIOD_MS,
        );
        lesson.updated_at_ms = now_ms;
        Some(lesson.credence.expected())
    }

    /// Extracts a new procedure from a reached cross-place goal chain (`Active`) or a single-room
    /// multi-session repeating pattern (`Trial` when `distinct_episodes >= 2`) (`A-11`, `SkillForge`).
    pub fn extract_procedure_from_goal_chain(
        &mut self,
        params: ExtractProcedureParams,
        capability_catalog: &BTreeMap<CapabilityId, CapabilityCatalogEntry>,
    ) -> Option<TrackedProcedure> {
        let ExtractProcedureParams {
            procedure_id,
            source_goal_id,
            name,
            steps,
            required_cap_ids,
            capability_schema_hash,
            places,
            actors,
            audience,
            domain,
            source_event_ids,
            taint,
            now_ms,
        } = params;
        if steps.is_empty() {
            return None;
        }
        let distinct_places: BTreeSet<&str> = places.iter().map(|p| p.as_str()).collect();
        let distinct_episodes: BTreeSet<EventId> = source_event_ids
            .iter()
            .copied()
            .filter(|id| id.as_u64() != 0)
            .collect();
        let initial_state = if distinct_places.len() >= 2 {
            ProcedureLifecycleState::Active
        } else if distinct_places.len() == 1 && distinct_episodes.len() >= 2 {
            ProcedureLifecycleState::Trial
        } else {
            return None;
        };
        if required_cap_ids.is_empty() && !Self::chat_habit_bypass_allowed() {
            return None;
        }

        // Verify capability schemas exist and match when catalog entries are known.
        if !schema_matches_catalog(
            &required_cap_ids,
            &capability_schema_hash,
            capability_catalog,
        ) {
            return None;
        }

        let id = self.alloc_id(procedure_id);
        let proc_entry = TrackedProcedure {
            procedure_id: id,
            name,
            steps,
            required_cap_ids,
            capability_schema_hash,
            domain,
            places,
            actors,
            audience,
            owner_signed: false,
            embedding: None,
            source_goal_id,
            source_event_ids,
            taint,
            state: initial_state,
            retired_reason: None,
            retired_at_ms: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            alpha: 1.0,
            beta: 1.0,
            trial_count: 0,
            success_count: 0,
            cusum_baseline_p0: None,
            cusum_stat: 0.0,
            warn_count: 0,
        };
        self.procedures.insert(id, proc_entry.clone());
        Some(proc_entry)
    }

    /// Registers a `ThoughtAct::Consolidate { output: Procedure { .. } }` procedure (`14.2`).
    pub fn register_consolidated_procedure(
        &mut self,
        params: RegisterProcedureParams,
        capability_catalog: &BTreeMap<CapabilityId, CapabilityCatalogEntry>,
    ) -> Option<TrackedProcedure> {
        let RegisterProcedureParams {
            procedure_id,
            name,
            steps,
            required_cap_ids,
            capability_schema_hash,
            audience,
            domain,
            taint,
            now_ms,
        } = params;
        if steps.is_empty() {
            return None;
        }
        if required_cap_ids.is_empty() && !Self::chat_habit_bypass_allowed() {
            return None;
        }
        let matches = schema_matches_catalog(
            &required_cap_ids,
            &capability_schema_hash,
            capability_catalog,
        );
        let id = self.alloc_id(procedure_id);
        let (state, retired_reason, retired_at_ms) = if matches {
            (ProcedureLifecycleState::Active, None, None)
        } else {
            (
                ProcedureLifecycleState::Retired,
                Some("capability_schema_drift".to_owned()),
                Some(now_ms),
            )
        };
        let proc_entry = TrackedProcedure {
            procedure_id: id,
            name,
            steps,
            required_cap_ids,
            capability_schema_hash,
            domain,
            places: Vec::new(),
            actors: Vec::new(),
            audience,
            owner_signed: false,
            embedding: None,
            source_goal_id: None,
            source_event_ids: Vec::new(),
            taint,
            state,
            retired_reason,
            retired_at_ms,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            alpha: 1.0,
            beta: 1.0,
            trial_count: 0,
            success_count: 0,
            cusum_baseline_p0: None,
            cusum_stat: 0.0,
            warn_count: 0,
        };
        self.procedures.insert(id, proc_entry.clone());
        Some(proc_entry)
    }

    /// Retires (NEVER deletes) active procedures whose required capabilities or schema hash drifted (`R-40`).
    pub fn invalidate_procedures_on_schema_change(
        &mut self,
        body_id: Option<&BodyId>,
        capability_catalog: &BTreeMap<CapabilityId, CapabilityCatalogEntry>,
        now_ms: Time,
    ) -> Vec<EventId> {
        let _ = body_id;
        let mut newly_retired = Vec::new();
        for proc_entry in self.procedures.values_mut() {
            if proc_entry.state == ProcedureLifecycleState::Retired {
                continue;
            }
            if !schema_matches_catalog(
                &proc_entry.required_cap_ids,
                &proc_entry.capability_schema_hash,
                capability_catalog,
            ) {
                proc_entry.state = ProcedureLifecycleState::Retired;
                proc_entry.retired_reason = Some("capability_schema_drift".to_owned());
                proc_entry.retired_at_ms = Some(now_ms);
                proc_entry.updated_at_ms = now_ms;
                newly_retired.push(proc_entry.procedure_id);
            }
        }
        newly_retired
    }

    /// Updates discounted Beta reliability and downward Bernoulli CUSUM from a procedure receipt (`14.3`).
    ///
    /// Canceled (`CanceledByCore`) and externally preempted (`PreemptedExternal`) outcomes are
    /// strictly ignored (`0` reliability penalty, `0` CUSUM drift).
    /// Retired procedures stay retained (`state == Retired`) and are never deleted.
    pub fn monitor_procedure_outcome(
        &mut self,
        procedure_id: EventId,
        outcome: ReceiptOutcome,
        termination_reason: Option<TerminationReason>,
        now_ms: Time,
    ) -> ProcedureMonitorOutcome {
        if matches!(
            termination_reason,
            Some(TerminationReason::CanceledByCore | TerminationReason::PreemptedExternal)
        ) {
            return ProcedureMonitorOutcome::IgnoredCanceledOrPreempted;
        }
        let Some(proc_entry) = self.procedures.get_mut(&procedure_id) else {
            return ProcedureMonitorOutcome::IgnoredNotFound;
        };
        if proc_entry.state == ProcedureLifecycleState::Retired {
            return ProcedureMonitorOutcome::IgnoredAlreadyRetired;
        }

        if matches!(outcome, ReceiptOutcome::Held | ReceiptOutcome::Unknown) {
            return ProcedureMonitorOutcome::IgnoredCanceledOrPreempted;
        }
        let succeeded = matches!(outcome, ReceiptOutcome::Done);
        let gamma = PROC_GAMMA_BETA;
        proc_entry.alpha =
            1.0 + gamma * (proc_entry.alpha - 1.0) + if succeeded { 1.0 } else { 0.0 };
        proc_entry.beta = 1.0 + gamma * (proc_entry.beta - 1.0) + if succeeded { 0.0 } else { 1.0 };
        proc_entry.trial_count = proc_entry.trial_count.saturating_add(1);
        if succeeded {
            proc_entry.success_count = proc_entry.success_count.saturating_add(1);
        }

        let previous_state = proc_entry.state;
        let posterior_mean = proc_entry.posterior_mean();

        if proc_entry.cusum_baseline_p0.is_none() && proc_entry.trial_count >= PROC_CUSUM_N_MIN_LOCK
        {
            let emp = (proc_entry.success_count as f64) / (proc_entry.trial_count as f64);
            proc_entry.cusum_baseline_p0 = Some(emp.clamp(0.5, 0.99));
            proc_entry.cusum_stat = 0.0;
            if proc_entry.state == ProcedureLifecycleState::Trial {
                if posterior_mean >= PROC_TRIAL_THETA_PROMOTE {
                    proc_entry.state = ProcedureLifecycleState::Active;
                } else if posterior_mean < PROC_THETA_RETIRE {
                    proc_entry.state = ProcedureLifecycleState::Retired;
                    proc_entry.retired_reason =
                        Some("posterior_reliability_below_retire".to_owned());
                    proc_entry.retired_at_ms = Some(now_ms);
                }
            }
        } else if let Some(p0) = proc_entry.cusum_baseline_p0 {
            let y_t = if succeeded { 1.0 } else { 0.0 };
            let increment = p0 - PROC_CUSUM_K_DRIFT - y_t;
            proc_entry.cusum_stat = (proc_entry.cusum_stat + increment).max(0.0);

            if proc_entry.cusum_stat >= PROC_CUSUM_H_RETIRE || posterior_mean < PROC_THETA_RETIRE {
                proc_entry.state = ProcedureLifecycleState::Retired;
                let reason = if proc_entry.cusum_stat >= PROC_CUSUM_H_RETIRE {
                    "cusum_accuracy_decay"
                } else {
                    "posterior_reliability_below_retire"
                };
                proc_entry.retired_reason = Some(reason.to_owned());
                proc_entry.retired_at_ms = Some(now_ms);
            } else if proc_entry.cusum_stat >= PROC_CUSUM_H_WARN {
                proc_entry.state = ProcedureLifecycleState::Warned;
                proc_entry.warn_count = proc_entry.warn_count.saturating_add(1);
            } else if proc_entry.trial_count >= PROC_STABLE_MIN_TRIALS
                && posterior_mean >= PROC_STABLE_THETA_PROMOTE
            {
                proc_entry.state = ProcedureLifecycleState::Stable;
            } else {
                proc_entry.state = ProcedureLifecycleState::Active;
            }
        } else if proc_entry.state == ProcedureLifecycleState::Trial
            && proc_entry.trial_count >= PROC_TRIAL_MIN_PROMOTE
        {
            if posterior_mean >= PROC_TRIAL_THETA_PROMOTE {
                proc_entry.state = ProcedureLifecycleState::Active;
            } else if posterior_mean < PROC_THETA_RETIRE {
                proc_entry.state = ProcedureLifecycleState::Retired;
                proc_entry.retired_reason = Some("trial_reliability_below_retire".to_owned());
                proc_entry.retired_at_ms = Some(now_ms);
            }
        }
        proc_entry.updated_at_ms = now_ms;

        ProcedureMonitorOutcome::Updated {
            procedure_id,
            previous_state,
            new_state: proc_entry.state,
            posterior_mean,
            cusum_stat: proc_entry.cusum_stat,
            reason: proc_entry.retired_reason.clone(),
        }
    }

    /// Total execution trials summed across all tracked procedures.
    #[must_use]
    pub fn total_procedure_trials(&self) -> u64 {
        self.procedures
            .values()
            .map(|p| p.trial_count)
            .fold(0u64, u64::saturating_add)
    }

    /// Computes deterministic Bayesian UCB scores keyed by `procedure_id` for `Tool RAG` ranking.
    #[must_use]
    pub fn procedure_ucb_scores(&self, ucb_c: f64) -> BTreeMap<EventId, f64> {
        let total = self.total_procedure_trials();
        self.procedures
            .iter()
            .map(|(&pid, proc_entry)| (pid, proc_entry.ucb_score(total, ucb_c)))
            .collect()
    }

    /// Exports active and retired procedures into `ContextPlan` tool-selection entries (`R-38`, `R-40`).
    #[must_use]
    pub fn context_entries(&self) -> Vec<ProcedureEntry> {
        self.procedures
            .values()
            .map(TrackedProcedure::to_context_entry)
            .collect()
    }

    /// Returns active lessons strictly permitted by `scope` at `now_ms` (`C-3`).
    #[must_use]
    pub fn visible_lessons(&self, scope: &VisibleScope, now_ms: Time) -> Vec<&LessonEntry> {
        self.lessons
            .values()
            .filter(|l| l.active && scope.allows(&l.audience, Some(l.lesson_id), now_ms))
            .collect()
    }

    /// Removes erased events and actors from episodes, lessons, procedures, and SIM entries for `hard_forget` (`C-3`).
    pub fn forget(&mut self, erased_events: &[EventId], erased_actors: &[ActorId]) {
        let ev_set: BTreeSet<EventId> = erased_events.iter().copied().collect();
        let actor_set: BTreeSet<ActorId> = erased_actors.iter().cloned().collect();

        self.failure_episodes.retain(|rec| {
            !ev_set.contains(&rec.episode_id) && !rec.actors.iter().any(|a| actor_set.contains(a))
        });
        self.success_episodes.retain(|rec| {
            !ev_set.contains(&rec.episode_id) && !rec.actors.iter().any(|a| actor_set.contains(a))
        });
        self.lessons.retain(|&lid, l| {
            !ev_set.contains(&lid)
                && !l.failure_ids.iter().any(|id| ev_set.contains(id))
                && !l
                    .contrastive_success_ids
                    .iter()
                    .any(|id| ev_set.contains(id))
                && !l.actors.iter().any(|a| actor_set.contains(a))
                && !actor_set.iter().any(|a| l.audience.contains(a))
        });
        self.procedures.retain(|&pid, p| {
            !ev_set.contains(&pid)
                && p.source_goal_id.is_none_or(|gid| !ev_set.contains(&gid))
                && !p.source_event_ids.iter().any(|id| ev_set.contains(id))
                && !p.actors.iter().any(|a| actor_set.contains(a))
                && !actor_set.iter().any(|a| p.audience.contains(a))
        });
        self.sim_problems.retain(|&pid, entry| {
            if ev_set.contains(&pid) || actor_set.iter().any(|a| entry.audience.contains(a)) {
                return false;
            }
            let before = entry.attempts.len();
            entry
                .attempts
                .retain(|a| a.source_event_id.is_none_or(|sid| !ev_set.contains(&sid)));
            if entry.attempts.len() != before {
                if entry.attempts.is_empty() {
                    return false;
                }
                let mut combined_taint = Taint::Trusted;
                for att in &entry.attempts {
                    combined_taint = combined_taint.combine(att.taint);
                }
                entry.taint = combined_taint;
            }
            true
        });
    }

    /// Normalizes a SIM `root_cause` key (case-insensitive, collapsed whitespace).
    #[must_use]
    pub fn normalize_root_cause(raw: &str) -> String {
        raw.split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Records a SIM improvement attempt, merging by normalized `root_cause` + `audience`,
    /// preserving negative carry-over (both failed/rejected and accepted attempts), and
    /// enforcing bounded caps (`MAX_SIM_ATTEMPTS_PER_PROBLEM = 12`, `MAX_SIM_PROBLEMS = 256`).
    pub fn record_sim_attempt(
        &mut self,
        params: RecordSimAttemptParams,
    ) -> Option<SimProblemEntry> {
        let norm_rc = Self::normalize_root_cause(&params.root_cause);
        let clean_what = params.what.trim();
        if norm_rc.is_empty() || clean_what.is_empty() {
            return None;
        }
        let clean_predicted = params
            .predicted
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let existing_pid = self
            .sim_problems
            .iter()
            .find(|(_, entry)| {
                entry.audience == params.audience
                    && Self::normalize_root_cause(&entry.root_cause) == norm_rc
            })
            .map(|(&pid, _)| pid);

        if let Some(pid) = existing_pid {
            let entry = self.sim_problems.get_mut(&pid)?;
            let next_attempt_id = entry
                .attempts
                .iter()
                .map(|a| a.attempt_id)
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            entry.attempts.push(SimAttemptRecord {
                attempt_id: next_attempt_id,
                what: clean_what.to_owned(),
                predicted: clean_predicted,
                outcome: params.outcome,
                accepted: params.accepted,
                model_condition: params.model_condition,
                taint: params.taint,
                source_event_id: params.source_event_id,
                timestamp_ms: params.timestamp_ms,
            });
            entry.taint = entry.taint.combine(params.taint);
            if params.timestamp_ms > entry.updated_at_ms {
                entry.updated_at_ms = params.timestamp_ms;
            }
            if entry.domain.is_none() {
                entry.domain = params.domain;
            }
            if entry.capability_id.is_none() {
                entry.capability_id = params.capability_id;
            }
            if params.embedding.is_some() {
                entry.embedding = params.embedding;
            }
            while entry.attempts.len() > MAX_SIM_ATTEMPTS_PER_PROBLEM {
                let accepted_count = entry.attempts.iter().filter(|a| a.accepted).count();
                let rejected_count = entry.attempts.len().saturating_sub(accepted_count);
                let evict_idx = entry
                    .attempts
                    .iter()
                    .position(|a| {
                        (a.accepted && accepted_count > 1) || (!a.accepted && rejected_count > 1)
                    })
                    .unwrap_or(0);
                entry.attempts.remove(evict_idx);
            }
            return Some(entry.clone());
        }

        while self.sim_problems.len() >= MAX_SIM_PROBLEMS {
            let oldest_pid = self
                .sim_problems
                .iter()
                .min_by_key(|(pid, e)| (e.updated_at_ms.as_millis(), pid.as_u64()))
                .map(|(&pid, _)| pid);
            if let Some(opid) = oldest_pid {
                self.sim_problems.remove(&opid);
            } else {
                break;
            }
        }

        let pid = self.alloc_id(params.problem_id);
        let entry = SimProblemEntry {
            problem_id: pid,
            root_cause: params.root_cause.trim().to_owned(),
            domain: params.domain,
            capability_id: params.capability_id,
            audience: params.audience,
            taint: params.taint,
            opened_at_ms: params.timestamp_ms,
            updated_at_ms: params.timestamp_ms,
            attempts: vec![SimAttemptRecord {
                attempt_id: 1,
                what: clean_what.to_owned(),
                predicted: clean_predicted,
                outcome: params.outcome,
                accepted: params.accepted,
                model_condition: params.model_condition,
                taint: params.taint,
                source_event_id: params.source_event_id,
                timestamp_ms: params.timestamp_ms,
            }],
            embedding: params.embedding,
        };
        self.sim_problems.insert(pid, entry.clone());
        Some(entry)
    }

    /// Language-agnostic hybrid BM25 IDF + cosine similarity RRF ranking over
    /// `VisibleScope`-permitted SIM problem entries (`Δ_NI = 0`).
    #[must_use]
    pub fn retrieve_relevant_sim_entries(
        &self,
        query_text: &str,
        query_embeddings: &[TaggedEmbedding],
        scope: &VisibleScope,
        now_ms: Time,
        limit: usize,
    ) -> Vec<(&SimProblemEntry, f64)> {
        if limit == 0 || self.sim_problems.is_empty() {
            return Vec::new();
        }
        let visible: Vec<&SimProblemEntry> = self
            .sim_problems
            .values()
            .filter(|entry| scope.allows(&entry.audience, Some(entry.problem_id), now_ms))
            .collect();
        if visible.is_empty() {
            return Vec::new();
        }

        let query_terms = tokenize_sim_terms(query_text);
        let mut bm25_hits: Vec<(EventId, f64)> = Vec::new();
        if !query_terms.is_empty() {
            let mut docs: Vec<(EventId, BTreeMap<String, usize>, usize)> =
                Vec::with_capacity(visible.len());
            let mut total_len = 0_usize;
            let mut df: BTreeMap<String, usize> = BTreeMap::new();

            for entry in &visible {
                let mut tf: BTreeMap<String, usize> = BTreeMap::new();
                let mut doc_len = 0_usize;
                let mut push_chunk = |chunk: &str| {
                    for tok in chunk
                        .split(|c: char| !c.is_alphanumeric())
                        .filter(|t| !t.is_empty())
                    {
                        doc_len += 1;
                        let lower = tok.to_lowercase();
                        if query_terms.contains(&lower) {
                            *tf.entry(lower).or_insert(0) += 1;
                        }
                    }
                };
                push_chunk(&entry.root_cause);
                if let Some(cap) = &entry.capability_id {
                    push_chunk(cap.as_str());
                }
                if let Some(dom) = &entry.domain {
                    push_chunk(dom.as_str());
                }
                for att in &entry.attempts {
                    push_chunk(&att.what);
                    if let Some(pred) = &att.predicted {
                        push_chunk(pred);
                    }
                }
                total_len += doc_len;
                for term in tf.keys() {
                    *df.entry(term.clone()).or_insert(0) += 1;
                }
                docs.push((entry.problem_id, tf, doc_len));
            }

            let n_docs = visible.len() as f64;
            let avgdl = (total_len as f64 / n_docs).max(1.0);
            const K1: f64 = 1.2;
            const B: f64 = 0.75;
            for (pid, tf, doc_len) in docs {
                if tf.is_empty() {
                    continue;
                }
                let mut score = 0.0_f64;
                for term in &query_terms {
                    let Some(&f) = tf.get(term) else {
                        continue;
                    };
                    let n_q = df.get(term).copied().unwrap_or(0) as f64;
                    let idf = ((n_docs - n_q + 0.5) / (n_q + 0.5) + 1.0).ln();
                    let f_f64 = f as f64;
                    let denom = f_f64 + K1 * (1.0 - B + B * (doc_len as f64 / avgdl));
                    score += idf * (f_f64 * (K1 + 1.0)) / denom;
                }
                if score > 0.0 && score.is_finite() {
                    bm25_hits.push((pid, score));
                }
            }
        }
        bm25_hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut vec_hits: Vec<(EventId, f64)> = Vec::new();
        if !query_embeddings.is_empty() {
            for entry in &visible {
                if let Some(emb) = &entry.embedding
                    && let Some(cos) =
                        max_matching_cosine(query_embeddings, core::slice::from_ref(emb))
                    && cos > 0.0
                    && cos.is_finite()
                {
                    vec_hits.push((entry.problem_id, cos));
                }
            }
            vec_hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }

        let bm25_ranks = sim_competition_ranks(&bm25_hits);
        let vec_ranks = sim_competition_ranks(&vec_hits);
        const RRF_K: f64 = 60.0;

        let mut ranked: Vec<(&SimProblemEntry, f64)> = Vec::new();
        for entry in visible {
            let r_bm25 = bm25_ranks
                .get(&entry.problem_id)
                .map_or(0.0, |&r| 1.0 / (RRF_K + r as f64));
            let r_vec = vec_ranks
                .get(&entry.problem_id)
                .map_or(0.0, |&r| 1.0 / (RRF_K + r as f64));
            let rrf = r_bm25 + r_vec;
            if rrf > 0.0 {
                ranked.push((entry, rrf));
            }
        }
        ranked.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.0.updated_at_ms.cmp(&a.0.updated_at_ms))
                .then_with(|| a.0.problem_id.cmp(&b.0.problem_id))
        });
        ranked.truncate(limit);
        ranked
    }

    /// Removes actor-scoped episodes, lessons, and procedures for `hard_forget`.
    pub fn remove_actor(&mut self, actor: &ActorId) {
        self.forget(&[], std::slice::from_ref(actor));
    }
}

fn tokenize_sim_terms(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn sim_competition_ranks(sorted_desc: &[(EventId, f64)]) -> BTreeMap<EventId, usize> {
    let mut ranks = BTreeMap::new();
    let mut prev_score: Option<f64> = None;
    let mut current_rank = 1_usize;
    for (idx, &(eid, score)) in sorted_desc.iter().enumerate() {
        if let Some(prev) = prev_score
            && (prev - score).abs() > 1e-12
        {
            current_rank = idx + 1;
        }
        ranks.insert(eid, current_rank);
        prev_score = Some(score);
    }
    ranks
}

/// Checks whether all required capabilities exist in `catalog` (when non-empty) and whether
/// either a direct schema hash matches any required capability or the combined canonical digest matches.
#[must_use]
pub fn schema_matches_catalog(
    required_cap_ids: &[CapabilityId],
    procedure_hash: &CapabilitySchemaHash,
    catalog: &BTreeMap<CapabilityId, CapabilityCatalogEntry>,
) -> bool {
    if required_cap_ids.is_empty() || catalog.is_empty() {
        return true;
    }
    let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(required_cap_ids.len());
    for cap_id in required_cap_ids {
        let Some(entry) = catalog.get(cap_id) else {
            return false;
        };
        if !entry.active {
            return false;
        }
        pairs.push((
            cap_id.as_str(),
            entry.descriptor.capability_schema_hash.as_str(),
        ));
    }
    if pairs.len() == 1 {
        return procedure_hash.as_str() == pairs[0].1;
    }
    pairs.sort_unstable();
    let mut combined = String::new();
    for (id, h) in pairs {
        combined.push_str(id);
        combined.push(':');
        combined.push_str(h);
        combined.push(';');
    }
    let digest = crate::blake3::to_hex(&crate::blake3::hash(combined.as_bytes()));
    procedure_hash.as_str() == digest
}

/// Computes canonical [`CapabilitySchemaHash`] over a sequence of `(CapabilityId, schema_hash)` entries.
#[must_use]
pub fn compute_procedure_schema_hash<'a>(
    caps: impl IntoIterator<Item = (&'a CapabilityId, &'a CapabilitySchemaHash)>,
) -> CapabilitySchemaHash {
    let mut items: Vec<(&str, &str)> = caps
        .into_iter()
        .map(|(id, h)| (id.as_str(), h.as_str()))
        .collect();
    if items.len() == 1 {
        return CapabilitySchemaHash::new(items[0].1.to_owned());
    }
    items.sort_unstable();
    let mut combined = String::new();
    for (id, h) in items {
        combined.push_str(id);
        combined.push(':');
        combined.push_str(h);
        combined.push(';');
    }
    CapabilitySchemaHash::new(crate::blake3::to_hex(&crate::blake3::hash(
        combined.as_bytes(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_book_forget_scrubs_events_and_visible_scope_gates_lesson_audience() {
        let mut book = SkillBook::new();
        let priv_aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        let pub_aud = Audience::new([
            ActorId::new("alice"),
            ActorId::new("bob"),
            ActorId::new("soul"),
        ]);

        let priv_lesson = book
            .record_consolidated_lesson(RecordLessonParams {
                lesson_id: Some(EventId::new(100)),
                pattern: "private_guard".to_owned(),
                failure_signature: "sig_priv".to_owned(),
                failure_ids: vec![EventId::new(10), EventId::new(11)],
                contrastive_success_ids: vec![EventId::new(12)],
                domain: None,
                audience: priv_aud.clone(),
                taint: Taint::Trusted,
                now_ms: Time::from_millis(1_000),
            })
            .expect("priv lesson");
        let pub_lesson = book
            .record_consolidated_lesson(RecordLessonParams {
                lesson_id: Some(EventId::new(200)),
                pattern: "public_guard".to_owned(),
                failure_signature: "sig_pub".to_owned(),
                failure_ids: vec![EventId::new(20), EventId::new(21)],
                contrastive_success_ids: vec![],
                domain: None,
                audience: pub_aud.clone(),
                taint: Taint::Trusted,
                now_ms: Time::from_millis(1_000),
            })
            .expect("pub lesson");

        assert_eq!(priv_lesson.audience, priv_aud);
        assert_eq!(pub_lesson.audience, pub_aud);

        // VisibleScope for bob+soul sees only pub_lesson, never priv_lesson.
        let bob_scope = VisibleScope::new(
            Audience::new([ActorId::new("bob"), ActorId::new("soul")]),
            Some(PlaceId::new("room:public")),
        );
        let visible_to_bob = book.visible_lessons(&bob_scope, Time::from_millis(2_000));
        assert_eq!(visible_to_bob.len(), 1);
        assert_eq!(visible_to_bob[0].lesson_id, EventId::new(200));

        // Event-level hard-forget of failure_id=10 removes priv_lesson cleanly.
        book.forget(&[EventId::new(10)], &[]);
        assert!(!book.lessons.contains_key(&EventId::new(100)));
        assert!(book.lessons.contains_key(&EventId::new(200)));
    }

    #[test]
    fn skillforge_single_room_trial_promotes_through_active_to_stable_and_computes_ucb() {
        let mut book = SkillBook::new();
        let cap_id = CapabilityId::new("cap.reply");
        let cap_hash = CapabilitySchemaHash::new("blake3:reply_v1");
        let schema = compute_procedure_schema_hash([(&cap_id, &cap_hash)]);
        let empty_catalog = BTreeMap::new();

        // Single room with only 1 episode -> rejected.
        let rejected = book.extract_procedure_from_goal_chain(
            ExtractProcedureParams {
                procedure_id: Some(EventId::new(500)),
                source_goal_id: None,
                name: "single_ep_chat".to_owned(),
                steps: vec!["greet".to_owned()],
                required_cap_ids: vec![cap_id.clone()],
                capability_schema_hash: schema.clone(),
                places: vec![PlaceId::new("room:chat")],
                actors: vec![ActorId::new("alice")],
                audience: Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
                domain: Some(DomainId::new("chat")),
                source_event_ids: vec![EventId::new(1)],
                taint: Taint::Trusted,
                now_ms: Time::from_millis(1_000),
            },
            &empty_catalog,
        );
        assert!(rejected.is_none());

        // Single room with >= 2 distinct episodes -> admitted as Trial!
        let trial_proc = book
            .extract_procedure_from_goal_chain(
                ExtractProcedureParams {
                    procedure_id: Some(EventId::new(501)),
                    source_goal_id: None,
                    name: "chat_checkin_proc".to_owned(),
                    steps: vec!["summarize".to_owned(), "reply".to_owned()],
                    required_cap_ids: vec![cap_id.clone()],
                    capability_schema_hash: schema.clone(),
                    places: vec![PlaceId::new("room:chat")],
                    actors: vec![ActorId::new("alice")],
                    audience: Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
                    domain: Some(DomainId::new("chat")),
                    source_event_ids: vec![EventId::new(10), EventId::new(20)],
                    taint: Taint::Trusted,
                    now_ms: Time::from_millis(2_000),
                },
                &empty_catalog,
            )
            .expect("single-room multi-session trial procedure admitted");
        assert_eq!(trial_proc.state, ProcedureLifecycleState::Trial);
        assert_eq!(
            ProcedureLifecycleState::from_code(trial_proc.state.code()),
            Some(ProcedureLifecycleState::Trial)
        );

        // 2 successes promote Trial -> Active (posterior_mean >= 0.65).
        book.monitor_procedure_outcome(
            EventId::new(501),
            ReceiptOutcome::Done,
            Some(TerminationReason::Normal),
            Time::from_millis(3_000),
        );
        assert_eq!(
            book.procedures[&EventId::new(501)].state,
            ProcedureLifecycleState::Trial
        );
        book.monitor_procedure_outcome(
            EventId::new(501),
            ReceiptOutcome::Done,
            Some(TerminationReason::Normal),
            Time::from_millis(4_000),
        );
        assert_eq!(
            book.procedures[&EventId::new(501)].state,
            ProcedureLifecycleState::Active
        );

        // 4 more successes (total 6 -> post-lock verified, posterior_mean >= 0.80, cusum == 0) -> Stable!
        for step in 0..4u64 {
            book.monitor_procedure_outcome(
                EventId::new(501),
                ReceiptOutcome::Done,
                Some(TerminationReason::Normal),
                Time::from_millis(5_000 + step * 1_000),
            );
        }
        assert_eq!(
            book.procedures[&EventId::new(501)].state,
            ProcedureLifecycleState::Stable
        );
        assert_eq!(
            ProcedureLifecycleState::from_code(ProcedureLifecycleState::Stable.code()),
            Some(ProcedureLifecycleState::Stable)
        );

        // Add a second lower-reliability procedure to verify Bayesian UCB ranking.
        book.extract_procedure_from_goal_chain(
            ExtractProcedureParams {
                procedure_id: Some(EventId::new(502)),
                source_goal_id: None,
                name: "flaky_proc".to_owned(),
                steps: vec!["retry".to_owned()],
                required_cap_ids: vec![cap_id],
                capability_schema_hash: schema,
                places: vec![PlaceId::new("room:chat")],
                actors: vec![ActorId::new("alice")],
                audience: Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
                domain: Some(DomainId::new("chat")),
                source_event_ids: vec![EventId::new(30), EventId::new(40)],
                taint: Taint::Trusted,
                now_ms: Time::from_millis(9_000),
            },
            &empty_catalog,
        )
        .expect("second proc");
        // Give 502 6 trials with 3 failures -> lower posterior mean at same trial count!
        for (idx, ok) in [true, false, true, false, true, false]
            .into_iter()
            .enumerate()
        {
            book.monitor_procedure_outcome(
                EventId::new(502),
                if ok {
                    ReceiptOutcome::Done
                } else {
                    ReceiptOutcome::Failed
                },
                Some(TerminationReason::Normal),
                Time::from_millis(10_000 + (idx as u64) * 1_000),
            );
        }
        let ucb_scores = book.procedure_ucb_scores(DEFAULT_PROC_UCB_C);
        assert!(
            ucb_scores[&EventId::new(501)] > ucb_scores[&EventId::new(502)],
            "reliable Stable procedure must outscore flaky procedure under Bayesian UCB"
        );
    }
}
