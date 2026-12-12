# Spec Delta

## MODIFIED Requirements

### Requirement: Default Interactive Chat TUI with Borderless Aesthetics and Local `CHATS` Sidebar
`monoharness tui` SHALL launch the chat TUI defaulting to `ThemePreset::Terminal` and `SidebarMode::Closed`, keeping `/` autocomplete, `Ctrl+K`, `/chats`, `/setup`, and the local `CHATS`/`PLUGINS` sidebar. `Ctrl+B`/`Ctrl+Left` SHALL toggle it with easing. Right-clicking a sidebar chat row SHALL open a boxed context menu (title row, footer hint, divider before danger-styled Delete) with Export, Fork, Rename, Copy, and Delete reusing existing per-chat flows.

#### Scenario: Local chats render with right-aligned dark user bubbles and toggleable sidebar
- **WHEN** the TUI renders a local 1:1 chat exchange on a wide viewport (`>= 120` columns) with default preferences and no plugins installed, and then toggles the sidebar with `Ctrl+B` or `Ctrl+Left`
- **THEN** the default theme is `ThemePreset::Terminal`, the sidebar starts closed (`SidebarMode::Closed`), the user message renders right-aligned without a `You` label, Mono's reply renders left-aligned without a `Mono` label, toggling animates the sidebar open showing `CHATS` and a quiet `(none installed)` empty state under `PLUGINS` (never fabricating uninstalled presets with red dots), composer text and cursor are preserved, and toggling again hides it cleanly.

#### Scenario: Right-click menu renames and deletes the clicked chat
- **WHEN** the user right-clicks a non-active sidebar chat row, chooses Rename, edits the title inline, and confirms with Enter
- **THEN** that chat's title changes and locks via the same store path as `/rename` (persisted), the active chat and composer draft are untouched, and the menu closes with focus back in the composer.

#### Scenario: Terminal colors govern the default theme, with bounded fallback
- **WHEN** the TUI starts on a terminal that answers OSC 10/11, or on one that ignores the query but sets `COLORFGBG`, or on one that does neither
- **THEN** the `Terminal` palette's `bg`/`fg` come from the OSC answers, else from `COLORFGBG`, else from `Color::Reset`/ANSI exactly as before, startup never waits past ~100 ms for the query, and non-`Terminal` presets are unaffected.

#### Scenario: Switching chats without opening the sidebar via `/chats` or `/resume`
- **WHEN** the user runs `/chats` or `/resume` with multiple local chats while the sidebar is closed
- **THEN** a chat-filtered fuzzy picker opens allowing selection and switching of the active chat without opening the sidebar.

## ADDED Requirements

### Requirement: Two-Step Delete Confirmation for Context Menu Delete
Choosing Delete in the chat context menu SHALL first transform the menu into a confirmation (`Delete "TITLE"?` with Delete and Cancel, Cancel preselected). Only an explicit Delete click or Enter SHALL execute the existing `conv_delete_chat` flow (persistence, timeline cleanup, active-chat fallback, last-chat clear fallback). Esc or clicking outside at either step SHALL cancel with no side effects.

#### Scenario: Cancel path deletes nothing
- **WHEN** the user chooses Delete on a chat, then presses Esc (or clicks outside, or activates Cancel)
- **THEN** the menu closes, the chat still exists in the sidebar and persisted store, and no toast or timeline change occurs.

#### Scenario: Confirm path deletes via the existing flow
- **WHEN** the user chooses Delete and then explicitly activates Delete in the confirmation
- **THEN** the chat is removed through `conv_delete_chat` exactly as `/delete` does, the active chat falls back per existing rules if needed, and focus returns to the composer.

### Requirement: Keyboard Chat Navigation and Delete While Sidebar Is Open
While the sidebar is visible (pinned or hover) and no modal overlay is open, Shift+Down/Shift+Up SHALL switch the active chat with wrap-around in sidebar display order, preserving the composer draft exactly as sidebar click switching does. With the sidebar closed or a modal open, they keep existing behavior.

#### Scenario: Shift+Down cycles chats with wrap and keeps the draft
- **WHEN** the sidebar is open with several chats, a draft sits in the composer, and the user presses Shift+Down past the last chat
- **THEN** the active chat wraps to the first visible chat, the composer text is unchanged, and Shift+Up wraps back.

### Requirement: Shift+Delete Arms the Shared Delete Confirmation
While the sidebar is visible and no modal overlay is open, Shift+Delete SHALL arm the existing `delete_confirm` prompt for the active chat (y deletes through `conv_delete_chat`, n/Esc keeps it). Plain Delete SHALL NOT delete a chat in any sidebar state, and Shift+Delete with the sidebar closed SHALL NOT delete.

#### Scenario: Shift+Delete arms the shared confirmation, plain Delete does not
- **WHEN** the sidebar is open and the user presses Shift+Delete, then `n`
- **THEN** the existing delete prompt appears, `n` keeps the chat, and pressing plain Delete at any time deletes nothing. With the sidebar closed, Shift+Delete also deletes nothing.
