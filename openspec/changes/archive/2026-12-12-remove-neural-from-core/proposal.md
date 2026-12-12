# Proposal

## Why

Every held-out gate run for the neural controller in `main` core shows the same
result: no measured benefit, with real recurring cost.

- Internal ablation (seeds 1-5): neural improves timing calibration
  (`neural_tc_ece` dev 0.75->0.20, val 0.75->0.018) but worsens speak quality
  (`annoyance_index` +0.95 dev, `false_speaks` +0.83 dev, `when_to_speak_f1`
  neural 0.858 vs neutral 1.0 on the internal set).
- Scripted memory gate with the real embedder (LongMemEval pilot 10, Locomo
  pilot 3 conversations): speak decisions identical in aggregate AND paired
  by turn (`go`/`processed` never differ; 7,136 paired decisions compared,
  every disagreement is `silent -> note`: 488 + 198). Neural costs ~4.4x wall
  time on Locomo (605s vs 137s) for zero outcome change. Both arms score 0 on
  QA (scripted provider + empty `soul_answer` extraction) — the suites as run
  cannot discriminate answer quality.
- Live pm_bench pilot 10 (OpenRouter Muse Ember free, embedder on): `set_f1`
  0.0 in both arms, paired `go` decisions 10/10 identical, disagreements only
  `silent -> note` (8).

Owner directive (2026-12-12): the neural path should be deleted because it
makes the core abstraction increasingly complicated — dual-path snapshot,
feature hooks, `model_path` wiring, and doubled lab arms tax every core
change, for a benefit no gate has measured. This is a product-core removal,
not a verdict that neural research is impossible: the training pipeline is
archived outside this repo (below) and any future candidate (e.g. SET-Core
offline) must earn its way in through the Lab gate from outside the core.

## What Changes

- Remove the neural controller from `crates/core`: the `neural/` module
  (weights/forward/features/adapt), neural snapshot state and codec fields,
  feature-extraction hooks in context/event/gate/turn/recall paths, and the
  `CoreConfig::model_path` / `expected_blake3` configuration. The
  deterministic neutral path is the only gate path; its semantics are
  unchanged (it was already the default and the fallback).
- Remove lab neural wiring: dataset runner / driver neural model loading,
  `--model` snapshot resolution and training-artifact defaults in `main.rs`,
  scenario `model_path` handling. Lab arms collapse to the single
  deterministic core; `compare --ablation neutral` semantics are preserved
  by making neutral the only mode (ablation flag kept only if other modes
  remain meaningful, otherwise removed with its tests updated).
- Remove remaining `model_path`/neural references in gateway, cli, and tui
  config/doctor/settings surfaces so no dead configuration remains.
- Archive `training/` out of this repository to
  `~/Projects/MonoArchive/MonoHarness-training-2026-12-12` (owner directive:
  keep the repo clean; research artifacts live outside the product repo).
  The archived Python venv is no longer a repo fallback: the embedder
  sidecar resolver drops the `training/.venv` candidate (env override via
  `MONOHARNESS_ADAPTER_PYTHON` or `lab/adapters/.venv` remain).
- Snapshot/codec schema changes are breaking by design: the project is
  pre-release and old snapshot compatibility is not preserved.

## Out of Scope

- Any successor architecture trial (e.g. SET-Core offline component trial in
  the archived training tree) — separate future change, gated by
  pre-registered offline criteria before any core integration is discussed.
- LongMemEval live judging (judge-gated accuracy) — the scripted gate could
  not score it; no new live runs are part of this removal.
- App/web surfaces (not in this repo) and TUI locale work (separate change).

## Rollback

Git revert of the removal commits restores the neural path exactly;
the training archive moves back with a single directory move. No data
migration is needed because neutral snapshots remain readable by the
neutral-only codec paths that replace the neural fields' absence
(pre-release schema break accepted above).
