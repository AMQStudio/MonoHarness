# Design: Long-Horizon Coding Working Memory & Adaptive Discipline

## Architecture & Key Decisions

### 1. Structured Event-Sourced Working Memory (`crates/core/src/working_memory.rs`)
- **Pure Sans-IO Data Model**:
  - `PlanStepStatus` (`pending | in_progress | done | blocked`), `PlanStep { step, status }`.
  - `TouchedArtifact { path, symbols, note }`.
  - `VerificationStatus` (`passed | failed | unknown`), `VerificationEntry { command, status, summary, error_trace, recorded_at_ms }`.
  - `WorkingMemoryState { active_goal, constraints, plan_steps, touched_artifacts, verification_state, decisions, audience, taint, last_event_id, updated_at_ms, revision }`.
  - `WorkingMemoryUpdate`: structured patch/upsert payload supporting partial updates (`active_goal`, `clear_active_goal`, `constraints`, `add_constraints`, `plan_steps`, `upsert_artifacts`, `upsert_verifications`, `add_decisions`, `clear_all`).
  - Bounded deterministic caps (`MAX_CONSTRAINTS = 16`, `MAX_PLAN_STEPS = 32`, `MAX_TOUCHED_ARTIFACTS = 32`, `MAX_VERIFICATIONS = 8`, `MAX_DECISIONS = 24`) with in-place upsert by `path` for artifacts and normalized `command` for verification entries so 30+ turn coding sessions stay compact without losing the latest state or error traces.
- **Zero-Dependency JSON Parser**:
  - `monoharness-core` depends strictly on `monoharness-protocol` and `serde` (no `serde_json` runtime dependency). `working_memory.rs` includes a compact, `#![forbid(unsafe_code)]`, pure-Rust JSON value parser to decode nested `working_memory.update` payloads and tool action/receipt JSON payloads cleanly.
- **Event-Sourced Persistence (`EventKind::LearningChange` + `EventDetail::WorkingMemoryUpdated`)**:
  - Preserves the 30 canonical `EventKind` variants invariant (`EventKind::ALL.len() == 30`) by adding `EventDetail::WorkingMemoryUpdated { update, trigger_event_id }` on `EventKind::LearningChange` using unused `MGEV` binary tag `43` in `crates/core/src/event/codec_percept.rs`.
  - `CoreState::apply_learning_change_event` applies `WorkingMemoryUpdated` deterministically during live execution and `replay_log` / `replay_from_checkpoint`.
  - `CoreState` snapshots (`crates/core/src/state/snapshot/{mod.rs, tail.rs}`) bump `SNAPSHOT_VERSION` from `15` to `16` (continuing to decode `v15` snapshots cleanly with empty `WorkingMemoryState`) and encode `working_memory` in `tail`.
  - `apply_hard_forget_event` clears `working_memory` if any forgotten actor appears in `working_memory.audience` or `working_memory.last_event_id` is targeted.
- **Automatic Receipt Extraction & `working_memory.update` Built-In Act**:
  - In `crates/core/src/turn/receipts.rs`: non-communicative workspace/file (`workspace.{read,write,edit,patch,create,delete,move,rename,append,update}`, `fs.*`, `file.*`) and command/verification (`shell.*`, `exec.*`, `terminal.*`, `bash*`, `workspace.{exec,run,shell,test,build,lint,check,clippy,cargo}`) tool receipts automatically extract `TouchedArtifact` or `VerificationEntry` (including `error_trace` on failure/non-zero exit) and seed `active_goal` from the root causing user percept when unset, appending `EventDetail::WorkingMemoryUpdated` BEFORE any follow-up reasoning wake.
  - In `crates/core/src/turn/{actions.rs, context_emit.rs}`: `working_memory.update` is accepted as a built-in Core capability (like `memory.recall`, without triggering `batch_has_tool_act` speech withholding or `consecutive_automated_turns_by_place`), disclosed when workspace/file/shell/web/search/mcp capabilities are registered, and executes synchronously to persist `WorkingMemoryUpdated` + `Done` receipt.
- **Pinned Context Placement & `VisibleScope` (`Δ_NI = 0`)**:
  - `ContextSlotKind::WorkingMemory` and `ContextSections.working_memory` are populated in `assemble_full_context_plan` and `build_consolidate_plan` ONLY when `!working_memory.is_empty()` and `(audience.is_empty() || scope.allows(&audience, last_event_id, now))`.
  - `enforce_context_budget` accounts for `working_memory.estimated_bytes()` and NEVER evicts `working_memory`.
  - `render_context_plan_for_purpose` renders `[WORKING_MEMORY]` immediately after `[COMMITMENTS]` and ahead of `[WORKING_SET]`, `[RECALLED]`, and `[PLACE_TAIL]`, omitting it when empty.

### 2. Out-of-the-Box Adaptive Prompt Discipline (`crates/reason/src/render.rs`)
- Zero manual role presets: no config or user-selected `coder`/`researcher` flags.
- `[ANCHOR]` (`ModelPurpose::Reason`) adds balanced guidance encouraging `memory.recall` before refusing due to incomplete initial recall; `[SELF_GUIDE]` remains `<= SELF_GUIDE_MAX_TOKENS` (250) with zero formula/threshold leakage.
- `render_capability_discipline(&sections.static_core_caps, &sections.dynamic_caps)` runs ONLY for `ModelPurpose::Reason` and emits `[CAPABILITY_DISCIPLINE]` immediately after `[DYNAMIC_CAPABILITIES]` ONLY when matching capabilities exist in `SelectedTools`:
  - Workspace/file/shell (`workspace.*`, `fs.*`, `file.*`, `shell.*`, `exec.*`, `terminal.*`, `bash` / `bash.*`): read before edit, minimal scoped changes, verify with tests/lints, never fabricate command outputs, keep `[WORKING_MEMORY]` accurate.
  - Web-search/MCP (`web.*`, `web_search.*`, `search.*`, `mcp.*`, `fetch.*`): ground claims strictly in returned tool outputs, cite exact URLs/sources returned, never invent citations.
- `neutralize_control_tags` escapes `[WORKING_MEMORY]` and `[CAPABILITY_DISCIPLINE]` in untrusted payloads.

### 3. Lossless Technical Compaction (`crates/reason/src/render.rs`, `crates/reason/src/model/openai.rs`, `crates/core/src/turn/context_emit.rs`)
- Upgrade `render_slot_0_anchor` (`ModelPurpose::Consolidate`), `render_task` (`ModelTask::ConsolidateEpisode`), and `CONSOLIDATE_PROMPT_SCHEMA` to explicitly preserve BOTH:
  - Conversational episodes: exact entities, actors, places, absolute ISO-8601 dates, preferences, and preference updates.
  - Technical/coding episodes: exact file paths, line ranges, symbol/function names, command outputs, error messages/traces, architectural decisions, and remaining subtasks.
- Include visible `working_memory` in `build_consolidate_plan` so sleep consolidation retains full task/artifact context.
