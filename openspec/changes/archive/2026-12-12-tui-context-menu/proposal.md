# Proposal: `tui-context-menu`

## Why

Sidebar chats can only be managed by switching to them first (`/rename` and
`/delete` act on the active chat). A right-click context menu on a sidebar
chat row puts the existing per-chat actions where the user already is, with
a safe two-step delete confirmation.

## What Changes

- **Trigger:** right-click on a sidebar chat row opens a popup anchored at
  the click point, clamped fully inside the viewport (near right/bottom
  edges it flips back inside). Right-click anywhere else is a no-op.
- **Items:** only actions already implemented in state/conv code:
  **Rename chat** (reuses `LocalChatStore::rename_chat` plus
  `persist_chats`, title edited inline in the menu through the shared
  `TextInput`) and **Delete chat** (reuses `conv_delete_chat`, including
  persistence, timeline cleanup, last-chat clear fallback, and toast).
  No new action semantics are invented.
- **Delete safety:** choosing Delete transforms the menu into a
  confirmation (`Delete "TITLE"?` with [Delete] and [Cancel]); only an
  explicit confirm click or Enter executes. Esc or clicking outside
  cancels at either step. The composer draft follows whatever the existing
  delete flow does; nothing extra is destroyed.
- **Interaction:** Up/Down + Enter + Esc keyboard support, mouse hover
  highlights items, click-outside dismisses, focus returns to the composer
  after any dismissal or action. While open, the menu is a blocking
  overlay (hover reveal stays suppressed, consistent with the existing
  modal isolation). Opening/closing does not disturb sidebar animation
  state. Left-click chat selection, scrollbar drags, and hyperlink
  handling are unchanged.

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `interactive-tui`: sidebar chats gain a right-click context menu with
  Rename (inline edit) and Delete (two-step confirm), reusing existing
  per-chat flows.
- `tui-mouse-and-scrolling`: right-click on a sidebar chat row is a menu
  trigger; while the menu is open it owns pointer and keyboard routing
  until dismissed.

## Impact

- **Crates:** `crates/tui` only. New `context_menu.rs` state/render module;
  new `OverlayId::ContextMenu` entry so existing overlay-stack, focus, and
  hover-suppression machinery applies unchanged; `conv_delete_chat`
  widened to `pub(crate)` for reuse. No gateway/CLI changes, no new deps.
- **Behavior preserved:** slash `/rename` and `/delete` flows, left-click
  switching, scrollbar drags, hyperlinks, sidebar hover/animation.

## Non-Goals

- Context menus for plugins, actors, or chat-feed messages.
- New per-chat actions beyond the existing rename/delete flows.
- Drag-reorder, pin/unpin, or multi-select from the menu.
