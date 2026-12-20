# tui-mouse-and-scrolling Specification

## Purpose

Provides zero-drift render-recorded hit geometry (`HitMap`), pure viewport scroll math, and complete mouse click, wheel, and scrollbar support across every TUI view and overlay.

## Requirements

### Requirement: Render-Recorded `HitMap` and Universal Mouse/Scroll Support
Every TUI view, sidebar, tab bar, picker, settings/RBAC panel, Governance panel, `/log`, Catalog overlay, `?` Help, `Ctrl+K` Palette, and Setup Wizard SHALL record its rendered `Rect`s into `HitMap` and route mouse events top-down through `OverlayStack` with left-click selection/activation, wheel scrolling (ignoring horizontal drift), and vertical scrollbar click/drag.

#### Scenario: Clicking and scrolling inside RBAC and Catalog overlays
- **WHEN** the user opens Settings -> RBAC -> a Role page or `/model` and clicks a row or scrolls the mouse wheel
- **THEN** the target row selects/toggles and the list + scrollbar update without leaking events to the chat feed underneath.

### Requirement: Modal Mouse Isolation and Composer Click Safety
While any overlay is open, mouse clicks, drags, and wheel events SHALL NOT scroll, click, or start text selection in the underlying chat or sidebar. Clicking inside the chat composer SHALL NOT start a chat feed drag-selection.

#### Scenario: Setup Wizard and `/why` block background mouse scroll and clicks
- **WHEN** Setup Wizard or `/why` is open and the user scrolls the wheel or clicks inside the modal
- **THEN** the modal handles the scroll/click and `chat_scroll` / `selection` on the chat timeline remain untouched.

### Requirement: Left-Edge Hover Reveal of the Unpinned Sidebar
When the sidebar is not pinned open, moving the pointer into the leftmost 2 columns SHALL reveal it with the same animated push layout as the pinned toggle (main pane reflows beside it); moving past `sidebar_width + 2` columns SHALL hide it again. Reveal SHALL be suppressed under blocking overlays and below the minimum sidebar width.

#### Scenario: Edge hover reveals and hides without stealing focus
- **WHEN** the sidebar is closed, no overlay is open, and the pointer moves to column 0–1 and then away past the sidebar width, while text sits in the composer
- **THEN** the sidebar animates in as a pushed layout and back out, the composer text/cursor and keyboard routing are unchanged throughout, and typing continues to insert into the composer.

#### Scenario: Hover reveal is suppressed under a modal
- **WHEN** Settings (or another blocking overlay) is open and the pointer moves to the left edge
- **THEN** no sidebar appears and the modal keeps sole ownership of pointer handling.

### Requirement: Hover Reveal Preserves Pointer Routing
While hover-revealed, clicks and wheel events inside the sidebar SHALL hit the recorded sidebar regions exactly as when pinned, and hover SHALL NOT change keyboard focus, the overlay stack, or composer routing.

#### Scenario: Clicking a hover-revealed chat row switches chats
- **WHEN** the pointer is at the left edge, the sidebar overlay is visible, and the user clicks a `CHATS` row in it
- **THEN** that chat activates through the same recorded hit region used for the pinned sidebar, with no focus switch to any modal.

### Requirement: Right-Click Context Menu Anchoring and Clamping
Right-click (`Down(Right)`) on a sidebar chat row SHALL open the chat context menu anchored at the click point and clamped fully inside the viewport, flipping back inside near right/bottom edges. Right-click anywhere else SHALL be a no-op. The menu SHALL use only palette theme colors for its popup and highlighted row.

#### Scenario: Menu opens clamped at the bottom-right corner
- **WHEN** the user right-clicks a chat row whose click point is within one menu width/height of the viewport's right or bottom edge
- **THEN** the whole menu (border and all items) is visible inside the viewport, anchored as close to the click as the clamp allows.

### Requirement: Context Menu Owns Input While Open, Then Returns Focus
While the chat context menu is open it SHALL own pointer and keyboard routing: Up/Down move the highlight, Enter activates, Esc cancels/closes, mouse hover highlights items, and clicking outside dismisses. Hover reveal of the sidebar SHALL stay suppressed while open, sidebar animation state SHALL be undisturbed, and after dismissal or action keyboard focus SHALL be back in the composer. Left-click selection, scrollbar drags, and hyperlink handling SHALL be unchanged when no menu is open.

#### Scenario: Keyboard-only open, navigate, cancel
- **WHEN** the menu is open and the user presses Down then Esc
- **THEN** the highlight moves to Delete, Esc closes the menu with no action, and typing afterwards inserts into the composer.

#### Scenario: Menu cannot open under a modal overlay
- **WHEN** Settings or another blocking overlay is open and the user right-clicks where a sidebar chat row sits behind it
- **THEN** no context menu opens and the modal keeps sole ownership of pointer handling.
