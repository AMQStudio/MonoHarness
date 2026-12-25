//! Snapshot-isolated sleep consolidation (`episodes`, `fade`, `skills`).

pub mod episodes;
pub mod fade;
pub mod skills;

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{EventId, Taint, Time};
use serde::{Deserialize, Serialize};

use crate::config::CoreConfig;
use crate::event::LogSeq;

pub use episodes::{
    EpisodeAdmitParams, EpisodeBook, EpisodeEventOutcome, EpisodeRecord, EpisodeState,
    MAX_ACTIVE_THREADS_PER_SCOPE, canonical_audience_hash, participant_jaccard,
};
pub use fade::{
    DEFAULT_MAX_FADE_FRACTION, FadeCandidate, PREFERENCE_ANCHOR_CONCEPT,
    is_protected_preference_anchor, select_fade_candidates, select_fade_candidates_guarded,
};
pub use skills::{
    DEFAULT_PROC_UCB_C, ExtractProcedureParams, FailureEpisodeRecord, LessonEntry,
    MAX_SIM_ATTEMPTS_PER_PROBLEM, MAX_SIM_PROBLEMS, ProcedureLifecycleState,
    ProcedureMonitorOutcome, RecordLessonParams, RecordSimAttemptParams, RegisterProcedureParams,
    SimAttemptOutcome, SimAttemptRecord, SimModelCondition, SimProblemEntry, SkillBook,
    SuccessEpisodeRecord, TrackedProcedure, compute_procedure_schema_hash, schema_matches_catalog,
};

/// Evaluated sleep trigger decision at time `now_ms`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SleepTriggerStatus {
    pub should_trigger: bool,
    pub unconsolidated_count: usize,
    pub idle_elapsed_ms: u64,
    pub effective_t_idle_ms: u64,
}

/// Active or interrupted snapshot-isolated sleep consolidation run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSleepRun {
    pub run_id: EventId,
    pub snapshot_ms: Time,
    pub snapshot_seq: LogSeq,
    pub covered_event_ids: Vec<EventId>,
    pub pending_episode_ids: Vec<EventId>,
    pub completed_episode_ids: Vec<EventId>,
    pub produced_gist_ids: Vec<EventId>,
    pub episode_taints: BTreeMap<EventId, Taint>,
    pub tokens_used: u64,
    /// The episode whose gist the model was asked for last; one is asked at a time.
    pub asked: Option<EventId>,
    /// Nothing is asked before this: an answer is under way, or one did not come.
    pub quiet_until: Time,
    /// How many times in a row no gist came back.
    pub misses: u32,
}

/// How long the answer for one episode may take. Each miss in a row doubles it.
pub const EPISODE_WAIT_MS: u64 = 15 * 60_000;

/// Minimum elapsed time since last sleep before the 03:00 local night fallback fires (24 h).
pub const NIGHT_FALLBACK_INTERVAL_MS: u64 = 86_400_000;
/// Local hour (0..=23) for the night fallback sleep consolidation window.
pub const NIGHT_FALLBACK_HOUR: u32 = 3;

/// Returns `true` when a soul has pending episodes, has not slept in 24 h, and is in the 03:00 local hour.
#[must_use]
pub fn is_night_fallback_due(
    unconsolidated_count: usize,
    last_sleep_ms: Option<Time>,
    now_ms: Time,
    local_hour: Option<u32>,
) -> bool {
    unconsolidated_count > 0
        && local_hour == Some(NIGHT_FALLBACK_HOUR)
        && last_sleep_ms
            .is_none_or(|last| now_ms.saturating_sub_ms(last) >= NIGHT_FALLBACK_INTERVAL_MS)
}

/// Evaluates whether snapshot-isolated sleep consolidation should trigger via idle
/// (`>= sleep_min_episodes` AND `idle >= sleep_idle_ms`) or 03:00 local night fallback
/// when `local_hour` (in the soul's IANA timezone) is provided.
#[must_use]
pub fn evaluate_sleep_trigger(
    unconsolidated_count: usize,
    last_activity_ms: Option<Time>,
    last_sleep_ms: Option<Time>,
    now_ms: Time,
    local_hour: Option<u32>,
    config: &CoreConfig,
) -> SleepTriggerStatus {
    let idle_elapsed_ms = last_activity_ms.map_or(0, |last| now_ms.saturating_sub_ms(last));
    let effective_t_idle_ms = config.sleep_idle_ms;
    let idle_due = unconsolidated_count >= config.sleep_min_episodes
        && last_activity_ms.is_some()
        && idle_elapsed_ms >= effective_t_idle_ms;
    let night_due = is_night_fallback_due(unconsolidated_count, last_sleep_ms, now_ms, local_hour);
    let should_trigger =
        config.sleep_enabled && unconsolidated_count > 0 && (idle_due || night_due);

    SleepTriggerStatus {
        should_trigger,
        unconsolidated_count,
        idle_elapsed_ms,
        effective_t_idle_ms,
    }
}

/// Computes monotonic `min(trust)` taint across a set of source events.
#[must_use]
pub fn join_episode_taint<'a>(taints: impl IntoIterator<Item = &'a Taint>) -> Taint {
    let mut acc: Option<Taint> = None;
    for &t in taints {
        acc = Some(match acc {
            None => t,
            Some(prev) => prev.combine(t),
        });
    }
    acc.unwrap_or(Taint::Untrusted)
}

/// Deduplicates episode IDs preserving deterministic order while skipping already-completed ones.
#[must_use]
pub fn remaining_unconsolidated_episodes(
    candidates: &[EventId],
    completed: &BTreeSet<EventId>,
) -> Vec<EventId> {
    candidates
        .iter()
        .copied()
        .filter(|id| !completed.contains(id))
        .collect()
}

#[cfg(test)]
mod sleep_schedule_tests {
    use super::*;

    #[test]
    fn night_fallback_requires_pending_episodes_24h_gap_local_03_and_sleep_enabled() {
        let cfg = CoreConfig::default();
        let now = Time::from_millis(2 * NIGHT_FALLBACK_INTERVAL_MS);
        let old = Time::from_millis(NIGHT_FALLBACK_INTERVAL_MS);
        let recent = Time::from_millis(2 * NIGHT_FALLBACK_INTERVAL_MS - 1_000);
        assert!(evaluate_sleep_trigger(1, None, Some(old), now, Some(3), &cfg).should_trigger);
        assert!(!evaluate_sleep_trigger(1, None, Some(old), now, Some(2), &cfg).should_trigger);
        assert!(!evaluate_sleep_trigger(1, None, Some(old), now, None, &cfg).should_trigger);
        assert!(!evaluate_sleep_trigger(1, None, Some(recent), now, Some(3), &cfg).should_trigger);
        assert!(!evaluate_sleep_trigger(0, None, Some(old), now, Some(3), &cfg).should_trigger);
        let mut off = cfg;
        off.sleep_enabled = false;
        assert!(
            !evaluate_sleep_trigger(4, Some(Time::from_millis(0)), Some(old), now, Some(3), &off)
                .should_trigger
        );
    }

    #[test]
    fn ensure_night_sleep_monitor_arms_core_book_03_cron_entry() {
        let mut core = crate::Core::open(crate::MemStore::new(), CoreConfig::default()).unwrap();
        let now = Time::from_millis(1_000);
        crate::ensure_night_sleep_monitor(&mut core, now).unwrap();
        let monitors: Vec<_> = core
            .state()
            .expectation_book
            .expectations
            .values()
            .filter(|e| {
                e.kind == monoharness_protocol::ExpectKind::Monitor
                    && e.condition == "system:night_sleep_fallback"
            })
            .collect();
        assert_eq!(monitors.len(), 1);
        assert!(monitors[0].is_active());
    }
}
