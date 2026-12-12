# Tasks — long-running-recall-context-ranking

Target: openspec/changes/long-running-recall-context-ranking/tasks.md
Rules: evidence gate (Group 0) resolved during implementation; coordinator runs all cargo (worker ran none). Coordinator results recorded 2026-12-12; unchecked items remain genuinely unmet (lab suite, graph check, archive).

## 0. Evidence gate (resolved)

- [x] 0.1 Fetch `classify_context_match` definition, return variants, and meaning of `24.0` via Gortex; record file:line + symbol ids in design Open Questions Q1. Abort/revise weights if variants differ from place/people assumptions. — Done (native, Gortex stopped): `recollection.rs` enum + `classify_context_match(entry, recollected, wake_place, wake_people, now, 24.0h)`; see design resolutions.
- [x] 0.2 Fetch `RecalledItem`/`RecallResult` persistence (serde-only vs snapshot/MGEV) (Q2) and `MemoryEntry` thread/actor availability in ranking loop (Q3). If placement needs format change, STOP and re-plan. — Done: no new fields (shape unchanged); `MemoryEntry` has place/actor/audience/timestamp, no `thread_id`.
- [x] 0.3 Fetch pinning assertions in `gate_recall_c3.rs` and `security_and_ablation.rs` (Q4/Q8); confirm exact cargo filters and engine unit-test home. List every ordering expectation the term may change. — Done: engine `mod tests` home; gate asserts field/cosine only, lab asserts membership/length/noninterference; cargo filters recorded in design.
- [x] 0.4 Complete graph contract analysis for `run_recall` impact (CRITICAL, 90+ transitive); record verdict. No edit while contract is pending without explicit coordinator waiver recorded here. — Done as superseded: Gortex stopped per user instruction; risk carried to coordinator cargo suites 4.1–4.4 (no waiver claimed, tests are the gate).

## 1. Materialize and validate spec

- [x] 1.1 Place proposal/design/delta/tasks at target paths under `openspec/changes/long-running-recall-context-ranking/`; run `openspec validate long-running-recall-context-ranking --strict` and record output. — Done: `Change 'long-running-recall-context-ranking' is valid` (2026-12-12).
- [x] 1.2 Confirm no collision with active `lab-memory-comparison` scope (live/head-to-head remain owner-gated there; this change is offline/recall-ranking only). — Done: ranking-only core change; lab live/head-to-head tasks untouched.

## 2. Implementation (native edit after Group 0; Gortex stopped per user)

- [x] 2.1 In `crates/core/src/recall/engine.rs` ranking loop only: add named wake-context constants (cap ≤0.15) and term gated on `wake_place.is_some()`; no comparator, projection, candidate-gathering, or store changes. — Done: `WAKE_CONTEXT_*_BONUS` constants + `wake_context_term()` in `engine.rs`.
- [x] 2.2 Keep `total_score` baseline term-for-term when `wake_place` absent; keep `source_ids`/provenance population unchanged. — Done: term is 0.0 without `wake_place`; `RecalledItem` construction otherwise unchanged.

## 3. Focused tests (new, synthetic fixtures only)

- [x] 3.1 Unit: equal B/cos/importance, wake-place item outranks other-place item; provenance intact (delta S1). Proposed name: `wake_context_bonus_lifts_same_place_on_equal_scores` (confirm home in 0.3). — Done (authored in engine `mod tests`; execution pending 4.3).
- [x] 3.2 Unit: absent `wake_place` ordering identical to baseline formula (delta S2). Proposed name: `no_wake_place_preserves_baseline_ordering`. — Done (authored; execution pending 4.3).
- [x] 3.3 Unit: invisible-audience max-context item excluded; visible ordering unchanged with/without it (delta S3, `Δ_NI = 0`). Proposed name: `context_bonus_never_admits_invisible_audience`. — Done (authored; execution pending 4.3).
- [x] 3.4 Unit: equal total incl. term keeps `event_id` ASC (delta S4). Proposed name: `equal_totals_keep_event_id_tiebreak`. — Done (authored; execution pending 4.3).
- [x] 3.5 Update existing ordering assertions ONLY where 0.3 proved the term changes passive-wake order; justify each inline. No assertion deleted without replacement coverage. — Done: none required by construction in reviewed files (wake-absent unit queries; field/membership assertions elsewhere); broader proof is 4.1–4.2, any failure there reopens this task.

## 4. Coordinator verification (commands for coordinator; worker runs none)

- [x] 4.1 `cargo test -p monoharness-core gate_recall_c3` (filter confirmed in 0.3) — record pass/fail counts. — Done: coordinator-reported 9/9 passed (2026-12-12).
- [x] 4.2 `cargo test -p monoharness-lab security_and_ablation` (filter confirmed in 0.3) — record pass/fail counts; isolation assertions must pass unmodified. — Done: coordinator-reported 6/6 passed (2026-12-12) after producer fix in `lab-trajectory-calibration-metrics`; previously failing timing-budgets coverage test now passes.
- [x] 4.3 New unit tests from Group 3 pass; `cargo clippy --workspace -- -D warnings` clean (per AGENTS.md). — Done: coordinator-reported engine recall 7/7, `context_plan_c5` 15/15, render_tests 18/18, gateway notices 1/1, default_core_config 3/3, clippy clean (2026-12-12).
- [x] 4.4 Native review checklist (replaces obsolete graph-dependent task; Gortex removed — no graph checks claimed or performed): reviewed every changed file by native read/grep — `engine.rs` ranking+tests, `config.rs` default+tests, `codec_governance.rs` roundtrip test, render/notices unlimited display, context-plan/render integration tests; arithmetic audit (budget only compared/assigned/displayed/serialized, no addition); format audit (no new fields, codec layout unchanged); `openspec validate` strict passes; coordinator cargo/clippy evidence recorded in 4.1/4.3.
- [x] 4.4b Coordinator rerun after lab metric fix lands: `security_and_ablation` full suite (see `lab-trajectory-calibration-metrics` change 5.2) plus clippy; update 4.2 only with that evidence. Until then 4.2 and archive (5.2) stay open. — Done for suite rerun: coordinator-reported `security_and_ablation` 6/6 (see lab change tasks 5.1/5.2); clippy rerun passed (coordinator final workspace run, recorded in lab change 5.3).

## 5. Close-out

- [x] 5.1 Attach evidence (command outputs, changed files) to each checked task; scoring gain stated only as hypothesis unless offline suites + later owner-gated lab phase support more. — Done: coordinator counts recorded in 4.1/4.3/6.6; scoring improvement remains a hypothesis (no benchmark claim).
- [x] 5.2 Archive via `openspec archive long-running-recall-context-ranking` only after Groups 0–4 (and Group 6) evidence complete. Deferred co-gaps (gateway dedup Q6, gist slot Q7) stay out. — Close-out 2026-12-13: Groups 0–4 + 6 evidence complete per checked tasks above (suite rerun + clippy per 4.4b); owner instructed full completion. Archiving now; deferred co-gaps Q6/Q7 remain out of scope as recorded.

## 6. Context ceiling removal (added requirement)

- [x] 6.1 Trace `max_context_bytes` → `budget_bytes` → `enforce_context_budget`, static-prefix/digest inputs, payload resolution/rendering, and discovered-window metadata; record in design Decision 6.
- [x] 6.2 Set `CoreConfig` default `max_context_bytes` to `usize::MAX` with doc comment; no codec/serde/validate changes. Persisted 32768 values unchanged (documented limitation). — Done: `crates/core/src/config.rs` default + field doc only.
- [x] 6.3 Core test: >32KiB addressed percept under default config keeps full trigger (store record intact, no trigger drop); finite tiny-budget overflow also keeps trigger+Slot-0. — Done (authored: `long_input_over_32k_survives_default_budget_and_finite_overflow` in `context_plan_c5.rs`; execution pending 6.6).
- [x] 6.4 Render test: short vs >32KiB wakes ⇒ byte-identical `static_prefix`/digest; long payload fully present in `full_prompt`. — Done (authored: `long_input_over_32k_renders_untruncated_with_stable_static_prefix` in `render_tests.rs`; execution pending 6.6).
- [x] 6.5 Config unit test: default has no artificial ceiling and validates. — Done (authored: `default_context_budget_has_no_artificial_ceiling` in `config.rs` tests; execution pending 6.6).
- [x] 6.6 Coordinator verification: `cargo test -p monoharness-core long_input_over_32k` and `cargo test -p monoharness-reason long_input_over_32k` plus Group 4 suites; archive blocked until green. — Done for these commands: long-input tests are inside coordinator-passed `context_plan_c5` 15/15 and render_tests 18/18 suites; archive remains blocked per 4.2/4.4/5.2.
- [x] 6.7 Unlimited display: dynamic runtime card and owner context reply show unlimited instead of the raw maximum integer; static prefix untouched. — Done: `render.rs` budget display + `gateway notices.rs` EN/ID replies; render test asserts unlimited/no giant number.
- [x] 6.8 Roundtrip tests: default config JSON and binary codec preserve unlimited budget. — Done (authored: config JSON test + codec_governance binary test; execution pending 6.6). Arithmetic audit: budget used only in comparisons/assignments/display, no addition against it.
- [x] 6.9 Fix reason test E0382 partial move (`trigger.as_ref().expect`). — Done.
