# Spec Delta

## ADDED Requirements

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

## MODIFIED Requirements

### Requirement: Left-Edge Hover Reveal of the Unpinned Sidebar
When the sidebar is not pinned open, moving the pointer into the leftmost 2 columns SHALL reveal it with the same animated push layout as the pinned toggle (main pane reflows beside it); moving past `sidebar_width + 2` columns SHALL hide it again. Reveal SHALL be suppressed under blocking overlays and below the minimum sidebar width.

#### Scenario: Edge hover reveals and hides without stealing focus
- **WHEN** the sidebar is closed, no overlay is open, and the pointer moves to column 0–1 and then away past the sidebar width, while text sits in the composer
- **THEN** the sidebar animates in as a pushed layout and back out, the composer text/cursor and keyboard routing are unchanged throughout, and typing continues to insert into the composer.

#### Scenario: Hover reveal is suppressed under a modal
- **WHEN** Settings (or another blocking overlay) is open and the pointer moves to the left edge
- **THEN** no sidebar appears and the modal keeps sole ownership of pointer handling.
