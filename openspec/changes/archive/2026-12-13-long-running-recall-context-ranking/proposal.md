# Proposal — long-running-recall-context-ranking

Target path (coordinator to materialize): `openspec/changes/long-running-recall-context-ranking/proposal.md`

## Why

Long-running (multi-day, multi-topic) turns rely on passive recall to surface older visible facts inside a fixed 32 KiB context budget (`CoreConfig.max_context_bytes = 32_768`, `max_recalled_memories = 16`, vector top-k 40 / text top-k 20 — verified in `crates/core/src/config.rs`). The deep-research report frames this as "no retrieval, drain old events"; both claims are wrong against current code and must not drive design:

- Retrieval already exists and is auditable: hybrid vector ∪ text recall with pre-ranking `VisibleScope` projection, bounded candidate gathering, and bounded top-k selection (`crates/core/src/recall/engine.rs::run_recall`; spec `context-chronological-recall-and-hygiene`).
- Source events are append-only in the segmented store (`hot.db`, MGEV + snapshot replay per `slim-core-harness`); sleep consolidation seals gists and supersedes, and fade releases vectors under caps — none of it drains source records. Hard-forget tombstone semantics are separate and unchanged here.
- Context assembly already combines thread-aware `[PLACE_TAIL]` (limit 16), working set, commitments, and `[RECALLED]`, with budget enforcement tested over 1,000+ events.

Verified gap (hypothesis, pending evidence gate): in `run_recall`, `total_score = 0.35*B + 0.50*cos + 0.15*importance`, while `classify_context_match(entry, recollected, wake_place, wake_people, now, 24.0)` is computed and stored on each `RecalledItem` but does not enter `total_score`. The wake path already sets `wake_place`/`wake_people` (`crates/core/src/turn/context_emit.rs`). Hypothesis: on long horizons, a semantically similar fact from an unrelated place/thread can outrank the same-thread fact the current turn continues. Adding a small bounded wake-context term may improve continuation relevance without new storage.

Coordinator impact analysis rates `run_recall` CRITICAL (90+ transitive affected; six test files including core `gate_recall_c3.rs` and lab `security_and_ablation.rs`; contract analysis pending). This change therefore favors baseline preservation: no bonus when no wake context is present, comparator unchanged, isolation unchanged. The scoring improvement is a hypothesis to be falsified by the named tests and existing offline suites — not a claimed validated gain.

## What Changes

- Add a bounded wake-context term inside `total_score` for passive wake recall only (when `wake_place` is present), derived from the existing context-match classification after `VisibleScope` projection. Explicit model-authored recall without wake context keeps the baseline ordering exactly.
- Preserve: append-only source events, `is_current DESC, total_score DESC, event_id ASC` comparator, bounded `select_nth_unstable_by` selection, `RecallTimeMode`, faded/erased handling, `recalled` vs `cited` separation, provenance (`source_ids`, origin `place`).
- No new infrastructure (no vector DB, no external memory service), no `Store` port change in this slice, no `ARCHITECTURE.md` change. Out of scope: gist surfacing slot, budget-eviction reordering, gateway coalesced-plan dedup — each needs evidence not yet fetched (see design open questions).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `context-chronological-recall-and-hygiene`: bounded top-k ranking gains the wake-context term; new requirement pins isolation, baseline-when-absent, and tie-breaking.

## Impact

- Code: `crates/core/src/recall/engine.rs` ranking only (plus its unit tests). Evidence gate resolved natively (design resolutions): classify variants, no-new-fields persistence, place/people/time signals only (no `thread_id` on `MemoryEntry`), pinning-test styles reviewed.
- Tests: new focused unit scenarios (same-place lift, baseline-when-absent, invisible-audience exclusion, tie-break) plus coordinator-run existing suites `gate_recall_c3` and `security_and_ablation`.
- Evaluation: offline suites only in this change. Live phase-0 / head-to-head remain owner-gated under `lab-memory-comparison` (tasks 4–5 unchanged); no paid Lab run authorized here.
- Compatibility: ranking-only change; no event/snapshot format change expected (verify `RecalledItem` serde persistence in evidence gate — if persisted, additive `#[serde(default)]` only).

## Added requirement: remove artificial 32KB context ceiling

`CoreConfig.max_context_bytes` defaults to 32_768 and feeds `budget_bytes` in all three context-emit paths; `enforce_context_budget` then evicts volatile sections (never Slot-0/trigger) above it. This is an artificial ceiling unrelated to any model window: the discovered physical window (`ModelInfo.context_length` → `RuntimeRenderSnapshot.model_context_window`) is display/timing metadata in dynamic `[RUNTIME]`, and oversize requests fail at the provider. Change: default becomes `usize::MAX` (no artificial ceiling; binary codec already stores `u64`, serde handles it, no format change). Finite operator-set budgets keep working as eviction budgets. Static prefix/digest are budget-independent by construction (Slot-0 + static caps + optional guide only) and stay byte-identical; no cache-hit guarantee is claimed (provider-dependent). Existing installs: replay applies the recorded config for recovery, then `open_core` appends `ConfigLoaded` and applies the passed current config when different (else syncs; `crates/core/src/turn/open.rs`, replay in `crates/core/src/replay.rs`), so an ordinary restart under the new default adopts unlimited; an explicit finite config (e.g. JSON 32768) remains intentionally finite. Coordinator-verified: prior-loaded integration suite 5/5 including restart config and checkpoint replay.
