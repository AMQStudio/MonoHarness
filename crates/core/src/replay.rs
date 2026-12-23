//! Trace-Pinned deterministic replay from verified snapshots + log tail (`tasks.md` 4.4).
//!
//! Replay reconstructs [`CoreState`] from a verified snapshot (or empty state) and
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
            interrupted: crate::Interrupted::default(),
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

#[cfg(test)]
mod tests {
    use monoharness_protocol::{
        ActorId, Audience, EventId, OpaquePayload, OriginActor, PlaceId, Taint, Time,
    };

    use super::*;
    use crate::event::{EventRecord, NumericFeatures};
    use crate::mem_store::MemStore;

    fn populate_store(store: &mut MemStore) -> Vec<LogSeq> {
        let cfg = CoreConfig::default();
        let cfg_rec = EventRecord::new_root(
            EventKind::ConfigLoaded,
            Time::from_millis(10),
            ActorId::new("core"),
            PlaceId::new("core:config"),
            Audience::new([ActorId::new("core")]),
            OriginActor::new(ActorId::new("core")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::ConfigLoaded {
                config_blake3: [0x11; 32],
                config: Box::new(cfg),
            }),
        );
        let cfg_id = store.append(cfg_rec).expect("append config");
        let mut seqs = vec![store.get(cfg_id).expect("get").expect("present").seq];

        for i in 0..3u64 {
            let rec = EventRecord::new_root(
                EventKind::Percept,
                Time::from_millis(100 + i * 10),
                ActorId::new("owner"),
                PlaceId::new("cli:0"),
                Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
                OriginActor::new(ActorId::new("owner")),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(format!("msg-{i}").into_bytes()),
                Vec::new(),
                None,
            );
            let id = store.append(rec).expect("append percept");
            seqs.push(store.get(id).expect("get").expect("present").seq);
        }
        seqs
    }

    #[test]
    fn replay_produces_byte_identical_snapshots_across_runs_and_checkpoints() {
        let mut store_a = MemStore::new();
        let mut store_b = MemStore::new();
        let seqs_a = populate_store(&mut store_a);
        let _seqs_b = populate_store(&mut store_b);

        let rep_a = replay_log(&store_a, ReplayMode::Pinned).expect("replay a");
        let rep_b = replay_log(&store_b, ReplayMode::Pinned).expect("replay b");
        assert!(rep_a.is_exact());
        assert!(rep_b.is_exact());

        let snap_a = rep_a.state.encode_snapshot();
        let snap_b = rep_b.state.encode_snapshot();
        assert_eq!(snap_a, snap_b, "snapshot bytes must match across runs");
        assert_eq!(blake3::hash(&snap_a), blake3::hash(&snap_b));

        // Build checkpoint from prefix and replay tail.
        let mut prefix_store = MemStore::new();
        let prefix_seqs = populate_store(&mut prefix_store);
        let mid_cursor = prefix_seqs[1];
        let mut mid_state = CoreState::new();
        for seq in &prefix_seqs[..=1] {
            let rec = prefix_store
                .read_after_seq(Some(LogSeq::new(seq.as_u64().saturating_sub(1))), 1)
                .expect("read")
                .into_iter()
                .next()
                .expect("rec");
            mid_state.apply_event(&rec);
        }
        let mid_bytes = mid_state.encode_snapshot();
        let ckpt = SnapshotCheckpoint {
            snapshot_id: "snap-mid".to_owned(),
            cursor: mid_cursor,
            epoch: 0,
            blake3: blake3::hash(&mid_bytes),
            bytes: mid_bytes.clone(),
        };
        let rep_ckpt =
            replay_from_checkpoint(&prefix_store, Some(&ckpt), ReplayMode::Pinned).expect("ckpt");
        let snap_ckpt = rep_ckpt.state.encode_snapshot();
        assert_eq!(snap_ckpt, snap_a);
        assert_eq!(blake3::hash(&snap_ckpt), blake3::hash(&snap_a));
        assert_eq!(seqs_a.len(), prefix_seqs.len());

        // Corrupt checkpoint payload fails closed with SnapshotChecksumMismatch.
        let mut bad_bytes = mid_bytes;
        let last = bad_bytes.len() - 1;
        bad_bytes[last] ^= 0x01;
        let bad_ckpt = SnapshotCheckpoint {
            snapshot_id: "snap-bad".to_owned(),
            cursor: mid_cursor,
            epoch: 0,
            blake3: ckpt.blake3,
            bytes: bad_bytes,
        };
        let err = replay_from_checkpoint(&prefix_store, Some(&bad_ckpt), ReplayMode::Pinned)
            .expect_err("corrupt checkpoint must fail closed");
        assert!(matches!(err, CoreError::SnapshotChecksumMismatch { .. }));
    }

    #[test]
    fn replay_rejects_corrupt_snapshot_frame_even_with_matching_outer_checksum() {
        let store = MemStore::new();
        let mut bytes = CoreState::new().encode_snapshot();
        bytes[0] ^= 0xFF; // break MGSN magic
        let ckpt = SnapshotCheckpoint {
            snapshot_id: "snap-bad-magic".to_owned(),
            cursor: LogSeq::ZERO,
            epoch: 0,
            blake3: blake3::hash(&bytes),
            bytes,
        };
        let err = replay_from_checkpoint(&store, Some(&ckpt), ReplayMode::Pinned)
            .expect_err("bad magic must fail closed");
        assert!(matches!(err, CoreError::EventFormat(_)));
        let _ = EventId::new(0);
    }
}
