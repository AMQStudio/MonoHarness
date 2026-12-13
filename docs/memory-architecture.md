# Memory v4, Long-Horizon Working Memory & Lossless Compaction

> Source of truth: [`crates/core/src/recall/engine.rs`](../crates/core/src/recall/engine.rs), [`crates/core/src/activation.rs`](../crates/core/src/activation.rs), [`crates/core/src/working_memory.rs`](../crates/core/src/working_memory.rs), [`crates/core/src/turn/context_emit.rs`](../crates/core/src/turn/context_emit.rs), [`crates/core/src/turn/sleep_and_beliefs.rs`](../crates/core/src/turn/sleep_and_beliefs.rs), [`crates/core/src/consolidation/fade.rs`](../crates/core/src/consolidation/fade.rs), [`crates/core/src/state/snapshot/mod.rs`](../crates/core/src/state/snapshot/mod.rs), [`crates/store/src/lib.rs`](../crates/store/src/lib.rs), [`crates/store/src/text.rs`](../crates/store/src/text.rs), [`crates/reason/src/render.rs`](../crates/reason/src/render.rs), and [`crates/reason/src/parse.rs`](../crates/reason/src/parse.rs).

This contract covers MonoHarness's **Memory v4** hybrid retrieval pipeline, **out-of-the-box Long-Horizon Coding Working Memory**, and **lossless technical & episodic compaction**.

---

## 1. Memory v4 Hybrid Recall (`run_recall`)

All recall filtering executes strictly **before** scoring (`VisibleScope`, `Δ_NI = 0`). Candidate scoring in [`crates/core/src/recall/engine.rs`](../crates/core/src/recall/engine.rs) combines bounded Petrov (2006) recency, semantic vector cosine, Reciprocal Rank Fusion (RRF) over visible vector and BM25 ranks, importance, and optional wake-context affinity:

```text
total_score = 0.08 * sigmoid(B)
            + 0.50 * cos
            + 0.35 * rrf_norm
            + 0.12 * importance
            + wake_term
```

- **Bounded Petrov Recency (`RECALL_WEIGHT_RECENCY = 0.08`):** Compresses unbounded log-age `B` through `sigmoid(B)` into `(0, 1)` so an old high-relevance memory (`cos = 1.0` or top BM25 hit) reliably outranks a recent low-relevance greeting.
- **Tie-Preserving Competition-Rank RRF (`RRF_K = 60.0`, `RECALL_WEIGHT_RRF = 0.35`):** Combines visible vector rank (`DEFAULT_VECTOR_TOP_K = 40`) and visible FTS5 BM25 rank (`DEFAULT_TEXT_TOP_K = 20`) strictly over `VisibleScope`-admitted items (`Δ_NI = 0`).
- **Language-Agnostic Ranked BM25 IDF (`crates/store/src/text.rs`):** `Store::candidates_by_query_text` returns ranked `Vec<(EventId, f64)>` BM25 hits rather than unranked IDs; `build_fts5_match_query_str` is 100% language-agnostic (zero hardcoded stopword wordlists), relying on SQLite FTS5 `bm25()` IDF + RRF so high-frequency terms are down-weighted uniformly across all languages.
- **Temporal & Actor Indexing (`[YYYY-MM-DD] {actor}: {text}`):** Both `SegmentedStore` FTS5 indexing and document embeddings include `[YYYY-MM-DD] {actor}: {text}` so date- and actor-scoped queries retrieve exact turns cleanly.
- **Core `memory.recall` Capability & Query Hygiene:** `core:memory.recall:v1` is pinned inside `[STATIC_CORE_CAPABILITIES]` (`places: []`, preserving `static_prefix_digest` cache parity across places) so the model can run targeted follow-up searches before refusing. In [`crates/lab/`](../crates/lab/), benchmark answer-format boilerplate (`LOCOMO_ANSWER_FORMAT_V1`, `LONGMEMEVAL_ANSWER_FORMAT_V1`) is stripped from raw query text before embedding and FTS5 querying while remaining in the rendered `ModelPurpose::Reason` prompt.
- **1-Hour Thread-Blending Gap Guard:** For short triggers (`<= 64` bytes), `blend_short_trigger_thread_embeddings` in [`crates/core/src/turn/context_emit.rs`](../crates/core/src/turn/context_emit.rs) only blends decayed recent visible thread embeddings when the preceding turn in `place_history` occurred within `3_600_000 ms` (1 hour).

---

## 2. Out-of-the-Box Long-Horizon Working Memory

MonoHarness provides automatic long-horizon task state **without manual role presets** (no `"coder"` / `"researcher"` toggles):

### Event-Sourced `WorkingMemoryState` ([`crates/core/src/working_memory.rs`](../crates/core/src/working_memory.rs))

Per-soul structured working memory is persisted as `EventKind::LearningChange` (`EventDetail::WorkingMemoryUpdated`, `MGEV` detail tag `43`), projected/replayed deterministically in `CoreState`, checkpointed in `SNAPSHOT_VERSION = 16` (backward-compatible with `v15`), and scrubbed on matching `HardForget`:

- `active_goal`: current task objective and explicit user constraints (`MAX_CONSTRAINTS = 16`)
- `plan_steps`: ordered checklist items (`pending | in_progress | done | blocked`, `MAX_PLAN_STEPS = 32`)
- `touched_artifacts`: file paths, touched symbols/functions, and concise notes (`MAX_TOUCHED_ARTIFACTS = 32`)
- `verification_state`: recent build/test/lint commands, pass/fail status, summary, and error traces (`MAX_VERIFICATION_ENTRIES = 8`)
- `decisions`: durable architectural/implementation choices (`MAX_DECISIONS = 24`)

Updates flow from both **automatic tool-receipt extraction** and model-emitted **`working_memory.update` acts** (never withholding a co-emitted `chat.speak` in the same batch).

### Pinned `[WORKING_MEMORY]` Context Slot

When non-empty and within `VisibleScope` (`Δ_NI = 0`), `ContextPlan` and [`crates/reason/src/render.rs`](../crates/reason/src/render.rs) pin `[WORKING_MEMORY]` ahead of rolling volatile slots (`[WORKING_SET]`, `[RECALLED]`, `[PLACE_TAIL]`). Under finite `max_context_bytes`, `enforce_context_budget` never evicts `[WORKING_MEMORY]`, preserving exact paths, plan steps, and error traces across 30+ turns, sleep compaction, and restarts.

### Capability-Triggered `[CAPABILITY_DISCIPLINE]`

In `ModelPurpose::Reason`, [`crates/reason/src/render.rs`](../crates/reason/src/render.rs) keeps `[ANCHOR]` concise and balanced (encouraging `memory.recall` before refusing) and `[SELF_GUIDE]` within `SELF_GUIDE_MAX_TOKENS = 250`. `[CAPABILITY_DISCIPLINE]` is injected strictly from active `SelectedTools` capabilities:

- **Workspace / file / shell capabilities** (`workspace.*`, `fs.*`, `file.*`, `shell.*`, `exec.*`, `terminal.*`, `bash*`): read before editing, make minimal scoped changes, verify with tests/lints, never fabricate command outputs, and keep `[WORKING_MEMORY]` updated via `working_memory.update`.
- **Web-search / MCP capabilities** (`web.*`, `web_search.*`, `search.*`, `mcp.*`, `fetch.*`): ground claims strictly in returned tool outputs, cite exact returned URLs/sources, and never invent citations.

When neither capability class is disclosed, `[CAPABILITY_DISCIPLINE]` is omitted completely.

---

## 3. Purpose-Scoped Consolidation, Vector Fade Gate & Lossless Compaction

- **Purpose-Scoped `[ANCHOR]` & Tolerant Parsing:** `render_slot_0_anchor` separates output contracts by `ModelPurpose` so `ModelPurpose::Consolidate` never requests `motivation`, `confidence_0_20`, `chat.speak`, or classification fields; `parse_single_act` in [`crates/reason/src/parse.rs`](../crates/reason/src/parse.rs) also tolerates harmless rubric fields on `"consolidate"` acts.
- **Gated Petrov Vector Fade ([`crates/core/src/consolidation/fade.rs`](../crates/core/src/consolidation/fade.rs), [`crates/core/src/turn/sleep_and_beliefs.rs`](../crates/core/src/turn/sleep_and_beliefs.rs)):** `select_fade_candidates_guarded` and `sleep_and_beliefs.rs` NEVER call `store.release_vector()` on an event unless it is covered by an active, non-erased, non-superseded, persisted, and vector-indexed gist event (`is_gist == true`, `!embeddings.is_empty()`).
- **Lossless Technical + Episodic Compaction:** `ModelPurpose::Consolidate` prompts and `CONSOLIDATE_PROMPT_SCHEMA` require preserving both **conversational episodes** (entities, actors, places, absolute ISO dates, preferences/preference updates) and **technical episodes** (file paths, line ranges, symbol names, command outputs, error messages, architectural decisions, remaining subtasks), with visible `working_memory` included in `build_consolidate_plan`.
