# interactive-tui Specification

## Purpose

Documents the historical interactive TUI chat surface, live plugin badges, LLM auto-titling, `/settings` overlay, mouse support, and `/lab` command gating.

## Requirements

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

### Requirement: TUI /promises Via Gateway
Typing `/promises` in the TUI SHALL show the gateway's scope-filtered
promise list (existing unknown-slash forwarding path).

#### Scenario: Owner lists promises in TUI
- **WHEN** the owner runs `/promises` in the TUI
- **THEN** the grouped promise text appears

### Requirement: No Arrival Chips
The greeting hero SHALL NOT render proactive suggestion chips.
Proactive serving happens mid-chat via lull hints only.

#### Scenario: Offline fresh boot shows greeting only
- **WHEN** no provider is configured and the hero shows
- **THEN** no setup/plugin/starter chips render

### Requirement: Lull Hint Budgets
A lull hint SHALL appear only after 180s idle with no running turn in a
non-empty chat (level `lulls`), at most once per type per chat per
15 min and 3 per session hour. Dismiss retires the type for the
session; 3 ignores retire it for 30 days.

#### Scenario: Idle timer fires once, then budget blocks
- **WHEN** the user idles past threshold twice within 15 min in one chat
- **THEN** the lull hint shows only the first time

### Requirement: Concierge Level Setting
`concierge_level: off|arrival|lulls` (default `arrival`) SHALL gate
lull hints while leaving the greeting hero untouched.

#### Scenario: Off suppresses lull hints, hero remains
- **WHEN** level is `off` and the user idles in a chat
- **THEN** no lull hint appears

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

### Requirement: Centered Mono Logo and Time-of-Day Greeting on Empty New Chats
When the active chat timeline is empty and the feed meets the minimum size, the TUI SHALL render a centered hero: the official Mono symbol as 1-cell half-block glyphs in brand Paper/Carbon (by bg luminance), above one Indonesian greeting picked by hour bucket + calendar date from pools of 15+. The hero SHALL vanish once any timeline item exists; below minimum size the welcome block renders instead.

#### Scenario: Fresh chat shows logo and bucket greeting
- **WHEN** a new empty chat is open at 10:30 local time with a wide terminal
- **THEN** the centered block shows the symbol glyphs and a pagi greeting from the pool, identical across redraws that day.

#### Scenario: First message removes the hero
- **WHEN** the user sends the first message in that chat
- **THEN** the hero is gone completely and normal feed rendering applies; reopening the chat later also shows no hero.

#### Scenario: Narrow feed falls back to welcome text
- **WHEN** the feed area is below the documented minimum width or height
- **THEN** no clipped logo is drawn and the existing welcome lines render instead.

### Requirement: UI Locale Resolution
`language: auto|id|en` (default auto) SHALL resolve via LC_ALL,
LC_MESSAGES, then LANG; explicit `id`/`en` override; fallback English.

#### Scenario: Auto detects Indonesian
- **WHEN** setting is auto and LANG=id_ID.UTF-8
- **THEN** status strings render in Indonesian

### Requirement: Plain-Mono Status Strings
Phase-1 catalog sites SHALL use the `UiStrings` catalog and never name
the subject "gateway" or "runtime" in user-facing text.

#### Scenario: Offline toast uses catalog
- **WHEN** a catalog action runs while Mono is offline (en)
- **THEN** the toast reads "Mono offline — configure a provider in Setup Wizard"

### Requirement: Sidebar Generation Spinner
The sidebar row of a chat with a running turn SHALL show the spinner
glyph in the status cell; no other row spins. MotionMode Full animates,
Reduced swaps at >=1s, Off shows a static glyph.

#### Scenario: Busy chat spins, idle chats do not
- **WHEN** a turn runs in chat A
- **THEN** only A's row shows spinner frames and frames change per tick (Full)

### Requirement: Fired Promise Grouping And Badges
Chats with fired, unacknowledged promises SHALL pin above pinned chats,
most recently fired first, with `●` badges capped at `9+`. Opening the
chat acknowledges its fired promises.

#### Scenario: Ack on open clears badges only
- **WHEN** the user opens a fired chat
- **THEN** its badges clear but a future promise link on it persists

### Requirement: Future Promise Affordance
Chats linked to a future promise SHALL show `◷` and a relative due
label without leaving recency order. Ordinary chats show neither.

#### Scenario: Due label boundaries
- **WHEN** a promise is due today/tomorrow/in 3 days/overdue
- **THEN** the label reads "HH:MM" / "besok" / "3 hari lagi" / "terlambat"

### Requirement: `/reset` Memory Erasure With Scope Inventory and Typed Confirmation
`/reset` SHALL open a modal listing scopes All, Your Data, and A person's data (persons from `people.list`). Each scope SHALL show inventory counts from `memory.inventory` before any deletion. Your Data SHALL mean all actor_ids linked to the current person; All SHALL mean every actor enumerated from the store. Execution SHALL require typed confirmation (`RESET`, `YOUR DATA`, or the person's name) re-validated by the gateway's single atomic `memory.forget` call.

#### Scenario: Cancel leaves everything intact
- **WHEN** the user opens `/reset`, reviews counts, and presses Esc or Cancel
- **THEN** no gateway forget call is made, local chats are unchanged, and focus returns to the composer with any draft intact.

#### Scenario: Your Data wipe clears linked-actor memory and local chats
- **WHEN** the user chooses Your Data, types `YOUR DATA`, and confirms
- **THEN** the gateway purges exactly the current person's linked actors via `hard_forget`, the TUI clears local chats, and a toast reports the purged counts. Other persons' data survives.

#### Scenario: Per-person reset leaves local chat history alone
- **WHEN** the user resets another person's data and confirms with that person's name
- **THEN** only that person's actors are purged, and the confirmation text has stated that local chat history is not affected.

### Requirement: Promises Tab
`/promises` and the palette command SHALL open a grouped promises
panel (Overdue, Due today, Upcoming, Recently resolved capped at 10)
fed by the `promises.list` RPC.

#### Scenario: Empty promise list
- **WHEN** no promises exist
- **THEN** the localized empty text shows instead of rows

### Requirement: Promise Row And Jump
Each row SHALL show a status glyph, truncated promise text,
counterpart, and a relative due label with absolute time. Enter SHALL
open the linked chat when mapped, otherwise show a toast.

#### Scenario: Unmapped promise enter
- **WHEN** the user presses Enter on a promise with no linked chat
- **THEN** a "no linked chat" toast appears and the tab stays open
