# Tasks

## 1. RBAC-First Valve Gating, Per-Turn Taint & Held Approval UX

- [x] 1.1 Fix sticky `context_turn_taint` in `crates/valve/src/valve.rs` (`pass1_context` computes per-turn taint from `snapshot.turn_taint` + `plan`) and make `pass1_action` honor `Some(RbacDecision::Allow)` without forcing taint/R2 holds (preserving Line-1, Line-2, `RbacDecision::Deny`, `RbacDecision::Hold`, and legacy `rbac_decision == None` behavior); verify with `cargo test -p monoagens-valve`.
- [x] 1.2 Auto-dispatch `approval.prompt` in `crates/gateway/src/runtime.rs` when Valve emits `ApprovalLogRecord::Held`, and in `crates/core/src/turn/actions.rs` only withhold `premature_speak_with_pending_tool` when at least one non-communicative tool act was actually dispatched (not when all tool acts were `Held`/`Refused`); verify with unit/integration tests in `monoagens-core` and `monoagens-gateway`.

## 2. End-to-End Attachment Plumbing (`blob/put`, `pdf-reader`, `workspace`) & `[RUNTIME]` Hygiene

- [x] 2.1 Wire `AttachmentStore` + `GatewayAttachmentBridge` (`blob/put` & `blob/get`) into `crates/cli/src/common.rs` (`boot_gateway_runtime`) and `crates/tui/src/runtime.rs` with 0600 local master-key persistence fallback; verify with `monoagens-cli` / `monoagens-gateway` tests.
- [x] 2.2 Add `blob_ref` support via Waist-2 `blob/get` (pure-`std` bidirectional stdio RPC bridge + `BlobResolver` callback) to `plugins/pdf-reader/src/{lib.rs,main.rs}` and advertise `blob_ref` in `pdf.index` schema/description; verify with `cargo test -p plugin-pdf-reader`.
- [x] 2.3 Return `abs_path` from `workspace.write` and `cwd` from `workspace.run` in `plugins/workspace/src/lib.rs`, and stop emitting historical `CoreSelfCard.degraded_capabilities` into `[RUNTIME]` in `crates/reason/src/render.rs` (only emit live `RuntimeRenderSnapshot.degraded_capabilities`); verify with `cargo test -p plugin-workspace -p monoagens-reason`.

## 3. Full Verification & QA Release Deploy

- [x] 3.1 Run `cargo test --workspace`, `(cd plugins/whatsapp && cargo test)`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, `dependency_boundary`, and pinned offline replay (`monoagens replay --mode pinned`), then rebuild `--release` binaries and restart `tmux qa:1`.
