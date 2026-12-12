# Spec Delta

## ADDED Requirements

### Requirement: Left-Edge Hover Reveal of the Unpinned Sidebar
When the sidebar is not pinned open, moving the pointer into the leftmost 2 columns SHALL reveal it as an animated overlay without reflowing the main pane; moving past `sidebar_width + 2` columns SHALL hide it again. Reveal SHALL be suppressed under blocking overlays and below the minimum sidebar width.

#### Scenario: Edge hover reveals and hides without stealing focus
- **WHEN** the sidebar is closed, no overlay is open, and the pointer moves to column 0–1 and then away past the sidebar width, while text sits in the composer
- **THEN** the sidebar animates in as an overlay and back out, the composer text/cursor and keyboard routing are unchanged throughout, and typing continues to insert into the composer.

#### Scenario: Hover reveal is suppressed under a modal
- **WHEN** Settings (or another blocking overlay) is open and the pointer moves to the left edge
- **THEN** no sidebar overlay appears and the modal keeps sole ownership of pointer handling.

### Requirement: Hover Reveal Preserves Pointer Routing
While hover-revealed, clicks and wheel events inside the sidebar SHALL hit the recorded sidebar regions exactly as when pinned, and hover SHALL NOT change keyboard focus, the overlay stack, or composer routing.

#### Scenario: Clicking a hover-revealed chat row switches chats
- **WHEN** the pointer is at the left edge, the sidebar overlay is visible, and the user clicks a `CHATS` row in it
- **THEN** that chat activates through the same recorded hit region used for the pinned sidebar, with no focus switch to any modal.
