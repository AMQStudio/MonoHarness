# Design

## Removal strategy

Compiler-guided, core first, then dependents:

1. `crates/core`: delete `src/neural/` and `src/state/snapshot/neural.rs`;
   remove exports from `lib.rs`; remove `model_path`/`expected_blake3` from
   `CoreConfig`; strip neural feature/snapshot hooks from `context.rs`,
   `event/codec_percept.rs`, `event/codec_governance.rs`, `gate/decide.rs`,
   `ports.rs`, `recall/engine.rs`, `replay.rs`, `state/apply_percept.rs`,
   `state/apply_governance.rs`, `state/mod.rs`, `state/snapshot/mod.rs`,
   `tck_hooks.rs`, `turn/context_emit.rs`, `turn/inbound.rs`, `turn/open.rs`.
   The neutral/deterministic decision path is not rewritten — neural call
   sites are deleted or collapsed to the neutral branch that already served
   as fallback, so behavior for default configurations is unchanged.
2. `crates/lab`: remove neural model loading (`loaded_neural_model` in the
   datasets runner, `load_neural_model_from_path` and scenario `model_path`
   in the driver, snapshot defaults and `--model` resolution in `main.rs`,
   scenario schema field). Benchmark/compare surfaces keep working against
   the single deterministic core.
3. `crates/gateway`, `crates/cli`, `crates/tui`: remove dead `model_path` /
   neural config and doctor/settings references found by symbol search.
4. `crates/reason` sidecar resolver: drop the `training/.venv` candidate
   (done with the archive move); precedence is env override ->
   `lab/adapters/.venv` -> `python3`.

## Evidence record (why removal, not freeze)

Freeze-in-place was rejected: a dead dual path still costs review,
snapshot-schema, and test maintenance on every core change. The paired
analysis (recorded in the proposal) shows the neural path changes no speak
decision in any external gate; the only divergence is `silent -> note`
conversions with no downstream effect measured within the same replays.
Internal ablation shows a calibration gain offset by speak-quality
regression. Complexity is therefore paid for a benefit that is, at best,
unmeasured.

## Training archive

`training/` moved to `~/Projects/MonoArchive/MonoHarness-training-2026-12-12`
(whole tree incl. `.venv` and untracked freeze notes). It is a frozen
research archive: not built by product CI, not referenced by product code
after this change (historical eval-log documents keep mentioning the old
in-repo paths as history). Revival path: move the directory back, or run
experiments in place in the archive and re-enter through a new OpenSpec
change with Lab evidence.

## Verification

- `bash scripts/lowres-cargo.sh test -p monoharness-core -p monoharness-lab`
  (serial, incremental on) plus clippy `-D warnings` on touched crates.
- Symbol sweep: no `NeuralModel`, `model_path`, or `neural_` references
  remain in `crates/` outside historical docs/comments that explicitly
  describe the retired path.
- Existing deterministic-core tests are the behavior contract: they must
  pass unmodified except where they asserted neural-mode specifics.
