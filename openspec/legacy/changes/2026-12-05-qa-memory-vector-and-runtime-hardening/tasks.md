# Tasks

## 1. P0 — Memory Vector Pipeline & Bounded Recall (QA-001)

- [x] 1.1 Update `SegmentedStore::append` (`crates/store/src/lib.rs:300-310`) and `MemStore::append` (`crates/core/src/mem_store.rs`) to automatically extract and index `record.embeddings` into `event_vectors` and `VectorIndex`.
- [x] 1.2 Add idempotent startup backfill in `SegmentedStore::open` for non-erased hot-log events whose `raw_bytes` contain `embeddings` missing from `event_vectors`.
- [x] 1.3 Wire traversal-time `live ∩ visible` bitmap filtering (`candidates_by_vector_filtered`) through the `Store` trait instead of `IdBitmap::allow_all()` (`crates/store/src/lib.rs:406-414`).
- [x] 1.4 Remove the unconditional O(N) `state.memory_entries` scan in `crates/core/src/recall/engine.rs:251-263` (keep a bounded fallback only when the store has no vector index) and strip embeddings from `state.memory_entries` upon `fade` / `hard_forget`.
- [x] 1.5 Replace full `ranked.sort_by(...)` + `truncate(query.limit)` (`crates/core/src/recall/engine.rs:378-388`) with bounded top-k selection (`select_nth_unstable_by` or bounded heap) preserving exact tie-breaking (`is_current DESC, total_score DESC, event_id ASC`).
- [x] 1.6 Add an E2E test (`Core::step` + `SegmentedStore`, zero manual `insert_vector` calls) verifying `event_vectors` row creation, `candidates_by_vector` retrieval, paraphrase recall without keyword overlap, and parity with full-sort ordering.

## 2. P0 — Transient Provider Retry & Backoff (QA-002)

- [x] 2.1 Extract shared retry + exponential backoff + full-jitter helper in `crates/reason/src/model/mod.rs` honoring `Retry-After` and remaining `model_timeout_ms`.
- [x] 2.2 Wire the shared retry helper into both `crates/reason/src/model/openai.rs` and `crates/reason/src/model/generate_content.rs`.
- [x] 2.3 Configure non-zero default `max_retries` (e.g. `2`) in `crates/gateway/src/provider.rs` / `[runtime]` config.
- [x] 2.4 Add unit tests + fault-injection verification (`400` no retry; one-shot `429` and `503` succeed on retry) for both dialects.

## 3. P1 — Runtime Robustness: Receipts, Cache, Burst & Budget (QA-004, QA-005, QA-006)

- [x] 3.1 Replace silent `let _ = self.ingress.try_submit(...)` receipt/body-state drops in `crates/gateway/src/waist2.rs:1555,1681,1773,1794,1836` and log embedder degradation at `waist2.rs:1226`.
- [x] 3.2 Add bounded LRU + TTL eviction and persistence error logging to `idempotency_cache` (`waist2_body_state.json`) in `plugins/kit/src/runtime.rs:115,411-429`, preserving backward-compatible reads of existing cache files.
- [x] 3.3 Implement per-place in-flight wake serialization / burst coalescing so rapid messages on the same `place` do not launch parallel wakes or stale replies (`QA-004`).
- [x] 3.4 Seed `DailyBudgetTracker` from persisted current-day usage events in `hot.db` on startup (`crates/gateway/src/runtime.rs:699`) and meter schema-repair failed attempt #1 (`crates/gateway/src/provider.rs:874-875`) and title classification calls (`QA-006`).
- [x] 3.5 Add regression tests for burst serialization, cache eviction, receipt submission logging, and cross-restart daily token budget persistence.
- [x] 3.6 Upgrade `WakeCoordinator` to Level 1 + Level 2 multi-bubble batching: add `coalesced_triggers` to `ContextSections` / renderer / Valve checks so buffered bubbles render chronologically inside `[TRIGGER]` without deduping into `[RECALLED]`, add configurable sliding pre-wake debounce (`runtime.burst_debounce_ms = 2500`, `runtime.burst_max_wait_ms = 8000`, active on external chat places only), and add Level 1 + Level 2 regression tests.

## 4. P2 — Architecture Boundary Cleanup & CI Stability (QA-003, QA-007)

- [x] 4.1 *(Owner-gated protocol change)* Add generic capability flags to `CapabilityFlags` (`crates/protocol/src/facts.rs`) and remove hardcoded `"chat.speak"` / `"approval.prompt"` string matching from `crates/core/src/context.rs:328-358` and `crates/core/src/state/mod.rs:1777-1792`.
- [x] 4.2 Remove hardcoded `"wa"` / `"tg"` prefix mapping from `crates/gateway/src/governance/approvals.rs:79-86` and platform name table from `crates/gateway/src/capabilities.rs:28-38` in favor of `BodyRouter` ownership and plugin metadata.
- [x] 4.3 Stabilize flaky `r40_core_open_and_filtered_vector_index_scale_slos` (`crates/lab/tests/it/security_and_ablation.rs:1402`) in debug builds (run strict 5 ms SLO in release or adjust debug threshold) and verify 3× consecutive passes.

## 5. P3 — Embedder Config/Warmup & Docs Hygiene (QA-008, QA-009)

- [x] 5.1 Allow `[embed]` `endpoint_url` / `MONOAGENS_EMBED_ENDPOINT` without requiring `embed.model_path`.
- [x] 5.2 Add a single warmup inference pass to `lab/adapters/eval_helpers/embeddinggemma2_sidecar.py` before signaling readiness.
- [x] 5.3 Fix `docs/messaging-bodies.md` line 208 (`[sender, self]` -> `[sender_account_id, "soul"]`) and line 183 placeholder path.

## 6. Verification

- [x] 6.1 Run `cargo test --workspace`, `(cd plugins/whatsapp && cargo test)`, `cargo clippy --workspace -- -D warnings`, `cargo deny check`, and `monoagens-conformance body --level must` on `body-telegram` and `body-whatsapp`.
- [x] 6.2 Live verification in `~/Projects/monoagens-qa`: confirm `SELECT count(*) FROM event_vectors` > 0 after live percepts, paraphrase recall works without keyword overlap, one-shot `429`/`503` fault injection succeeds on retry, and 3-message Telegram burst produces serialized/coalesced replies without stale context.
