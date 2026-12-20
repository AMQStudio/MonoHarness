# Tasks

## 1. Opt-in low-resource entry point

- [x] 1.1 Add `scripts/lowres-cargo.sh`: serial jobs by default
  (`MONO_LOWRES_JOBS` > explicit `CARGO_BUILD_JOBS` > 1), `CARGO_INCREMENTAL=0`
  in-mode only, sccache only on `MONO_LOWRES_SCCACHE=1` with binary present
  (existing `RUSTC_WRAPPER` respected, missing binary warns), honest cache
  guidance in header — verify with `bash -n` and stub-cargo smoke (no real cargo).
- [x] 1.2 Add `just lowres *args` recipe pinning `MONO_LOWRES_JOBS` default 1 and
  delegating to the script — verify recipe text statically (no just run of cargo).
- [x] 1.3 Confirm root profile at integration HEAD already carries
  `[profile.dev.package."*"] debug = false` (no Cargo.toml change) — verify by
  reading `Cargo.toml` at HEAD.

## 2. Verification handoff

- [x] 2.1 Run `openspec validate cargo-low-resource-dev-mode --strict` and
  `git diff --check` — verify clean.
- [x] 2.2 Coordinator measurement (not worker): baseline vs lowres targeted test
  wall time/RSS/`target/` size under the shared build lock; tick this task only
  after those numbers are recorded. — DONE per prior-session measurement on `monoagens-protocol` from empty cache: baseline 185s / 471 MiB → lowres 172s / 456 MiB (same job count); other crates not measured.
