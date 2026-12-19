# Run 8 Supporting Note 02 — ChatGPT App, OpenAI Codex & Agents SDK Awareness (`R-73`)

- **Date:** `2026-12-05`
- **Track:** `R-73` (OpenAI ChatGPT / Codex / Agents SDK Situational Awareness, Provenance, Compaction & Contrast with Cursor / Letta)
- **Verification Discipline:** Grounded in OpenAI engineering posts, `openai/codex` open-source harness architecture, OpenAI Platform / Agents SDK docs, and Cursor / Letta technical documentation. Zero repo code edited.

---

## 1. Temporal, Locale & Channel/Device Awareness (+ Prompt Caching)

- **Codex CLI (`openai/codex`):** Injects a structured `<environment_context>` XML block (`<cwd>`, `<shell>`, `<current_date>`, `<timezone>`, `<approval_policy>`, `<sandbox_mode>`, `<network_access>`) alongside static developer instructions, permissions, `AGENTS.md` hierarchy, and tool schemas.
- **Append-Only Cache Preservation (*Unrolling the Codex Agent Loop*):** Mid-session state transitions (`cwd`, `approval_policy`, `sandbox_mode`, date rollover) **never mutate** the static prefix. Codex appends a fresh `<environment_context>` delta item to the tail of `input`, keeps tool definitions statically sorted, omits volatile timestamps from the prefix, and passes a stable session-scoped `prompt_cache_key` (`<= 64` chars) for KV-cache routing.
- **ChatGPT (Web / Desktop / Mobile / Voice):** Injects an ephemeral **Session Metadata** block once at session start (current date `YYYY-MM-DD`, device/user-agent, approximate location/timezone, plan tier, client display capabilities) + knowledge cutoff; adapts active toolset and phrasing for the current modality (e.g., spoken cadence in Voice Mode).
- **OpenAI Agents SDK:** Enforces a strict boundary between **Local Context** (`RunContextWrapper[T]` / `ToolContext` — user IDs, auth, DB/tenant handles accessible only to code/tools/hooks, never sent to the LLM) and **LLM-Visible Context** (dynamic instructions + session history).

---

## 2. Context Window, Compaction & Usage/Rate-Limit Awareness

- **Stateless Replay + `/v1/responses/compact`:** Codex replays history over `/v1/responses`. Near context limits (`model_auto_compact_token_limit`, ~90% effective window) or via manual `/compact`, it invokes `/v1/responses/compact`, replacing older turns/tool outputs with an encrypted `ResponseCompactionItem` that preserves task state while shrinking subsequent input-token burn (also preventing 5-hour rolling quota multiplier spikes).
- **Agents SDK (`OpenAIResponsesCompactionSession`):** Decorator over local stores (`SQLiteSession`, `RedisSession`) invoking `responses.compact` strictly after completed turns (waiting for pending tool calls/approvals to settle) when `should_trigger_compaction` triggers.
- **Token, Rate-Limit & Reasoning Effort Telemetry:** Codex emits `EventMsg::TokenCount` (`TokenUsageInfo`: input/output/cached/reasoning tokens) + `RateLimitSnapshot` (primary/secondary rolling-window %, reset times, credits, plan tier) to rollout `.jsonl` logs and exposes them via `/status` and `/statusline`. Per-turn `TurnContext` carries active `model` and `model_reasoning_effort` (`low | medium | high | xhigh | max`).
- **Cursor Contrast (Dynamic Context Discovery):** Redirects bulky tool/terminal outputs and chat summaries to temp files ("file primitive") so the agent selectively reads/tails them instead of flooding the context window; lazy-loads MCP tool schemas; renders a live UI context-window fill meter.

---

## 3. Config, Approval/Sandbox & Tool Awareness

- **Layered Config & Two-Axis Policy:** Codex merges `~/.codex/config.toml` + repo `.codex/config.toml` + fail-closed enterprise `requirements.toml`/`.rules`. The prompt explicitly states both independent axes:
  1. **OS Sandbox (`sandbox_mode`):** `read-only`, `workspace-write` (`.git`/`.codex`/`.agents` protected read-only; network off by default), `external-sandbox`, `danger-full-access`, plus `writable_roots`.
  2. **Approval Policy (`approval_policy`):** `on-request`, `granular`, `never`.
- **Structured Escalation & Accurate Refusals:** `exec_command` accepts `sandbox_permissions` (`use_default` | `with_additional_permissions` | `require_escalated`) + a human-readable `justification` string surfaced to the user or guardian review subagent. Because the model sees its exact active sandbox/approval policy in `<environment_context>`, it accurately explains boundary refusals and requests scoped escalation instead of hallucinating capabilities.
- **Skills & MCP:** Local skills discovered via `agents/openai.yaml`; MCP servers configured under `[mcp]` in `config.toml` and addressable via `@server`.

---

## 4. Memory & Cross-Chat Provenance (+ Known Failure Modes)

- **ChatGPT 4-Layer Context:**
  1. Ephemeral Session Metadata
  2. **Saved Memories** (`bio` tool -> `# Model Set Context` with date tags like `[2024-04-26] ...`)
  3. **Reference Chat History / Recent Conversations Summary** + offline **"Dreaming"** background consolidation into a fluid **Memory Summary** (reconciles temporal updates like *"going to X"* -> *"went to X"* without per-turn vector RAG)
  4. Active session sliding window
- **ChatGPT Projects Isolation:** **Default memory** vs **Project-only memory** (chats inside a project share context with zero bleed to/from global memories; shared projects locked to project-only).
- **Documented Provenance Failure Modes in ChatGPT (Critical Lesson for MonoAgens!):**
  - *Hallucinated provenance:* Because Dreaming / Recent Summaries strip per-utterance source pointers, asking *"when/where did I say that?"* frequently causes the model to confabulate a past conversation rather than admit missing provenance.
  - *Bleed & deletion paradox:* Global synthesized traits bleed across formal vs casual threads; deleting a thread does not cleanly purge synthesized summary traits; `bio` injection exposes indirect prompt-injection poisoning.
- **Codex CLI Cross-Session Memory (`memories_v2`):** Local two-phase background pipeline under `~/.codex/memories_v2/`: Phase 1 extracts secret-redacted `rollout_summaries/` from idle rollouts; Phase 2 consolidates into bounded `memory_summary.md` (`< 10 KB` UTF-8) injected at session start (`[features] memories = true`, `/memories`).
- **Letta / MemGPT Contrast (Gold Standard for Grounded Provenance):** Separates size-limited editable **Core Memory** (`persona`, `human`) from immutable **Archival Memory** (`archival_memory_search`) and chronological **Recall Memory** (`conversation_search`) where every evicted message retains timestamps and origin provenance—enabling grounded answers to *"when/where did I say X?"*.
- **Cursor Contrast:** Cryptographic/git provenance via `@Branch` / `@Commit` diffs and git-tracked glob-scoped `.cursor/rules/*.mdc`.

---

## 5. UX Polish

- **Personalization & Runtime Transparency:** ChatGPT displays subtle attribution indicators showing which memory layer shaped a response plus an editable Memory Summary UI. Codex provides `/status`, `/statusline`, `/permissions`, `/memories`, `/compact`.
- **Voice Naturalness + Visual Safety Gate:** Voice operates inside existing text threads with full history while pausing voice for **visual on-screen confirmation** on high-risk actions (sending messages/emails, deleting/writing files, running sensitive commands).
- **Multi-Device & Parallel Continuity:** Codex Desktop App isolates parallel threads in managed Git worktrees (`$CODEX_HOME/worktrees`), syncs unread/read state and live phase cues (*inspecting, testing, awaiting approval*) across devices.

---

## 6. Primary References

1. OpenAI Engineering — *Unrolling the Codex agent loop*: https://openai.com/index/unrolling-the-codex-agent-loop/
2. OpenAI Codex CLI Repository (`environment_context`, `TokenCountEvent`, `memories_v2`, `config.toml`): https://github.com/openai/codex
3. OpenAI Platform Docs — Prompt Caching (`prompt_cache_key`) & Responses Compaction (`/v1/responses/compact`): https://platform.openai.com/docs/guides/prompt-caching & https://developers.openai.com
4. OpenAI Agents SDK — Context (`RunContextWrapper`) & Sessions (`OpenAIResponsesCompactionSession`): https://openai.github.io/openai-agents-python/context/ & https://openai.github.io/openai-agents-python/sessions/
5. OpenAI Help Center — ChatGPT Memory & Projects: https://help.openai.com
6. ChatGPT 4-Layer Memory & `bio` Security Analyses — Manthan Gupta (https://manthanguptaa.in) & Embrace The Red (https://embracethered.com)
7. Cursor — *Dynamic Context Discovery* & Rules Docs: https://cursor.com/blog/dynamic-context-discovery & https://docs.cursor.com
8. Letta / MemGPT Memory Architecture Docs: https://docs.letta.com
