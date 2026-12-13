//! Trace-Pinned deterministic replay from verified snapshots + log tail (`tasks.md` 4.4).
//!
//! Slim Core V2 replay reconstructs [`CoreState`] from a verified snapshot (or empty state) and
//! applies all subsequent log records in [`LogSeq`] order, verifying every recorded
//! [`EventKind::Decision`] trace (`outcome`, `reason`, `probability`, and `draw`).

use crate::blake3;
use crate::config::CoreConfig;
use crate::event::{DecisionOutcome, EventDetail, EventKind, LogSeq};
use crate::gate::DecisionReason;
use crate::ports::{SnapshotCheckpoint, Store};
use crate::state::CoreState;
use crate::{CoreError, RecoveryReport};

/// Replay mode retained for API compatibility; recorded deterministic traces are
/// verified identically in both modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayMode {
    #[default]
    Pinned,
    Unpinned,
}

/// Recorded values extracted from a [`EventKind::Decision`] log event.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedDecisionValue {
    pub seq: LogSeq,
    pub event_id: monoharness_protocol::EventId,
    pub target_event_id: monoharness_protocol::EventId,
    pub outcome: DecisionOutcome,
    pub probability: f64,
    pub draw: f64,
    pub reason: Option<DecisionReason>,
}

/// First Trace-Pinned divergence detected during [`replay_from_checkpoint`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayMismatch {
    pub seq: LogSeq,
    pub event_id: monoharness_protocol::EventId,
    pub target_event_id: monoharness_protocol::EventId,
    pub field: String,
    pub recorded: RecordedDecisionValue,
    pub detail: String,
}

/// Summary report returned by [`replay_log`] and [`replay_from_checkpoint`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayReport {
    pub state: CoreState,
    pub recovery: RecoveryReport,
    pub verified_decisions: usize,
    pub mismatches: Vec<ReplayMismatch>,
    pub active_config: CoreConfig,
}

impl ReplayReport {
    /// Returns `true` when all recorded decisions passed Trace-Pinned verification.
    #[must_use]
    pub fn is_exact(&self) -> bool {
        self.mismatches.is_empty()
    }
}

/// Replays the full log from seq `0` in `mode`.
pub fn replay_log<S: Store>(store: &S, mode: ReplayMode) -> Result<ReplayReport, CoreError> {
    replay_from_checkpoint(store, None, mode)
}

/// Replays from optional verified `checkpoint` + subsequent log tail in [`LogSeq`] order,
/// performing Trace-Pinned validation on every recorded `Decision` event.
pub fn replay_from_checkpoint<S: Store>(
    store: &S,
    checkpoint: Option<&SnapshotCheckpoint>,
    _mode: ReplayMode,
) -> Result<ReplayReport, CoreError> {
    let (mut state, snapshot_cursor, mut active_config) = match checkpoint {
        Some(ckpt) => {
            let actual = blake3::hash(&ckpt.bytes);
            if actual != ckpt.blake3 {
                return Err(CoreError::SnapshotChecksumMismatch {
                    snapshot_id: ckpt.snapshot_id.clone(),
                    expected: blake3::to_hex(&ckpt.blake3),
                    actual: blake3::to_hex(&actual),
                });
            }
            let decoded = CoreState::decode_snapshot(&ckpt.bytes)?;
            let resolved_cfg = match decoded.recorded_config.clone() {
                Some(cfg) => cfg,
                None => find_latest_config_up_to(store, ckpt.cursor)?,
            };
            resolved_cfg.validate()?;
            (decoded, Some(ckpt.cursor), resolved_cfg)
        }
        None => {
            let default_cfg = CoreConfig::default();
            let mut st = CoreState::new();
            st.sync_config(&default_cfg);
            (st, None, default_cfg)
        }
    };

    let mut cursor = snapshot_cursor;
    let mut replayed_events = 0usize;
    let mut verified_decisions = 0usize;
    let mut mismatches = Vec::new();

    loop {
        let batch = store.read_after_seq(cursor, 256)?;
        if batch.is_empty() {
            break;
        }
        for rec in batch {
            cursor = Some(rec.seq);

            match rec.kind {
                EventKind::ConfigLoaded => {
                    if let Some(EventDetail::ConfigLoaded { config, .. }) = &rec.detail {
                        config.validate()?;
                        active_config = (**config).clone();
                    }
                    state.apply_event(&rec);
                    replayed_events += 1;
                    continue;
                }
                EventKind::Decision => {
                    if let Some(EventDetail::Decision {
                        target_event_id,
                        outcome,
                        salience,
                        probability,
                        draw,
                        reason,
                        trace: Some(tr),
                        ..
                    }) = &rec.detail
                        && *outcome != DecisionOutcome::DoorBlocked
                        && *outcome != DecisionOutcome::Processed
                    {
                        verified_decisions += 1;
                        let recorded_val = RecordedDecisionValue {
                            seq: rec.seq,
                            event_id: rec.id,
                            target_event_id: *target_event_id,
                            outcome: *outcome,
                            probability: *probability,
                            draw: *draw,
                            reason: *reason,
                        };

                        if (*salience - tr.probability).abs() > 1e-12 && mismatches.is_empty() {
                            mismatches.push(ReplayMismatch {
                                seq: rec.seq,
                                event_id: rec.id,
                                target_event_id: *target_event_id,
                                field: "salience".to_owned(),
                                recorded: recorded_val,
                                detail: format!(
                                    "event salience={} != trace probability={}",
                                    salience, tr.probability
                                ),
                            });
                        } else if let Some((field, detail)) = verify_trace_pinned(&recorded_val, tr)
                            && mismatches.is_empty()
                        {
                            mismatches.push(ReplayMismatch {
                                seq: rec.seq,
                                event_id: rec.id,
                                target_event_id: *target_event_id,
                                field,
                                recorded: recorded_val,
                                detail,
                            });
                        }
                    }
                }
                _ => {}
            }

            state.apply_event(&rec);
            replayed_events += 1;
        }
    }

    Ok(ReplayReport {
        state,
        recovery: RecoveryReport {
            snapshot_cursor,
            replayed_events,
            resumed_inputs: Vec::new(),
        },
        verified_decisions,
        mismatches,
        active_config,
    })
}

fn verify_trace_pinned(
    rec: &RecordedDecisionValue,
    tr: &crate::gate::DecisionTrace,
) -> Option<(String, String)> {
    if rec.outcome != tr.outcome {
        return Some((
            "outcome".to_owned(),
            format!(
                "event outcome {:?} != trace outcome {:?}",
                rec.outcome, tr.outcome
            ),
        ));
    }
    if rec.reason.is_some_and(|r| r != tr.reason) {
        return Some((
            "reason".to_owned(),
            format!(
                "event reason {:?} != trace reason {:?}",
                rec.reason, tr.reason
            ),
        ));
    }
    if (rec.probability - tr.probability).abs() > 1e-12 {
        return Some((
            "probability".to_owned(),
            format!("event p={} != trace p={}", rec.probability, tr.probability),
        ));
    }
    if (rec.draw - tr.draw).abs() > 1e-12 {
        return Some((
            "draw".to_owned(),
            format!("event draw={} != trace draw={}", rec.draw, tr.draw),
        ));
    }
    if tr.reason == DecisionReason::Commitment
        && (!tr.commitment_bypass || tr.outcome != DecisionOutcome::Go)
    {
        return Some((
            "commitment_bypass".to_owned(),
            "commitment decision must have commitment_bypass=true and outcome=Go".to_owned(),
        ));
    }
    None
}

fn find_latest_config_up_to<S: Store>(store: &S, max_seq: LogSeq) -> Result<CoreConfig, CoreError> {
    let mut found: Option<CoreConfig> = None;
    let mut cursor: Option<LogSeq> = None;
    loop {
        let batch = store.read_after_seq(cursor, 256)?;
        if batch.is_empty() {
            break;
        }
        for rec in batch {
            if rec.seq > max_seq {
                return Ok(found.unwrap_or_default());
            }
            cursor = Some(rec.seq);
            if rec.kind == EventKind::ConfigLoaded
                && let Some(EventDetail::ConfigLoaded { config, .. }) = &rec.detail
            {
                found = Some((**config).clone());
            }
        }
    }
    Ok(found.unwrap_or_default())
}
