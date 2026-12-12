# Spec Delta

## MODIFIED Requirements

### Requirement: Default Interactive Chat TUI with Borderless Aesthetics and Local `CHATS` Sidebar
`monoharness tui` SHALL launch the chat TUI defaulting to `ThemePreset::Terminal` and `SidebarMode::Closed`, keeping `/` autocomplete, `Ctrl+K`, `/chats`, `/setup`, and the local `CHATS`/`PLUGINS` sidebar. `Ctrl+B`/`Ctrl+Left` SHALL toggle it with easing. The `Terminal` palette SHALL follow OSC 10/11 fg/bg, else `COLORFGBG`, else ANSI.

#### Scenario: Local chats render with right-aligned dark user bubbles and toggleable sidebar
- **WHEN** the TUI renders a local 1:1 chat exchange on a wide viewport (`>= 120` columns) with default preferences and no plugins installed, and then toggles the sidebar with `Ctrl+B` or `Ctrl+Left`
- **THEN** the default theme is `ThemePreset::Terminal`, the sidebar starts closed (`SidebarMode::Closed`), the user message renders right-aligned without a `You` label, Mono's reply renders left-aligned without a `Mono` label, toggling animates the sidebar open showing `CHATS` and a quiet `(none installed)` empty state under `PLUGINS` (never fabricating uninstalled presets with red dots), composer text and cursor are preserved, and toggling again hides it cleanly.

#### Scenario: Terminal colors govern the default theme, with bounded fallback
- **WHEN** the TUI starts on a terminal that answers OSC 10/11, or on one that ignores the query but sets `COLORFGBG`, or on one that does neither
- **THEN** the `Terminal` palette's `bg`/`fg` come from the OSC answers, else from `COLORFGBG`, else from `Color::Reset`/ANSI exactly as before, startup never waits past ~100 ms for the query, and non-`Terminal` presets are unaffected.

#### Scenario: Switching chats without opening the sidebar via `/chats` or `/resume`
- **WHEN** the user runs `/chats` or `/resume` with multiple local chats while the sidebar is closed
- **THEN** a chat-filtered fuzzy picker opens allowing selection and switching of the active chat without opening the sidebar.
