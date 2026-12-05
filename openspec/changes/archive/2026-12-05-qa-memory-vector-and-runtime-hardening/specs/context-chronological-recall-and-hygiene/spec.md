# Spec Delta

## ADDED Requirements

### Requirement: Store Automatically Indexes Event Embeddings on Append
`SegmentedStore::append` and `MemStore::append` SHALL extract every `TaggedEmbedding` attached to an appended `EventRecord` and persist/index it into `event_vectors` and the active `VectorIndex` without requiring callers to invoke `insert_vector` manually. On `SegmentedStore::open`, any hot-log event carrying embeddings absent from `event_vectors` SHALL be backfilled idempotently.

#### Scenario: Live percept with EmbeddingGemma 2 vector populates `event_vectors`
- **WHEN** a percept enriched with a 256-dim `TaggedEmbedding` (`prompt_regime_id = "t_d"`) is processed through `Core::step` into `SegmentedStore`
- **THEN** `event_vectors` contains a matching row for that `event_id` and `store.candidates_by_vector` returns that `event_id` for a semantically similar query vector without any manual `insert_vector` call

#### Scenario: Reopening an existing `hot.db` backfills unindexed percept vectors
- **WHEN** `SegmentedStore::open` opens a `hot.db` whose `events.raw_bytes` contain embedded percepts but `event_vectors` is empty
- **THEN** the store backfills `event_vectors` and `VectorIndex` for those non-erased events so semantic recall works immediately after restart

### Requirement: Bounded Vector Candidate Retrieval and Top-K Selection
`run_recall_with_model` SHALL NOT unconditionally scan all `CoreState::memory_entries` into `candidate_ids`. Vector candidate gathering SHALL respect `config.recall_vector_top_k` using `Store`'s partitioned vector index (with traversal-time `live ∩ visible` filtering where supported), and final top-k selection SHALL use bounded selection (`select_nth_unstable_by` or bounded heap of size `query.limit`) producing the exact same ordering (`is_current DESC, total_score DESC, event_id ASC`) as full sorting.

#### Scenario: Recall does not bypass `recall_vector_top_k` when store vectors are populated
- **WHEN** a store contains 1,000 visible embedded memories and `config.recall_vector_top_k = 40`
- **THEN** `run_recall` retrieves at most `recall_vector_top_k` vector candidates plus `recall_text_top_k` text candidates and does not iterate all 1,000 `state.memory_entries` for brute-force cosine scoring

#### Scenario: Bounded top-k selection matches full-sort tie-breaking identically
- **WHEN** `run_recall` selects `query.limit = k` items from `n > k` scored candidates including ties in `total_score` and mixed `is_current` flags
- **THEN** the returned `Vec<RecalledItem>` is identical in membership and order to `sort_by(is_current DESC, total_score DESC, event_id ASC)` + `truncate(k)`

#### Scenario: Paraphrased semantic query recalls fact without lexical overlap
- **WHEN** a fact is recorded with EmbeddingGemma 2 vectors and a subsequent query asks for it using a paraphrase with zero shared keywords
- **THEN** `run_recall` surfaces the fact via `store.candidates_by_vector` and records `memory_used`
