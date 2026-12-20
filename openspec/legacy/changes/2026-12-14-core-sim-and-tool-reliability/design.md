# Design: Core SIM SkillBook, Tool Artifact Spillover, and Tool Loop Brake

## Architecture Decisions

### 1. Event-Sourced Projection & Replay Determinism
- `ReceiptArtifact` spillover entries are reconstructed deterministically inside `CoreState::apply_receipt_event` from `EventDetail::Receipt { reason_code, detail, .. }`, while `handle_receipt_input` stores the bounded `<= 4,096` byte head+pointer+tail summary in `EventRecord.payload` and preserves the full text in `EventDetail::Receipt.detail`.
- `SkillBook` SIM attempt records from tool failures and subsequent recoveries are similarly projected inside `CoreState::apply_receipt_event`, ensuring `replay_log` and `replay_from_checkpoint` match live execution.
- `recent_tool_fingerprints` and `receipt_artifacts` and `SkillBook::sim_problems` are persisted in `SNAPSHOT_VERSION = 17` while keeping `v15` and `v16` snapshot decoding backward-compatible with empty defaults.

### 2. Strict `VisibleScope` Non-Interference (`Delta_NI = 0`)
- `SkillBook::record_sim_attempt` merges only when BOTH normalized `root_cause` and `audience` match, preventing cross-audience data merging.
- `SkillBook::retrieve_relevant_sim_entries` filters entries by `VisibleScope::allows` BEFORE computing corpus BM25 IDF statistics, document frequencies, or RRF ranks.
- `artifact.read` checks `VisibleScope::allows(&artifact.audience, None, now)` and returns identical generic `"artifact_not_found"` refusals for missing and out-of-scope hashes.
- `CoreState::apply_hard_forget_event` scrubs matching `SimProblemEntry`/`SimAttemptRecord` records in `SkillBook::forget` and matching `ReceiptArtifact` entries in `receipt_artifacts`.

### 3. Language-Agnostic Lexical + Vector RRF
- Tokenization splits on `!char::is_alphanumeric` with Unicode `.to_lowercase()` and zero hardcoded stopword tables; corpus BM25 IDF naturally downweights frequent tokens across any language.
- Vector cosine similarity (`tagged` embedding match) and BM25 rank are fused with RRF (`k = 60`).

### 4. Per-Place Tool Loop Brake
- Fingerprints `(capability_id, blake3(args))` are tracked in a bounded ring of `16` per conversation place.
- Before dispatching a non-communicative external or read tool act (excluding `working_memory.update`), Core evaluates the candidate sequence `f = [window..., candidate]` and trips `tool_loop_brake` if `candidate` appears `>= 3` times OR `f.len() >= 4 && f[n-1] == f[n-3] && f[n-2] == f[n-4] && f[n-1] != f[n-2]`.
- Non-automated human `Percept` events clear `recent_tool_fingerprints` for that place.
