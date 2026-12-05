# context-chronological-recall-and-hygiene Specification

## Purpose
TBD - created by archiving change context-chronological-recall-and-hygiene. Update Purpose after archive.

## Requirements

### Requirement: Chronological `[RECALLED]` rendering and `[PLACE_TAIL]` deduplication
`render_recalled` in `crates/reason/src/render.rs` (used by `render_context_plan_with`) SHALL skip any recalled segment whose `event_id` already appears in `sections.place_tail` and SHALL emit the remaining `[RECALLED]` segments sorted chronologically ascending by `(timestamp_ms, event_id.as_u64())`, while Core recall selection continues ranking top-K candidates under unchanged `VisibleScope` isolation.

#### Scenario: Out-of-order and overlapping recalled items render chronologically without duplicating place_tail
- **WHEN** `render_context_plan_with` renders a `ContextPlan` whose `recalled` segments are out of chronological order and include an `event_id` also present in `place_tail`
- **THEN** the overlapping `event_id` is omitted from `[RECALLED]` (remaining in `[PLACE_TAIL]`) and the remaining `[RECALLED]` segments appear in ascending `(timestamp_ms, event_id)` order

### Requirement: `act.people` strips exact `places` entries while preserving legitimate actor IDs
`render_slot_0_anchor` in `crates/reason/src/render.rs` SHALL clarify in `output_contract` that `places` takes room/place IDs and `people` takes actor IDs (`[]` for the whole room, never a place ID). Both `parse_single_act` in `crates/reason/src/parse.rs` and `execute_turn` in `crates/core/src/turn/step.rs` SHALL strip any `act.people` entry matching an `act.places` entry (case-sensitive), keeping all other actor IDs and `VisibleScope`/`Valve` enforcement intact.

#### Scenario: Place ID in act.people is stripped while actor IDs are preserved
- **WHEN** a `ThoughtAct::Act` has `places: ["room_1"]` and `people: ["room_1"]` or `people: ["alice", "room_1"]`, or `people: ["unknown_actor"]`
- **THEN** `people` normalizes to `[]` for `["room_1"]`, `["alice"]` for `["alice", "room_1"]`, and leaves `["unknown_actor"]` intact

### Requirement: Concise direct-answer and matching-only list formatting in `[ANCHOR]`
`render_slot_0_anchor` in `crates/reason/src/render.rs` SHALL instruct in `output_contract` to keep direct factual answers concise and, when asked to list matching names/items, to output only the matching names/items without mentioning excluded ones.

#### Scenario: Rendered `[ANCHOR]` includes concise direct-answer and matching-only list guidance
- **WHEN** `render_context_plan` renders a `ContextPlan`
- **THEN** the `[ANCHOR]` `output_contract` contains the concise direct factual answer and matching-only list instructions

### Requirement: ProactiveBench scorer normalizes SILENT speak payloads and records outcomes
`ProactiveBenchScorer::score` in `crates/lab/src/datasets/proactive_bench.rs` SHALL treat `pred.spoke == true` with trimmed uppercase `response_text` starting with `"SILENT"` as `predicted_spoke = false` and SHALL record a `ScorerItemOutcome` (`metric_name: "proactive_trigger"`, `score: Some(if hit { 1.0 } else { 0.0 })`, `passed: Some(hit)`, `category: entry.category`) via `judge.record_outcome(...)` for every scored prediction.

#### Scenario: chat.speak("SILENT") on proactive_bench is scored as silent and recorded
- **WHEN** `ProactiveBenchScorer::score` evaluates `chat.speak("SILENT")` on both `need = true` and `need = false` gold entries
- **THEN** `need = true` counts as a missed need (`f1 = 0.0`, `passed = Some(false)`), `need = false` counts as a true negative (`false_detection = 0.0`, `passed = Some(true)`), and `ScorerDetailRecorder` records `proactive_trigger` outcomes for both

### Requirement: Fantom scorer records per-item `BeliefQ[Dist.]` outcomes from `fantom_eval.py`
When `fantom_eval.py` returns results (`Ok(Some(val))`), `FantomScorer::score` in `crates/lab/src/datasets/fantom.rs` SHALL record a `ScorerItemOutcome` (`metric_name: "fantom_all_star"`, `category: Some("BeliefQ[Dist.]")`, `score: Some(if ok { 1.0 } else { 0.0 })`, `passed: Some(ok)`) via `judge.record_outcome(...)` for each `BeliefQ[Dist.]` item mapped back to its `(item_id, probe_id, cluster_id)`.

#### Scenario: `BeliefQ[Dist.]` results from `fantom_eval.py` are recorded in `ScorerDetailRecorder`
- **WHEN** `FantomScorer` records `fantom_eval.py` `results` for `BeliefQ[Dist.]` probes (including multiple probes sharing an `item_id`)
- **THEN** `ScorerDetailRecorder` contains one `fantom_all_star` outcome per `BeliefQ[Dist.]` probe with matching `(item_id, probe_id, cluster_id)`, `category = Some("BeliefQ[Dist.]")`, `score`, and `passed`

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

### Requirement: Communicative Acts Are Gated Behind Pending Tool Acts in the Same Batch
When a single `Thought` batch contains both one or more non-communicative tool acts and one or more communicative acts, Core SHALL execute the non-communicative tool acts first and withhold the premature communicative acts so the final user-visible reply is produced only in the receipt-driven follow-up wake.

#### Scenario: Model emits `workspace.read` and `chat.speak` in the same batch
- **WHEN** a `Thought` outputs `[workspace.read("qa-note.txt"), chat.speak("The file says ...")]`
- **THEN** Core dispatches `workspace.read`, withholds the premature `chat.speak` with a recorded audit event, and wakes follow-up reasoning once the `workspace.read` receipt arrives
