# Proposal: Codebase Modularization, Concurrency Hygiene & Spec Consolidation

## Why

The 2026-12-04 full QA & codebase anatomy audit (`~/Projects/monoagens-qa/qa-agent/QA-FULL-REPORT.md` §5) measured **239,586 lines of Rust** (~170,595 production LOC), **701 `pub struct`s**, **230 `pub enum`s**, **15 functions exceeding 150 lines**, **265 runtime `.unwrap()`/`.expect()` calls**, multiple `mpsc::unbounded_channel` queues, and **53 separate `openspec/specs/*` files + 33 change directories**.

This scale and fragmentation directly degrade maintainability and cause both human engineers and coding agents (even with CodeGraph + Engram) to miss cross-layer defects such as QA-001 (`SegmentedStore::append` never indexing vectors) and QA-002 (`max_retries: 0`):

1. **God files & god functions blow up cognitive and context budgets:**
   - `crates/core/src/state/mod.rs` `fn apply_event` is **1,258 lines** inside a 2,961-line file.
   - `crates/core/src/event.rs` is **4,518 lines** (`encode_opt_detail` + `decode_opt_detail`), and `crates/core/src/state/snapshot.rs` is **3,085 lines** (`decode_snapshot`) — ~7,600 lines of hand-rolled binary serialization boilerplate.
   - `crates/core/src/turn/step.rs` is **3,852 lines** (`crates/core/src/turn/context_emit.rs` at 2,145 lines is explicitly deferred to a follow-up refactor to keep this change tightly scoped).
   - `crates/gateway/src/config.rs` is **2,219 lines** (`parse_config_document` of hand-rolled TOML parsing).
2. **Mutex poison-panic risk & unbounded channels:**
   - `crates/gateway/src/` contains **104** runtime `.lock()/.read()/.write().expect/unwrap()` sites; a single task panic poisons the lock and brings down unrelated gateway tasks.
   - Critical async queues (`crates/gateway/src/waist2.rs:805`, `crates/gateway/src/runtime.rs:768` & `:798`, `crates/gateway/src/cues.rs:78`, `crates/gateway/src/admin.rs:180`, `crates/gateway/src/preview.rs:462`, `plugins/telegram/src/main.rs:206-207`) use `mpsc::unbounded_channel` with zero backpressure.
3. **53 fragmented specs & 4 distinct products in one cognitive surface:**
   - Small incremental fixes each spawned their own spec directory (e.g. 22 separate `tui-*` specs plus `interactive-tui`), fragmenting truth across dozens of files.
   - Completed active changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`) remain unarchived alongside other active changes.
   - Research evaluation (`crates/lab`, 45k LOC), full TUI admin console (`crates/tui`, 40k LOC), and experimental plugins (`ros2-bridge`, `a2a-bridge`, `sim-actuator`) live undifferentiated alongside the core runtime, inflating index/search noise.

## What Changes

- **Zero-behavior-change modularization of Core & Gateway god modules (`slim-core-harness`, `gateway-multi-body-daemon`):**
  - Split `CoreState::apply_event` (`crates/core/src/state/mod.rs`) into domain submodules (`state/apply_percept.rs`, `state/apply_actions.rs`, `state/apply_sleep.rs`, `state/apply_governance.rs`).
  - Split `crates/core/src/event.rs` and `crates/core/src/state/snapshot.rs` codecs into per-domain codec modules (strictly preserving `MGEV` binary wire format and snapshot format versions, verified by existing round-trip and golden replay tests).
  - Split `crates/gateway/src/config.rs` `parse_config_document` into section-specific parsers (`config/model.rs`, `config/embed.rs`, `config/valve.rs`, `config/plugins.rs`, `config/people.rs`, `config/migrate.rs`).
  - Break up `crates/core/src/turn/step.rs` into focused turn-phase modules without altering turn semantics (`context_emit.rs` is deferred to a dedicated follow-up phase).
- **Concurrency & Panic Hygiene (`gateway-multi-body-daemon`):**
  - Replace runtime `std::sync::Mutex`/`RwLock` `.expect(...)`/`.unwrap()` panic sites in `crates/gateway/src/` with a zero-dependency unpoisoning helper (`lock_unpoisoned` / `read_unpoisoned` / `write_unpoisoned`) that recovers via `PoisonError::into_inner()` with structured error logging.
  - Replace unbounded channels on gateway Waist-2 outbound (`waist2.rs:805`), runtime usage/control (`runtime.rs:768`, `:798`), cues/admin/preview (`cues.rs:78`, `admin.rs:180`, `preview.rs:462`), and Telegram stdio (`plugins/telegram/src/main.rs:206-207`) with bounded `mpsc::channel(cap)` using deadlock-free non-blocking backpressure (`try_send` + structured saturation diagnostics; never `send().await` inside a lock or stdio reader loop).
- **Spec Index & Workspace Cognitive-Surface Hygiene (Two-Phase Consolidation):**
  - **Phase A (this change):** Archive completed active changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`, and `cross-adapter-agent-audience` if its live verification task completes) and add a non-breaking `openspec/specs/INDEX.md` organizing all 53 existing specs into 7 canonical domains without renaming spec directories while other active changes still reference legacy spec names.
  - **Phase B (follow-up change after remaining active changes archive):** Physically consolidate the 53 spec folders (plus newly synced specs such as `waist2-protocol` under an 8th `protocol-and-waist2` domain) into canonical domain specs with zero dropped `SHALL` requirements and zero broken delta targets.
  - Document workspace boundaries (and evaluate optional Cargo feature/workspace split for `crates/lab` and experimental bridge plugins) so runtime contributors and indexing tools focus on the ~65k LOC core runtime.

## Impact

- **Behavior:** Strictly behavior-preserving refactoring (except explicit bounded-channel backpressure diagnostics and non-poisoning lock recovery).
- **Wire / Storage Compatibility:** 100% compatible with existing `hot.db`, sealed shards, snapshots, and `monoagens.toml`.
- **Verification:** Every refactor phase must keep `cargo test --workspace`, `plugins/whatsapp` tests, `cargo clippy --workspace -- -D warnings`, `cargo deny check`, and `monoagens-conformance` green, with zero binary format regressions.
