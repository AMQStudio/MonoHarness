## MODIFIED Requirements

### Requirement: Default Interactive Chat TUI with Borderless Aesthetics and Local `CHATS` Sidebar
Invoking `monoagens` without a subcommand in an interactive TTY (or `monoagens tui`) SHALL launch a pure-Rust `ratatui` + `crossterm` + `tachyonfx` chat TUI defaulting to `ThemePreset::Terminal` (`Color::Reset` canvas + ANSI colors) and `SidebarMode::Closed` full-width layout, with `/` autocomplete, a discoverable `Ctrl+K` palette, `/chats`/`/resume`, `/setup`, and an optional `Ctrl+B` sidebar showing local `CHATS` and installed `PLUGINS`.

#### Scenario: Local chats render with right-aligned dark user bubbles and toggleable sidebar
- **WHEN** the TUI renders a local 1:1 chat exchange on a wide viewport (`>= 120` columns) with default preferences and no plugins installed, and then toggles the sidebar with `Ctrl+B`
- **THEN** the default theme is `ThemePreset::Terminal` (`Color::Reset` canvas), the sidebar starts closed (`SidebarMode::Closed`), the user message renders right-aligned without a `You` label, Mono's reply renders left-aligned without a `Mono` label, `Ctrl+B` opens the sidebar showing `CHATS` and a quiet `(none installed)` empty state under `PLUGINS` (never fabricating uninstalled presets with red dots), and pressing `Ctrl+B` again hides it cleanly.

#### Scenario: Switching chats without opening the sidebar via `/chats` or `/resume`
- **WHEN** the user runs `/chats` or `/resume` with multiple local chats while the sidebar is closed
- **THEN** a chat-filtered fuzzy picker opens allowing selection and switching of the active chat without opening the sidebar.

## ADDED Requirements

### Requirement: Honest Offline Status and Read-Only Runtime Lock in `/settings`
When the Gateway is offline without a config error (`gateway_offline && config_error.is_none()`), the welcome screen and status band SHALL show offline/no-model status; `Appearance` and `Providers` SHALL remain editable; `/setup`, `/provider`, `/model`, and provider rows SHALL open the offline Setup Wizard without `! The gateway is not running` errors; and Gateway-runtime tabs SHALL render locked read-only with an offline banner.

#### Scenario: Offline Gateway displays honest status and locks runtime settings tabs without error toasts
- **WHEN** the TUI runs with `gateway_offline = true` and `config_error = None` (e.g., after skipping Setup Wizard on a fresh install)
- **THEN** the welcome screen and status band show offline/no-model status instead of `ready` or a green dot, `Appearance` and `Providers` remain editable, Gateway-runtime tabs display an offline lock banner and block edits calmly without red error toasts, and `/model`, `/provider`, or `/setup` open the Setup Wizard cleanly.
