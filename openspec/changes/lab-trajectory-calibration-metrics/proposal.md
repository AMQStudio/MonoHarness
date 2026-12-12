# Proposal — lab-trajectory-calibration-metrics

## Why

The authoritative `multiday-chat-lab` spec requires `crates/lab` to compute `trajectory_checkpoint_ece` with early and late signed calibration errors, and its scenario requires the metrics report to populate all three keys. The producer is missing: `compute_run_metrics_full` in `crates/lab/src/metrics.rs` derives `credence_brier`/`credence_ece` from `CalibrationRecorded` samples but never records the trio, and no other producer exists (verified: the three names appear only in the spec and in the dev-suite coverage test expectation). The offline suite test `timing_budgets_sealed_refusal_and_22_metric_suite_coverage` therefore fails on the union of produced keys across development scenarios. Every other expected key in that test has a producer (all pre-trio keys pass; post-trio Wave B keys `stale_replan_leak_rate` through `inalienable_approval_spoof_blocks` have compute functions and record entries) — the trio is the sole gap. Data exists: scenario `RecordCalibration` ops drive `Core::record_calibration_outcome`, appending full `CalibrationRecorded` verdict events, so this is a metrics-derivation gap, not fabricated data.

## What Changes

- In the existing credence section of `compute_run_metrics_full`, derive the trio from the same ordered `CalibrationRecorded` samples: split by count into early (first half) and late (second half) segments; signed error per segment is mean confidence minus accuracy; `trajectory_checkpoint_ece` is the count-weighted mean of the two segment 10-bin ECEs (same binning as `credence_ece`).
- Record all three as row-14 entries with formulas; below two samples they are unavailable with an explicit reason (never invented values; populated brain-map excludes unavailable entries, preserving the minimal-scenario contract).
- No alias keys (`ece`/`tc_ece`/`brier`/`aurc`): the spec scenario prose uses shorthand for the existing `credence_ece`/`credence_brier` keys and no such aliases exist anywhere; duplicating keys is out of scope.
- Tests: focused metrics unit tests (hand-computed early/late/trajectory values from synthetic calibration events; single-sample unavailability). The suite coverage test itself is unchanged.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `multiday-chat-lab`: derivation, availability rule, and formulas for the trajectory calibration trio are pinned.

## Impact

- Code: `crates/lab/src/metrics.rs` only (credence section + tests). No core, protocol, scenario-data, or sealed changes; no live Lab.
- Verification (coordinator): metrics unit tests, the timing-budgets coverage test, full `security_and_ablation` suite, clippy.
