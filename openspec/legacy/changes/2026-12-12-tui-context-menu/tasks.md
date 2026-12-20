# Tasks — `tui-context-menu`

## 1. Preconditions

- [x] 1.1 Rebase worker branch onto `origin/main` (includes merge `63d382d7` and hover/animation fix `f5fba45e`); keep main's hover/animator fixes.
- [x] 1.2 Inventory existing per-chat actions: Delete via `conv_delete_chat` (conv.rs), Rename via `LocalChatStore::rename_chat` + `persist_chats` (config.rs/state.rs `/rename`); no other per-chat actions exist to reuse.

## 2. OpenSpec

- [x] 2.1 Create proposal.md, design.md, specs deltas (`interactive-tui`, `tui-mouse-and-scrolling`), and this tasks.md under `openspec/changes/tui-context-menu/`.
- [x] 2.2 `openspec validate tui-context-menu --strict` passes before code edits.
- [x] 2.3 Record baseline on main: `bash scripts/lowres-cargo.sh test -p monoharness-tui` (lib 112 passed; it 65 passed + 1 pre-existing `settings_labels::two_tier...` failure).

## 3. Implementation (crates/tui only)

- [x] 3.1 New `context_menu.rs`: `ChatContextMenu` state (Items/ConfirmDelete/EditTitle modes), pure `menu_rect` clamp + size/layout functions, palette-only rendering with HitMap rows, keyboard/mouse handling reusing `conv_delete_chat` and `rename_chat`+`persist_chats` (inline `TextInput` rename).
- [x] 3.2 Wire in: `OverlayId::ContextMenu` + reconcile entry; state field + constructor; right-click open in mouse dispatch (only with empty overlay stack, only on `hit.sidebar_chats` rows); menu-first key intercept; render-loop arm; widen `conv_delete_chat` to `pub(crate)`; tests in `mouse_hit_testing.rs`.

## 4. Verification

- [x] 4.1 New tests: right-click hit opens anchored/clamped menu (incl. bottom-right), outside-click/Esc dismiss changes nothing, delete cancel path deletes nothing, confirm path deletes via existing flow, hover suppressed + left-click unchanged.
- [x] 4.2 `bash scripts/lowres-cargo.sh test -p monoharness-tui` matches baseline exactly (lib 112 + new tests; it 65 + new tests and the same single pre-existing failure).
- [x] 4.3 `bash scripts/lowres-cargo.sh clippy -p monoharness-tui --all-targets -- -D warnings` clean.
- [x] 4.4 Extend `crates/tui/pty-artifacts/pty_smoke.py`: right-click chat row, menu capture, Delete, confirm capture, chat-gone capture; existing assertions still pass. Save captures in `crates/tui/pty-artifacts/`.
- [x] 4.5 `tui_attach` suite (`-p monoharness-cli --test tui_attach`, fake_plugin example built first): only the known pre-existing `plugin_autostarts...` failure remains.
- [ ] 4.6 Commits: `docs(openspec): propose tui-context-menu`, then `feat(tui): right-click context menu for chats`. No merge/push.

## 5. Amendments (keyboard parity)

- [x] 5.1 Shift+Up/Down sidebar-open chat switching with wrap-around in `visible_chats` display order; mirrors sidebar-click switch path, composer draft untouched.
- [x] 5.2 Shift+Delete (sidebar-open only) arms existing `delete_confirm` y/n flow; plain Delete never deletes; both confirms converge on `conv_delete_chat`.
- [x] 5.3 Tests: cycle/wrap/draft, Shift+Delete arm + n-cancel + y-delete, closed-sidebar and modal-open no-ops.
- [x] 5.4 PTY smoke phase: Ctrl+Left open, draft, Shift+Down wrap, Shift+Delete prompt, n keep, Shift+Delete + y, chat gone (captures 09-11).
