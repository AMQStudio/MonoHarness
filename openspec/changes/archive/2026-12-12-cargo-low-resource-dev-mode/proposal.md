# Proposal

## Why

On tight-RAM WSL2 machines with several worktrees alive, default parallel Cargo builds plus
incremental artifacts pressure memory and disk. The workspace profile already strips
dependency debuginfo (`[profile.dev.package."*"] debug = false`, line-tables-only for our
crates, `test` inheriting `dev`), but there is no opt-in entry point for serial,
low-artifact builds, and no documented cache guidance (local sccache exists and is shared).

## What Changes

- Add `scripts/lowres-cargo.sh`: opt-in wrapper that runs Cargo with serial jobs by default
  (`MONO_LOWRES_JOBS`, then explicit `CARGO_BUILD_JOBS`, then 1), incremental compilation
  disabled for that invocation only, and optional sccache reuse only when
  `MONO_LOWRES_SCCACHE=1` and an `sccache` binary is present (existing `RUSTC_WRAPPER`
  respected; missing sccache warns and continues).
- Add `just lowres *args` delegating to the script with `MONO_LOWRES_JOBS` defaulting to 1.
- Document accurate cache guidance in the script header: sccache is the safe
  cross-worktree compiler-output cache (bounded by `SCCACHE_CACHE_SIZE`, locally 15G);
  it does not garbage-collect any `target/`; each worktree keeps its own `target/` and
  raw `CARGO_TARGET_DIR` must not be shared across unrelated worktrees.
- No changes to default builds, CI, runtime, or releases; no forced global config, no
  installs, no nightly, no artifact deletion or auto-clean.

## Capabilities

### New Capabilities
- `cargo-low-resource-dev-mode`: the opt-in serial/no-incremental Cargo entry point
  (`scripts/lowres-cargo.sh`, `just lowres`) with optional sccache reuse and cache guidance.

### Modified Capabilities
- None. Default `cargo`/`just test` behavior and warm incremental builds are unchanged.

## Impact

- New: `scripts/lowres-cargo.sh`, `just lowres` recipe, this OpenSpec change.
- Unchanged: root `Cargo.toml` profile (override already present at integration HEAD),
  lockfiles, CI workflows, runtime code, `target/` contents.
