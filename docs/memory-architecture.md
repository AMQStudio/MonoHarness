# Memory, Long-Horizon Working Memory & Lossless Compaction

> Source of truth: in `monoharness-core`, the `recall::engine`, `activation`, `working_memory`, `turn::context_emit`, `turn::sleep_and_beliefs`, `consolidation::fade` and `state::snapshot` modules; the `monoharness-store` crate (and its `text` module); `render` and `parse` in `monoharness-reason`.

This contract covers MonoHarness's hybrid memory retrieval pipeline, **out-of-the-box Long-Horizon Coding Working Memory**, and **lossless technical & episodic compaction**.

---

## 1. Hybrid Recall (`run_recall`)

All recall filtering executes strictly **before** scoring (`VisibleScope`, `Δ_NI = 0`). Candidate scoring in `recall::engine` in `monoharness-core` combines bounded Petrov (2006) recency, semantic vector cosine, Reciprocal Rank Fusion (RRF) over visible vector and BM25 ranks, importance, and optional wake-context affinity:

```text
total_score = 0.08 * sigmoid(B)
            + 0.50 * cos
            + 0.35 * rrf_norm
            + 0.12 * importance
            + wake_term
```

- **Bounded Petrov Recency (`RECALL_WEIGHT_RECENCY = 0.08`):** Compresses unbounded log-age `B` through `sigmoid(B)` into `(0, 1)` so an old high-relevance memory (`cos = 1.0` or top BM25 hit) reliably outranks a recent low-relevance greeting.
- **Tie-Preserving Competition-Rank RRF (`RRF_K = 60.0`, `RECALL_WEIGHT_RRF = 0.35`):** Combines visible vector rank (`DEFAULT_VECTOR_TOP_K = 40`) and visible FTS5 BM25 rank (`DEFAULT_TEXT_TOP_K = 20`) strictly over `VisibleScope`-admitted items (`Δ_NI = 0`).
- **Language-Agnostic Ranked BM25 IDF (`text` in `monoharness-store`):** `Store::candidates_by_query_text` returns ranked `Vec<(EventId, f64)>` BM25 hits rather than unranked IDs; `build_fts5_match_query_str` is 100% language-agnostic (zero hardcoded stopword wordlists), relying on SQLite FTS5 `bm25()` IDF + RRF so high-frequency terms are down-weighted uniformly across all languages.
- **Temporal & Actor Indexing (`[YYYY-MM-DD] {actor}: {text}`):** Both `SegmentedStore` FTS5 indexing and document embeddings include `[YYYY-MM-DD] {actor}: {text}` so date- and actor-scoped queries retrieve exact turns cleanly.
- **Automatic Recall & `memory.search`:** Memory recall runs automatically on head turn start, thread task start, and new thread messages (not on tool-receipt continuation steps) and is appended as `[RECALLED]` inside the trailing current-turn block. There is no `memory.recall` tool. When the owner asks about earlier conversations, the assistant can search its own past chats with `memory.search`. `RecallQuery` carries `verbatim` so verbatim recall comes only from the same group, or from private chats when replying in a private chat; other groups contribute only summaries.
- **1-Hour Thread-Blending Gap Guard:** For short triggers (`<= 64` bytes), `blend_short_trigger_thread_embeddings` in `turn::context_emit` in `monoharness-core` only blends decayed recent visible thread embeddings when the preceding turn in `place_history` occurred within `3_600_000 ms` (1 hour).

---

## 2. Out-of-the-Box Long-Horizon Working Memory

MonoHarness provides automatic long-horizon task state **without manual role presets** (no `"coder"` / `"researcher"` toggles):

### Event-Sourced `WorkingMemoryState` (`working_memory` in `monoharness-core`)

Per-place structured working memory (`BTreeMap<PlaceId, WorkingMemoryState>`) is persisted as `EventKind::LearningChange` (`EventDetail::WorkingMemoryUpdated`, `MGEV` detail tag `43`), projected/replayed deterministically per place in `CoreState`, checkpointed in `SNAPSHOT_VERSION = 19` (breaking change, no migration), dropped from state when empty or finished (all plan steps `Done`), and scrubbed only in places whose audience/event matches `HardForget`. Long-term memory stays shared by the assistant; only the plan of the work in hand belongs to a place.

- `active_goal`: current task objective and explicit user constraints (`MAX_CONSTRAINTS = 16`)
- `plan_steps`: ordered checklist items (`pending | in_progress | done | blocked`, `MAX_PLAN_STEPS = 32`)
- `touched_artifacts`: file paths, touched symbols/functions, and concise notes (`MAX_TOUCHED_ARTIFACTS = 32`)
- `verification_state`: recent build/test/lint commands, pass/fail status, summary, and error traces (`MAX_VERIFICATION_ENTRIES = 8`)
- `decisions`: durable architectural/implementation choices (`MAX_DECISIONS = 24`)

Updates flow from both **automatic tool-receipt extraction** and model-emitted **`working_memory.update` acts** (never withholding a co-emitted `chat.speak` in the same batch). `working_memory.update` is offered whenever a plugin declares a capability of kind `exec` or `network`.

### Pinned `[WORKING_MEMORY]` Context Slot

When non-empty and within `VisibleScope` (`Δ_NI = 0`), `ContextPlan` and `render` in `monoharness-reason` place `[WORKING_MEMORY]` inside the volatile "now" block after the append-only conversation transcript (`[WORKING_SET]` and `[PLACE_TAIL]` are removed). Under finite `max_context_bytes`, `enforce_context_budget` never evicts `[WORKING_MEMORY]`, preserving exact paths, plan steps, and error traces across long turns, compaction, and restarts.

### Capability-Triggered `[CAPABILITY_DISCIPLINE]`

In `ModelPurpose::Reason`, `render` in `monoharness-reason` keeps `[ANCHOR]` concise and `[SELF_GUIDE]` within `SELF_GUIDE_MAX_TOKENS = 250`. `[CAPABILITY_DISCIPLINE]` is injected strictly from active `SelectedTools` capabilities:

- **Workspace / file / shell capabilities** (`workspace.*`, `fs.*`, `file.*`, `shell.*`, `exec.*`, `terminal.*`, `bash*`): read before editing, make minimal scoped changes, verify with tests/lints, never fabricate command outputs, and keep `[WORKING_MEMORY]` updated via `working_memory.update`.
- **Web-search / MCP capabilities** (`web.*`, `web_search.*`, `search.*`, `mcp.*`, `fetch.*`): ground claims strictly in returned tool outputs, cite exact returned URLs/sources, and never invent citations.

When neither capability class is disclosed, `[CAPABILITY_DISCIPLINE]` is omitted completely.

---

## 3. Purpose-Scoped Consolidation, Vector Fade Gate & Lossless Compaction

- **Purpose-Scoped `[ANCHOR]` & Tolerant Parsing:** `render_slot_0_anchor` separates output contracts by `ModelPurpose` so `ModelPurpose::Consolidate` never requests `motivation`, `confidence_0_20`, `chat.speak`, or classification fields; `parse_single_act` in `parse` in `monoharness-reason` also tolerates harmless rubric fields on `"consolidate"` acts.
- **One episode at a time:** A sleep run asks for the gist of one episode, keeps it, and then asks for the next. The request carries the number of the run, so a gist never depends on the turn of a message. Which messages and which place a gist covers is what the harness asked about, not what the model says. Without an answer the run waits 15 minutes, and twice as long after each further miss; a restart asks again at once. A memory request has no tool list. `sleep_enabled` (default `true`) is the sole sleep switch; there is no sleep daily cost cap.
- **Gated Petrov Vector Fade (`consolidation::fade` in `monoharness-core`, `turn::sleep_and_beliefs` in `monoharness-core`):** `select_fade_candidates_guarded` and `sleep_and_beliefs` NEVER call `store.release_vector()` on an event unless it is covered by an active, non-erased, non-superseded, persisted, and vector-indexed gist event (`is_gist == true`, `!embeddings.is_empty()`).
- **Lossless Technical + Episodic Compaction:** `ModelPurpose::Consolidate` prompts and `CONSOLIDATE_PROMPT_SCHEMA` require preserving both **conversational episodes** (entities, actors, places, absolute ISO dates, preferences/preference updates) and **technical episodes** (file paths, line ranges, symbol names, command outputs, error messages, architectural decisions, remaining subtasks), with visible `working_memory` included in `build_consolidate_plan`.
