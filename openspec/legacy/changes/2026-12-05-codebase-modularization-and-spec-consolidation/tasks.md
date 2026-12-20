# Tasks

## 1. Core God-File Modularization (Behavior-Preserving)

- [x] 1.1 Split `CoreState::apply_event` (`crates/core/src/state/mod.rs`, 1,258L) into domain submodules (`apply_percept`, `apply_actions`, `apply_sleep`, `apply_governance`).
- [x] 1.2 Split `crates/core/src/event.rs` (`encode_opt_detail` / `decode_opt_detail`) and `crates/core/src/state/snapshot.rs` into per-domain codec files while preserving bit-identical `MGEV` and snapshot binary formats.
- [x] 1.3 Split `crates/core/src/turn/step.rs` (3,852L) into focused phase submodules (`inbound`, `wake`, `actions`, `receipts`); keep `context_emit.rs` deferred to a follow-up refactor.
- [x] 1.4 Verify `cargo test -p monoagens-core` and replay golden tests pass with zero diff.

## 2. Gateway Config Modularization, Lock & Channel Hygiene

- [x] 2.1 Split `parse_config_document` (`crates/gateway/src/config.rs`) into per-section parser submodules (`model`, `embed`, `valve`, `plugins`, `people`, `migrate`).
- [x] 2.2 Introduce zero-dependency `lock_unpoisoned` / `read_unpoisoned` / `write_unpoisoned` helpers with structured recovery logging and migrate runtime `.lock()/.read()/.write().expect/unwrap()` sites across `crates/gateway/src/`.
- [x] 2.3 Replace `mpsc::unbounded_channel` with bounded `mpsc::channel` + deadlock-free non-blocking backpressure (`try_send` + saturation diagnostics, never blocking inside locks or bidirectional stdio readers) in `crates/gateway/src/waist2.rs:805`, `crates/gateway/src/runtime.rs:768` & `:798`, `crates/gateway/src/cues.rs:78`, `crates/gateway/src/admin.rs:180`, `crates/gateway/src/preview.rs:462`, and `plugins/telegram/src/main.rs:206-207`.
- [x] 2.4 Add regression tests verifying bounded channel non-blocking saturation diagnostics (no deadlock) and poisoned-lock recovery.

## 3. OpenSpec Index & Archive Cleanup (Phase A — Non-Breaking)

- [x] 3.1 Archive completed changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`, and `cross-adapter-agent-audience` if its live verification task 2.3 is complete).
- [x] 3.2 Create a non-breaking `openspec/specs/INDEX.md` mapping all 53 existing specs (including `interactive-tui` and all 22 `tui-*` specs) into the 7 canonical domains in `design.md` §4 without renaming existing spec directories while other active changes remain open (physical folder consolidation deferred to Phase B follow-up change).
- [x] 3.3 Document runtime vs `lab` vs `tui` vs experimental plugin boundaries in `AGENTS.md` / `README.md` (and evaluate excluding `crates/lab` / experimental bridges into a separate workspace after active `lab-*` changes finish).

## 4. Verification

- [x] 4.1 Run `cargo test --workspace`, `(cd plugins/whatsapp && cargo test)`, `cargo clippy --workspace -- -D warnings`, `cargo deny check`, and `monoagens-conformance body --level must`.
- [x] 4.2 Verify `crates/core/tests/it/dependency_boundary.rs` passes and refactored business/handler functions stay within the 150-line soft ceiling (excluding pure thin `match` dispatchers).
