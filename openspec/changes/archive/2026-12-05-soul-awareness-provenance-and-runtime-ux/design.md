# Design: Soul Situational Awareness, Memory Provenance & Runtime UX

## Context

See [`proposal.md`](proposal.md) and [`research/findings/2026-12-05-run-8.md`](../../../research/findings/2026-12-05-run-8.md) (`R-72`–`R-75`, `C-16`–`C-23`).

MonoAgens's Core, Gateway, and Valve already compute most situational telemetry, but drop it before `crates/reason/src/render.rs`, bust `static_prefix` prompt caching with volatile fields in `[SELF_GUIDE]`, pollute FTS5/EmbeddingGemma 2 with raw chat JSON envelopes, and ignore `action.payload` in explicit `memory.recall`.

All changes below must preserve every invariant in `ARCHITECTURE.md`:
- Zero changes to `ARCHITECTURE.md` or `crates/protocol`.
- Core remains content-blind, platform/capability/provider-agnostic, with zero hard-coded word lists or prose templates.
- Gateway remains platform-agnostic (zero hardcoded `"wa:"` / `"tg:"` -> `"WhatsApp"` / `"Telegram"` tables).
- Strict `VisibleScope` zero-interference (`Δ_NI = 0`) across both content and metadata (names, place labels, runtime topology).
- Deterministic replay via explicit configured timezone (never reading ambient OS timezone in Core).

## Goals / Non-Goals

**Goals:**
- Give every rendered prompt segment (`[RECALLED]`, `[WORKING_SET]`, `[PLACE_TAIL]`, `[TRIGGER]`) explicit `place` provenance + data-driven channel labels.
- Eliminate JSON-envelope token/embedding pollution in SQLite FTS5 and `PreQueueService`.
- Enable grounded cross-channel provenance retrieval via structural recent-thread embedding blending + working model-authored `memory.recall` queries.
- Provide deterministic local timezone presentation (`[soul].timezone` -> `[TEMPORAL]`, segment headers, and `ValveSnapshot.recipient_timezones`).
- Restore byte-stable `static_prefix` prompt caching by moving volatile per-wake fields into a compact, RBAC-scoped dynamic `[RUNTIME]` block + zero-LLM `/status` and `/context` commands.
- Surface optional `[[person]].name` and `RoleDefinition.{label, context}` strictly within `VisibleScope`.

**Non-Goals:**
- Adapter-specific Markdown formatters (`body-whatsapp` / `body-telegram`), periodic typing refresh, and structured `ask_user` cards (deferred to P2 follow-up change).
- Any changes to `MGEV` / `MGSN` binary wire/snapshot formats.
- Any keyword/regex anaphora detection or language heuristics inside `crates/core`.

## Decisions

### 1. Segment Place Provenance & Data-Driven Channel Labels (`C-16`)
- **Decision:** Add `#[serde(default)] pub place: Option<PlaceId>` to `ContextSegment` in `crates/core/src/context.rs`, populated in `segment_from_event` (`Some(rec.place.clone())`) and `segment_from_recalled` (`Some(item.place.clone())`). In `RenderExtras` (`crates/reason/src/render.rs`), add `pub place_labels: BTreeMap<PlaceId, String>`. Gateway populates `place_labels` strictly from `BodyRouter::place_to_body` + plugin-declared `_meta.display_name` / `PluginConfig.display_name` / `friendly_plugin_label` ONLY for `PlaceId`s actually referenced in the `VisibleScope`-filtered `ContextPlan`.
- **Rationale:** Zero hardcoded platform names in Gateway or Core; zero metadata leak across audiences (`Δ_NI = 0`); `#[serde(default)]` preserves JSON/test backward compatibility.
- **Alternative rejected:** Prefix-matching `"wa:" -> "WhatsApp"` inside `crates/gateway` or `crates/reason` (violates `ARCHITECTURE.md` invariant #7).

### 2. Clean Text Extraction Before FTS5 & EmbeddingGemma 2 (`C-22`)
- **Decision:** Extract a tiny shared generic JSON text-envelope helper (`extract_text_for_indexing`: if bytes parse as a JSON object with string `"text"` and optional `"quoted_text"`, return clean text; otherwise return raw UTF-8 unchanged) used identically in `crates/store/src/text.rs` (for FTS5 insert + query tokenization) and `crates/gateway/src/prequeue.rs` (for EmbeddingGemma 2 input), matching `render.rs`'s existing `unwrap_chat_text_envelope`. On `SegmentedStore::open`, automatically scan for legacy JSON-wrapped FTS5 rows (`payload_text LIKE '{"%'`) and rewrite those FTS5 rows cleanly from stored event payloads in one idempotent transaction without modifying `events.raw_bytes`.
- **Rationale:** Stops `"type"`, `"text"`, `"message_id"` JSON keys from flooding FTS5 `OR` queries and embedding vectors without breaking existing binary event records in `hot.db` (record-first raw bytes remain untouched!).
- **Alternative rejected:** Rewriting stored `EventRecord.payload` bytes in plugins (breaks existing reply-metadata / message_id tracking in adapter envelopes and would alter recorded event bytes).

### 3. Language-Agnostic Passive Blending + Active `memory.recall(query)` (`C-21`, `C-23`)
- **Decision:** Two complementary, zero-keyword-list mechanisms:
  1. **Passive structural blending (`C-21`):** In `crates/core/src/turn/context_emit.rs`, when building the initial `RecallQuery` for a percept whose payload length is short (`<= 64` bytes), append the previous 1–2 visible `place_tail` event embeddings (with decayed weights, e.g. `0.6`, `0.35`, or multi-query union in `run_recall_with_model`) into `RecallQuery.query_embeddings`. Completely language-agnostic and zero word lists.
  2. **Active model-authored `memory.recall` (`C-23`):** Update `execute_memory_recall_act` (`context_emit.rs:501-580`) to accept structured JSON payload `{"query": "...", "after_ms": u64?, "before_ms": u64?, "place": "..."?, "limit": usize?}` (falling back to existing `used_ids`/trigger behavior if payload is empty). Pass `query_text: Option<String>` and optional `time_range` / `place_filter` on `RecallQuery` so `run_recall_with_model` runs FTS5 (`store.fts_search(query_text)`) + optional `place`/time filtering strictly post-`VisibleScope` and populates `recollection_constraint` with provenance.
- **Rationale:** Matches Claude.ai's `conversation_search` + `recent_chats` and Letta's recall search while keeping Core 100% free of hard-coded language heuristics.

### 4. Deterministic `[soul].timezone` Wiring (`C-18`)
- **Decision:** Add optional `pub timezone: String` (default `"UTC"`) to `SoulConfig` in `crates/gateway/src/config/mod.rs`, validated via `jiff::tz::TimeZone::get(&tz)` on load, and add `"soul.timezone"` to `CONFIG_KEYS`. Gateway wires it into:
  1. `ValveSnapshot.recipient_timezones` (default fallback / owner timezone so `crates/valve/src/quiet_hours.rs` works immediately).
  2. `RenderExtras.timezone: Option<String>` so `crates/reason/src/render.rs` (using `jiff`) formats `[TEMPORAL]` (`<now>UTC</now>` + `local_now: YYYY-MM-DD HH:MM:SS <abbr> (<IANA>, <offset>, <weekday>)`) and segment `time=` (`UTC (local HH:MM)`).
- **Rationale:** `jiff` is already in `Cargo.lock` (used by `crates/valve`) — zero new external crates! Explicit config string guarantees 100% deterministic offline replay across machines in different OS timezones.

### 5. Cache-Safe `static_prefix` + Dynamic `[RUNTIME]` Block + `/status` & `/context` (`C-19`, `C-20`)
- **Decision:**
  - Keep `static_prefix` (`MessageRole::System`) strictly immutable across turns/places: `[ANCHOR]`, `[STATIC_CORE_CAPABILITIES]`, and static `[SELF_GUIDE]` (protocol version, neural mode/model digest, `adapt`, `valve: mode=...`, provenance rules, 4 invariant lines).
  - Move volatile fields (`scope: audience/place/declass`, `quiet_hours`, `pending_approval`, `daily_cap_remaining`, `opaque_tags`) into a compact dynamic `[RUNTIME]` section inside `dynamic_context` right before `[TEMPORAL]`, and align `compute_static_prefix_digest` to hash the exact static fields only.
  - Populate `RenderExtras.runtime: Option<RuntimeRenderSnapshot>` in `GatewayModelExecutor::prepare_request`:
    - Always (non-sensitive): `soul_name`, `soul_language`, `caller_role`, `caller_is_owner`, `context_bytes_used`, `context_bytes_budget`, `dropped_items_count`.
    - Owner-scoped only (`caller_is_owner == true`): `model_id`, `provider_id`, `model_context_window` (populated automatically from cached `ModelInfo.context_length` when available, zero extra config), `reasoning_effort`, `daily_tokens_used`, `daily_token_limit`, `connected_bodies`, `degraded_capabilities`.
  - Add zero-LLM `/status` (RBAC-scoped) and `/context` (owner-only, reading last-wake stats cached in `GatewayHandle`) to `CommandRegistry` / `percept_commands.rs`.
- **Rationale:** Follows Claude Code's 3-zone static prefix and Codex's append-only tail discipline, eliminates KV-cache busting on place switches/token burn, and never leaks owner topology or secrets to guests.

### 6. Optional `[[person]].name` & `RoleDefinition` Context (`C-17`)
- **Decision:** Add `pub name: Option<String>` to `PersonMappingConfig` (`config/people.rs`), register `"person.name"` in `CONFIG_KEYS` + `crates/tui/tests/it/settings_labels.rs`, and populate `RenderExtras.actor_labels: BTreeMap<ActorId, ActorRenderMeta>` (`display_name`, `role_label`, `role_context`, `is_owner`) ONLY for `ActorId`s already present in the `VisibleScope`-filtered `ContextPlan` (trigger, recalled, place_tail, source_cards).
- **Rationale:** Zero leakage of uninvolved people's names (`Δ_NI = 0`); surfaces already-parsed `RoleDefinition.{label, context}` that was previously discarded.

## Risks / Trade-offs

- **[Risk] Existing unit tests in `crates/reason` and `crates/core` assert exact `[SELF_GUIDE]` or `render_segment` substrings** → Mitigation: Update affected prompt-snapshot tests explicitly and keep `RenderExtras::default()` backward-compatible (when `place_labels`/`timezone`/`runtime`/`actor_labels` are empty/`None`, optional fields render cleanly without clutter).
- **[Risk] `jiff` dependency added to `crates/reason` / `crates/gateway`** → Mitigation: `jiff` is already in workspace `Cargo.lock` (used by `crates/valve`) and passes `cargo deny check`; wire via workspace dependency without adding any unvetted crate.
- **[Risk] Adding `soul.timezone` & `person.name` to `CONFIG_KEYS` fails `crates/tui/tests/it/settings_labels.rs`** → Mitigation: Update TUI settings coverage test (and add friendly labels/rows or documented coverage) in the same change.
- **[Risk] Active `memory.recall` with arbitrary payload could return excessive items or loop** → Mitigation: Clamp `limit` to `config.max_recalled_memories`, enforce existing `max_chain_wakes` brake, and run strictly post-`VisibleScope`.
