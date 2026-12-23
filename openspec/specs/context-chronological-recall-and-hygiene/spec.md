# context-chronological-recall-and-hygiene Specification

## Purpose
Defines chronological context assembly, Memory v4 hybrid recall (bounded Petrov recency, competition-rank RRF, language-agnostic ranked BM25 IDF, and `[YYYY-MM-DD] {actor}: {text}` indexing), purpose-scoped consolidation with gated vector fade, lossless technical compaction, out-of-the-box capability-triggered `[CAPABILITY_DISCIPLINE]`, and pinned event-sourced `[WORKING_MEMORY]`.

## Requirements

### Requirement: Chronological `[RECALLED]` rendering and `[PLACE_TAIL]` deduplication
`monoharness_reason::render::render_recalled` (used by `render_context_plan_with`) SHALL skip any recalled segment whose `event_id` already appears in `sections.place_tail` and SHALL emit the remaining `[RECALLED]` segments sorted chronologically ascending by `(timestamp_ms, event_id.as_u64())`, while Core recall selection continues ranking top-K candidates under unchanged `VisibleScope` isolation.

#### Scenario: Out-of-order and overlapping recalled items render chronologically without duplicating place_tail
- **WHEN** `render_context_plan_with` renders a `ContextPlan` whose `recalled` segments are out of chronological order and include an `event_id` also present in `place_tail`
- **THEN** the overlapping `event_id` is omitted from `[RECALLED]` (remaining in `[PLACE_TAIL]`) and the remaining `[RECALLED]` segments appear in ascending `(timestamp_ms, event_id)` order

### Requirement: `act.people` strips exact `places` entries while preserving legitimate actor IDs
`monoharness_reason::render::render_slot_0_anchor` SHALL clarify in `output_contract` that `places` takes room/place IDs and `people` takes actor IDs (`[]` for the whole room, never a place ID). Both `monoharness_reason::parse::parse_single_act` and `monoharness_core::turn::step::execute_turn` SHALL strip any `act.people` entry matching an `act.places` entry (case-sensitive), keeping all other actor IDs and `VisibleScope`/`Valve` enforcement intact.

#### Scenario: Place ID in act.people is stripped while actor IDs are preserved
- **WHEN** a `ThoughtAct::Act` has `places: ["room_1"]` and `people: ["room_1"]` or `people: ["alice", "room_1"]`, or `people: ["unknown_actor"]`
- **THEN** `people` normalizes to `[]` for `["room_1"]`, `["alice"]` for `["alice", "room_1"]`, and leaves `["unknown_actor"]` intact

### Requirement: Concise direct-answer and matching-only list formatting in `[ANCHOR]`
`monoharness_reason::render::render_slot_0_anchor` SHALL instruct in `output_contract` to keep direct factual answers concise and, when asked to list matching names/items, to output only the matching names/items without mentioning excluded ones.

#### Scenario: Rendered `[ANCHOR]` includes concise direct-answer and matching-only list guidance
- **WHEN** `render_context_plan` renders a `ContextPlan`
- **THEN** the `[ANCHOR]` `output_contract` contains the concise direct factual answer and matching-only list instructions

### Requirement: ProactiveBench scorer normalizes SILENT speak payloads and records outcomes
`monoharness_lab::datasets::proactive_bench::ProactiveBenchScorer::score` SHALL treat `pred.spoke == true` with trimmed uppercase `response_text` starting with `"SILENT"` as `predicted_spoke = false` and SHALL record a `ScorerItemOutcome` (`metric_name: "proactive_trigger"`, `score: Some(if hit { 1.0 } else { 0.0 })`, `passed: Some(hit)`, `category: entry.category`) via `judge.record_outcome(...)` for every scored prediction.

#### Scenario: chat.speak("SILENT") on proactive_bench is scored as silent and recorded
- **WHEN** `ProactiveBenchScorer::score` evaluates `chat.speak("SILENT")` on both `need = true` and `need = false` gold entries
- **THEN** `need = true` counts as a missed need (`f1 = 0.0`, `passed = Some(false)`), `need = false` counts as a true negative (`false_detection = 0.0`, `passed = Some(true)`), and `ScorerDetailRecorder` records `proactive_trigger` outcomes for both

### Requirement: Fantom scorer records per-item `BeliefQ[Dist.]` outcomes from `fantom_eval.py`
When `fantom_eval.py` returns results (`Ok(Some(val))`), `monoharness_lab::datasets::fantom::FantomScorer::score` SHALL record a `ScorerItemOutcome` (`metric_name: "fantom_all_star"`, `category: Some("BeliefQ[Dist.]")`, `score: Some(if ok { 1.0 } else { 0.0 })`, `passed: Some(ok)`) via `judge.record_outcome(...)` for each `BeliefQ[Dist.]` item mapped back to its `(item_id, probe_id, cluster_id)`.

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
Chat JSON envelopes SHALL be unwrapped before FTS5 indexing, querying, and document embedding; non-empty indexed events SHALL carry `[YYYY-MM-DD] {actor}: {text}` in FTS5 and Lab embeddings. `build_fts5_match_query_str` SHALL remain 100% language-agnostic (zero stopword wordlists, relying on FTS5 `bm25()` IDF + RRF), `candidates_by_query_text` SHALL return ranked `(EventId, f64)` BM25 hits, and store open SHALL backfill legacy wrapped rows idempotently.

#### Scenario: JSON-wrapped messaging query retrieves plain-text terminal memory cleanly
- **WHEN** a plain-text fact is stored from `cli:terminal` and a later JSON-envelope chat message queries that topic
- **THEN** FTS5 indexing and query tokenization exclude JSON wrapper keys (`type`, `text`, `message_id`), pre-queue embeddings encode the unwrapped message text, and opening a legacy store cleans previously indexed JSON-wrapped FTS5 rows automatically

#### Scenario: Date- and actor-scoped FTS5 query matches indexed event without hardcoded stopword lists
- **WHEN** an event from `Caroline` on `2023-05-08` with payload `"I went to the support group"` is indexed and queried with `"What did Caroline say tentang sunrise on 2023-05-08?"`
- **THEN** `build_fts5_match_query_str` preserves valid Unicode tokens across languages without hardcoded wordlists and `candidates_by_query_text` returns `(event_id, bm25_score)` matching `"caroline"` and `"2023"` / `"05"` / `"08"` via BM25 IDF ranking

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

### Requirement: Purpose-Scoped `[ANCHOR]` Output Contracts and Tolerant Consolidation Parsing
`render_slot_0_anchor` SHALL select `[ANCHOR]` `output_contract` by `ModelPurpose`: `Consolidate` SHALL NOT request `motivation`, `confidence_0_20`, `chat.speak`, or `classify` labels, and `Classify` SHALL specify `ClassificationVerdict`. `parse_single_act` SHALL tolerate and ignore optional harmless rubric fields (`motivation`, `confidence_0_20`, `used_ids`) on `"consolidate"` acts without changing `strict_thought_batch_schema()`.

#### Scenario: Consolidation prompt omits rubric fields and round-trips cleanly
- **WHEN** a `ContextPlan` with `ModelTask::ConsolidateEpisode` is rendered and the model returns a `consolidate` `gist` act (with or without harmless `motivation`/`confidence_0_20` fields)
- **THEN** `[ANCHOR]` does not ask for `motivation` or `confidence_0_20`, `parse_thought_output` succeeds, and `Core` persists and indexes the resulting gist

### Requirement: Persisted and Indexed Gist Gate for Petrov Vector Fade
`select_fade_candidates_guarded` and sleep-cycle vector release in `turn::sleep_and_beliefs` in `monoharness-core` SHALL NEVER select or call `store.release_vector()` on an event unless it is covered by an active, non-erased, non-superseded, persisted, and vector-indexed gist event (`is_gist == true`, `!embeddings.is_empty()`).

#### Scenario: Unconsolidated or unindexed events keep their vectors during sleep fade
- **WHEN** a stale memory (`B < vector_fade_threshold`) has no covering persisted, vector-indexed gist (or its covering gist was superseded/conflict-rejected or lacks vectors/store persistence)
- **THEN** `select_fade_candidates_guarded` excludes it and `sleep_and_beliefs.rs` does not call `store.release_vector()` on it

### Requirement: Benchmark Answer-Format Boilerplate Separated from Retrieval Queries
In `monoharness-lab`, benchmark answer-format instructions (`LOCOMO_ANSWER_FORMAT_V1`, `LONGMEMEVAL_ANSWER_FORMAT_V1`) SHALL be stripped from probe query payloads before embedding (`embed_percept_if_configured`) and `Core` FTS5 querying, and attached only to the rendered prompt payload in `RenderExtras` for `ModelPurpose::Reason`.

#### Scenario: Probe embedding and FTS5 see raw question while model prompt retains answer format
- **WHEN** `execute_probe_on_core` runs a LoCoMo or LongMemEval probe containing `LOCOMO_ANSWER_FORMAT_V1` or `LONGMEMEVAL_ANSWER_FORMAT_V1`
- **THEN** the probe percept stored in `Core` and passed to the embedder contains only the raw question, while the rendered `[TRIGGER]` sent to the model includes the answer-format instruction

### Requirement: Event-Sourced Structured Working Memory
`monoharness-core` SHALL maintain a per-place, event-sourced `WorkingMemoryState` (`BTreeMap<PlaceId, WorkingMemoryState>` with `active_goal`, `constraints`, `plan_steps`, `touched_artifacts`, `verification_state`, `decisions`) updated from `working_memory.update` acts and tool receipts and persisted across snapshots and replay. Long-term memory stays shared by the assistant.

#### Scenario: Multi-step coding session retains exact paths, error traces, and plan steps across >32 turns, compaction, and store reopen
- **WHEN** a coding session runs across more than 32 turns involving `working_memory.update` and workspace/shell tool receipts (file edits and a failing test/lint command with error trace), undergoes sleep consolidation and snapshot/store reopen, and faces tight `max_context_bytes` eviction
- **THEN** `[WORKING_MEMORY]` survives tail eviction and store reopen intact and preserves `active_goal`, `plan_steps` (`pending | in_progress | done | blocked`), `touched_artifacts` paths/symbols, `verification_state` command and error trace, and `decisions`

### Requirement: Working memory ends with its work
`monoharness-core` SHALL drop the working memory of a place from state when it is empty or all its plan steps are `Done`, and SHALL clear it on a matching `HardForget` only in places whose audience or `last_event_id` matches.

#### Scenario: A finished plan leaves no working memory
- **WHEN** the last open plan step of a place becomes `Done`
- **THEN** the next prompt of that place has no `[WORKING_MEMORY]` section and the working memory of other places is unchanged

### Requirement: Pinned `[WORKING_MEMORY]` Context Slot
When non-empty and allowed by `VisibleScope` (`Δ_NI = 0`), `ContextPlan` and `render_context_plan_with` SHALL emit `[WORKING_MEMORY]` ahead of rolling history (`[WORKING_SET]`, `[RECALLED]`, `[PLACE_TAIL]`), immune to `enforce_context_budget` tail eviction, and SHALL omit `[WORKING_MEMORY]` when empty or out of scope.

#### Scenario: Empty or out-of-scope working memory is omitted while non-empty working memory stays pinned
- **WHEN** `WorkingMemoryState` is empty or belongs to a different `Audience` outside the active wake's `VisibleScope`
- **THEN** `[WORKING_MEMORY]` is omitted from `ContextPlan` and rendered prompts (`Δ_NI = 0`)
- **WHEN** `WorkingMemoryState` is non-empty and within `VisibleScope` under a tight context byte budget
- **THEN** `[WORKING_MEMORY]` is rendered before `[WORKING_SET]`, `[RECALLED]`, and `[PLACE_TAIL]` and is never evicted

### Requirement: Out-of-the-Box Capability-Triggered Prompt Discipline
`render_context_plan_for_purpose` (`ModelPurpose::Reason`) SHALL inject compact capability discipline in `[CAPABILITY_DISCIPLINE]` strictly from active capabilities in `SelectedTools` without manual role presets, while keeping `[ANCHOR]` balanced (encouraging `memory.recall` before refusing) and `[SELF_GUIDE]` within `SELF_GUIDE_MAX_TOKENS`.

#### Scenario: Capability-triggered guidance appears only when matching capabilities are disclosed
- **WHEN** `SelectedTools` includes workspace/file/shell capabilities (`workspace.*`, `fs.*`, `file.*`, `shell.*`, `exec.*`, `terminal.*`, `bash`) or web/search/MCP capabilities (`web.*`, `web_search.*`, `search.*`, `mcp.*`, `fetch.*`)
- **THEN** `[CAPABILITY_DISCIPLINE]` emits engineering discipline (read before edit, minimal scoped changes, verify with tests/lint, never fabricate outputs, keep working memory accurate) or citation-grounding discipline (ground claims in returned outputs, cite exact URLs/sources, never invent citations) respectively, and omits each block completely when its capabilities are absent

### Requirement: Lossless Technical and Episodic Sleep Compaction Prompts
`ModelPurpose::Consolidate` prompts (`render_slot_0_anchor`, `ModelTask::ConsolidateEpisode`, and `CONSOLIDATE_PROMPT_SCHEMA`) SHALL instruct the consolidator to preserve BOTH conversational episodes (entities, actors, places, absolute ISO dates, preferences/updates) AND technical episodes (file paths, line ranges, symbols, command outputs, errors, decisions, remaining subtasks).

#### Scenario: Consolidation prompt explicitly requires technical artifacts alongside conversational facts
- **WHEN** a `ContextPlan` with `ModelTask::ConsolidateEpisode` is rendered for `ModelPurpose::Consolidate`
- **THEN** both `[ANCHOR]` and `[TASK]` explicitly require preserving file paths, line ranges, symbol names, command outputs, error messages, decisions, and remaining subtasks alongside entities, absolute dates, and preference updates

### Requirement: Pengambilan dan injeksi memori otomatis tanpa tool model
Runtime MUST mengambil dan menyuntikkan memori secara otomatis hanya pada awal giliran head (pesan masuk), awal tugas thread (brief tugas), dan saat pesan baru masuk ke sebuah thread, dan SHALL NOT menjalankan pengambilan memori ulang pada setiap langkah tool dalam giliran yang sama. Daftar tool yang diberikan kepada model SHALL NOT memuat `memory.recall` maupun tool baca memori lainnya.

#### Scenario: Langkah tool dalam giliran tidak memicu recall ulang
- **WHEN** sebuah giliran menjalankan beberapa pemanggilan tool secara berurutan setelah pesan masuk awal
- **THEN** recall memori hanya dijalankan sekali pada awal giliran dan tidak dipanggil ulang saat memproses hasil tool

#### Scenario: Daftar tool model bebas dari tool baca memori
- **WHEN** `reason` merender definisi tool untuk panggilan model
- **THEN** tidak ada tool `memory.recall` atau tool baca memori lain yang diekspos kepada model

### Requirement: Kueri, filter audiens pra-ranking, ambang relevansi, deduplikasi, dan append cache-safe
Kueri recall otomatis MUST dibentuk dari pesan terbaru atau task brief ditambah judul tugas (bila ada), dan filter audiens `VisibleScope` MUST diterapkan sebelum pemeringkatan. Hanya item di atas ambang relevansi yang belum hadir di konteks kerja aktif yang SHALL disuntikkan, dengan jumlah maksimum diskalakan menurut jendela konteks model aktif, dan disisipkan sebagai pesan baru di akhir konteks kerja tanpa mengubah prefix prompt statis.

#### Scenario: Item lintas audiens dan duplikat tidak pernah disuntikkan
- **WHEN** pesan masuk di grup memicu recall otomatis sementara terdapat memori relevan dari DM privat dan sebuah memori grup yang sudah ada di tail konteks kerja
- **THEN** memori DM privat disaring sebelum pemeringkatan, memori grup yang sudah ada dilewati oleh deduplikasi, dan hanya memori grup baru di atas ambang relevansi yang ditambahkan sebagai pesan baru di akhir konteks kerja
