# context-chronological-recall-and-hygiene Specification

## MODIFIED Requirements

### Requirement: Wake-context term in recall ranking
`run_recall` SHALL score visible candidates with bounded recency (`0.08 * sigmoid(B)`), cosine (`0.50 * cos`), normalized RRF (`0.35 * rrf_norm`, `k=60`) over visible vector and BM25 competition ranks, importance (`0.12 * imp`), and bounded wake-context bonus (`<=0.15` when `wake_place` is set, else `0`), strictly post-`VisibleScope` (`Δ_NI = 0`) without mutating stored events.

#### Scenario: Old high-cosine memory outranks recent low-cosine greeting
- **WHEN** a 5-month-old visible memory has high vector cosine (`1.0`) and/or top BM25 match and a 1-minute-old visible greeting in the wake place has low cosine (`<= 0.20`) and no BM25 match
- **THEN** the 5-month-old memory achieves a strictly higher `total_score` and ranks first

#### Scenario: Hybrid RRF boosts items supported by both vector similarity and BM25 lexical rank
- **WHEN** `run_recall` evaluates visible candidates with both `query_embeddings` and text/BM25 hits from `candidates_by_query_text`
- **THEN** `rrf_norm` combines visible vector rank and visible BM25 rank without leaking invisible items into visible ranks (`Δ_NI = 0`)

#### Scenario: Equal-evidence same-place fact outranks other-place fact on passive wake
- **WHEN** passive wake recall (`wake_place` set) scores two visible current items with equal base-level, cosine, BM25 rank, and importance, one from the wake place and one from another place
- **THEN** the wake-place item ranks first, and both items keep full `source_ids` and origin `place` provenance

#### Scenario: No wake place preserves baseline ordering exactly
- **WHEN** `run_recall` executes with `wake_place` absent (explicit `memory.recall` without wake context)
- **THEN** ordering equals the bounded-recency + RRF baseline (`0.08*sigmoid(B) + 0.50*cos + 0.35*rrf_norm + 0.12*importance`) under (`is_current` DESC, `total_score` DESC, `event_id` ASC)

#### Scenario: Wake context never admits an invisible audience
- **WHEN** an entry from a non-visible audience would receive the maximum wake-context term for the wake place and people
- **THEN** it is excluded before scoring (`Δ_NI = 0`) and ranking of visible items is identical with and without that entry present

#### Scenario: Equal totals keep event_id tie-breaking
- **WHEN** two visible current items have equal `is_current` and equal `total_score` including the wake-context term
- **THEN** the smaller `event_id` ranks first, matching the pre-existing bounded-selection guarantee

#### Scenario: Ranking mutates no source events
- **WHEN** `run_recall` executes with `wake_place` set over an append-only store
- **THEN** stored event records are unchanged (no drain, delete, or rewrite) and `recalled_event_ids`/`cited_event_ids` separation is preserved

### Requirement: Chat Text Envelopes Are Unwrapped Before Full-Text and Vector Indexing
Chat JSON envelopes SHALL be unwrapped before FTS5 indexing, querying, and document embedding; non-empty indexed events SHALL carry `[YYYY-MM-DD] {actor}: {text}` in FTS5 and Lab document embeddings; `build_fts5_match_query_str` SHALL strip EN/ID stopwords; and `candidates_by_query_text` SHALL return ranked `(EventId, f64)` BM25 hits. Opening an existing store SHALL backfill legacy JSON-wrapped FTS5 rows idempotently.

#### Scenario: JSON-wrapped messaging query retrieves plain-text terminal memory cleanly
- **WHEN** a plain-text fact is stored from `cli:terminal` and a later JSON-envelope chat message queries that topic
- **THEN** FTS5 indexing and query tokenization exclude JSON wrapper keys (`type`, `text`, `message_id`), pre-queue embeddings encode the unwrapped message text, and opening a legacy store cleans previously indexed JSON-wrapped FTS5 rows automatically

#### Scenario: Date- and actor-scoped FTS5 query matches indexed event and strips stopwords
- **WHEN** an event from `Caroline` on `2023-05-08` with payload `"I went to the support group"` is indexed and queried with `"What did Caroline do on 2023-05-08?"`
- **THEN** `build_fts5_match_query_str` excludes stopwords (`"what"`, `"did"`, `"on"`) and `candidates_by_query_text` returns `(event_id, bm25_score)` matching `"caroline"` and `"2023"` / `"05"` / `"08"`

### Requirement: Language-Agnostic Anaphoric Recall Blending and Model-Authored Recall Queries
For short triggers (`<= 64` bytes), passive recall SHALL blend decayed recent visible thread embeddings ONLY within a 1-hour (`3_600_000 ms`) gap, strictly post-`VisibleScope` (`Δ_NI = 0`). Reasoning wakes SHALL disclose `memory.recall` in `[STATIC_CORE_CAPABILITIES]` with empty `places` to keep `static_prefix` cache-identical across places. Explicit `memory.recall` acts SHALL honor model-authored parameters within `VisibleScope`.

#### Scenario: Model-authored `memory.recall` query retrieves an older fact across channels within `VisibleScope`
- **WHEN** the model emits `memory.recall` with payload `{"query":"kopi tubruk"}` for an owner turn on `tg:dm:456`
- **THEN** Core executes recall using the query text strictly filtered by `VisibleScope`, returns matching earlier events (including `cli:terminal` records for the same linked owner), and never returns events belonging to other audiences

#### Scenario: Short follow-up trigger blends recent thread embeddings without keyword lists
- **WHEN** a short trigger arrives in an active thread whose preceding turn (within 1 hour) carries an embedding for an earlier topic
- **THEN** passive recall incorporates the decayed recent-thread embedding alongside the trigger embedding while remaining language-agnostic and strictly post-`VisibleScope`

#### Scenario: Short trigger across a greater-than-1h session gap does not blend prior session embeddings
- **WHEN** a short trigger (`<= 64` bytes) arrives more than 1 hour after the latest `place_history` turn
- **THEN** `blend_short_trigger_thread_embeddings` leaves `query_embeddings` unblended with the stale session's vectors

#### Scenario: Reasoning wakes expose `memory.recall` in `[STATIC_CORE_CAPABILITIES]` while keeping `static_prefix` cache-safe
- **WHEN** two reasoning wakes run on different places (`wa:dm:1` vs `tg:dm:2`)
- **THEN** both render `memory.recall` inside `[STATIC_CORE_CAPABILITIES]` with identical `static_prefix` and `static_prefix_digest`

## ADDED Requirements

### Requirement: Purpose-Scoped `[ANCHOR]` Output Contracts and Tolerant Consolidation Parsing
`render_slot_0_anchor` SHALL select `[ANCHOR]` `output_contract` by `ModelPurpose`: `Consolidate` SHALL NOT request `motivation`, `confidence_0_20`, `chat.speak`, or `classify` labels, and `Classify` SHALL specify `ClassificationVerdict`. `parse_single_act` SHALL tolerate and ignore optional harmless rubric fields (`motivation`, `confidence_0_20`, `used_ids`) on `"consolidate"` acts without changing `strict_thought_batch_schema()`.

#### Scenario: Consolidation prompt omits rubric fields and round-trips cleanly
- **WHEN** a `ContextPlan` with `ModelTask::ConsolidateEpisode` is rendered and the model returns a `consolidate` `gist` act (with or without harmless `motivation`/`confidence_0_20` fields)
- **THEN** `[ANCHOR]` does not ask for `motivation` or `confidence_0_20`, `parse_thought_output` succeeds, and `Core` persists and indexes the resulting gist

### Requirement: Persisted and Indexed Gist Gate for Petrov Vector Fade
`select_fade_candidates_guarded` and sleep-cycle vector release in `crates/core/src/turn/sleep_and_beliefs.rs` SHALL NEVER select or call `store.release_vector()` on an event unless it is covered by an active, non-erased, non-superseded, persisted, and vector-indexed gist event (`is_gist == true`, `!embeddings.is_empty()`).

#### Scenario: Unconsolidated or unindexed events keep their vectors during sleep fade
- **WHEN** a stale memory (`B < vector_fade_threshold`) has no covering persisted, vector-indexed gist (or its covering gist was superseded/conflict-rejected or lacks vectors/store persistence)
- **THEN** `select_fade_candidates_guarded` excludes it and `sleep_and_beliefs.rs` does not call `store.release_vector()` on it

### Requirement: Benchmark Answer-Format Boilerplate Separated from Retrieval Queries
In `crates/lab`, benchmark answer-format instructions (`LOCOMO_ANSWER_FORMAT_V1`, `LONGMEMEVAL_ANSWER_FORMAT_V1`) SHALL be stripped from probe query payloads before embedding (`embed_percept_if_configured`) and `Core` FTS5 querying, and attached only to the rendered prompt payload in `RenderExtras` for `ModelPurpose::Reason`.

#### Scenario: Probe embedding and FTS5 see raw question while model prompt retains answer format
- **WHEN** `execute_probe_on_core` runs a LoCoMo or LongMemEval probe containing `LOCOMO_ANSWER_FORMAT_V1` or `LONGMEMEVAL_ANSWER_FORMAT_V1`
- **THEN** the probe percept stored in `Core` and passed to the embedder contains only the raw question, while the rendered `[TRIGGER]` sent to the model includes the answer-format instruction
