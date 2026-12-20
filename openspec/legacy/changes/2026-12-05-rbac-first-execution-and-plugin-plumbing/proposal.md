# Proposal: RBAC-First Tool Execution & End-to-End Plugin Plumbing

## Why

Live WhatsApp/Telegram QA immediately surfaced four practical friction bugs:
1. **Redundant taint/R2 holds override RBAC:** Even when RBAC explicitly grants `Allow` to `owner` (or a registered `member` with `approval = "yolo"`), `Valve` still forced `Hold` on normal sandboxed tools (`workspace.write`, `workspace.run`) whenever an external chat percept carried `Taint::Untrusted` — AND `context_turn_taint` leaked permanently across turns. Worse, when Valve held an action, Gateway never auto-dispatched `approval.prompt` and Core withheld `chat.speak` silently.
2. **Attachments (`blob/put`/`blob/get`) were never wired in `monoagens serve` or TUI:** Uploading a 440 KB PDF from WhatsApp failed with `"blob/put capability is not wired in this Gateway"`, and `plugin-pdf-reader` did not yet resolve `blob_ref` handles via `blob/get`.
3. **Workspace files could not be handed off cleanly to `chat.send_media`:** `workspace.write` and `workspace.run` did not return absolute sandbox paths (`abs_path` / `cwd`), so the model did not know the exact path to send generated files (such as Python-generated PDFs) back over WhatsApp/Telegram.
4. **Historical `degraded_capabilities` caused permanent self-censorship:** Surfacing historical Beta reliability flags from `CoreSelfCard.degraded_capabilities` in `[RUNTIME]` caused the model to treat live plugins (such as `web.search` after one old `ERR_INVALID_PAYLOAD`) as offline and refuse to call them.

## What Changes

- Make `Valve` RBAC-first when `rbac` is configured: honor `RbacDecision::Allow` without spurious taint/R2 holds (while always preserving Line-1 non-owner `identity_changing` refusal, Line-2 cross-audience refusal, and `RbacDecision::Deny` / `RbacDecision::Hold`), and reset `context_turn_taint` cleanly per wake.
- Auto-dispatch `approval.prompt` from Gateway when Valve holds an action, and avoid withholding `chat.speak` in Core when no non-communicative tool act was actually dispatched.
- Wire `AttachmentStore` + `GatewayAttachmentBridge` (`blob/put` & `blob/get`) into `monoagens serve` and TUI runtimes.
- Add `blob_ref` resolution via Waist-2 `blob/get` to `plugin-pdf-reader` (`pdf.index`).
- Return `abs_path` from `workspace.write` and `cwd` from `workspace.run` in `plugin-workspace`.
- Emit `degraded_capabilities` in `[RUNTIME]` strictly from live runtime status (`RuntimeRenderSnapshot.degraded_capabilities`), never from historical `CoreSelfCard` error counts.

## Capabilities

### Modified Capabilities
- `unified-plugins-rbac-approvals`: RBAC-first action gating without spurious taint/R2 overrides, per-turn taint evaluation, automatic `approval.prompt` dispatch on `Held` actions, and non-silent `Held` batch handling.
- `gateway-multi-body-daemon`: Default `AttachmentStore` (`blob/put` & `blob/get`) wiring in `monoagens serve` and TUI, `blob_ref` support in `plugin-pdf-reader`, and `abs_path`/`cwd` output in `plugin-workspace`.
- `context-chronological-recall-and-hygiene`: Live-only `degraded_capabilities` reporting in `[RUNTIME]` to prevent permanent self-censorship from old historical errors.

## Impact

- Crates modified: `crates/valve`, `crates/core`, `crates/reason`, `crates/gateway`, `crates/cli`, `crates/tui`, `plugins/pdf-reader`, `plugins/workspace`.
- Zero changes to `ARCHITECTURE.md` or `crates/protocol`.
- Preserves all legacy non-RBAC Valve TCK behaviors when `config.rbac` is `None`.
