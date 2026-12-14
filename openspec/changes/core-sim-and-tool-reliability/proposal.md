# Proposal: Core SIM SkillBook, Tool Artifact Spillover, and Tool Loop Brake

## Why

Long-horizon tool-using turns in `monoharness-core` and `monoharness-reason` currently suffer from three reliability gaps:
1. **No structured negative carry-over in `SkillBook`**: Contrastive lessons and procedures do not group repeated tool failures by normalized `root_cause` with both failed/rejected attempts and successful fixes, nor retrieve them on demand via language-agnostic hybrid recall.
2. **Lossy 4 KiB hard truncation on tool receipts**: `crates/core/src/turn/receipts.rs` discards everything past 4,096 bytes with no content-addressed spillover store or internal inspection capability.
3. **Unchecked tool-call loops**: Repeated identical tool calls and alternating `A -> B -> A -> B` ping-pong sequences within a turn/place can spin without a deterministic Core brake.

## What Changes

- **Runtime SIM-Style Skill Improvement (`crates/core/src/consolidation/skills.rs`, `context.rs`, `state/`, `turn/receipts.rs`, `turn/context_emit.rs`, `crates/reason/src/render.rs`)**:
  - Add `SimModelCondition`, `SimAttemptOutcome`, `SimAttemptRecord`, and `SimProblemEntry` to `SkillBook` with normalized `root_cause` merging, negative carry-over preservation, bounded caps (`MAX_SIM_ATTEMPTS_PER_PROBLEM = 12`, `MAX_SIM_PROBLEMS = 256`), `VisibleScope`-strict language-agnostic BM25 IDF + cosine similarity RRF retrieval (`Delta_NI = 0`), and atomic `hard_forget` scrubbing.
  - Record tool receipt failure and subsequent recovery outcomes into `SkillBook`, inject top-K relevant lessons into `ContextPlan`, and render `[SKILLS_SIM]` cleanly in English in `crates/reason/src/render.rs`.
- **Tool Output Artifact Spillover + Internal `artifact.read` (`crates/core/src/turn/receipts.rs`, `actions.rs`, `context_emit.rs`, `state/`)**:
  - Add bounded content-addressed `ReceiptArtifact` store (`blake3` hex, cap 64 entries, LRU eviction, max 256 KiB per artifact, `VisibleScope`-enforced, scrubbed on `hard_forget`).
  - Spill receipt texts > 4,096 bytes into `receipt_artifacts` and emit a deterministic head+tail summary (`<= 4,096` bytes) with pointer `[artifact:blake3:<16-hex> bytes=<N> lines=<L> truncated=<K> — call artifact.read(hash="<16-hex>", offset_line=1, limit_lines=120) to inspect]`.
  - Handle internal `artifact.read` directly in Core with `VisibleScope` enforcement and line-slice responses capped at 4,096 bytes.
- **Tool-Call Anti-Loop / Stall Detector (`crates/core/src/turn/actions.rs`, `state/`)**:
  - Track bounded per-place `recent_tool_fingerprints` (ring of 16 `(capability_id, blake3(args))`), cleared on non-automated human `Percept` in that place.
  - Trip `tool_loop_brake` on `>= 3` identical fingerprints or `A -> B -> A -> B` ping-pong (`len >= 4`), emitting a refused receipt (`reason_code = "tool_loop_brake"`), pushing an English recovery cue into `recent_receipt_cues`, and skipping external action dispatch.
- **Snapshot Version `17` (`crates/core/src/state/snapshot/`)**:
  - Bump `SNAPSHOT_VERSION = 17` while preserving strict backward-compatible decoding for `v15` and `v16`.

## Capabilities

### New Capabilities
- `core-sim-and-tool-reliability`: Runtime SIM-style `SkillBook` with negative carry-over and hybrid retrieval, content-addressed tool receipt artifact spillover with `VisibleScope`-enforced `artifact.read`, per-place tool-call loop brake, and `v15`/`v16`-compatible `v17` snapshots.

## Impact

- `crates/core`: `src/consolidation/{mod.rs,skills.rs}`, `src/context.rs`, `src/lib.rs`, `src/state/{mod.rs,apply_actions.rs,apply_governance.rs,apply_percept.rs,snapshot/{mod.rs,books.rs,tail.rs}}`, `src/turn/{actions.rs,context_emit.rs,receipts.rs}`, and integration tests.
- `crates/reason`: `src/render.rs` and `tests/it/render_tests.rs`.
- Disjoint from `crates/gateway`, `crates/lab`, `crates/tui`, and `../MonoDocs`.
