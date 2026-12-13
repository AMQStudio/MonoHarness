# Proposal: Memory v4 Hybrid Recall and Compaction

## Why

Empirical evaluation on LoCoMo `conv-26` showed `judge_acc=0.382` (`78.7%` of non-adversarial failures were false refusals) due to five concrete recall and compaction defects rather than embedder quality or context truncation:
1. Unbounded Petrov base-level activation (`0.35 * B`) allowed 1-minute-old greetings to outrank 5-month-old `cos = 1.0` matches by ~1.65+ points, while FTS5 BM25 scores were discarded before fusion.
2. `build_fts5_match_query_str` emitted high-frequency EN/ID stopwords in `OR` queries, and both FTS5 indexing and document embeddings lacked `[YYYY-MM-DD] {actor}: {text}` prefixes for entity- and date-scoped queries.
3. `ModelPurpose::Consolidate` received the reasoning `[ANCHOR]` output contract requesting `motivation` and `confidence_0_20`, causing 5/5 consolidation calls to fail strict schema parsing, while `fade.rs` / `sleep_and_beliefs.rs` released vectors even when events had no persisted, indexed gist.
4. Benchmark answer-format boilerplate (`LOCOMO_ANSWER_FORMAT_V1`, `LONGMEMEVAL_ANSWER_FORMAT_V1`) polluted query embeddings and FTS5 queries, `memory.recall` was omitted from `[STATIC_CORE_CAPABILITIES]`, and `blend_short_trigger_thread_embeddings` (`<=64B`) blended across multi-hour/multi-day session boundaries.

## What Changes

- **Bounded Recency + Vector/BM25 RRF (`crates/core/src/recall/engine.rs`, `crates/core/src/activation.rs`)**:
  - Replace unbounded `0.35 * B` with `0.08 * sigmoid(B)` combined with cosine similarity and normalized Reciprocal Rank Fusion (RRF, `k = 60`) over visible vector cosine rank and visible BM25 text rank (with tie-preserving competition ranking and strict post-`VisibleScope` `Δ_NI = 0` isolation).
- **Ranked BM25 + EN/ID Stopwords + `[YYYY-MM-DD] actor: text` (`crates/core/src/ports.rs`, `crates/core/src/mem_store.rs`, `crates/core/src/recall/text_utils.rs`, `crates/store/src/lib.rs`, `crates/store/src/text.rs`, `crates/store/src/log.rs`, `crates/store/src/shards.rs`)**:
  - Change `Store::candidates_by_query_text` to return `Result<Vec<(EventId, f64)>, StoreError>` ordered best-first, and add `candidates_by_text_partitioned_scored` with a default implementation.
  - Strip common EN/ID stopwords in `build_fts5_match_query_str` and `MemStore` query tokenization.
  - Format indexed FTS5 documents and document embeddings as `[YYYY-MM-DD] {actor}: {text}` (after unwrapping chat JSON envelopes, skipping empty payloads).
- **Purpose-Scoped `[ANCHOR]` Contract & Gated Vector Fade (`crates/reason/src/render.rs`, `crates/reason/src/parse.rs`, `crates/core/src/consolidation/fade.rs`, `crates/core/src/turn/sleep_and_beliefs.rs`)**:
  - Separate `[ANCHOR]` `output_contract` by `ModelPurpose` (`Reason` vs `Consolidate` vs `Classify`), ensuring `Consolidate` never requests `motivation`/`confidence_0_20`, and tolerate/ignore harmless rubric fields on `"consolidate"` acts in `parse.rs`.
  - Gate `select_fade_candidates_guarded` and `sleep_and_beliefs.rs` vector release so vectors are NEVER released unless covered by a persisted, non-erased, non-superseded, vector-indexed gist event.
- **Clean Queries, `memory.recall` Disclosure, & Session-Gap Guard (`crates/core/src/turn/context_emit.rs`, `crates/lab/src/memory/prompts.rs`, `crates/lab/src/memory/suite.rs`, `crates/lab/src/datasets/framework.rs`)**:
  - Strip benchmark answer-format instructions (`LOCOMO_ANSWER_FORMAT_V1`, `LONGMEMEVAL_ANSWER_FORMAT_V1`) from probe payloads before embedding and FTS5 querying, re-attaching them only in rendered prompt `RenderExtras`.
  - Expose built-in `memory.recall` in `[STATIC_CORE_CAPABILITIES]` with `places=[]` (preserving cache-safe `static_prefix` across place switches).
  - Guard `blend_short_trigger_thread_embeddings` (`<= 64B`) against blending turns older than 1 hour (`3_600_000 ms`).

## Capabilities

### Modified Capabilities
- `context-chronological-recall-and-hygiene`: Bounded Petrov recency (`0.08 * sigmoid(B)`) + RRF (`vec_rank` + `bm25_rank`), ranked BM25 retrieval with EN/ID stopword stripping and `[YYYY-MM-DD] {actor}: {text}` indexing, purpose-scoped `[ANCHOR]` contracts with `consolidate` defense-in-depth, persisted/indexed gist gating for Petrov vector fade, clean query text separation in Lab, `memory.recall` static disclosure, and 1-hour gap guard for short-trigger thread blending.

## Impact

- `crates/core`: `src/activation.rs`, `src/ports.rs`, `src/mem_store.rs`, `src/recall/{mod.rs, engine.rs, text_utils.rs}`, `src/consolidation/fade.rs`, `src/turn/{context_emit.rs, sleep_and_beliefs.rs, actions.rs}`, `tests/it/{gate_recall_c3.rs, beliefs_sleep_c6.rs}`
- `crates/store`: `src/lib.rs`, `src/text.rs`, `src/log.rs`, `src/shards.rs`, `tests/store_suite.rs`
- `crates/reason`: `src/render.rs`, `src/parse.rs`, `tests/it/{render_tests.rs, reason_suite.rs}`
- `crates/lab`: `src/memory/{prompts.rs, suite.rs}`, `src/datasets/framework.rs`, `tests/it/memory_comparison.rs`
- Zero edits to `crates/gateway`, `crates/tui`, or `crates/cli`.
