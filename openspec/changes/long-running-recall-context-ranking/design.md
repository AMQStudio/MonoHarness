# Design — long-running-recall-context-ranking

Target path: `openspec/changes/long-running-recall-context-ranking/design.md`

## Context (verified evidence only)

- `crates/core/src/config.rs`: `max_context_bytes=32_768`, `max_recalled_memories=16`, `recall_vector_top_k=40`, `recall_text_top_k=20`, `sleep_min_episodes=4`, `sleep_idle_ms=300_000`, `vector_fade_threshold=-3.29`; validation rejects zero bounds loudly.
- `crates/core/src/recall/engine.rs::run_recall` (lines ~185–497 as previously read): visible-id pre-filter excluding erased/superseded-under-`CurrentOnly`; vector candidates via `candidates_by_vector_visible(tag, values, vec_limit, visible_ids)`; text candidates via explicit query or partitioned text; bounded fallbacks only when store returns zero vectors; post-projection `VisibleScope` + place/time filters before ranking; `total_score = 0.35*B + 0.50*cos + 0.15*imp` with `r_map=0.0`; `classify_context_match(..., wake_place, wake_people, now, 24.0)` computed per item; comparator `is_current DESC, total DESC, event_id ASC` with `select_nth_unstable_by` + sort.
- `crates/core/src/turn/context_emit.rs`: passive wake sets `query.wake_place`, `query.wake_people`, `limit=max_recalled_memories`, `CurrentOnly`; `PLACE_TAIL_LIMIT=16` thread-aware tail; `enforce_context_budget` over `max_context_bytes`.
- Specs: `context-chronological-recall-and-hygiene` (bounded retrieval, paraphrase recall, anaphoric blending, model-authored `memory.recall` with `after_ms/before_ms/place/limit`, origin-place provenance); `slim-core-harness` (`RecallTimeMode`, gist centroids, fade guards, 3W threads `M=6`, trace-pinned replay, invariants #3/#7); `lab-memory-comparison` change (phase-0 offline groups done; live/head-to-head owner-gated).
- Coordinator impact: `run_recall` CRITICAL, 90+ transitive, six test files (`gate_recall_c3.rs`, `security_and_ablation.rs` named); graph contract pending. R1–R5 evidence (classify semantics, item persistence, thread availability, pinning assertions, budget eviction order) not yet fetched — see Open Questions. Nothing below assumes those answers.

## Goals / Non-Goals

Goals: hypothesis-test whether a bounded wake-context term improves long-horizon continuation ranking; preserve baseline exactly when wake context absent; keep `Δ_NI = 0`.

Non-goals: draining/deleting events (rejected — append-only preserved); rolling LLM summaries as new event kinds; vector-DB/external memory infra; `Store` port or `CoreConfig` codec changes; gist-slot/budget-eviction/gateway-dedup redesigns (deferred pending evidence); paid live Lab runs.

## Decisions

### 1. Bonus inside `total_score`, comparator untouched
Add `context_term ∈ [0, CAP]` to `total_score` only. Comparator, bounded selection, and `is_current` primacy stay byte-identical in behavior, so existing top-k equality guarantees (bounded vs full sort) still hold. CAP and per-variant weights are TBD in the evidence gate (starting hypothesis: total cap ≤0.15, i.e. below the 0.50 cosine weight — context breaks near-ties, never overrides strong semantic evidence). Rejected alternative: changing comparator to a context-first key — breaks the spec-pinned ordering contract and every pinning test for no proven benefit.

### 2. Gate on wake-context presence (baseline preservation)
Term is non-zero only when `query.wake_place` is present (passive wake path in `context_emit`). Explicit `memory.recall` queries without wake place score exactly as today. This bounds blast radius: model-authored recall semantics, `gate_recall_c3` explicit-query expectations, and lab security baselines should be unaffected except where they exercise passive wake ranking (to be enumerated in task 0.3).

### 3. Post-projection computation only
Context term computed strictly after the existing `VisibleScope` + erased + time-mode + place/time projection, from already-visible entries. Invisible items contribute nothing — not even a count or score (preserves `security_and_ablation` noninterference assertions). No new store queries; thread signal used only if already present on `MemoryEntry` in the loop (confirm Q3; if absent, place/people only — do not add fields in this slice).

### 4. Hypothesis framing + offline falsification
Ship is justified only if: new unit scenarios (design §Acceptance) pass AND coordinator-run `gate_recall_c3` + `security_and_ablation` pass with any ordering-expectation updates individually justified. Live LoCoMo/LongMemEval improvement, if claimed later, belongs to owner-gated `lab-memory-comparison` phase 0 — this change claims no benchmark gain.

### 5. Deferred co-gaps (evidence-gated, not in this slice)
(a) `enforce_context_budget` eviction order (recalled vs tail) — fetch before any budget claim. (b) Gateway `refresh_coalesced_plan` duplicate tail logic divergence. (c) Gist surfacing when passive cosine is weak. Each becomes its own change with its own impact analysis; bundling now would multiply the CRITICAL risk.

## Risks / Trade-offs

- [CRITICAL impact; graph contract unmet] → Gortex unavailable (stopped per user), so no graph detect/guards/contract evidence exists; coordinator cargo suites passed (tasks 4.1/4.2/4.3/4.4b), lab suite 6/6 after producer fix in `lab-trajectory-calibration-metrics`. Archive task (5.2) remains open pending separate approval; clippy rerun passed (lab change 5.3).
- [Calibration guess (weights/CAP) wrong] → cap keeps semantic dominance; unit scenario S1 uses equal B/cos/imp synthetics so only the term decides; lab offline suites are the regression net.
- [`RecalledItem` persistence] → resolved: no new fields added (only `total_score` value changes), so no serde/snapshot/MGEV compatibility impact; format invariant preserved.
- [Passive vs explicit divergence confuses model] → documented in ANCHOR-adjacent guidance only if existing tests demand; ordering change is deterministic and provenance headers (origin place) already render, so no new prompt surface in this slice.

## Migration Plan

Additive ranking change; rollback = zero the context term (single-site). No data migration. Artifacts validated strict; evidence gate resolved; implementation done natively; coordinator cargo/clippy evidence recorded in tasks. Archive only after remaining task-4 items clear (never archive with lab suite red or graph check unmet).

## Acceptance (summary; formal scenarios in delta spec)

- S1 equal-evidence same-place lifts above other-place (passive wake).
- S2 no `wake_place` ⇒ ordering identical to baseline formula.
- S3 maximal-context invisible-audience item still excluded (`Δ_NI = 0`).
- S4 equal `is_current`+`total` ⇒ `event_id ASC` unchanged.
- Coordinator-run: `gate_recall_c3` 9/9 green; `security_and_ablation` 6/6 green after `lab-trajectory-calibration-metrics` producer fix (tasks 4.2/4.4b); clippy workspace rerun passed (coordinator).

## Resolved questions + deferred co-gaps

- Q1 `classify_context_match` return type/variants + meaning of `24.0`; which variants map to which weights.
- Q2 `RecalledItem`/`RecallResult` persistence (serde only vs snapshot/MGEV); may we add fields?
- Q3 `MemoryEntry.thread_id` (and actor) availability inside ranking loop without new fields.
- Q4 Exact pinning assertions in `gate_recall_c3.rs` / `security_and_ablation.rs` + correct cargo test filters; engine unit-test location/names.
- Q5 `enforce_context_budget` eviction order (deferred co-gap check only).
- Q6 Gateway coalesced-plan tail divergence (deferred).
- Q7 Gist basis enum naming/storage (deferred; earlier `MemoryBasis::Gist` search returned 0 — inconclusive, do not assume).
- Q8 Should explicit recall with wake_place also get the term? Default: yes-by-presence (same code path); confirm no test pins otherwise.

## Evidence-gate resolutions (native inspection, 2026-12-12; Gortex stopped per user)

- Q1 resolved: `ContextMatchTag::{Exact, Partial{matched_place,matched_people,matched_time}, Remote, FamiliarOnly}` (`crates/core/src/recall/recollection.rs`); `classify_context_match` returns `FamiliarOnly` when unrecollected, `Exact` iff place+people+time (≤24h), else `Partial`/`Remote`. Weights adoption: Exact 0.15; Partial place 0.06 + people 0.04 + time 0.02 (max partial 0.10, so Exact strictly dominates); Remote/FamiliarOnly 0.
- Q2 resolved: no new fields. `RecalledItem` shape unchanged; only `total_score` value gains the term, so no serde/snapshot/MGEV compatibility impact. `familiarity` now derives from the augmented total (computed after context classification).
- Q3 resolved: `MemoryEntry` has no `thread_id` field. Slice uses place/people/time signals only; thread-aware tail behavior untouched.
- Q4 resolved: engine unit-test home is `crates/core/src/recall/engine.rs` `mod tests` (`make_entry` fixture). `gate_recall_c3.rs` asserts `context_match == FamiliarOnly` (field unchanged) and cosine isolation (unchanged); `security_and_ablation.rs` asserts membership/length/noninterference with `wake_place` set (projection unchanged, bonus post-projection). No existing assertions needed changes by construction (all engine unit queries are wake-absent ⇒ term 0); full-suite proof remains tasks 4.1–4.2.
- Q8 resolved: yes-by-presence — any query with `wake_place` set (passive or explicit) gets the term via the single ranking path; absent ⇒ baseline.
- Open-Q4 cargo filters for coordinator: `cargo test -p monoharness-core gate_recall_c3` / `cargo test -p monoharness-lab security_and_ablation` (test-target filters; confirm target selection at run time).

### 6. Remove artificial context ceiling (added requirement)

Pathway (verified): store payload → `RenderExtras::populate_payloads_from_store` (full text, envelope-unwrapped) → `render_segment` (full clone + spotlight escaping; no length truncation anywhere for user input). The sole artificial limit is `CoreConfig.max_context_bytes` (default 32_768, sole default site `crates/core/src/config.rs`) → `ContextSections.budget_bytes` (3 emit sites) → `enforce_context_budget` (evicts recalled → place_tail → working-set refs → passive commitments; never Slot-0, trigger/coalesced, fired/overdue commitments). Estimated bytes are approximate (recalled fixed 160B), reinforcing that 32KiB was never a safety bound.

Decision: default `usize::MAX`; format unchanged (`u64` codec + serde); validation (`> 0`) unchanged. Rejected: deleting the field (breaks MGEV/snapshot compat, a slim-core invariant) and raising to a larger finite constant (still artificial). Physical model window remains the real limit, enforced by the provider on request; the discovered `ctx_window` stays dynamic metadata. Overflow semantics: with a finite operator budget, a trigger larger than the whole budget still survives (never evicted; volatile sections drain first, drops recorded in `dropped_items`); with the default, nothing is evicted for size. Cache: static prefix contains no budget/place/token state, so byte-identity/digest stability across unrelated wakes is preserved by construction; provider cache hits depend on provider prefix caching and are not guaranteed here. Existing installs (verified): replay applies recorded config for recovery, then `open_core` appends `ConfigLoaded` and applies the passed current config when different (else syncs passed config), so ordinary restart under the new default adopts unlimited without migration; explicit finite operator config remains intentionally finite.

Overflow addendum (verified): no reliable preflight exists — `estimate_prompt_tokens` is `ceil(bytes/4)` heuristic (guide-only) and the discovered window is optional/cache-derived display metadata, so no byte-to-token guarantee is invented and no preflight rejection is added (a heuristic gate could falsely reject valid long input). Real overflow behavior: provider HTTP 400 (context-too-long) maps via `classify_http_status` to `ProviderFailureClass::InvalidOutput`, non-retryable (only param-strip compat steps retry), and surfaces as explicit `ModelCallFailure` carrying `HTTP 400: {raw_body}` (`make_failure`, all three dialects share the classifier); the gateway executor records outcome/diagnostics. The input itself was already record-first appended in full and remains replayable — failure is explicit at the provider boundary, never silent truncation in core/render. Known limitation: no dedicated split-input UX on overflow; remediation is operator-side (larger-window model or finite budget). Tests assert the offline-realable contract (full payload in store+plan+render, trigger survives finite overflow, prefix stable); live-provider rejection is not exercised offline.
