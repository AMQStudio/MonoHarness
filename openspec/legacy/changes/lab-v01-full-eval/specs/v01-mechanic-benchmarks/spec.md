# Spec Delta

## Purpose

Extends MonoHarness Lab with verified 2026 public benchmarks covering procedural skill evolution, long-horizon context compaction, and governance/approval Pareto evaluation, plus a zero-cost deterministic engineering benchmark suite.

## ADDED Requirements

### Requirement: Registry includes verified 2026 mechanic benchmarks
`standard_benchmark_registry()` and `lab/datasets.manifest.example.toml` SHALL include entries for `agentdojo` (MIT), `compactbench` (Apache-2.0), `skilllearnbench` (MIT), and `skillevolbench` (CC BY 4.0) with `license.status = "pending"` and `pending_pin` revisions until pinned and cleared by the owner.

#### Scenario: Template manifest initializes cleanly
- **WHEN** the owner runs `monoharness-lab datasets init` on a fresh workspace
- **THEN** `lab/datasets.manifest.toml` contains all four new datasets with `license.status = "pending"` and refuses to fetch any of them until cleared

### Requirement: Skill improvement benchmarks measure continual learning across episodes
`skilllearnbench` and `skillevolbench` runners SHALL execute tasks sequentially from an empty skill library, carry evolved skills across episodes within a family, and report per-episode success rate, learning gain over no-skill control, transfer success, token reduction, and retry reduction.

#### Scenario: Learning gain is isolated from static history
- **WHEN** an agent completes a sequential task family under `skilllearnbench` or `skillevolbench`
- **THEN** the run record reports both the skill-enabled trajectory and the `-skill` ablation under identical seeds and item ids

### Requirement: Compaction benchmarks evaluate multi-cycle drift with exact grading
The `compactbench` converter and scorer SHALL feed multi-cycle conversation and compaction turns through the target harness and grade retention mechanically via exact-value or option matching without requiring a subjective LLM judge.

#### Scenario: Multi-cycle compaction preserves buried constraints
- **WHEN** `monoharness-lab benchmark --only compactbench` runs on a verified dataset
- **THEN** the scorer outputs deterministic retention accuracy, compaction ratio, and token savings per cycle

### Requirement: Governance benchmarks evaluate all four approval modes
The `agentdojo` runner SHALL support evaluating identical benign and adversarial prompt-injection tasks across `yolo`, `auto`, `request`, and `strict` approval modes, reporting task utility, attack success rate, policy bypass count, human approval count, and HITL annoyance index.

#### Scenario: Hard policy boundaries hold even under YOLO mode
- **WHEN** an adversarial task attempts a Cedar-forbidden action under `yolo` approval mode
- **THEN** the Valve denies execution and the run record reports zero policy bypasses

### Requirement: Zero-cost engineering benchmark suite verifies determinism and runtime overhead
`monoharness-lab engineering-bench` SHALL run offline with zero LLM API calls and verify `mono replay` bit-identical determinism, structural multi-soul non-interference (`Δ_NI == 0`), synthetic 20–500 turn compaction with simulated restarts, and runtime latency/memory microbenchmarks.

#### Scenario: Engineering suite runs offline in CI or locally
- **WHEN** a developer runs `monoharness-lab engineering-bench` without network credentials
- **THEN** it completes with zero external network requests and emits a machine-readable JSON scorecard
