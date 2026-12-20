# context-chronological-recall-and-hygiene Specification

## ADDED Requirements

### Requirement: Event-Sourced Structured Working Memory
`monoharness-core` SHALL maintain a per-soul, event-sourced `WorkingMemoryState` (`active_goal`, `constraints`, `plan_steps`, `touched_artifacts`, `verification_state`, `decisions`) updated via `EventKind::LearningChange` (`EventDetail::WorkingMemoryUpdated`) from `working_memory.update` acts and automatic tool-receipt extraction, persisted across snapshots and replay, and cleared on matching `HardForget`.

#### Scenario: Multi-step coding session retains exact paths, error traces, and plan steps across >32 turns, compaction, and store reopen
- **WHEN** a coding session runs across more than 32 turns involving `working_memory.update` and workspace/shell tool receipts (file edits and a failing test/lint command with error trace), undergoes sleep consolidation and snapshot/store reopen, and faces tight `max_context_bytes` eviction
- **THEN** `[WORKING_MEMORY]` survives tail eviction and store reopen intact and preserves `active_goal`, `plan_steps` (`pending | in_progress | done | blocked`), `touched_artifacts` paths/symbols, `verification_state` command and error trace, and `decisions`

### Requirement: Pinned `[WORKING_MEMORY]` Context Slot
When non-empty and allowed by `VisibleScope` (`Δ_NI = 0`), `ContextPlan` and `render_context_plan_with` SHALL emit `[WORKING_MEMORY]` ahead of rolling history (`[WORKING_SET]`, `[RECALLED]`, `[PLACE_TAIL]`), immune to `enforce_context_budget` tail eviction, and SHALL omit `[WORKING_MEMORY]` when empty or out of scope.

#### Scenario: Empty or out-of-scope working memory is omitted while non-empty working memory stays pinned
- **WHEN** `WorkingMemoryState` is empty or belongs to a different `Audience` outside the active wake's `VisibleScope`
- **THEN** `[WORKING_MEMORY]` is omitted from `ContextPlan` and rendered prompts (`Δ_NI = 0`)
- **WHEN** `WorkingMemoryState` is non-empty and within `VisibleScope` under a tight context byte budget
- **THEN** `[WORKING_MEMORY]` is rendered before `[WORKING_SET]`, `[RECALLED]`, and `[PLACE_TAIL]` and is never evicted

### Requirement: Out-of-the-Box Capability-Triggered Prompt Discipline
`render_context_plan_for_purpose` (`ModelPurpose::Reason`) SHALL inject compact capability discipline in `[CAPABILITY_DISCIPLINE]` strictly from active capabilities in `SelectedTools` without manual role presets, while keeping `[ANCHOR]` balanced (encouraging `memory.recall` before refusing) and `[SELF_GUIDE]` within `SELF_GUIDE_MAX_TOKENS`.

#### Scenario: Capability-triggered guidance appears only when matching capabilities are disclosed
- **WHEN** `SelectedTools` includes workspace/file/shell capabilities (`workspace.*`, `fs.*`, `file.*`, `shell.*`, `exec.*`, `terminal.*`, `bash`) or web/search/MCP capabilities (`web.*`, `web_search.*`, `search.*`, `mcp.*`, `fetch.*`)
- **THEN** `[CAPABILITY_DISCIPLINE]` emits engineering discipline (read before edit, minimal scoped changes, verify with tests/lint, never fabricate outputs, keep working memory accurate) or citation-grounding discipline (ground claims in returned outputs, cite exact URLs/sources, never invent citations) respectively, and omits each block completely when its capabilities are absent

### Requirement: Lossless Technical and Episodic Sleep Compaction Prompts
`ModelPurpose::Consolidate` prompts (`render_slot_0_anchor`, `ModelTask::ConsolidateEpisode`, and `CONSOLIDATE_PROMPT_SCHEMA`) SHALL instruct the consolidator to preserve BOTH conversational episodes (entities, actors, places, absolute ISO dates, preferences/updates) AND technical episodes (file paths, line ranges, symbols, command outputs, errors, decisions, remaining subtasks).

#### Scenario: Consolidation prompt explicitly requires technical artifacts alongside conversational facts
- **WHEN** a `ContextPlan` with `ModelTask::ConsolidateEpisode` is rendered for `ModelPurpose::Consolidate`
- **THEN** both `[ANCHOR]` and `[TASK]` explicitly require preserving file paths, line ranges, symbol names, command outputs, error messages, decisions, and remaining subtasks alongside entities, absolute dates, and preference updates
