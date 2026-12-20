## MODIFIED Requirements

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

## ADDED Requirements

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
