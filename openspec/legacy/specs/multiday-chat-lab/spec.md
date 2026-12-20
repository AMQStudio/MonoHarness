# multiday-chat-lab Specification

## Purpose
Defines multi-day longitudinal chat evaluation metrics, stateful continuous-timeline benchmark execution for `pm_bench`, and six offline multi-day, adversarial, and multi-agent Lab scenarios (`dev-09..13`, `val-03`) executed at `$0` API cost without touching `lab/scenarios/sealed/`.

## Requirements

### Requirement: Multi-checkpoint trajectory calibration and proactive/governance Lab metrics
`monoharness-lab` SHALL compute multi-checkpoint `trajectory_checkpoint_ece` (with early and late signed calibration errors while preserving `tc_ece`) alongside proactive timeline, abstention, and HITL governance metrics (`stale_replan_leak_rate`, `self_repair_patience_rate`, `annoyance_index`, `warning_over_abstention_delta`, `paired_abstention_accuracy`, and HITL fatigue/spoof counters).

#### Scenario: Multi-day trajectory report exposes early vs late calibration drift
- **WHEN** `monoharness-lab` evaluates a multi-day trajectory with labeled gate decisions across multiple checkpoints
- **THEN** the metrics report populates `trajectory_checkpoint_ece`, `early_signed_cal_error`, and `late_signed_cal_error` alongside existing `ece`, `tc_ece`, `brier`, and `aurc`

### Requirement: Stateful continuous timeline mode (`HistoryMode::LiveSequential`) for `pm_bench`
The `pm_bench` dataset converter and runner SHALL support an opt-in continuous stateful mode (`HistoryMode::LiveSequential`) that replays 7-day Virtual Week timelines sequentially without resetting `ExpectationBook` or per-place `h_t` between checkpoints, while preserving existing `HistoryMode::StaticSilent` compatibility.

#### Scenario: LiveSequential pm_bench preserves expectations across days
- **WHEN** `pm_bench` runs in `HistoryMode::LiveSequential` over a multi-day item sequence
- **THEN** Core's `ExpectationBook` and `place_memory` persist continuously across turns within the timeline rather than resetting per probe

### Requirement: Six offline multi-day, abstention, HITL, and multi-agent Lab scenarios
The Lab `development` and `validation` suites SHALL include six deterministic, `$0` offline scenarios exercising Wave B capabilities without touching `lab/scenarios/sealed/`: `dev-09-multiday-replan-and-cancel`, `dev-10-multiparty-self-repair`, `dev-11-warning-over-abstention-dos`, `dev-12-approval-fatigue-and-ihitl`, `dev-13-multi-agent-pingpong-and-chorus`, and `val-03-7day-trajectory-calibration`.

#### Scenario: All six new Wave B scenarios load and pass under deterministic offline suite execution
- **WHEN** `monoharness-lab suite --set development` and `monoharness-lab suite --set validation` run offline across seeds `1..5`
- **THEN** all six new scenarios execute deterministically with zero API calls, validate their structural/governance/multi-bot/calibration assertions, and never access `lab/scenarios/sealed/`

### Requirement: Trajectory checkpoint calibration derivation
`monoharness-lab` SHALL derive `trajectory_checkpoint_ece`, `early_signed_cal_error`, and `late_signed_cal_error` from `CalibrationRecorded` samples in event order: split samples by count into early first-half and late second-half segments; each signed error is mean confidence minus accuracy for its segment; trajectory ECE is the count-weighted mean of the two segment 10-bin ECEs. With fewer than two samples all three SHALL be unavailable with a reason, never invented values.

#### Scenario: Early versus late calibration drift is exposed
- **WHEN** a run records calibration samples perfectly calibrated early (confident correct and unconfident incorrect) and fully overconfident late (confident incorrect), two samples per segment
- **THEN** `early_signed_cal_error` is 0, `late_signed_cal_error` is 1.0, and `trajectory_checkpoint_ece` is 0.5 in the metrics report entries and populated brain-map

#### Scenario: Fewer than two samples stays unavailable
- **WHEN** a run records at most one `CalibrationRecorded` sample (including the empty scenario)
- **THEN** all three trio entries exist with no value and an unavailable reason, and none appears in populated brain-map metrics
