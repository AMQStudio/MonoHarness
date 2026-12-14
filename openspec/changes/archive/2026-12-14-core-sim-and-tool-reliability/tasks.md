## 1. OpenSpec & Core SIM SkillBook
- [x] 1.1 Create `openspec/changes/core-sim-and-tool-reliability/` (`proposal.md`, `design.md`, `tasks.md`, `specs/core-sim-and-tool-reliability/spec.md`)
- [x] 1.2 Add `SimModelCondition`, `SimAttemptOutcome`, `SimAttemptRecord`, `SimProblemEntry`, `record_sim_attempt`, `retrieve_relevant_sim_entries`, and atomic `forget` scrubbing in `crates/core/src/consolidation/skills.rs`
- [x] 1.3 Feed tool receipt failures and recoveries into `SkillBook::record_sim_attempt` and inject top-K SIM lessons into `ContextPlan`

## 2. Tool Output Artifact Spillover & `artifact.read`
- [x] 2.1 Add bounded `ReceiptArtifact` store (`receipt_artifacts`, cap 64, LRU eviction, max 256 KiB, `hard_forget` scrubbing) to `CoreState`
- [x] 2.2 Spill >4,096-byte receipt payloads in `crates/core/src/turn/receipts.rs` into `receipt_artifacts` and emit deterministic head+tail summary with `artifact.read` pointer
- [x] 2.3 Handle internal `artifact.read` capability in `crates/core/src/turn/actions.rs` and `context_emit.rs` with `VisibleScope` enforcement and `<= 4,096`-byte line slicing

## 3. Tool-Call Anti-Loop / Stall Detector
- [x] 3.1 Track per-place `recent_tool_fingerprints` (ring of 16) in `CoreState` and reset on non-automated human `Percept`
- [x] 3.2 Trip `tool_loop_brake` on `>= 3` identical calls or `A -> B -> A -> B` ping-pong, emitting refused receipt (`reason_code = "tool_loop_brake"`), English recovery cue in `recent_receipt_cues`, and skipping external dispatch

## 4. Snapshot v17 & Prompt Rendering
- [x] 4.1 Bump `SNAPSHOT_VERSION = 17` in `crates/core/src/state/snapshot/` with backward-compatible `v15` and `v16` decoding
- [x] 4.2 Render `[SKILLS_SIM]` lessons cleanly in English in `crates/reason/src/render.rs`

## 5. Verification
- [x] 5.1 Add all 5 required unit/integration tests in `crates/core` and `crates/reason`
- [x] 5.2 Run `rustfmt --edition 2024 --check` on all changed `.rs` files
- [x] 5.3 Run `cargo test -p monoharness-core -p monoharness-reason` and `cargo clippy -p monoharness-core -p monoharness-reason --all-targets -- -D warnings`
- [x] 5.4 Run `openspec validate core-sim-and-tool-reliability --strict`
