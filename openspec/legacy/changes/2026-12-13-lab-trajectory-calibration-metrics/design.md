# Design — lab-trajectory-calibration-metrics

## Context (verified)

- Spec: `openspec/specs/multiday-chat-lab/spec.md` — requirement "Multi-checkpoint trajectory calibration and proactive/governance Lab metrics" SHALL compute `trajectory_checkpoint_ece` with early/late signed errors while preserving `tc_ece`; scenario requires all three populated alongside existing calibration metrics for a multi-day trajectory with labeled gate decisions across multiple checkpoints.
- Data: lab driver `RecordCalibration` ops call `Core::record_calibration_outcome` (non-External sets only), appending `CalibrationRecorded { conf_0_20, correct }` verdict events in scenario order. Credence scenarios (e.g. dev-05) exercise this repeatedly.
- Producer gap: `compute_run_metrics_full` collects `cal_samples` (probability, outcome) pairs in event order and records `credence_brier` + 10-bin `credence_ece` (row 14) only. `brain_map_metrics` populated assembly copies every entry with a value verbatim (no renames), so missing entries can never surface.
- Coverage test: union over development scenario runs (seeds 1..5) must contain every listed key; all keys before the trio pass, post-trio Wave B keys have producers, trio absent everywhere.

## Goals / Non-Goals

Goals: populate the exact spec trio from real calibration samples with documented formulas; preserve unavailable-not-zero semantics; leave the coverage test and all other metrics untouched.

Non-goals: alias keys `ece`/`tc_ece`/`brier`/`aurc` (spec shorthand; actual keys are `credence_ece`/`credence_brier`/`aurc` absent — duplicating surfaces needs a separate justified change); scenario data changes; sealed access; live runs.

## Decisions

1. Segment split by sample count in event order: early is the first floor(n/2) samples, late the remainder. Deterministic, timestamp-free, mirrors F1-improvement mid-split precedent in the same function.
2. Signed error per segment: (sum of probabilities − sum of outcomes) / count. Positive means overconfident. Early segment uses only early samples even when n is odd (late segment is larger by one).
3. `trajectory_checkpoint_ece` = count-weighted mean of segment 10-bin ECEs, reusing the exact credence binning (10 bins over probability, min(p*10, 9)). Credence aggregate path unchanged.
4. Availability: fewer than two samples ⇒ all three entries recorded with value unavailable and reason "fewer than two CalibrationRecorded samples ...". Minimal-scenario contract (no invented values, empty populated map) preserved.
5. Row 14 (same credence family), formula strings state the derivation verbatim.

## Risks

- A development scenario union with no run carrying at least two calibration samples would still miss the trio — then the gap is scenario data, not producer; coordinator suite evidence decides. Credence scenarios are designed multi-checkpoint, so this is expected to clear.
- Segment ECE on tiny counts is coarse (documented by formulas); values are descriptive lab metrics, not gates.

## Acceptance

- Unit test: synthetic samples [(1,1),(0,0)] early and [(1,0),(1,0)] late give early signed 0, late signed 1.0, trajectory ECE 0.5.
- Unit test: one sample gives all three unavailable with reasons.
- Coordinator: timing-budgets coverage test and full `security_and_ablation` suite green; clippy clean.
