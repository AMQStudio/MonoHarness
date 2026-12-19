# core-sim-and-tool-reliability Specification

## Purpose

Defines Core's SIM-style SkillBook, hybrid skill retrieval, tool-output artifact spillover, per-place anti-loop stall detection, and snapshot compatibility.

## Requirements

### Requirement: Runtime SIM-Style SkillBook with Negative Carry-Over
`SkillBook` SHALL store `SimProblemEntry` records grouped by normalized `root_cause` and `audience`, preserving both successful (`accepted: true`) and failed/rejected (`accepted: false`) `SimAttemptRecord` entries up to `MAX_SIM_ATTEMPTS_PER_PROBLEM = 12` and `MAX_SIM_PROBLEMS = 256`. `SkillBook::forget` SHALL scrub matching SIM entries atomically on `hard_forget`.

#### Scenario: Merging by normalized root_cause preserves negative carry-over and scrubs on hard_forget
- **WHEN** failed and successful attempts with equivalent normalized `root_cause` and matching `audience` are recorded into `SkillBook`
- **THEN** they merge into a single `SimProblemEntry` retaining both negative carry-over and accepted fixes within bounded caps, and `SkillBook::forget` removes matching entries atomically

### Requirement: Language-Agnostic Hybrid SIM Retrieval and Prompt Injection
`SkillBook::retrieve_relevant_sim_entries` SHALL rank entries permitted by `VisibleScope` using language-agnostic corpus BM25 IDF + cosine similarity RRF strictly post-`VisibleScope` (`Δ_NI = 0`). Retrieved SIM lessons (including negative carry-over warnings) SHALL be injected into `ContextPlan` and rendered cleanly in English in `render` in `monoharness-reason`.

#### Scenario: Hybrid SIM retrieval respects VisibleScope without cross-audience leakage
- **WHEN** `retrieve_relevant_sim_entries` runs for a `VisibleScope` over a `SkillBook` containing both visible and invisible-audience entries
- **THEN** invisible entries are excluded before BM25 IDF and RRF ranking (`Δ_NI = 0`) and never appear in results

### Requirement: Tool Output Artifact Spillover and Internal `artifact.read`
When a tool receipt text exceeds `4,096` bytes, Core SHALL store the content in bounded content-addressed `CoreState::receipt_artifacts` (cap `64` LRU, max `256 KiB`, `hard_forget`-scrubbed) and emit a head+tail summary (`<= 4,096` bytes) with `[artifact:blake3:<16-hex> bytes=<N> lines=<L> truncated=<K> — call artifact.read(hash="<16-hex>", offset_line=1, limit_lines=120) to inspect]`. Core SHALL handle `artifact.read` internally with `VisibleScope` checks and `<= 4,096`-byte line slicing.

#### Scenario: Large receipt spills over and `artifact.read` slices within VisibleScope
- **WHEN** a tool receipt exceeds `4,096` bytes and the model invokes `artifact.read` with the emitted 16-hex hash and line window
- **THEN** the receipt payload carries the head+tail summary and pointer, an authorized `artifact.read` returns the requested line slice within `4,096` bytes, and an out-of-scope `artifact.read` refuses without revealing the artifact

### Requirement: Per-Place Tool-Call Anti-Loop and Stall Detector
Core SHALL track a ring of `16` recent `(capability_id, blake3(args))` fingerprints per place, cleared on non-automated human `Percept`. Before dispatching non-communicative `ThoughtAct::Act`, Core SHALL trip `tool_loop_brake` on `>= 3` identical fingerprints or `A -> B -> A -> B` ping-pong (`len >= 4`), emitting a refused receipt (`reason_code = "tool_loop_brake"`), pushing an English recovery cue to `recent_receipt_cues`, and skipping external dispatch.

#### Scenario: Identical and ping-pong tool loops trip brake and reset on human percept
- **WHEN** a non-communicative tool call repeats identically `>= 3` times or alternates `A -> B -> A -> B` without an intervening human percept
- **THEN** Core refuses with `reason_code = "tool_loop_brake"`, records a recovery cue in `recent_receipt_cues`, skips `Effect::Dispatch`, and resets the place window on the next non-automated human `Percept`

### Requirement: Snapshot Version 17 with Backward-Compatible v15/v16 Decoding
`CoreState` snapshot serialization SHALL bump `SNAPSHOT_VERSION` to `17` to persist SIM `SkillBook` entries, `receipt_artifacts`, and `recent_tool_fingerprints` while decoding `v15` and `v16` snapshots cleanly with empty defaults for new fields.

#### Scenario: v16 snapshot decodes cleanly into v17 CoreState
- **WHEN** a `v16` snapshot payload is decoded by `CoreState::decode_snapshot`
- **THEN** decoding succeeds with all existing fields intact and new `v17` fields initialized empty, and re-encoding produces a valid `v17` snapshot
