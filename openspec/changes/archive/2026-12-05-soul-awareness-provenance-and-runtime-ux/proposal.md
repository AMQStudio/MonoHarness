# Proposal

## Why

Live QA on 2026-12-05 and the Run 8 comparative harness audit ([`research/findings/2026-12-05-run-8.md`](../../../research/findings/2026-12-05-run-8.md), `C-16`–`C-23`) showed that although MonoAgens's Core, Gateway, and Valve already compute rich situational telemetry (origin `place`, plugin display names, role context, `jiff` timezone evaluation, `DailyBudgetTracker`, `ContextPlan.dropped_items`, active LLM model/effort), those signals are dropped before prompt rendering — while volatile per-wake fields inside `static_prefix` actively bust prompt caching, raw JSON chat envelopes pollute FTS5/EmbeddingGemma 2 recall, and explicit `memory.recall` ignores model-authored queries. As a result, cross-channel replies hallucinate message origins (attributing WhatsApp messages to Telegram), miss earlier facts on short follow-up questions (*"dimana aku ngomong itu?"*), output raw UTC timestamps instead of local time, and cannot answer basic runtime self-awareness questions.

## What Changes

- **Segment `place` Provenance & Data-Driven Channel Labels (`C-16`):** Add `place: Option<PlaceId>` to `ContextSegment`, populate it from events and recalled items, pass platform-agnostic `place_labels` in `RenderExtras` derived strictly from plugin-declared `_meta.display_name` / `PluginConfig.display_name` + `BodyRouter.place_to_body`, and render `place=` on every `[RECALLED]`, `[WORKING_SET]`, `[PLACE_TAIL]`, and `[TRIGGER]` segment.
- **Clean Text Extraction & Automatic FTS5 Backfill (`C-22`):** Unwrap generic chat JSON text envelopes (`{"type":"text",...,"text":"..."}`) before SQLite FTS5 indexing/querying and `PreQueueService` EmbeddingGemma 2 encoding, and automatically backfill legacy JSON-wrapped FTS5 rows idempotently on `SegmentedStore::open` without altering stored raw event bytes.
- **Language-Agnostic Anaphoric Recall Blending & Working Explicit `memory.recall(query)` (`C-21`, `C-23`):** Blend decayed embeddings from the active thread's recent `place_tail` turns into `RecallQuery.query_embeddings` for short triggers (purely structural, zero keyword lists in Core), and wire `execute_memory_recall_act` + `run_recall_with_model` to honor model-authored `action.payload` queries (`query`, `after_ms`, `before_ms`, `place`, `limit`) strictly post-`VisibleScope`.
- **Deterministic Timezone Awareness (`C-18`):** Add optional `[soul].timezone` (IANA string, default `"UTC"`) to `monoagens.toml`, wire it into both `ValveSnapshot.recipient_timezones` (activating DST-safe quiet hours) and `RenderExtras` (rendering `[TEMPORAL]` and segment timestamps with local wall-clock + offset alongside UTC without reading ambient OS timezone in Core).
- **Prompt-Cache-Safe Dynamic `[RUNTIME]` Block & Zero-LLM `/status` + `/context` (`C-19`, `C-20`):** Move volatile per-wake fields (`audience_count`, `target_place`, `active_declass_tokens`, `quiet_hours_active`, `pending_approval_count`, `daily_cap_remaining`, `opaque_tags`) out of `static_prefix` (`MessageRole::System`) into a compact RBAC-scoped dynamic `[RUNTIME]` block in `dynamic_context` (fixing `compute_static_prefix_digest` to match byte-for-byte), include non-secret runtime awareness (`soul.name`, `soul.language`, active LLM `model`/`effort`, cached `ModelInfo.context_length` when available, daily budget used/limit, context budget bytes & `dropped_items` count, caller role, and owner-scoped connected bodies/plugins + degraded capabilities), and add zero-LLM `/status` (RBAC-scoped) and `/context` (owner-only) Gateway commands.
- **Optional Person Display Names & Role Context (`C-17`):** Add optional `name` on `[[person]]` in `monoagens.toml`, register `soul.timezone` and `person.name` in `CONFIG_KEYS` (and TUI settings coverage), and project `name` + `RoleDefinition.{label, context}` via `RenderExtras` strictly for actors inside the wake's `VisibleScope` (`Δ_NI = 0`).
- **Output Hygiene & Provenance Calibration (`R-75`):** Add concise guidance in `[ANCHOR]` `output_contract` instructing the model never to expose raw internal IDs/UTC in normal chat replies and to trace the earliest declarative user segment (or admit uncertainty honestly) when asked where/when a fact was stated.

## Capabilities

### New Capabilities
<!-- None: all requirements belong cleanly under existing canonical capabilities -->

### Modified Capabilities
- `context-chronological-recall-and-hygiene`: Add segment `place` provenance, clean-text FTS5/embedder indexing, structural recent-turn embedding blending, model-authored explicit `memory.recall` query execution, cache-safe `static_prefix` vs dynamic `[RUNTIME]` split, timezone-aware `[TEMPORAL]` rendering, and output/provenance hygiene rules.
- `gateway-multi-body-daemon`: Add optional `[soul].timezone`, wire `RenderExtras` data-driven `place_labels` / participant metadata / RBAC-scoped runtime snapshot / `ValveSnapshot.recipient_timezones`, and add zero-LLM `/status` and `/context` commands.
- `people-editor`: Support optional `name` on `[[person]]` entries in `monoagens.toml`, `CONFIG_KEYS`, TUI settings coverage, and `VisibleScope`-scoped prompt projection alongside `RoleDefinition.{label, context}`.

## Impact

- **Crates touched:** `crates/core` (`context.rs`, `turn/context_emit.rs`, `recall/engine.rs`), `crates/store` (`lib.rs`, `text.rs`), `crates/reason` (`render.rs`), `crates/gateway` (`config/`, `config_keys.rs`, `provider.rs`, `prequeue.rs`, `runtime.rs`, `seams.rs`, `percept_commands.rs`, `commands.rs`), `crates/tui` (`tests/it/settings_labels.rs` + `/people` optional name field if needed).
- **Invariants preserved:** Zero changes to `ARCHITECTURE.md` or `crates/protocol`; zero hardcoded platform tables in Gateway; zero keyword/regex word lists in Core; strict `VisibleScope` (`Δ_NI = 0`); bit-identical `MGEV`/`MGSN` binary formats and deterministic offline replay.
- **Deferred (next change):** P2 messaging-adapter Markdown formatters (`body-whatsapp` CommonMark -> WA syntax, `body-telegram` HTML sanitizer), periodic typing refresh, and structured `ask_user` cards.
