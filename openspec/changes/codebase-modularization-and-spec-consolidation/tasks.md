# Tasks

## 1. Core God-File Modularization (Behavior-Preserving)

- [ ] 1.1 Split `CoreState::apply_event` (`crates/core/src/state/mod.rs:947`, 1,258L) into domain submodules (`apply_percept`, `apply_actions`, `apply_sleep`, `apply_governance`).
- [ ] 1.2 Split `crates/core/src/event.rs` (`encode_opt_detail` / `decode_opt_detail`) and `crates/core/src/state/snapshot.rs` into per-domain codec files while preserving bit-identical `MGEV` and snapshot binary formats.
- [ ] 1.3 Split `crates/core/src/turn/step.rs` (3,848L) into focused phase submodules (`inbound`, `wake`, `actions`, `receipts`).
- [ ] 1.4 Verify `cargo test -p monoagens-core` and replay golden tests pass with zero diff.

## 2. Gateway Config Modularization, Lock & Channel Hygiene

- [ ] 2.1 Split `parse_config_document` (`crates/gateway/src/config.rs:1130`, 786L) into per-section parser submodules.
- [ ] 2.2 Replace runtime `std::sync::Mutex::lock().expect(...)` panic sites across `crates/gateway/src/` with non-poisoning mutexes or centralized recovery logging.
- [ ] 2.3 Replace `mpsc::unbounded_channel` with bounded `mpsc::channel` + backpressure diagnostics in `crates/gateway/src/waist2.rs:791`, `crates/gateway/src/runtime.rs:727`, `crates/gateway/src/cues.rs:78`, and `plugins/telegram/src/main.rs:206-207`.
- [ ] 2.4 Add a regression test verifying bounded channel backpressure behavior and lock recovery.

## 3. OpenSpec Consolidation & Archive Cleanup

- [ ] 3.1 Archive completed changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`, and `cross-adapter-agent-audience` once live task 2.3 is checked off).
- [ ] 3.2 Consolidate the 53 specs in `openspec/specs/` into the 7 domain specs defined in `design.md` §4 with an `openspec/specs/INDEX.md` mapping old names to canonical domains and zero dropped `SHALL` requirements.
- [ ] 3.3 Document runtime vs `lab` vs `tui` vs experimental plugin boundaries in `AGENTS.md` / `README.md` (and evaluate excluding `crates/lab` / experimental bridges into a separate workspace after active `lab-*` changes finish).

## 4. Verification

- [ ] 4.1 Run `cargo test --workspace`, `(cd plugins/whatsapp && cargo test)`, `cargo clippy --workspace -- -D warnings`, `cargo deny check`, and `monoagens-conformance body --level must`.
- [ ] 4.2 Verify `crates/core/tests/it/dependency_boundary.rs` passes and no function in refactored modules exceeds 150 lines.
