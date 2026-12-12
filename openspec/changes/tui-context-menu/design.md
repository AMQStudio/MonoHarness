# Design: `tui-context-menu`

## Context

After the a3s-tui migration (merged, plus `f5fba45e` hover-tracking and
300 ms EaseInOut animation fixes on main), the sidebar renders chat rows
into `hit.sidebar_chats` (ventured in `render_sidebar`). Mouse dispatch in
`handle_mouse_event` (state.rs) routes by overlay top, then scrollbar
drags, wheel, and left-clicks. Keyboard dispatch flows through the single
`OverlayStack`/`FocusScope` machinery: `reconcile_overlay_stack` derives
stack entries from state fields, modal tops consume keys first, and
`has_open_overlay()` suppresses sidebar hover reveal in
`sidebar_anim::compute_layout`.

Existing per-chat actions (inventoried before designing):

| Action | Existing path | Notes |
|---|---|---|
| Delete chat | `conv_delete_chat(id)` (conv.rs) over `LocalChatStore::delete_chat` (config.rs) | Persistence via `persist_chats`, timeline removal, active-chat fallback, last-chat *clear* fallback with toast. Slash `/delete` pre-confirms via `conv.delete_confirm` + y/n keys, then calls the same fn. |
| Rename chat | `LocalChatStore::rename_chat(id, title)` (config.rs) + `persist_chats` + toast (state.rs `/rename`) | Sets `title_locked`. Slash form acts on the active chat only; no inline title-edit UI exists yet. |

## Goals / Non-Goals

**Goals:** right-click menu on sidebar chat rows reusing exactly those two
flows; anchored/clamped popup; two-step delete confirm; full keyboard and
mouse operation; zero disturbance to sidebar animation, hover reveal,
left-click selection, scrollbar drags, or hyperlinks.

**Non-Goals:** menus for plugins/actors/messages; any new action semantics;
changing slash flows; changes outside `crates/tui`.

## Decisions

### D1. Menu state lives in a new `context_menu.rs`, registered as an overlay

`ChatContextMenu { chat_id, title, anchor: (u16, u16), selected: usize,
mode, editor: Option<TextInput> }` stored as
`TuiAppState.context_menu: Option<ChatContextMenu>`, following the
LogView/CatalogUi state-struct pattern. A new `OverlayId::ContextMenu` is
added to the enum, reconciled like every other overlay
(`blocks_chat: true`, `dim_backdrop: false`, `sub_input_active` while
renaming). This buys, for free and consistently with existing specs:
hover-reveal suppression (`has_open_overlay`), modal mouse isolation
shape, focus-scope derivation, and render-order-last popups. The render
loop gains one arm that draws the menu after underlying overlays; it does
not set `modal_rect`, so tachyonfx effect area stays the main pane.

### D2. Geometry is a pure function of (anchor, content size, viewport)

`menu_rect(anchor, size, viewport)` clamps the popup fully inside the
viewport: `x = min(anchor.x, right - width)`,
`y = min(anchor.y, bottom - height)` (saturating for tiny viewports,
minimum visible 8x4). Near right/bottom edges this flips the popup back
inside instead of overflowing. Width derives from the longest content
line (title/confirm text or item labels) + padding, clamped to
`[18, 40]`; height from mode line count + 2 border rows. The same pure
function serves render and mouse hit-testing, so item rects never depend
on stored render output.

### D3. Modes: Items, ConfirmDelete, EditTitle

- **Items:** [Rename chat, Delete chat]; selection starts at Rename
  (index 0). Up/Down move (clamped), Enter/click activates, Esc closes.
- **ConfirmDelete:** header `Delete "TITLE"?`, items [Delete, Cancel],
  selection starts at **Cancel** (safe default: a stray Enter cannot
  delete). Enter/click on Delete executes `conv_delete_chat(chat_id)`
  verbatim — including its last-chat clear fallback and toast — and
  closes. Cancel/Esc/outside-click closes with no side effects.
- **EditTitle:** choosing Rename swaps the item list for the shared
  `TextInput` prefilled with the current title (cursor at end). Enter
  commits via `rename_chat` + `persist_chats` + the same toast text as
  `/rename`, only when the trimmed value is non-empty; empty or unchanged
  values just close. Esc returns to Items mode (edit cancelled, menu
  stays); Esc in Items/ConfirmDelete closes the menu.

### D4. Input routing: menu intercepts first, everything else unchanged

- **Mouse:** in `handle_mouse_event`, after existing hover tracking and
  before scrollbar/overlay-top dispatch: if a menu is open, it consumes
  the event — `Moved` updates `selected` from item rects, left `Down`
  activates the clicked item or dismisses when outside, right `Down`
  outside or anywhere re-anchors is **not** supported (outside dismisses,
  inside is swallowed), wheel dismisses. If no menu is open, a right
  `Down` whose point hits `hit.sidebar_chats` opens the menu — but only
  when the effective overlay stack is empty, so modals keep sole pointer
  ownership. All other events fall through to the existing dispatch
  untouched (left-click selection, scrollbar drags, hyperlinks).
- **Keyboard:** intercepted at the top of the key handler when a menu is
  open (before conv/global/composer routing), mirroring how Help/Palette
  own keys. Dismissal performs no focus mutation: there is no focus state
  to restore because the composer routing was only overlaid, never
  reassigned — typing after dismissal lands in the composer exactly as
  before.
- **Hover/animation:** opening sets no animator state; `compute_layout`
  sees `has_open_overlay() == true` and suppresses hover reveal while the
  menu is open, exactly like other overlays. Closing a menu opened from a
  hover-revealed sidebar can therefore re-reveal on the next pointer move
  — the same behavior as closing any other overlay.

### D5. Rendering

Popup draws `Clear` + a bordered box using only palette tokens
(`modal_bg`, `fg`, `separator`, `selection_bg`/`accent_fg` for the
highlighted row, `status_red` for the Delete label in confirm mode to
match existing danger affordances). No hard-coded RGB. Rows are recorded
in the `HitMap` as `ListRow(i)` plus an `OverlayBody(ContextMenu)` entry,
consistent with other popups; actual hit-testing uses the D2 pure rects.

## Risks

- `conv_delete_chat` is currently module-private in conv.rs; widening to
  `pub(crate)` is required for menu execution (no behavior change).
- The `/delete` slash confirm (`conv.delete_confirm`) stays independent;
  the menu never sets it, so the two confirm UIs cannot interleave (menu
  keys are intercepted first, and the slash confirm only exists from the
  composer path).
- Deleting the active chat from the menu follows `conv_delete_chat`
  exactly, including its effect on the active timeline; the composer
  draft behavior is therefore inherited, not redefined.

## Amendment: keyboard parity (Shift+Up/Down, Shift+Delete)

While the sidebar is effectively visible (pinned or hover push) and the
effective overlay stack is empty, the key handler intercepts Shift+Up /
Shift+Down / Shift+Delete before composer routing (closed-sidebar and
modal-open cases fall through untouched: Shift+Up keeps its composer
history behavior, plain Delete never deletes). Navigation order follows
`chat_search::visible_chats` (the sidebar display order), wraps at both
ends, and switching mirrors the sidebar click path byte-for-byte
(active id, timeline entry, scroll reset, persist; composer untouched).
Shift+Delete sets `conv.delete_confirm` for the active chat, so the
existing y/n/Esc prompt runs and both confirm UIs converge on the single
`conv_delete_chat` execution path.

## Amendment: boxed menu with Export/Fork/Rename/Copy/Delete

The menu renders as a bordered box: chat-title row, five items (Export
Conversation, Fork, Rename, Copy Conversation, Delete chat last behind a
divider with danger styling), and an in-box footer hint. Export reuses
`chat_search::export_markdown` + `export_target` + `write_export`
(same path/toast shape as `/export`, generalized to the clicked chat;
file is `<data_dir>/exports/<slugified-title>-<timestamp>.md`, mode
0600). Copy returns the identical Markdown via the existing
`CopyToClipboard` action. Fork creates `"<title> (fork)"` via
`create_chat`, deep-copies stored messages and the timeline, then
restores the previously active chat (source untouched and stays
active). Rename/Delete flows are unchanged from the base design.
