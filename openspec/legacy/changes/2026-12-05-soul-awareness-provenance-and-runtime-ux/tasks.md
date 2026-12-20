# Tasks

## 1. Segment Place Provenance & Clean Indexing (`C-16`, `C-22`)

- [x] 1.1 Add `#[serde(default)] pub place: Option<PlaceId>` to `ContextSegment` (`crates/core/src/context.rs`) and populate it in `segment_from_event` and `segment_from_recalled`; verify `cargo test -p monoagens-core` passes with unit test asserting recalled and trigger segments carry their origin `place`.
- [x] 1.2 Unwrap generic chat JSON text envelopes (`{"type":"text",...,"text":"..."}`) before SQLite FTS5 indexing/query tokenization (`crates/store/src/text.rs`, `crates/store/src/lib.rs`) and before `PreQueueService` EmbeddingGemma 2 encoding (`crates/gateway/src/prequeue.rs`), plus idempotently backfill legacy JSON-wrapped FTS5 rows on `SegmentedStore::open` while leaving stored raw `EventRecord` bytes untouched; verify with unit tests in `monoagens-store` (including legacy-DB backfill) and `monoagens-gateway` showing JSON keys (`type`, `text`, `message_id`) no longer pollute FTS5 or embeddings.

## 2. Structural Anaphoric Recall & Model-Authored `memory.recall` (`C-21`, `C-23`)

- [x] 2.1 Add language-agnostic recent-thread embedding blending for short triggers (`<= 64` bytes) in `crates/core/src/turn/context_emit.rs` (incorporating decayed embeddings from the previous 1–2 visible `place_tail` turns strictly post-`VisibleScope`, zero keyword lists); verify with a `monoagens-core` test proving a short follow-up retrieves the antecedent topic's memory without cross-audience leakage (`Δ_NI = 0`).
- [x] 2.2 Wire `execute_memory_recall_act` (`crates/core/src/turn/context_emit.rs`) and `run_recall_with_model` (`crates/core/src/recall/engine.rs`) to parse model-authored `action.payload` JSON (`query`, optional `after_ms`/`before_ms`, optional `place`, optional `limit` clamped to `max_recalled_memories`) and execute FTS5 + provenance filtering strictly post-`VisibleScope`; verify with `monoagens-core` tests covering cross-place owner lookup and `Δ_NI = 0` isolation.

## 3. Cache-Safe Prompt Rendering, Local Timezone & Output Hygiene (`C-16`, `C-18`, `C-19`, `C-20`)

- [x] 3.1 Extend `RenderExtras` (`crates/reason/src/render.rs`) with `place_labels`, `actor_labels`, `timezone`, and `runtime: Option<RuntimeRenderSnapshot>` (using workspace `jiff` for deterministic IANA formatting), render `place=` + optional channel label + actor display label + local time on every `render_segment`, render local wall-clock + offset in `[TEMPORAL]`, and add the 2 concise output-hygiene & provenance-calibration lines to `[ANCHOR]`; verify with `cargo test -p monoagens-reason` covering WA-in-TG provenance, `Asia/Jakarta` formatting, and default `RenderExtras` backward compatibility.
- [x] 3.2 Move volatile per-wake fields (`scope: audience/place/declass`, `quiet_hours`, `pending_approval`, `daily_cap_remaining`, `opaque_tags`) out of `static_prefix` (`[SELF_GUIDE]`) into a compact dynamic `[RUNTIME]` block before `[TEMPORAL]` in `dynamic_context`, align `compute_static_prefix_digest` (`crates/core/src/context.rs`) to match byte-for-byte, and surface `CoreSelfCard.degraded_capabilities` + context budget/eviction stats; verify with `monoagens-core` and `monoagens-reason` tests asserting byte-identical `static_prefix` and `static_prefix_digest` across different places and token budgets.

## 4. Gateway Config (`[soul].timezone`, `[[person]].name`), Wiring & `/status` + `/context` (`C-17`, `C-18`, `C-19`)

- [x] 4.1 Add optional `timezone` (validated via `jiff::tz::TimeZone::get`, default `"UTC"`) to `SoulConfig` (`crates/gateway/src/config/mod.rs`) and optional `name` to `PersonMappingConfig` (`crates/gateway/src/config/people.rs`), register `soul.timezone` and `person.name` in `crates/gateway/src/config_keys.rs`, update `crates/tui/tests/it/settings_labels.rs` (and TUI settings labels/coverage), and wire `soul.timezone` into `ValveSnapshot.recipient_timezones` (`crates/gateway/src/seams.rs`); verify `cargo test -p monoagens-gateway --lib` and `cargo test -p monoagens-tui --test it settings_labels`.
- [x] 4.2 Populate `RenderExtras` (`place_labels` strictly from `BodyRouter` + plugin-declared `display_name` with zero hardcoded platform tables, `actor_labels` + `RoleDefinition.{label, context}` strictly within `VisibleScope`, `timezone`, and RBAC-scoped `runtime` snapshot including cached `ModelInfo.context_length` when available while omitting owner-only topology/budget for non-owners) in `GatewayModelExecutor::prepare_request` (`crates/gateway/src/provider.rs`) and cache last-wake context stats on `GatewayHandle`; verify with integration tests in `crates/gateway/tests/it/` asserting cross-adapter WA->TG place provenance, owner name/role isolation (`Δ_NI = 0`), non-owner runtime redaction, and `reason_suite` provider/platform neutrality.
- [x] 4.3 Add zero-LLM `/status` (RBAC-scoped) and owner-only `/context` commands in `crates/gateway/src/commands.rs` and `crates/gateway/src/percept_commands.rs` (localized `en`/`id` via `notices.rs`); verify with `monoagens-gateway` integration tests asserting instant zero-LLM responses for owners and RBAC refusal for guests on `/context`.

## 5. Full Workspace Integration Verification

- [x] 5.1 Run `cargo test --workspace`, `(cd plugins/whatsapp && cargo test)`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, and `cargo test -p monoagens-core --test it dependency_boundary`, confirming zero regressions and bit-identical offline replay (`monoagens replay --mode pinned`).

## Workflow follow-up

- Rebuild release binaries (`monoagens`, `body-telegram`, `body-whatsapp`, capability plugins) and live-verify WhatsApp/Telegram place provenance, WIB local time, `/status`, and `/context` on the QA daemon upon owner request.
- Sync delta specs and archive `soul-awareness-provenance-and-runtime-ux` after verification passes.
