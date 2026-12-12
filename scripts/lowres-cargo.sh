#!/usr/bin/env bash
# Opt-in low-resource Cargo entry point for tight-RAM / low-disk moments
# (for example several WSL2 worktrees alive while a coordinator build runs).
#
#   scripts/lowres-cargo.sh test -p monoharness-gateway marketplace
#   MONO_LOWRES_SCCACHE=1 scripts/lowres-cargo.sh test -p monoharness-gateway
#   just lowres test -p monoharness-gateway
#
# Mode semantics (this process only; nothing global is changed):
#   - Jobs: serial by default. Precedence: MONO_LOWRES_JOBS, then an explicit
#     CARGO_BUILD_JOBS already in the environment, then 1.
#   - Incremental: enabled by default (CARGO_INCREMENTAL=1). Owner reversed
#     the earlier opt-out: rebuild speed on the large crates now matters more
#     than the extra target/ disk an incremental session costs. Jobs stay
#     serial, so incremental adds no parallel-rustc RAM spikes. Set
#     MONO_LOWRES_INCREMENTAL=0 to restore the old no-incremental behavior
#     (e.g. when disk is tight).
#   - sccache: reuse only when MONO_LOWRES_SCCACHE=1 *and* an `sccache`
#     binary is on PATH (an existing RUSTC_WRAPPER is respected). Missing
#     sccache is a warning, never a hard dependency. Nothing is installed.
#
# Cache guidance (verified on the maintainer WSL2 machine):
#   - sccache 0.17 is installed system-wide, SCCACHE_CACHE_SIZE=15G is set in
#     the environment, and its cache lives under ~/.cache/sccache. sccache
#     is the safe cross-worktree sharing layer: it caches compiler outputs
#     keyed by inputs, bounded by SCCACHE_CACHE_SIZE with LRU eviction.
#   - sccache does NOT garbage-collect any worktree's target/ directory.
#     Each worktree keeps its own target/; remove a stale target/ manually
#     when disk is tight. This script never deletes build artifacts.
#   - Do not share one raw CARGO_TARGET_DIR across unrelated worktrees.
#   - Workspace profile already strips dependency debuginfo
#     ([profile.dev.package."*"] debug = false; dev carries line tables
#     only and test inherits dev), keeping useful backtraces for our crates.
#
# Stable toolchain only. No nightly, no forced global Cargo/sccache config.

set -euo pipefail

export CARGO_BUILD_JOBS="${MONO_LOWRES_JOBS:-${CARGO_BUILD_JOBS:-1}}"
export CARGO_INCREMENTAL="${MONO_LOWRES_INCREMENTAL:-1}"

if [[ "${MONO_LOWRES_SCCACHE:-0}" == "1" ]]; then
  if [[ -z "${RUSTC_WRAPPER:-}" ]] && command -v sccache >/dev/null 2>&1; then
    export RUSTC_WRAPPER=sccache
  elif [[ -z "${RUSTC_WRAPPER:-}" ]]; then
    echo "lowres-cargo: MONO_LOWRES_SCCACHE=1 but sccache not found on PATH; continuing without it" >&2
  fi
fi

exec cargo "$@"
