# Design: QA Memory Vector Pipeline & Runtime Hardening

## 1. Memory Vector Indexing & Bounded Recall (QA-001)

### Current Broken Flow
1. `PreQueueService` embeds incoming percepts with `EmbedInput::document(text)` (`prompt_regime_id = "t_d"`) and attaches `TaggedEmbedding` to `percept.embeddings`.
2. `SegmentedStore::append` (`crates/store/src/lib.rs:300-310`) calls `log::append_hot_record` and returns immediately without calling `self.insert_vector(...)`.
3. `SegmentedStore::candidates_by_vector` (`crates/store/src/lib.rs:406-414`) ignores visibility and calls `candidates_by_vector_filtered(..., &IdBitmap::allow_all())`.
4. `crates/core/src/recall/engine.rs:251-263` unconditionally iterates every entry in `state.memory_entries` matching `active_tag`, inserting all `N` entries into `candidate_ids`, computing brute-force cosine for all `N` visible entries, and running `ranked.sort_by(...)` (`O(N log N)`).

### Target Design
1. **Auto-index on `Store::append`:**
   - In `SegmentedStore::append` (and `MemStore::append`), after persisting the `EventRecord`, extract embeddings from `record.embeddings` (for `EventKind::Percept`, consolidated gists, or any record carrying `TaggedEmbedding`s) and call `insert_vector(stored.id, emb)` inside the same logical append path.
   - Keep `release_vector(event_id)` (used by `fade` and `hard_forget`) synchronized with both `event_vectors` and the in-memory `VectorIndex`, and strip faded embeddings from `CoreState::memory_entries` so RAM does not retain faded/erased vectors.
2. **Startup Backfill (Idempotent):**
   - In `SegmentedStore::open`, after loading `event_vectors`, check whether recent hot percepts carry `embeddings` in `raw_bytes` that are absent from `event_vectors`; if so, backfill them once so existing databases (such as `monoagens-qa/home/data/hot.db`) immediately gain indexed vectors without manual migration.
3. **Bounded Candidate Retrieval & `VisibleScope` Pre-Filtering:**
   - Extend `Store` with a default-implemented `candidates_by_vector_visible` (or pass a precomputed `IdBitmap` / predicate derived from `VisibleScope::allows` over live `memory_entries`) so `SegmentedStore` delegates directly to `candidates_by_vector_filtered` (`R-40` traversal-time filtering) instead of `IdBitmap::allow_all()`.
   - Remove the unconditional O(N) scan in `crates/core/src/recall/engine.rs:251-263`. Only fall back to scanning `state.memory_entries` when the store signals it has no vector index (or returns empty while `state` has in-memory entries during unit tests), and even then cap the fallback output to `vec_limit`.
4. **Bounded Top-K Selection:**
   - Replace `ranked.sort_by(...)` + `ranked.truncate(query.limit)` at `crates/core/src/recall/engine.rs:378-388` with a bounded top-k selector (`select_nth_unstable_by(limit - 1, cmp)` followed by sorting the top `limit` slice, or a bounded binary heap of size `limit`) using the exact same total comparator (`is_current DESC, total_score DESC, event_id ASC`) so results are bit-for-bit identical while reducing complexity from `O(n log n)` to `O(n + k log k)` / `O(n log k)`.

## 2. Unified Transient Retry + Full Jitter (QA-002)

- Extract a small shared retry policy helper in `crates/reason/src/model/mod.rs`:
  - Retryable HTTP codes: `408`, `429`, `500..=599`, plus transient transport/timeout errors before any stream chunk is emitted.
  - Non-retryable: `400`, `401`, `403`, `404`, `422`.
  - Delay formula: honor `Retry-After` if present (clamped to remaining `timeout_ms`), otherwise full jitter over `min(30_000, base_ms * 2^(attempt-1))` where `base_ms = 500`.
  - Respect total wall-clock budget: never sleep past `deadline = start + timeout_ms`.
- Wire this helper into **both** `crates/reason/src/model/openai.rs` and `crates/reason/src/model/generate_content.rs`.
- Set `GatewayConfig` runtime default `model_max_retries: 2` (configurable in `[runtime]`, 0 allowed for deterministic fault tests) and pass it from `crates/gateway/src/provider.rs` to both providers.

## 3. Per-Place Burst Serialization & Multi-Bubble Batching (QA-004)

- Track per-`(PlaceId, sorted Audience)` wake state in `GatewayRuntime`'s `WakeCoordinator`.
- Add additive `coalesced_triggers: Vec<ContextSegment>` (`#[serde(default)]`) to `ContextSections` (`crates/core/src/context.rs`) and render `[..coalesced_triggers, trigger]` chronologically inside `[TRIGGER]` (`crates/reason/src/render.rs`), with Valve taint/self-guide/door checks inspecting all trigger segments.
- **Level 1 (In-flight batching):**
  - Every percept is stepped/recorded immediately (preserving Invariant #14: *record first, then act*).
  - While an active reasoning wake is in-flight for `(place, audience)`, buffer every subsequent trigger segment in chronological order (`pending_triggers`) instead of overwriting earlier pending triggers.
  - When the active wake settles, populate `coalesced.sections.coalesced_triggers` + `trigger`, exclude all batched trigger IDs from `[RECALLED]` and `[PLACE_TAIL]` inside `refresh_coalesced_plan`, observe all trigger audiences on doors, and spawn one coalesced follow-up wake.
- **Level 2 (Pre-wake sliding debounce for external chat adapters):**
  - Add `[runtime]` knobs `burst_debounce_ms` (default `2500`, range `0..=10_000`) and `burst_max_wait_ms` (default `8000`, range `0..=30_000`), registered in `config_keys.rs` and TUI settings.
  - When idle on an external chat place (`BodyRouter::is_external_chat_place`) and `burst_debounce_ms > 0` for a `Percept` trigger, hold the wake until `min(now + burst_debounce_ms, first_at + burst_max_wait_ms)`; each additional bubble slides the deadline forward up to the cap and appends to `pending_triggers`. When the deadline fires, flush one single batched wake containing all bubbles in `[TRIGGER]`.
  - Non-external places (CLI/TUI/unit tests), non-percept triggers (receipts/ticks), and `burst_debounce_ms = 0` bypass debounce with `0 ms` added latency.
  - Never batch across different `place`s or different `audience`s.

## 4. Reliable Receipt Delivery & Bounded Idempotency Cache (QA-005)

- **Gateway `waist2.rs`:** Replace `let _ = self.ingress.try_submit(Input::Receipt(...))` and `Input::BodyState(...)` with an async `submit` (or bounded retry loop) and emit a `LogLevel::Error` diagnostic if the runtime is shutting down or submission still fails. Also log degraded embedder reports at `waist2.rs:1226` instead of discarding them.
- **Plugin Kit `plugins/kit/src/runtime.rs`:**
  - Store `(inserted_at_ms, Value)` (backward-compatible serde deserialization from bare `Value`) in `idempotency_cache`.
  - Enforce `max_entries = 1024` and `ttl_ms = 7 * 86_400_000` (evicting expired entries first, then oldest entries).
  - Log persistence failures on `create_dir_all`, temp write, and `rename` to stderr instead of `let _ =`.

## 5. Persisted Daily Token Budget & Complete Usage Metering (QA-006)

- Record model usage (including schema-repair failed attempt #1 and `Classify`/title calls) as structured usage metadata on `Thought` / `Failure` / dedicated usage events already persisted in `hot.db`.
- On `GatewayRuntime` startup, seed `DailyBudgetTracker` by summing today's UTC usage events from the store instead of starting at `0`.

## 6. Architecture Invariant #3 & #7 Cleanup (QA-003, Owner-Gated)

- **Core (Invariant #3):**
  - Requires owner approval for additive `CapabilityFlags` fields in `crates/protocol/src/facts.rs`: e.g., `communicative: bool` (or `pin_static_core: bool`) and `gateway_internal: bool`.
  - Once added, replace `cap.id.as_str() == "chat.speak"` in `crates/core/src/state/mod.rs:1777` & `crates/core/src/context.rs:337,354` and `cap.id.as_str() == "approval.prompt"` in `context.rs:328` with flag checks.
- **Gateway (Invariant #7):**
  - Replace `plugin_for_place` (`crates/gateway/src/governance/approvals.rs:79-86`) prefix table (`"wa"`, `"tg"`) with lookup against `BodyRouter`'s registered place ownership / plugin metadata.
  - Replace hardcoded display names in `friendly_plugin_label` (`crates/gateway/src/capabilities.rs:28-38`) with plugin-declared `display_name` (falling back to generic `humanize_words(id)`).

## 7. Non-Goals & Risks
- Does not change `VisibleScope::allows` semantics (`audience(context) ⊆ audience(item)` remains untouched).
- Does not change the neural controller architecture or require paid Lab runs.
- Risk: burst coalescing window can add latency to single interactive messages if set too high; prefer in-flight serialization (0 ms added to the first message!) over unconditional delay on message #1.
