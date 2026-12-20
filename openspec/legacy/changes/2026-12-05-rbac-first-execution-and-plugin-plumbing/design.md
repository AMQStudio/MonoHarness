# Design: RBAC-First Tool Execution & End-to-End Plugin Plumbing

## Context

MonoAgens already implements RBAC (`RbacConfig` with `allow`, `deny`, `approval = "yolo" | "default" | "strict"`), per-actor workspace sandboxes, `AttachmentStore` (`blob/put`/`blob/get`), and `BodyRouter::dispatch_approval_prompt`. The goal is to remove redundant gating friction and connect existing components cleanly without adding new abstractions.

## Decisions

### 1. RBAC-First Valve Gating & Per-Turn Taint Isolation
- In `crates/valve/src/valve.rs`:
  - In `pass1_context`, compute `context_turn_taint` strictly from `evaluate_context_turn_taint(self.snapshot.turn_taint, plan)` rather than compounding stale `self.context_turn_taint` from previous turns.
  - In `pass1_action`, always enforce hard safety boundaries (`Line 1` non-owner `identity_changing`, `Line 2` unauthorized cross-audience, `RbacDecision::Deny`).
  - When `rbac_decision` is `Some(RbacDecision::Allow)`: honor RBAC directly — skip taint-escalation holds and unconditional `tier >= R2` holds so owners and explicitly permitted roles (`approval = "yolo"` or permitted non-strict tools) execute autonomously without stalling when the owner is offline.
  - When `rbac_decision` is `Some(RbacDecision::Hold { .. })`: hold via `PendingApproval` as configured.
  - When `rbac_decision` is `None` (legacy non-RBAC tests/deployments): retain exact existing taint & `RiskTier::R2` gating unchanged.

### 2. Automatic `approval.prompt` Dispatch & Non-Silent `Held` Handling
- In `crates/gateway/src/runtime.rs` (`persist_door_approval_events`): whenever Valve emits `ApprovalLogRecord::Held`, dispatch `ApprovalPromptPayload` via `ctx.router.dispatch_approval_prompt(...)` to the active place (preferring the triggering place if its adapter declares `approval.prompt`) so owners receive actionable prompts instead of silence.
- In `crates/core/src/turn/actions.rs`: track whether any non-communicative tool act in the batch was actually dispatched (`DoorDecision::Allow` / `Strip`). Only withhold communicative acts (`premature_speak_with_pending_tool`) when at least one tool act was dispatched and is awaiting execution; if all tool acts were `Held` or `Refused`, do not silently suppress the model's reply.

### 3. Attachment Custody Wiring (`blob/put` & `blob/get`) & `plugin-pdf-reader` `blob_ref`
- In `crates/cli/src/common.rs` (`boot_gateway_runtime`) and `crates/tui/src/runtime.rs`: open `AttachmentStore::open(store_dir.join("attachments"), master_key)` (resolving `MONOAGENS_ATTACHMENT_MASTER_KEY` / `secrets.toml` `attachment_master_key`, or persisting a random 32-byte key in `<store_dir>/attachments/.master.key` with mode `0600`) and wire `GatewayAttachmentBridge` into `GatewaySeams.attachments`.
- In `plugins/pdf-reader`: add an optional `BlobResolver` callback on `PdfReaderBody` and a tiny pure-`std` bidirectional NDJSON stdio bridge in `plugins/pdf-reader/src/main.rs` so `pdf.index` accepts `"blob_ref"` (fetching and SHA-256-verifying bytes via Waist-2 `blob/get`) alongside `"path"` and `"bytes_base64"`.

### 4. Workspace Sandbox Paths & Live-Only `degraded_capabilities`
- In `plugins/workspace/src/lib.rs`: include `"abs_path"` in `workspace.write` responses and `"cwd"` in `workspace.run` responses, and note in `workspace.run` description that created files in `cwd` can be sent via `chat.send_media`.
- In `crates/reason/src/render.rs`: render `degraded_capabilities` in `[RUNTIME]` strictly from `RuntimeRenderSnapshot.degraded_capabilities` (live disconnected/degraded status) rather than historical `CoreSelfCard.degraded_capabilities`, eliminating permanent self-censorship after old one-off errors.
