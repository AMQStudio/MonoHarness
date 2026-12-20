# Spec Delta

## ADDED Requirements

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
