# Design

## Context

- Root `Cargo.toml` at integration HEAD already sets `[profile.dev] debug =
  "line-tables-only"`, `split-debuginfo = "unpacked"`, and
  `[profile.dev.package."*"] debug = false` (dev/test inheritance keeps our crates'
  backtraces while dependency debuginfo is stripped). No profile change is needed.
- `justfile` is the existing developer entry-point convention (env-with-default exports,
  thin recipes); `scripts/*.sh` holds standalone helpers (`tui-smoke.sh` uses the same
  `CARGO_BUILD_JOBS` env idiom).
- Local machine facts (verified statically): `sccache` 0.17.0 at `/usr/sbin/sccache`,
  `SCCACHE_CACHE_SIZE=15G` in the environment, cache under `~/.cache/sccache`.
- Cargo docs (Context7, rust-lang/rust): per-package profile overrides
  (`[profile.dev.package."*"]`) and `debug = 0` for dependencies reduce link
  work and artifact size; incremental compilation uses more disk space.

## Goals / Non-Goals

**Goals:** an opt-in, process-scoped low-resource Cargo mode (serial default, no
incremental in-mode, optional sccache) plus accurate cache guidance; zero effect on
default builds.

**Non-Goals:** no default-profile changes, no shared raw `target/`, no global
Cargo/sccache config, no installed tools, no nightly, no cleanup automation, no CI or
runtime/release contract changes.

## Decisions

- **Wrapper script + thin just recipe.** `scripts/lowres-cargo.sh` holds the logic;
  `just lowres` only pins `MONO_LOWRES_JOBS` default 1 (the justfile's global
  `CARGO_BUILD_JOBS` default of 4 must not silently leak into this mode) and delegates.
- **Jobs precedence:** `MONO_LOWRES_JOBS`, then explicit `CARGO_BUILD_JOBS`, then 1.
- **Incremental off in-mode only** via process env `CARGO_INCREMENTAL=0`; plain Cargo
  keeps warm incremental builds. Also required for correct sccache reuse.
- **sccache is opt-in twice:** `MONO_LOWRES_SCCACHE=1` and binary present; existing
  `RUSTC_WRAPPER` wins; missing binary warns and continues (no hard dependency).
- **Cache guidance stays honest:** sccache caches rustc outputs keyed by inputs across
  worktrees (bounded by `SCCACHE_CACHE_SIZE` LRU); it never garbage-collects `target/`.
  Per-worktree `target/` remains manual; sharing one raw `CARGO_TARGET_DIR` across
  unrelated worktrees is explicitly discouraged.

## Risks / Trade-offs

- [Serial builds are slower] → opt-in per invocation; default path unchanged.
- [No-incremental rebuilds slower on warm trees] → only inside lowres mode, where disk
  and memory matter more; measurement commands are handed to the coordinator.
- [sccache staleness/confusion] → opt-in only, respected existing wrapper, env-scoped.

## Verification

Static only in the authoring dispatch (no cargo): `bash -n`, stub-`cargo` smoke of env
propagation (default, sccache opt-in present/missing), `openspec validate --strict`,
`git diff --check`. Coordinator measures wall time / peak RSS / `target/` size for
baseline vs lowres on a targeted package.