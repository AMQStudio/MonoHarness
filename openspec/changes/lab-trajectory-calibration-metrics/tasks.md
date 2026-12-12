# Tasks — lab-trajectory-calibration-metrics

Rules: coordinator runs all cargo; worker ran none. Sealed scenarios never read; no live Lab. Coverage test unchanged.

## 1. Evidence (done)

- [x] 1.1 Confirm spec authority in `openspec/specs/multiday-chat-lab/spec.md` (trio required; scenario requires populated entries).
- [x] 1.2 Confirm producer gap: trio names absent from all `src` producers; `metrics.rs` credence section records only `credence_brier`/`credence_ece`; populated assembly copies valued entries verbatim.
- [x] 1.3 Confirm data path: driver `RecordCalibration` ops → `Core::record_calibration_outcome` → ordered `CalibrationRecorded` events consumed as `cal_samples`.
- [x] 1.4 Confirm all other coverage-test keys have producers (pre-trio pass; post-trio Wave B compute fns + record entries present); plain alias keys absent everywhere (non-goal, design Decision).

## 2. Spec materialization

- [x] 2.1 Place proposal/design/delta/tasks under `openspec/changes/lab-trajectory-calibration-metrics/`; run `openspec validate lab-trajectory-calibration-metrics --strict` and record result. — Done: valid (2026-12-12).

## 3. Implementation

- [x] 3.1 In `crates/lab/src/metrics.rs` credence section, after `credence_ece` entry: split `cal_samples` at floor(n/2); compute signed ECEs and segment 10-bin ECEs; count-weighted trajectory ECE; record three row-14 entries with formulas and unavailability reason for fewer than two samples.
- [x] 3.2 Keep credence aggregate computation byte-identical in behavior; no other metric, scenario, or test-expectation changes. — Done: only appended trio block + one unit test in `metrics.rs`; coverage test untouched.

## 4. Focused tests (authored; coordinator executes)

- [x] 4.1 Unit test with synthetic calibration events: early [(1,1),(0,0)], late [(1,0),(1,0)] gives early signed 0, late signed 1.0, trajectory ECE 0.5 (scaled-rounding tolerance), entries populated in brain-map. — Done (authored `trajectory_checkpoint_trio_derives_from_calibration_samples`; execution pending 5.1).
- [x] 4.2 Unit test: single calibration sample gives all three entries unavailable with reasons and absent from populated map; empty input likewise (existing minimal contract). — Done (same test, second half; execution pending 5.1).
- [x] 4.3 Unit test extension: odd-count split direction + weighted denominator (n=3: early 0, late 1.0, trajectory 2/3), negative signed error (underconfident early: -1.0), and zero-sample unavailability with populated-map absence. — Done (authored in same test; execution pending 5.1).

## 5. Coordinator verification

- [x] 5.1 `cargo test -p monoharness-lab trajectory_checkpoint` — new unit tests pass. — Done: coordinator-reported 1/1 passed including odd-count, negative-signed, and unavailable cases (2026-12-12).
- [x] 5.2 `cargo test -p monoharness-lab timing_budgets_sealed_refusal_and_22_metric_suite_coverage` — trio present in dev-suite union; full `security_and_ablation` suite green. — Done: coordinator-reported full `security_and_ablation` 6/6 passed; previously failing timing-budgets test now passes.
- [x] 5.3 `cargo clippy --workspace -- -D warnings` clean. — Done: coordinator-reported passed after Lab changes (2026-12-12).

## 6. Close-out

- [x] 6.1 Attach coordinator evidence to checked tasks. Archive only after 5.1–5.3 green (separate approval; not in this dispatch). — Done for evidence (5.1–5.3 recorded); archive NOT performed, remains separate approval and this change stays active.
