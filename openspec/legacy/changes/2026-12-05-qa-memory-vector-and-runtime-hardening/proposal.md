# Proposal: QA Memory Vector Pipeline & Runtime Hardening

## Why

A full QA audit on `main` (`2efe3b5`, 2026-12-04; report at `~/Projects/monoagens-qa/qa-agent/QA-FULL-REPORT.md`) combined static/architecture inspection, automated suites, fault injection, scale benchmarks, and live runs against `monoagens serve` (Telegram Web + EmbeddingGemma 2) and isolated `monoagens chat`. It uncovered one critical memory pipeline defect and several high/medium runtime and architectural defects:

1. **QA-001 (Critical) — Production vector index is dead and recall silently falls back to unbounded O(N) scan:**
   - `SegmentedStore::append` (`crates/store/src/lib.rs:300-310`) never extracts `record.embeddings` and never calls `insert_vector()`. In both live `monoagens serve` (`seq 1359..1398`) and isolated `monoagens chat` (7 turns), EmbeddingGemma 2 embeds percepts (~135.4 ms/call, 256-dim `t_d`), yet `SELECT count(*) FROM event_vectors` remains **0**. `VectorIndex` (USearch/HNSW) is completely unused in production.
   - `SegmentedStore::candidates_by_vector` (`crates/store/src/lib.rs:406-414`) passes `IdBitmap::allow_all()`, leaving traversal-time `live ∩ visible` bitmap filtering (`R-40`) unused through the `Store` port.
   - `crates/core/src/recall/engine.rs:251-263` runs an unconditional loop over **all** `state.memory_entries` matching `active_tag`, bypassing `recall_vector_top_k = 40` and forcing O(N) brute-force cosine similarity plus O(N log N) `sort_by` (`engine.rs:378`) over the entire memory history on every wake (`topk-lab` confirms `sort_by` is 37.3× slower than bounded heap at `n = 1M, k = 40`).
   - All existing recall tests call `store.insert_vector(...)` manually, leaving zero end-to-end coverage of `percept.embeddings -> Store::append -> event_vectors -> candidates_by_vector`.

2. **QA-002 (High) — Transient HTTP 429/503 retries are disabled in production across both dialects:**
   - `OpenAiConfig::default()` sets `max_retries: 0` (`crates/reason/src/model/openai.rs:254`) and `crates/gateway/src/provider.rs` never overrides it; fault injection confirmed HTTP `429` (4 ms) and `503` (1 ms) fail immediately on attempt 1. Backoff in `openai.rs:699` also lacks jitter.
   - `crates/reason/src/model/generate_content.rs` (Gemini native dialect) has no transient retry loop at all.

3. **QA-003 (High) — Architecture invariant violations (#3 and #7):**
   - Core hardcodes `"chat.speak"` and `"approval.prompt"` (`crates/core/src/context.rs:328-358`, `crates/core/src/state/mod.rs:1777-1792`), violating `ARCHITECTURE.md` Invariant #3 (*"Speaking is a capability like any other, never hard-coded"*).
   - Gateway hardcodes platform prefixes `"wa"`, `"tg"` and display names `"WhatsApp"`, `"Telegram"`, `"Discord"`, `"Slack"` (`crates/gateway/src/governance/approvals.rs:79-86`, `crates/gateway/src/capabilities.rs:28-38`), violating Invariant #7 (*"knows no platform and translates nothing"*).

4. **QA-004 (Medium) — Burst messages trigger parallel wakes and stale-context replies:**
   - Sending 3 messages within 1.472 s on Telegram spawned 3 concurrent `wake_started` events (`seq 1393/1397/1401`) and 3 concurrent model calls (`rid=22..24`, 32,036 tokens total), with the second reply answering a prior turn (`"Nebula-551."`).

5. **QA-005 (Medium) — Silent receipt drops and unbounded plugin idempotency cache:**
   - Five `let _ = self.ingress.try_submit(Input::Receipt(...))` call sites in `crates/gateway/src/waist2.rs:1555-1836` silently drop receipts on queue pressure, violating *"Every action ends in exactly one receipt"* and *"Nothing fails silently"*.
   - `idempotency_cache: BTreeMap<String, Value>` in `plugins/kit/src/runtime.rs:115` grows without eviction and rewrites `waist2_body_state.json` on every action (swallowing persistence errors via `let _ =`).

6. **QA-006 (Medium) — Daily token budget resets per process and under-meters retries/titler:**
   - `DailyBudgetTracker::new(...)` (`crates/gateway/src/runtime.rs:699`) is in-memory only, violating `ARCHITECTURE.md:114` (*"kept as events, never as process memory"*).
   - Schema-repair retry (`crates/gateway/src/provider.rs:874-875`) and TUI title classification calls are not fully accounted for in usage/budget.

7. **QA-007 / QA-008 / QA-009 (Medium/Low) — CI stability, embedder config/warmup, and doc drift:**
   - `r40_core_open_and_filtered_vector_index_scale_slos` (`crates/lab/tests/it/security_and_ablation.rs:1402`) is flaky in unoptimized debug builds (2 PASS / 1 FAIL under 5.0 ms wall-clock threshold).
   - `embed.endpoint_url` still errors if `embed.model_path` is omitted; cold CPU embedder calls exceed the 15 s timeout and stall turns twice serially (`tool_rag` + `embedder`).
   - `docs/messaging-bodies.md:208` still states `[sender, self]` instead of `[sender_account_id, "soul"]`.

## What Changes

- **Memory Vector Indexing & Bounded Recall (`context-chronological-recall-and-hygiene`):**
  - Automatically index `record.embeddings` into `event_vectors` + `VectorIndex` inside `SegmentedStore::append` (and `MemStore::append`), with one-time backfill on `SegmentedStore::open` for existing embedded percepts lacking `event_vectors` rows.
  - Bound recall candidate gathering: remove the unconditional O(N) `state.memory_entries` full scan in `crates/core/src/recall/engine.rs:251-263` (only run a bounded fallback when the store has no vector index), wire `live ∩ visible` bitmap filtering (`R-40`) through `Store`, and replace full `sort_by` + `truncate(limit)` with bounded top-k selection (`select_nth_unstable_by` / bounded max-heap).
  - Add an E2E test proving `percept.embeddings -> Core::step -> SegmentedStore::append -> event_vectors -> run_recall` with zero manual `insert_vector` calls.
- **Runtime Hardening (`runtime-hotfixes`):**
  - Enable configurable transient retry (`default max_retries = 2` or `3`) with exponential backoff + full jitter and `Retry-After` respect across both `openai.rs` and `generate_content.rs`, bounded by remaining `model_timeout_ms`.
  - Add per-place burst coalescing/serialization to avoid parallel wakes and stale replies.
  - Replace silent `let _ = self.ingress.try_submit(Input::Receipt(...))` drops in `waist2.rs` with bounded retry/await and diagnostic logging; add LRU/TTL eviction and error logging to `plugins/kit/src/runtime.rs` (`waist2_body_state.json`).
  - Reconstruct `DailyBudgetTracker` from event log usage on startup and meter repair retries and title calls.
  - Allow `embed.endpoint_url` without `embed.model_path` and run a warmup call in `embeddinggemma2_sidecar.py` before reporting ready.
- **Architecture Boundary Cleanup (`slim-core-harness`, owner-gated where `crates/protocol` is touched):**
  - Replace hardcoded `"chat.speak"` / `"approval.prompt"` checks in Core with generic `CapabilityFlags` (requires explicit owner approval to add additive fields to `crates/protocol`).
  - Replace hardcoded `"wa"` / `"tg"` / platform names in Gateway with `BodyRouter` place ownership and plugin-declared display metadata.
- **CI & Docs Hygiene:**
  - Guard `r40_core_open_and_filtered_vector_index_scale_slos` debug threshold (or separate release benchmark) so `cargo test --workspace` is deterministic.
  - Fix `docs/messaging-bodies.md` lines 183 and 208.

## Impact

- **Crates affected:** `crates/store`, `crates/core`, `crates/reason`, `crates/gateway`, `crates/valve`, `crates/lab` (test only), `plugins/kit`, `lab/adapters/eval_helpers/embeddinggemma2_sidecar.py`, `docs/messaging-bodies.md`, and optionally `crates/protocol` (owner-gated for QA-003).
- **Backwards compatibility:** Additive and backwards-compatible with existing `hot.db` files (old percepts with embedded vectors are backfilled lazily/on open; `waist2_body_state.json` remains readable).
- **Owner approval required before implementing:**
  - Implementing any source changes in `crates/` / `plugins/`.
  - Any additive change to `crates/protocol/src/facts.rs` (`CapabilityFlags`) for QA-003.
