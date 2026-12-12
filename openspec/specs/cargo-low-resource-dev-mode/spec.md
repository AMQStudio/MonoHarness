# cargo-low-resource-dev-mode Specification

## Purpose

Provide an opt-in, serial, low-artifact Cargo entry point (`scripts/lowres-cargo.sh`, `just lowres`) so developers on tight-RAM machines with multiple worktrees can build and test without parallel-job memory pressure or incremental-artifact bloat, while plain Cargo invocations keep default jobs and warm incremental behavior.

## Requirements

### Requirement: Opt-In Low-Resource Cargo Mode
The repo SHALL provide `scripts/lowres-cargo.sh` (and `just lowres`) running Cargo with
serial jobs by default and incremental compilation disabled for that invocation only.
Plain Cargo builds SHALL keep default jobs and warm incremental behavior. The mode
SHALL NOT write global Cargo/sccache config, share a raw `target/` across worktrees,
install tools, require nightly, or delete build artifacts.

#### Scenario: Default lowres invocation is serial without incremental
- **WHEN** the developer runs `scripts/lowres-cargo.sh test -p monoharness-gateway`
  without job overrides
- **THEN** Cargo receives `CARGO_BUILD_JOBS=1` and `CARGO_INCREMENTAL=0` in its process environment.

#### Scenario: Explicit jobs override is honored in-mode
- **WHEN** `MONO_LOWRES_JOBS=2` (or an explicit `CARGO_BUILD_JOBS`) is set for a lowres run
- **THEN** Cargo receives that job count instead of 1.

### Requirement: Optional Sccache Reuse With Honest Cache Guidance
The lowres entry point SHALL enable sccache (`RUSTC_WRAPPER=sccache`) only when
`MONO_LOWRES_SCCACHE=1` and an `sccache` binary exists, respecting any pre-set
`RUSTC_WRAPPER`; a missing binary SHALL warn and continue without it. Guidance SHALL
state that sccache caches compiler outputs across worktrees bounded by
`SCCACHE_CACHE_SIZE`, does not garbage-collect `target/`, and that raw
`CARGO_TARGET_DIR` sharing across unrelated worktrees is discouraged.

#### Scenario: Sccache opt-in with binary present
- **WHEN** `MONO_LOWRES_SCCACHE=1` and `sccache` is on PATH
- **THEN** Cargo receives `RUSTC_WRAPPER=sccache`.

#### Scenario: Sccache opt-in without binary
- **WHEN** `MONO_LOWRES_SCCACHE=1` and no `sccache` is on PATH
- **THEN** the run warns, sets no wrapper, and still executes Cargo with serial jobs.
