## ADDED Requirements

### Requirement: Trajectory checkpoint calibration derivation
`crates/lab` SHALL derive `trajectory_checkpoint_ece`, `early_signed_cal_error`, and `late_signed_cal_error` from `CalibrationRecorded` samples in event order: split samples by count into early first-half and late second-half segments; each signed error is mean confidence minus accuracy for its segment; trajectory ECE is the count-weighted mean of the two segment 10-bin ECEs. With fewer than two samples all three SHALL be unavailable with a reason, never invented values.

#### Scenario: Early versus late calibration drift is exposed
- **WHEN** a run records calibration samples perfectly calibrated early (confident correct and unconfident incorrect) and fully overconfident late (confident incorrect), two samples per segment
- **THEN** `early_signed_cal_error` is 0, `late_signed_cal_error` is 1.0, and `trajectory_checkpoint_ece` is 0.5 in the metrics report entries and populated brain-map

#### Scenario: Fewer than two samples stays unavailable
- **WHEN** a run records at most one `CalibrationRecorded` sample (including the empty scenario)
- **THEN** all three trio entries exist with no value and an unavailable reason, and none appears in populated brain-map metrics
