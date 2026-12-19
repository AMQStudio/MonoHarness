# Run 8 Supporting Note 01 — Claude.ai, Claude Code & Anthropic Agent SDK Awareness (`R-72`)

- **Date:** `2026-12-05`
- **Track:** `R-72` (Anthropic Harness Situational Awareness, Context Engineering, Memory Provenance & UX)
- **Verification Discipline:** Grounded in published Anthropic engineering posts, official Claude Code / Claude Platform / Agent SDK documentation, and published Claude.ai system prompt release notes. Zero repo code edited.

---

## 1. Temporal, Spatial/Environment Awareness & Cache-Safe Prompting

### 1.1 Three-Zone Static Prefix Engineering (Claude Code)
Anthropic treats prompt cache hit rate as a first-class reliability metric ("prompt caching is everything"). Because KV-cache matching is strictly byte-for-byte from token 0, Claude Code partitions the prompt from least-volatile to most-volatile:

1. **Static Zone (Global):** Core system instructions + statically ordered tool schemas.
2. **Semi-Static Zone (Project):** `CLAUDE.md` hierarchy + auto-memory index (`MEMORY.md`).
3. **Dynamic Zone (Append-Only):** Growing conversation turns, tool results, and late-bound runtime injections.

### 1.2 Session-Start `<env>` Block vs Volatile Tail (`<system-reminder>`)
- **Session-start `<env>`:** Injects working directory, git-repo flag, OS/platform version, `Today's date`, and an initial `gitStatus` snapshot once at session start.
- **Anti-Cache-Busting Rule:** Putting live wall-clock timestamps, per-turn counters, changing git diffs, or dynamic worktree paths inside the static system prefix busts the KV cache on every turn ("billing amplification"). Claude Code mitigates this via `exclude_dynamic_sections` and pushing state transitions to the tail.
- **`<system-reminder>` Tail Injections:** Mid-session state changes (entering/exiting Plan Mode, modified files, hook outputs, behavioral reminders) are injected inside `<system-reminder>` blocks appended to user messages or tool results at the tail of `messages[]`, keeping the cached prefix byte-identical while maintaining strong recency attention.
- **Claude.ai Consumer Envelope:** Injects `current_date` / user `timezone`, `<user_location>User location: City, Country</user_location>`, and `<userMemories>` at the product harness layer (explicitly excluded from raw Messages API calls).

---

## 2. Context Window, Compaction & Usage/Budget Awareness

### 2.1 Model-Facing Token Budget Signals (Anthropic API)
Supported Claude models (e.g., Sonnet 4.5 / Haiku 4.5+) receive explicit API-injected context awareness tags:
- Session start: `<budget:token_budget>200000</budget:token_budget>`
- Post-tool-call updates: `<system_warning>Token usage: 35000/200000; 165000 remaining</system_warning>`

This allows the model to pace multi-step tool loops and synthesize cleanly before hitting truncation.

### 2.2 Server-Side Context Editing, Compaction & Adaptive Thinking
- **Context Editing (`clear_tool_uses_20250919`, beta `context-management-2025-06-27`):** Replaces stale, bulky tool results with lightweight placeholders while preserving `tool_use`/`tool_result` pairing and keeping full history client-side.
- **Server-Side Compaction (`compact_20260112`, beta `compact-2026-01-12`):** Triggers automatically at a token threshold (`>= 50K`) or on demand, emitting a structured compaction summary block and pruning prior raw turns while preserving tool-call boundary invariants.
- **Adaptive Thinking & Effort:** `thinking: { type: "adaptive" }` combined with `effort` (`low | medium | high | max | xhigh`) replaces rigid fixed `budget_tokens`, allowing turn-by-turn reasoning depth adaptation.

### 2.3 Harness Compaction & Operator Telemetry (Claude Code)
- **Auto-Compaction (~83% usable window):** Overridable via `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` or triggered manually with `/compact`. Disk-backed `CLAUDE.md` and `MEMORY.md` survive compaction via re-read; `PreCompact` hooks snapshot state and `SessionStart` hooks (with `compact` matcher) re-inject critical `additionalContext` post-compaction.
- **Operator Inspection Commands:** `/context`, `/memory`, `/doctor prompt-audit`.
- **`statusLine` JSON Telemetry Payload:** Pushed on UI render with live structured state:
  - `model.{id, display_name}`
  - `workspace.current_dir`
  - `context_window.{context_window_size, used_percentage, remaining_percentage, current_usage.{input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens}}`
  - `cost.{total_cost_usd, total_duration_ms, total_lines_added, total_lines_removed}`
  - `rate_limits.{five_hour, seven_day}.{used_percentage, resets_at}`

---

## 3. Config, Permissions, Capabilities & Harness Awareness

- **Strict Deterministic Permission Cascade:** `Hooks -> Deny -> Ask -> PermissionMode -> Allow -> can_use_tool / canUseTool`.
- **Permission Modes:** `default`, `plan`, `acceptEdits`, `auto` (ML classifier `classifyYoloAction`), `dontAsk`, `bypassPermissions`. Deterministic hooks sit *above* modes (a `PreToolUse` deny blocks even `bypassPermissions`).
- **Advisory Context vs Deterministic Enforcement:** `CLAUDE.md` and auto-memory are strictly *advisory*; hard boundaries live in deterministic Hooks (`SessionStart`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `PreCompact`, `Elicitation`, `ElicitationResult`, `Stop`) which inject authoritative facts via `additionalContext` and return explicit denial reasons (`PermissionResultDeny(message=...)`) so the model explains blocks honestly.
- **Progressive Disclosure / `defer_loading`:** Skills (`.claude/skills/*/SKILL.md`) load only frontmatter (`name` + `description`) upfront; full instructions load on demand via `Skill`. MCP tools use deferred loading / JIT discovery to prevent action-space bloat and cache busting.
- **Agent SDK Runtime Introspection:** First streamed event is `SDKSystemMessage` (`type: "system"`, `subtype: "init"`) exposing `session_id`, connected `mcp_servers` statuses, active `permissionMode`, `slash_commands`, loaded `tools`, `skills`, and CLI version. `setting_sources` bounds multi-tenant config loading.

---

## 4. Memory & Cross-Conversation Provenance

### 4.1 Claude.ai Two-Layer Memory + Isolated Projects
1. **Standing Profile (`<userMemories>` / `memory_user_edits`):** Cross-session facts injected into the system prompt; instructed to apply naturally without meta-talk ("never refer to them as profiles/data/your memories").
2. **On-Demand Past-Chat Retrieval Tools:**
   - `conversation_search(query)`: Keyword/topic transcript lookup; strips generic/temporal stopwords to isolate substantive entities.
   - `recent_chats(n=1..20, before=<ISO>, after=<ISO>, sort_order="desc"|"asc")`: Time-window retrieval with sequential pagination specifically designed to answer temporal/anaphoric provenance questions (*"what did we talk about yesterday?"*, *"our first chat about X"*), returning specific threads and timestamps.
3. **Hard Project Scope Isolation:** Memory and past-chat search inside a Project are strictly scoped to that Project (zero bleed across standalone chats or other Projects). Incognito and deleted chats are excluded from both synthesis and search.

### 4.2 Claude Code File-Backed, Typed, Non-Vector Memory
- **Human-Authored:** `CLAUDE.md` hierarchy (`~/.claude/CLAUDE.md` -> repo root -> subdirs + `CLAUDE.local.md`) + glob-scoped `.claude/rules/*.md`.
- **Machine-Authored Auto-Memory:** `~/.claude/projects/<project>/memory/` with `MEMORY.md` acting as an always-loaded index capped at **200 lines / 25 KB** pointing to typed topic files (`user`, `feedback`, `project`, `reference`). Memories are treated as *claims subject to drift* that must be verified against current repo state.
- **API Memory Tool:** `BetaLocalFilesystemMemoryTool` provides persistent external read/write notes paired with context editing and compaction.

---

## 5. UX Polish Patterns

- **Structured Clarification (`AskUserQuestion`) & MCP Elicitation:** Pauses execution for compact multiple-choice or form confirmation instead of walls of speculative prose.
- **Live Working Cues & Output Control:** Customizable `spinnerVerbs`, non-intrusive `statusLine`, and `outputStyle` (`Default`, `Concise`, `Proactive`, `Explanatory`).
- **Anti-Robotic Formatting (Published System Prompts):** Suppresses unrequested bullet walls in prose answers, bans sycophantic fillers (*"Certainly!"*, *"I aim to..."*), and integrates ambient context implicitly unless provenance is explicitly requested.

---

## 6. Primary References

1. Anthropic Engineering — *Effective context engineering for AI agents*: https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents
2. Anthropic Engineering — *Building effective agents*: https://www.anthropic.com/engineering/building-effective-agents
3. Anthropic Engineering / Thariq Shihipar — *Lessons from Building Claude Code: Prompt Caching Is Everything*: https://www.anthropic.com/engineering (Claude Code prompt caching architecture writeup)
4. Claude Code Documentation — Memory, Hooks, Permissions, Skills, Status Line, Output Styles: https://code.claude.com/docs/en/
5. Claude Platform API Documentation — Context Windows & Context Awareness (`<budget:token_budget>`, `<system_warning>`), Context Editing (`clear_tool_uses_20250919`), Server-Side Compaction (`compact_20260112`), Adaptive Thinking, Memory Tool, Claude.ai System Prompt Release Notes, Claude Agent SDK (`SDKSystemMessage` `init`): https://platform.claude.com/docs/en/
