# Design: Memory v4 Hybrid Recall and Compaction

## Architecture & Key Decisions

### 1. Bounded Petrov Recency + Vector/BM25 RRF (`crates/core/src/recall/engine.rs`)
- **Problem**: Unbounded `0.35 * B` swings by >2.1 points between 1-minute-old turns (`B = +2.047`) and 5-month-old turns (`B = -4.094`), overwhelming cosine similarity (`0.50 * cos`).
- **Design**:
  - Compute `recency = sigmoid(b_val)` (bounded in `(0.0, 1.0)`), weighted at `RECALL_WEIGHT_RECENCY = 0.08` (max swing `0.08`).
  - Rank visible candidates separately by:
    - **Vector cosine rank** (`vec_rank`, 1-based competition rank over visible items with `best_cos.is_some()`),
    - **BM25 text rank** (`bm25_rank`, 1-based competition rank over visible items returned by `candidates_by_query_text` or `candidates_by_text_partitioned_scored`).
  - Compute normalized RRF (`RRF_K = 60.0`):
    - `rrf_raw = vec_rank.map_or(0.0, |r| 1.0 / (60.0 + r)) + bm25_rank.map_or(0.0, |r| 1.0 / (60.0 + r))`
    - `rrf_norm = rrf_raw / (2.0 / 61.0)` (in `[0.0, 1.0]`).
  - `total_score = 0.08 * sigmoid(b_val) + 0.50 * cos_val + 0.35 * rrf_norm + 0.12 * imp_val + wake_term`.
  - **Non-Interference (`Δ_NI = 0`)**: Both `vec_rank` and `bm25_rank` are assigned strictly AFTER `VisibleScope`, `erased`, `time_mode`, `place_filter`, and `time_range_filter` filtering, so invisible entries can never shift visible item ranks.
  - **Tie preservation**: Competition ranking assigns identical rank to identical scores (within `1e-12`), preserving exact `total_score` parity for tie-breaking tests (`no_wake_place_preserves_baseline_ordering`, `equal_totals_keep_event_id_tiebreak`).

### 2. Ranked BM25 + EN/ID Stopwords + `[YYYY-MM-DD] actor: text`
- `Store::candidates_by_query_text` returns `Result<Vec<(EventId, f64)>, StoreError>` ordered best-first (lowest/most-negative BM25 score first in `SegmentedStore`, negated Okapi BM25 in `MemStore`).
- `Store::candidates_by_text_partitioned_scored` provides scored text lookup when `query_text` is absent, defaulting to `candidates_by_text_partitioned` with rank-preserving synthetic scores and overridden in `SegmentedStore` and `MemStore`.
- Shared pure-Rust helpers in `crates/core/src/recall/text_utils.rs`:
  - `is_recall_stopword(&str) -> bool`: binary-search over sorted English + Indonesian stopwords (excluding digits/dates).
  - `format_utc_date(Time) -> String`: deterministic proleptic Gregorian `YYYY-MM-DD` UTC date.
  - `format_indexed_event_text(Time, &str, &str) -> String`: returns `"[YYYY-MM-DD] {actor}: {text}"` when `text.trim()` is non-empty, else `""`.
- `SegmentedStore` (`log.rs`, `shards.rs`, `text.rs`) and `MemStore` (`mem_store.rs`) index `[YYYY-MM-DD] {actor}: {text}` for non-empty payloads while keeping `extract_indexable_text` signature intact for external callers.

### 3. Purpose-Scoped `[ANCHOR]` & Persisted-Gist Fade Gate
- `render_slot_0_anchor(sections, purpose)` in `crates/reason/src/render.rs` emits purpose-appropriate `output_contract` text:
  - `ModelPurpose::Consolidate` omits `motivation`/`confidence_0_20`/`chat.speak`/`classify` instructions and specifies `consolidate` `gist` JSON output.
  - `ModelPurpose::Classify` specifies `ClassificationVerdict` JSON output.
  - `ModelPurpose::Reason` preserves the existing reasoning contract.
  - `render_context_plan_with` infers purpose from `sections.task` (`ConsolidateEpisode` -> `Consolidate`, classification tasks -> `Classify`, `None` -> `Reason`), and `build_model_request_from_plan` passes explicit `purpose`.
- `parse.rs` tolerates/ignores optional harmless rubric fields (`motivation`, `confidence_0_20`, `used_ids`) on `"consolidate"` acts without altering `strict_thought_batch_schema()`.
- `select_fade_candidates_guarded` (`crates/core/src/consolidation/fade.rs`) builds the covered set from active (`!erased && superseded_by.is_none() && is_gist && !embeddings.is_empty()`) gist entries and skips any memory not in that set. `sleep_and_beliefs.rs` additionally checks that at least one covering active gist is persisted in `core.store()` (exists with non-empty payload) before calling `core.store_mut().release_vector(cand.event_id)`.

### 4. Clean Probe Queries, `memory.recall` Disclosure, & 1h Blend Guard
- `split_answer_format_instruction` in `crates/lab/src/memory/prompts.rs` separates `\n\n{LOCOMO_ANSWER_FORMAT_V1}` and `\n\n{LONGMEMEVAL_ANSWER_FORMAT_V1}` from probe payloads in `execute_probe_on_core` BEFORE `embed_percept_if_configured` and `core.step`. `drive_model_effects` re-attaches the stripped format instruction to the probe event's entry in `RenderExtras::event_payloads` for `ModelPurpose::Reason` so the rendered prompt retains exact benchmark formatting without polluting vectors or FTS5.
- `assemble_full_context_plan` (`crates/core/src/turn/context_emit.rs`) ensures built-in `memory.recall` (`places = []`, `pin_static_core = true`) is included in `sections.static_core_caps` (when `< 4` or replacing a non-pinned slot) without modifying `CoreState::capability_descriptors` (preserving empty-catalog test behavior and place-switch `static_prefix` cache invariance).
- `blend_short_trigger_thread_embeddings` skips any `place_history` entry with `trigger.timestamp_ms.saturating_sub_ms(hist_entry.timestamp_ms) > 3_600_000` (1 hour).
