# Proposal: Long-Horizon Coding Working Memory & Adaptive Discipline

## Why

MonoHarness currently relies on rolling `[WORKING_SET]`, `[PLACE_TAIL]`, and `[RECALLED]` slices plus sleep-time episode gists. Over long-horizon multi-step coding or tool-use sessions (30+ turns, sleep/compaction cycles, restarts):
1. Rolling history tails evict or bury the active objective, explicit user constraints, step-by-step plan status, touched file paths/symbols, latest build/test/lint verification results + error traces, and architectural decisions.
2. `[ANCHOR]` / `[SELF_GUIDE]` provide generic conversational rules without automatic, out-of-the-box capability-triggered engineering or grounding discipline (while manual role presets are explicitly disallowed).
3. `ModelPurpose::Consolidate` prompts preserve general conversational facts/dates but do not explicitly require preserving technical artifacts (exact file paths, line ranges, symbol names, command outputs, error messages, decisions, and remaining subtasks) alongside episodic details.

## What Changes

- **Structured Event-Sourced Working Memory (`crates/core/src/working_memory.rs`, `crates/core/src/event/`, `crates/core/src/state/`, `crates/core/src/turn/`)**:
  - Add per-soul `WorkingMemoryState` (`active_goal`, `constraints`, `plan_steps` with `pending | in_progress | done | blocked`, `touched_artifacts` with path/symbols/note, `verification_state` with command/status/summary/error_trace, `decisions`) persisted via event-sourced `EventKind::LearningChange` (`EventDetail::WorkingMemoryUpdated`) and checksummed `MGSN` snapshots (`SNAPSHOT_VERSION = 16`, backward-compatible with `15`).
  - Support automatic extraction from workspace/file/shell/exec tool receipts in `crates/core/src/turn/receipts.rs` AND explicit model-authored updates via built-in `working_memory.update` acts in `crates/core/src/turn/actions.rs` + `context_emit.rs` (respecting `VisibleScope` `Δ_NI = 0` and `HardForget`).
  - Pin `[WORKING_MEMORY]` in `ContextSections` / `ContextSlotKind::WorkingMemory` ahead of rolling history (`[WORKING_SET]`, `[RECALLED]`, `[PLACE_TAIL]`) whenever non-empty and visible in scope, immune to tail eviction in `enforce_context_budget`.
- **Out-of-the-Box Adaptive Prompt Discipline (`crates/reason/src/render.rs`)**:
  - Keep `[ANCHOR]` / `[SELF_GUIDE]` concise (`SELF_GUIDE_MAX_TOKENS <= 250`) and balanced (encouraging `memory.recall` before refusing).
  - Automatically render `[CAPABILITY_DISCIPLINE]` in `ModelPurpose::Reason` prompts strictly when matching capabilities are present in `SelectedTools` (`static_core_caps ∪ dynamic_caps`) with zero manual role presets:
    - Workspace/file/shell capabilities (`workspace.*`, `fs.*`, `file.*`, `shell.*`, `exec.*`, `terminal.*`, `bash*`): read before edit, minimal scoped changes, verify with tests/lint, never fabricate command outputs, keep `[WORKING_MEMORY]` accurate.
    - Web-search/MCP capabilities (`web.*`, `web_search.*`, `search.*`, `mcp.*`, `fetch.*`): ground claims in returned tool outputs, cite exact URLs/sources returned, never invent citations.
- **Lossless Technical Compaction (`crates/reason/src/render.rs`, `crates/reason/src/model/openai.rs`, `crates/core/src/turn/context_emit.rs`)**:
  - Upgrade `ModelPurpose::Consolidate` `[ANCHOR]` contract, `ModelTask::ConsolidateEpisode` prompt, and `CONSOLIDATE_PROMPT_SCHEMA` to preserve BOTH conversational episodes (exact entities, actors, places, absolute ISO dates, preferences and preference updates) AND technical/coding episodes (exact file paths, line ranges, symbol names, command outputs, error messages, architectural decisions, remaining subtasks), while passing visible `[WORKING_MEMORY]` into `build_consolidate_plan`.

## Capabilities

### Modified Capabilities
- `context-chronological-recall-and-hygiene`: Event-sourced structured `[WORKING_MEMORY]` slot pinned ahead of rolling history and immune to tail eviction, automatic tool-receipt extraction + `working_memory.update` act, out-of-the-box capability-triggered `[CAPABILITY_DISCIPLINE]` injection with balanced `memory.recall` guidance, and lossless technical + episodic sleep consolidation prompts.

## Impact

- `crates/core`: `src/working_memory.rs` (new), `src/lib.rs`, `src/context.rs`, `src/event/{types.rs, codec_percept.rs, mod.rs}`, `src/state/{mod.rs, apply_actions.rs, apply_sleep.rs, apply_governance.rs, snapshot/mod.rs, snapshot/tail.rs}`, `src/turn/{actions.rs, context_emit.rs, receipts.rs}`, integration tests.
- `crates/reason`: `src/render.rs`, `src/model/openai.rs`, integration tests (`tests/it/render_tests.rs`).
- `crates/store`: integration test in `tests/store_suite.rs` verifying `WorkingMemoryUpdated` event persistence, snapshot roundtrip, and store reopen.
- Zero edits to `crates/gateway`, `crates/tui`, `crates/cli`, or `crates/protocol`.
