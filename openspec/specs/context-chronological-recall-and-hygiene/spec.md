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
`run_recall_with_model` SHALL NOT unconditionally scan all `CoreState::memory_entries`. Vector gathering SHALL respect `config.recall_vector_top_k` via the partitioned index (`live ∩ visible` filtering where supported); top-k SHALL use bounded selection producing (`is_current` DESC, `total_score` DESC, `event_id` ASC) identical to full sorting. `total_score` MAY add the wake-context term below, post-projection only; comparator unchanged.

#### Scenario: Recall does not bypass `recall_vector_top_k` when store vectors are populated
- **WHEN** a store contains 1,000 visible embedded memories and `config.recall_vector_top_k = 40`
- **THEN** `run_recall` retrieves at most `recall_vector_top_k` vector candidates plus `recall_text_top_k` text candidates and does not iterate all 1,000 `state.memory_entries` for brute-force cosine scoring

#### Scenario: Bounded top-k selection matches full-sort tie-breaking identically
- **WHEN** `run_recall` selects `query.limit = k` items from `n > k` scored candidates including ties in `total_score` and mixed `is_current` flags
- **THEN** returned items are identical in membership and order to sorting by (`is_current` DESC, `total_score` DESC, `event_id` ASC) then truncating to `k`

#### Scenario: Paraphrased semantic query recalls fact without lexical overlap
- **WHEN** a fact is recorded with EmbeddingGemma 2 vectors and a subsequent query asks for it using a paraphrase with zero shared keywords
- **THEN** `run_recall` surfaces the fact via `store.candidates_by_vector` and records `memory_used`

### Requirement: Communicative Acts Are Gated Behind Pending Tool Acts in the Same Batch
When a single `Thought` batch contains both one or more non-communicative tool acts and one or more communicative acts, Core SHALL execute the non-communicative tool acts first and withhold the premature communicative acts so the final user-visible reply is produced only in the receipt-driven follow-up wake.

#### Scenario: Model emits `workspace.read` and `chat.speak` in the same batch
- **WHEN** a `Thought` outputs `[workspace.read("qa-note.txt"), chat.speak("The file says ...")]`
- **THEN** Core dispatches `workspace.read`, withholds the premature `chat.speak` with a recorded audit event, and wakes follow-up reasoning once the `workspace.read` receipt arrives

### Requirement: Context Segments Carry Origin Place Provenance
Every rendered context segment in `[RECALLED]`, `[WORKING_SET]`, `[PLACE_TAIL]`, and `[TRIGGER]` SHALL include its origin `place` identifier (and an optional data-driven channel label when provided by the caller), preventing cross-channel memories from being misattributed to the active channel.

#### Scenario: WhatsApp memory recalled during a Telegram turn retains WhatsApp place provenance
- **WHEN** an event originally recorded at `wa:dm:123` is recalled during a turn triggered at `tg:dm:456`
- **THEN** the rendered `[RECALLED]` segment header includes `place=wa:dm:123` (and any configured/plugin-declared display label for that place's body) rather than omitting `place`

### Requirement: Chat Text Envelopes Are Unwrapped Before Full-Text and Vector Indexing
Generic messaging JSON text envelopes (`{"type":"text",...,"text":"..."}`) SHALL be unwrapped to clean message text before full-text indexing, full-text query tokenization, and pre-queue embedding generation so JSON wrapper keys (`"type"`, `"text"`, `"message_id"`) do not distort cross-channel retrieval. Opening an existing store SHALL automatically backfill any legacy JSON-wrapped FTS5 entries idempotently without modifying raw event records.

#### Scenario: JSON-wrapped messaging query retrieves plain-text terminal memory cleanly
- **WHEN** a plain-text fact is stored from `cli:terminal` and a later JSON-envelope chat message queries that topic
- **THEN** FTS5 indexing and query tokenization exclude JSON wrapper keys (`type`, `text`, `message_id`), pre-queue embeddings encode the unwrapped message text, and opening a legacy store cleans previously indexed JSON-wrapped FTS5 rows automatically

### Requirement: Language-Agnostic Anaphoric Recall Blending and Model-Authored Recall Queries
For short follow-up triggers, passive recall SHALL structurally incorporate decayed embeddings from recent visible turns in the active thread without hard-coded keyword lists. Explicit `memory.recall` acts SHALL honor model-authored query parameters (`query`, optional `after_ms`/`before_ms`, optional `place`, optional `limit`) strictly within `VisibleScope` (`Δ_NI = 0`).

#### Scenario: Model-authored `memory.recall` query retrieves an older fact across channels within `VisibleScope`
- **WHEN** the model emits `memory.recall` with payload `{"query":"kopi tubruk"}` for an owner turn on `tg:dm:456`
- **THEN** Core executes recall using the query text strictly filtered by `VisibleScope`, returns matching earlier events (including `cli:terminal` records for the same linked owner), and never returns events belonging to other audiences

#### Scenario: Short follow-up trigger blends recent thread embeddings without keyword lists
- **WHEN** a short trigger arrives in an active thread whose preceding turn carries an embedding for an earlier topic
- **THEN** passive recall incorporates the decayed recent-thread embedding alongside the trigger embedding while remaining language-agnostic and strictly post-`VisibleScope`

### Requirement: Cache-Safe Static Prefix and Dynamic Runtime Block
The cacheable system prefix (`static_prefix`) SHALL remain immutable across turns, place switches, and token usage. Volatile per-wake state (active scope/place, valve runtime flags, model/effort, context budget/evictions, and RBAC-scoped telemetry) SHALL render in a dynamic `[RUNTIME]` block before `[TEMPORAL]`, and `static_prefix_digest` SHALL match the rendered static prefix byte-for-byte.

#### Scenario: Switching places or consuming tokens keeps `static_prefix` byte-identical
- **WHEN** two consecutive wakes execute at different places (`wa:dm:1` vs `tg:dm:2`) with different remaining daily budgets
- **THEN** both wakes produce byte-identical `static_prefix` strings and matching `static_prefix_digest` values while their dynamic `[RUNTIME]` blocks reflect each wake's exact place, budget, and context telemetry

### Requirement: Local Timezone Presentation in `[TEMPORAL]` and Segments
When a deterministic IANA timezone is supplied for rendering, `[TEMPORAL]` and rendered segment timestamps SHALL display local wall-clock time and UTC offset alongside UTC without reading ambient process or OS timezone inside Core.

#### Scenario: Configured `Asia/Jakarta` timezone renders WIB alongside UTC
- **WHEN** a turn at `2026-12-05T03:42:17Z` is rendered with timezone `"Asia/Jakarta"`
- **THEN** `[TEMPORAL]` and the segment header include `2026-12-05 10:42:17 WIB` (or `+07:00`) alongside the canonical UTC timestamp, and replaying the log on a host with a different OS timezone produces byte-identical output

### Requirement: Output Hygiene and Calibrated Provenance Guidance
The `[ANCHOR]` output contract SHALL instruct the model not to expose opaque internal IDs or raw UTC timestamps in normal chat replies unless explicitly requested, and to trace the earliest declarative user segment (or state uncertainty honestly when provenance is missing or gist-only) when asked where or when a fact was stated.

#### Scenario: Rendered `[ANCHOR]` includes hygiene and provenance calibration guidance
- **WHEN** a reasoning prompt is rendered
- **THEN** `[ANCHOR]` instructs natural channel/local-time phrasing without raw internal IDs and honest uncertainty when exact episodic provenance is unavailable

### Requirement: Dynamic `[RUNTIME]` Reports Only Live Degraded Capabilities
The dynamic `[RUNTIME]` block SHALL emit `degraded_capabilities` strictly from live runtime status (`RuntimeRenderSnapshot.degraded_capabilities`) rather than historical `CoreSelfCard.degraded_capabilities`, preventing one-off past tool errors from causing permanent model self-censorship.

#### Scenario: Historical tool failure in `CoreSelfCard` does not label a live plugin offline in `[RUNTIME]`
- **WHEN** `CoreSelfCard.degraded_capabilities` contains `web.search` from an earlier error while `RuntimeRenderSnapshot.degraded_capabilities` is empty
- **THEN** the rendered `[RUNTIME]` block omits `degraded_capabilities: [web.search]` so the model remains free to invoke `web.search`

### Requirement: Wake-context term in recall ranking
When `wake_place` is present, `run_recall` SHALL add a bounded wake-context term (≤0.15; Exact 0.15, Partial place/people/time 0.06/0.04/0.02, else 0) from the context-match tag, strictly after `VisibleScope`/erased/time-mode filtering. Absent `wake_place`, the term SHALL be 0. Scoring SHALL NOT mutate stored events.

#### Scenario: Equal-evidence same-place fact outranks other-place fact on passive wake
- **WHEN** passive wake recall (`wake_place` set) scores two visible current items with equal base-level, cosine, and importance, one from the wake place and one from another place
- **THEN** the wake-place item ranks first, and both items keep full `source_ids` and origin `place` provenance

#### Scenario: No wake place preserves baseline ordering exactly
- **WHEN** `run_recall` executes with `wake_place` absent (explicit `memory.recall` without wake context)
- **THEN** ordering equals baseline `0.35*B + 0.50*cos + 0.15*importance` under (`is_current` DESC, `total_score` DESC, `event_id` ASC)

#### Scenario: Wake context never admits an invisible audience
- **WHEN** an entry from a non-visible audience would receive the maximum wake-context term for the wake place and people
- **THEN** it is excluded before scoring (`Δ_NI = 0`) and ranking of visible items is identical with and without that entry present

#### Scenario: Equal totals keep event_id tie-breaking
- **WHEN** two visible current items have equal `is_current` and equal `total_score` including the wake-context term
- **THEN** the smaller `event_id` ranks first, matching the pre-existing bounded-selection guarantee

#### Scenario: Ranking mutates no source events
- **WHEN** `run_recall` executes with `wake_place` set over an append-only store
- **THEN** stored event records are unchanged (no drain, delete, or rewrite) and `recalled_event_ids`/`cited_event_ids` separation is preserved

### Requirement: No artificial context ceiling
`CoreConfig::default().max_context_bytes` SHALL be `usize::MAX` (no artificial ceiling; binary/serde formats unchanged). Finite operator budgets SHALL evict only volatile sections via `enforce_context_budget`, never Slot-0 or trigger segments. The cacheable static prefix and digest SHALL remain byte-identical across wakes regardless of budget or input size; provider cache hits are not guaranteed.

#### Scenario: User input over 32KiB reaches the prompt untruncated
- **WHEN** a percept payload larger than 32,768 bytes is addressed to the soul under default config and rendered via store-populated payloads
- **THEN** the full payload text appears in the rendered prompt, the trigger segment is retained, and no drop is recorded for it

#### Scenario: Static prefix identical across short and long wakes
- **WHEN** two wakes render on one Core, one with a short trigger and one with a >32KiB trigger, with different budgets
- **THEN** `static_prefix` strings and `static_prefix_digest` values are byte-identical

#### Scenario: Finite-budget overflow never drops the trigger
- **WHEN** a >32KiB trigger is processed under an explicit finite budget smaller than the trigger alone
- **THEN** volatile sections may be dropped with recorded reasons but the trigger segment and Slot-0 survive

#### Scenario: Unlimited budget displays as unlimited
- **WHEN** a wake renders under the default unlimited budget in the dynamic runtime block or the owner context reply
- **THEN** the budget shows as unlimited (never the raw maximum integer), the static prefix is unchanged, and default config round-trips through JSON and binary codec with the unlimited value intact
