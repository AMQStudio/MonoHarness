# interactive-tui Specification

## Purpose

TBD - created by archiving change interactive-tui. Update Purpose after archive.

## Requirements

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

### Requirement: Three-Color Live Plugin Status Indicators and Kind Badges
The `PLUGINS` sidebar and `/settings -> Plugins` view SHALL display every plugin's kind (`Adapter` or `Capabilities`) alongside a three-state color indicator: **green** for running/connected, **yellow** for starting or stopping transitions, and **red** for stopped, disabled, or failed.

#### Scenario: Plugin lifecycle transitions update sidebar status colors accurately
- **WHEN** a plugin transitions from stopped -> starting -> running -> stopping -> stopped (or failed)
- **THEN** the TUI renders red for stopped/failed, yellow for starting/stopping, and green for running alongside its `(Adapter)` or `(Capabilities)` label.

### Requirement: LLM Automatic Chat Naming and Topic-Shift Re-Titling
The TUI SHALL automatically name a local chat using the configured LLM on its first message and automatically update the title when the conversation topic shifts, while respecting manual `/chat rename` locks and degrading gracefully offline without blocking chat turns.

#### Scenario: First message titles a chat and a topic shift updates the title unless locked
- **WHEN** a user sends a first message in an untitled local chat and later shifts to a distinctly different topic
- **THEN** the background titler assigns a concise title from the first message and updates the title after the topic shift, whereas a chat renamed via `/chat rename` remains locked and unchanged.

### Requirement: Command-Gated `/lab` Mode Without Header Mode Tabs
The TUI SHALL NOT display header mode tabs or a `Code (Coming Soon)` placeholder; entering Lab simulation mode SHALL occur exclusively via `/lab`, while `/exit` inside Lab mode returns to normal chat without quitting the harness and `/exit` in normal chat quits MonoHarness.

#### Scenario: `/exit` leaves Lab mode first and exits the harness only from normal mode
- **WHEN** the TUI starts in normal chat mode, enters `/lab`, invokes `/exit`, and later invokes `/exit` again
- **THEN** `/as` and brain telemetry stay hidden initially, activate after `/lab`, deactivate after the first `/exit` without closing the TUI, and the second `/exit` quits the TUI cleanly.

### Requirement: Comprehensive 8-Tab `/settings` Overlay, Generic Plugin Config Editor, Pairing, and Setup Wizard
The TUI SHALL provide an 8-tab 2-pane `/settings` overlay (`Appearance`, `Soul & Brain`, `Model`, `Valve`, `RBAC`, `Providers`, `Plugins`, `Runtime`) with live search, format-preserving `monoharness.toml` + `tui.toml` + `0600` masked `secrets.toml` persistence, a drill-down `Plugins` editor for `plugins/<id>.toml` and raw-mode-safe `Pair Device`, and a first-run Setup Wizard when credentials are missing.

#### Scenario: Settings edits persist cleanly and plugin drill-down edits `plugins/<id>.toml`
- **WHEN** the user toggles a Valve or plugin option in `/settings` or drills into a plugin to edit its `<id>.toml`
- **THEN** changes persist atomically via `toml_edit` (backing up `monoharness.toml`), secrets remain masked in UI/logs, and arbitrary keys in `plugins/<id>.toml` round-trip cleanly.

### Requirement: Full Mouse Support, Bracketed Paste, and Select-to-Auto-Copy
The TUI SHALL enable mouse capture and bracketed paste by default (toggleable in `/settings -> Appearance`), supporting wheel scrolling, left-click interaction across all panes/controls, and mouse drag-selection over chat text that highlights the selection and automatically copies it to the system clipboard on release via OSC 52 (with native clipboard fallback and `/copy`).

#### Scenario: Mouse interactions and drag-select auto-copy work deterministically
- **WHEN** mouse wheel, left-click, or drag-select events target the chat viewport, sidebar entries, settings tabs, or an approval button
- **THEN** scrolling, selection, approval actions, and automatic clipboard copy on drag release update deterministically without requiring keyboard input.

### Requirement: Smart Attachment Cards, Long-Text Paste Collapse, and Plugin-Gated File Paths
The TUI SHALL support `/attach <path>`, `/detach [id]`, `Ctrl+V` clipboard image paste, and bracketed-paste detection turning images (with `WxH` dimensions) and long pasted text (`>= 8` lines or `>= 600` chars) into numbered preview cards (`#1`, `#2`, ...). PDFs SHALL require `pdf-reader` (or `workspace`) to be active, and other host files SHALL import into the soul's sandboxed workspace (`inbox/<file>`) only when `workspace` is active.

#### Scenario: Native media and long text attach directly while PDFs and non-media files respect active plugins
- **WHEN** a user pastes an image, long multi-line text, a PDF, and a `.jar` file with plugins stopped vs. `pdf-reader` and `workspace` running
- **THEN** the image and long text become numbered preview cards in both cases, the PDF attaches as a `📄 #N` card when `pdf-reader` is running (and is refused when neither `pdf-reader` nor `workspace` is running), and the `.jar` is copied into the soul's workspace sandbox and inserted as `inbox/<name>` only when `workspace` is running.

### Requirement: Honest Offline Status and Read-Only Runtime Lock in `/settings`
When the Gateway is offline without a config error (`gateway_offline && config_error.is_none()`), the welcome screen and status band SHALL show offline/no-model status; `Appearance` and `Providers` SHALL remain editable; `/setup`, `/provider`, `/model`, and provider rows SHALL open the offline Setup Wizard without `! The gateway is not running` errors; and Gateway-runtime tabs SHALL render locked read-only with an offline banner.

#### Scenario: Offline Gateway displays honest status and locks runtime settings tabs without error toasts
- **WHEN** the TUI runs with `gateway_offline = true` and `config_error = None` (e.g., after skipping Setup Wizard on a fresh install)
- **THEN** the welcome screen and status band show offline/no-model status instead of `ready` or a green dot, `Appearance` and `Providers` remain editable, Gateway-runtime tabs display an offline lock banner and block edits calmly without red error toasts, and `/model`, `/provider`, or `/setup` open the Setup Wizard cleanly.

### Requirement: Inline Interactive Cards for All 5 Generic Interaction Primitives
When Gateway reports an active `InteractionSession`, the TUI SHALL render an inline interactive card above the composer supporting all 5 generic primitives (`SecretInput` masked input with `Ctrl+R` reveal, `QrOrCode` compact Unicode QR and pairing code, `OAuthLink` URL and code, `Form` field/option submission, and `LiveStatus` progress/confirm) and submit or cancel directly via Gateway's `interactions.*` RPC without echoing secrets into the chat timeline.

#### Scenario: TUI renders SecretInput and QrOrCode inline cards and submits without leaking secrets
- **WHEN** an active `SecretInput` or `QrOrCode` interaction arrives from Gateway in the TUI
- **THEN** the TUI renders a masked inline input box (or Unicode QR + pairing code box) above the composer, allows `Enter` submission or `Esc` cancellation via `interactions.submit`/`interactions.cancel`, and never prints secret characters into the chat history.
