//! Deterministic gate decision assembly: commitment breaker -> `Go`, otherwise
//! neutral-fallback `Silent`, with a Trace-Pinned [`DecisionTrace`].

use monoharness_protocol::EventId;
use serde::{Deserialize, Serialize};

use crate::event::DecisionOutcome;
use crate::rng::SeededRng;

/// Canonical reason recorded on a Slim Core V2 gate decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionReason {
    /// Hard commitment breaker (`Go`).
    Commitment,
    /// Selected `Note` band.
    NoteBand,
    /// Selected `Silent` (below `Go`/`Note`/`Wait`).
    BelowNoteBand,
    /// Inbound door held or refused the event.
    DoorBlocked,
    /// Crash recovery resumed an interrupted input without calling a model.
    Recovered,
    /// Open `wait` expectation yielded when a third party answered first.
    Yielded,
    /// Percept matched an open `Effect` prediction and was marked self-caused without appraisal.
    SelfCaused,
    /// Neutral fallback yielded deterministic `Silent`.
    NeutralFallback,
    /// Deferred patience (`Silent` this turn + `OpenWait` armed).
    WaitDeferral,
}

impl DecisionReason {
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Commitment => 1,
            Self::NoteBand => 4,
            Self::BelowNoteBand => 5,
            Self::DoorBlocked => 6,
            Self::Recovered => 7,
            Self::Yielded => 8,
            Self::SelfCaused => 9,
            Self::NeutralFallback => 10,
            Self::WaitDeferral => 12,
        }
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Commitment),
            4 => Some(Self::NoteBand),
            5 => Some(Self::BelowNoteBand),
            6 => Some(Self::DoorBlocked),
            7 => Some(Self::Recovered),
            8 => Some(Self::Yielded),
            9 => Some(Self::SelfCaused),
            10 => Some(Self::NeutralFallback),
            12 => Some(Self::WaitDeferral),
            _ => None,
        }
    }
}

/// Deterministic commitment-breaker triggers (`CommitmentBreaker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CommitmentInputs {
    /// Turn was explicitly allocated or directly addressed to the soul.
    pub turn_allocated: bool,
    /// Event fires or answers an open expectation / prediction.
    pub fires_or_answers_expectation: bool,
    /// Event continues an active chain of the soul's own work.
    pub continues_active_chain: bool,
}

impl CommitmentInputs {
    /// Returns `true` if any deterministic commitment trigger is active.
    #[must_use]
    pub const fn any(&self) -> bool {
        self.turn_allocated || self.fires_or_answers_expectation || self.continues_active_chain
    }
}

/// Self-contained Trace-Pinned decision record persisted on [`crate::event::EventDetail::Decision`].
///
/// Replay verifies recorded outcomes directly without requiring
/// floating-point re-execution across CPUs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionTrace {
    pub commitment_bypass: bool,
    pub self_caused: bool,
    pub draw: f64,
    pub probability: f64,
    pub outcome: DecisionOutcome,
    pub reason: DecisionReason,
}

/// Outcome of evaluating the V2 gate for one percept or backlog chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct GateOutcome {
    pub outcome: DecisionOutcome,
    pub reason: DecisionReason,
    pub wait_delta_ms: u64,
    pub probability: f64,
    pub draw: f64,
    pub trace: DecisionTrace,
}

impl DecisionTrace {
    /// Returns an audit tag when speech was withheld for an inspectable reason.
    #[must_use]
    pub fn silence_audit_reason(&self) -> Option<&'static str> {
        match self.outcome {
            DecisionOutcome::Note => Some("note_band"),
            DecisionOutcome::DoorBlocked => Some("door_blocked"),
            DecisionOutcome::Silent => match self.reason {
                DecisionReason::Yielded => Some("yielded"),
                DecisionReason::NeutralFallback => Some("neutral_fallback"),
                DecisionReason::WaitDeferral => Some("wait_deferral"),
                _ => None,
            },
            DecisionOutcome::Go | DecisionOutcome::Processed => None,
        }
    }
}

/// Evaluates the deterministic gate for one visible event: a hard commitment
/// bypass yields `Go`; everything else falls back to neutral `Silent`.
#[must_use]
pub fn decide_gate(commitments: CommitmentInputs) -> GateOutcome {
    let commitment_bypass = commitments.any();
    let (outcome, reason, probability) = if commitment_bypass {
        (DecisionOutcome::Go, DecisionReason::Commitment, 1.0_f64)
    } else {
        (
            DecisionOutcome::Silent,
            DecisionReason::NeutralFallback,
            0.0_f64,
        )
    };
    let trace = DecisionTrace {
        commitment_bypass,
        self_caused: false,
        draw: 0.0,
        probability,
        outcome,
        reason,
    };
    GateOutcome {
        outcome,
        reason,
        wait_delta_ms: 0,
        probability,
        draw: 0.0,
        trace,
    }
}

/// Maximum baseline peer jitter (`ms`) added to `OpenWait.due_ms` in multi-bot / specialist rooms.
pub const OPEN_WAIT_PEER_JITTER_MAX_MS: f64 = 1_500.0;

/// Computes deterministic per-soul `OpenWait` jitter (`ms`) scaled by `(1 + 2 * peer_expertise_margin)`.
///
/// Returns `0` in single-participant or human-only rooms (`!room_has_automated_peers && margin <= 0.0`)
/// so human-only patience timing (`dev-08`) stays completely invariant.
#[must_use]
pub fn compute_open_wait_jitter_ms(
    seed: u64,
    draw_key: EventId,
    non_soul_audience: usize,
    room_has_automated_peers: bool,
    peer_expertise_margin: Option<f32>,
) -> u64 {
    let margin = peer_expertise_margin
        .filter(|v| v.is_finite())
        .map_or(0.0_f64, |v| f64::from(v.clamp(0.0, 1.0)));
    if non_soul_audience < 2 || (!room_has_automated_peers && margin <= 0.0) {
        return 0;
    }
    let unit = SeededRng::draw_unit(seed ^ 0x4A17_7E01, draw_key);
    let raw = (unit * OPEN_WAIT_PEER_JITTER_MAX_MS * (1.0 + 2.0 * margin)).floor();
    if raw.is_finite() && raw > 0.0 {
        raw as u64
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commitment_bypass_yields_go() {
        let out = decide_gate(CommitmentInputs {
            turn_allocated: true,
            fires_or_answers_expectation: false,
            continues_active_chain: false,
        });
        assert_eq!(out.outcome, DecisionOutcome::Go);
        assert_eq!(out.reason, DecisionReason::Commitment);
        assert!(out.trace.commitment_bypass);
        assert_eq!(out.probability, 1.0);
    }

    #[test]
    fn no_commitment_yields_neutral_silent() {
        let out = decide_gate(CommitmentInputs::default());
        assert_eq!(out.outcome, DecisionOutcome::Silent);
        assert_eq!(out.reason, DecisionReason::NeutralFallback);
        assert_eq!(out.probability, 0.0);
        assert!(!out.trace.commitment_bypass);
    }
}
