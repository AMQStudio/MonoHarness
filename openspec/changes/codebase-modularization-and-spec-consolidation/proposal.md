# Proposal: Codebase Modularization, Concurrency Hygiene & Spec Consolidation

## Why

The 2026-12-04 full QA & codebase anatomy audit (`~/Projects/monoagens-qa/qa-agent/QA-FULL-REPORT.md` §5) measured **239,586 lines of Rust** (~170,595 production LOC), **701 `pub struct`s**, **230 `pub enum`s**, **15 functions exceeding 150 lines**, **265 runtime `.unwrap()`/`.expect()` calls**, multiple `mpsc::unbounded_channel` queues, and **53 separate `openspec/specs/*` files + 33 change directories**.

This scale and fragmentation directly degrade maintainability and cause both human engineers and coding agents (even with CodeGraph + Engram) to miss cross-layer defects such as QA-001 (`SegmentedStore::append` never indexing vectors) and QA-002 (`max_retries: 0`):

1. **God files & god functions blow up cognitive and context budgets:**
   - `crates/core/src/state/mod.rs:947` `fn apply_event` is **1,258 lines** inside a 2,941-line file.
   - `crates/core/src/event.rs` is **4,322 lines** (`encode_opt_detail` 810L + `decode_opt_detail` 860L), and `crates/core/src/state/snapshot.rs` is **3,077 lines** (`decode_snapshot` 679L) — ~7,400 lines of hand-rolled binary serialization boilerplate.
   - `crates/core/src/turn/step.rs` is **3,848 lines** and `crates/core/src/turn/context_emit.rs` is **2,144 lines**.
   - `crates/gateway/src/config.rs` is **2,181 lines** (`parse_config_document` 786L of hand-rolled TOML parsing).
2. **Mutex poison-panic risk & unbounded channels:**
   - 265 runtime `.unwrap()`/`.expect()` sites are dominated by `std::sync::Mutex::lock().expect(...)` across `gateway`, `cli`, and `tui`; a single task panic poisons the lock and brings down the entire daemon.
   - Critical async queues (`crates/gateway/src/waist2.rs:791`, `crates/gateway/src/runtime.rs:727`, `plugins/telegram/src/main.rs:206-207`) use `mpsc::unbounded_channel` with zero backpressure.
3. **53 fragmented specs & 4 distinct products in one cognitive surface:**
   - Small incremental fixes each spawned their own spec directory (e.g. 16 separate `tui-*` specs), fragmenting truth across dozens of files.
   - Completed active changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`) remain unarchived alongside 5 other active changes.
   - Research evaluation (`crates/lab`, 45k LOC), full TUI admin console (`crates/tui`, 40k LOC), and experimental plugins (`ros2-bridge`, `a2a-bridge`, `sim-actuator`) live undifferentiated alongside the core runtime, inflating index/search noise.

## What Changes

- **Zero-behavior-change modularization of Core & Gateway god modules (`slim-core-harness`, `gateway-multi-body-daemon`):**
  - Split `CoreState::apply_event` (`crates/core/src/state/mod.rs`) into domain submodules (`state/apply_percept.rs`, `state/apply_actions.rs`, `state/apply_sleep.rs`, `state/apply_governance.rs`).
  - Split `crates/core/src/event.rs` and `crates/core/src/state/snapshot.rs` codecs into per-domain codec modules (strictly preserving `MGEV` binary wire format and snapshot format versions, verified by existing round-trip and golden replay tests).
  - Split `crates/gateway/src/config.rs` `parse_config_document` into section-specific parsers (`config/model.rs`, `config/embed.rs`, `config/valve.rs`, `config/plugins.rs`, `config/people.rs`).
  - Break up `crates/core/src/turn/step.rs` into focused turn-phase modules without altering turn semantics.
- **Concurrency & Panic Hygiene (`gateway-multi-body-daemon`):**
  - Replace runtime `std::sync::Mutex::lock().expect(...)` panics in `crates/gateway` with non-poisoning locks (`parking_lot::Mutex` or a small `lock_unpoisoned` wrapper with diagnostic logging on recovery).
  - Replace unbounded channels on gateway Waist-2 outbound (`waist2.rs:791`), control (`runtime.rs:727`), and Telegram stdio (`plugins/telegram/src/main.rs:206-207`) with bounded `mpsc::channel(cap)` and explicit backpressure logging.
- **Spec Consolidation & Workspace Cognitive-Surface Hygiene:**
  - Archive completed active changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`, and `cross-adapter-agent-audience` once task 2.3 completes).
  - Consolidate the 53 specs under `openspec/specs/` into ~8 canonical domain specs (`core-loop-and-memory`, `protocol-and-waist2`, `valve-rbac-and-approvals`, `gateway-runtime-and-config`, `providers-and-embedders`, `messaging-and-capability-plugins`, `tui-and-cli`, `lab-evaluation`) without dropping a single active `SHALL` requirement.
  - Document workspace boundaries (and evaluate optional Cargo feature/workspace split for `crates/lab` and experimental bridge plugins) so runtime contributors and indexing tools focus on the ~65k LOC core runtime.

## Impact

- **Behavior:** Strictly behavior-preserving refactoring (except explicit bounded-channel backpressure diagnostics and non-poisoning lock recovery).
- **Wire / Storage Compatibility:** 100% compatible with existing `hot.db`, sealed shards, snapshots, and `monoagens.toml`.
- **Verification:** Every refactor phase must keep `cargo test --workspace`, `plugins/whatsapp` tests, `cargo clippy --workspace -- -D warnings`, `cargo deny check`, and `monoagens-conformance` green, with zero binary format regressions.
