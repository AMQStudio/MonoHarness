# Tasks — `tui-reset-command`

## 1. OpenSpec

- [x] 1.1 proposal.md, design.md (coordinator-locked scope definitions), specs deltas (`interactive-tui`, `tui-overlay-and-input-core`), tasks.md.
- [x] 1.2 `openspec validate tui-reset-command --strict` passes before implementation edits.

## 2. Store + gateway API

- [x] 2.1 Store: actor inventory counts (hot + sealed shards) beside `hard_forget` in `crates/store/src/forget.rs`, with unit test (counts per actor, prior-loaded protection noted).
- [x] 2.2 Gateway admin: `memory.inventory` + `memory.forget` (server-side scope resolution from `people.list` data, typed-confirmation re-validation, single `hard_forget` call, report passthrough). Tests: per-person isolation (resetting A leaves B intact), wrong confirmation refused with zero deletions, yours==linked actors only.

## 3. TUI modal

- [x] 3.1 `/reset` slash command + `ResetModalState` + `OverlayId::ResetModal` reconcile/render (scopes, persons submenu, counts, typed confirm gating identical to gateway rule, local-chats lines per scope).
- [x] 3.2 Async inventory/person loads via existing action/runtime pattern (`gov_call`); success path clears local chats only for All/Your Data; offline modal disables scopes honestly.
- [x] 3.3 Tests: typed-confirm gating (mismatch stays inert), Esc/cancel zero-change incl. draft preservation, paste isolation, per-person local-chats-untouched path (mocked gateway responses).

## 4. Verification

- [x] 4.1 Store + gateway targeted tests pass; TUI tests match baselines (lib 112 + new; it baseline + new; same single pre-existing `settings_labels` failure).
- [x] 4.2 Clippy `-D warnings` clean for touched crates (store, gateway, tui).
- [x] 4.3 PTY smoke extension: `/reset` opens, scope list + counts render, Esc cancels with draft intact; then in the isolated smoke HOME complete a Your Data wipe (typed `YOUR DATA`) and capture cleared state. Keep all prior smoke assertions.
- [x] 4.4 `tui_attach` comparison: only known pre-existing autostart failure.
- [ ] 4.5 Commit `feat(tui): /reset command with memory scope confirmation window` (includes gateway/store API). No merge/push.
