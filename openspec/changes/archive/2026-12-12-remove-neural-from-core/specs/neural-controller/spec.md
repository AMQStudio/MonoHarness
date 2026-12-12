# Spec Delta

## REMOVED Requirements

### Requirement: Neural Cognitive Controller In Core

The unified neural controller (`crates/core/src/neural/`) is removed from
Monoharness core. Gate decisions are made exclusively by the deterministic
neutral path, which was already the default fallback.

**Reason**: No held-out gate measured a benefit from the neural path
(speak decisions paired-identical across LongMemEval, Locomo, and live
pm_bench; internal ablation trades calibration against speak-quality
regression), while the dual-path abstraction taxes every core change
(snapshot schema, feature hooks, config, lab arms).

**Migration**: Delete the `neural/` module, neural snapshot state and codec
fields, feature hooks, and `CoreConfig::model_path`/`expected_blake3`.
Snapshot schema break is accepted (pre-release, no compatibility promise).
Relicensing of the hypothesis is via git history and the archived training
tree at `~/Projects/MonoArchive/MonoHarness-training-2026-12-12`; any future
controller re-enters only through a new OpenSpec change with Lab evidence.

#### Scenario: Core has a single gate path

- **WHEN** the core source tree is inspected after removal
- **THEN** no `neural/` module, neural snapshot fields, or `model_path`
  configuration exist, and gate decisions come from the deterministic path only

#### Scenario: Default behavior is unchanged

- **WHEN** the deterministic-core test suites run after removal
- **THEN** they pass without modification except where they asserted
  neural-mode specifics, which are deleted with the path

#### Scenario: Lab benchmarks run against the single core

- **WHEN** lab benchmark/compare commands run after removal
- **THEN** no neural model loading, snapshot defaults, or `--model` neural
  resolution occurs; results come from the deterministic core
