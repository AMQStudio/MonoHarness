# tui-multibot-ux Specification

## Purpose

Defines multi-soul sidebar grouping, active soul chrome visibility, scoped settings inheritance, RBAC domain filtering, and offline plugin install parity.

## Requirements

### Requirement: Soul-Grouped Left Sidebar and Automatic Soul Switching
The TUI sidebar SHALL group local chats under collapsible Soul/Bot headers with an active indicator (`•`), per-soul `+ New Chat`, a bottom `+ New Bot` entry, and a soul-scoped `PLUGINS (<Soul>)` section (`PLUGINS` when only one soul exists). Selecting a chat under another soul SHALL switch `selected_soul_id` to that soul and open that chat.

#### Scenario: Clicking a chat under another soul switches the active soul
- **WHEN** the active soul is `Mono` and the user clicks or activates a chat grouped under `Sushi`
- **THEN** `selected_soul_id` switches to `Sushi`, `active_chat_id` becomes that chat, and `PLUGINS (Sushi)`, the chat header, and the composer placeholder reflect `Sushi`

#### Scenario: Collapsing and expanding soul headers via keyboard and mouse
- **WHEN** the user clicks a soul header or navigates to it in the sidebar with `Up`/`Down` and presses `Enter`, `Space`, `Left`, or `Right`
- **THEN** that soul's chat list collapses (`▸`) or expands (`▾`) without losing its stored chats

### Requirement: Active Soul Visibility in Chat Chrome
While chatting with any soul, the chat header, status bar, and empty composer placeholder SHALL display the active soul's display name so the operator always knows which bot receives messages.

#### Scenario: Active soul identity is visible in chat chrome
- **WHEN** chatting with `Sushi`
- **THEN** the chat header, status bar, and empty composer placeholder display `Sushi`

### Requirement: Scoped Settings Bar and Tab Filtering
`/settings` SHALL render a top Scope Bar (`[ Global (Gateway) ] | [ Bot: <name> ] ...`) switchable via `[`, `]`, `Tab` (outside sub-panes), or mouse click, highlighting the active soul when opened from chat. Global scope SHALL show only gateway-wide tabs (`Appearance`, `Model`, `Providers`, `Plugins`, `Runtime`), and Per-Bot scope SHALL show only soul-specific tabs (`SoulBrain`, `Model`, `Valve`, `Rbac`, `Plugins`).

#### Scenario: Switching scope filters tabs and highlights active soul on open
- **WHEN** the user chats with `Sushi` and opens `/settings`, then switches to `Global (Gateway)`
- **THEN** `/settings` initially highlights `Bot: Sushi`, and switching to `Global (Gateway)` updates the tab bar to Global tabs

### Requirement: Per-Bot Inheritance and Patch Routing
Non-default bots in `/settings` SHALL display `Inherited from Global (<value>)` vs `Override: <value>` and provide a reset-to-inherit action. Edits in `Global` or the default bot SHALL route via `config.apply`, whereas edits in a non-default bot SHALL route via `souls.update`.

#### Scenario: Non-default bot shows inherited vs overridden model and supports reset
- **WHEN** viewing `Bot: Sushi` under `Model` with no model override, and then setting a model override or resetting to inherit
- **THEN** the unoverridden row displays `Inherited from Global (<global_model>)`, an overridden row displays `Override: <bot_model>`, and resetting emits a `souls.update` null patch

### Requirement: RBAC Domains Exclude Uninstalled Plugins
The `/rbac` Domains rail SHALL list only `Core Agent`, plugins actually installed/configured for the active soul (or domains with live discovered capabilities), and `* Custom patterns`. Uninstalled built-in preset plugins SHALL NOT appear as `[0/0]` ghost domains.

#### Scenario: Uninstalled catalog presets omitted from RBAC domains
- **WHEN** `state.plugins` contains installed `whatsapp` and uninstalled presets (`telegram`, `ros2-bridge`, `sim-actuator`, `voice`)
- **THEN** the RBAC Domains rail displays `Core Agent`, `WhatsApp`, and `* Custom patterns`, and omits all uninstalled presets

### Requirement: Offline Plugin Install Parity in Settings and Marketplace
`Settings -> + Plugins` and `/marketplace` SHALL allow installing official release-backed plugins (`i`), source builds (`b`), and third-party GitHub `owner/repo` plugins (`g`) even when Gateway is offline. Available plugin rows SHALL NOT be dimmed read-only when offline; only runtime process controls (`Space: Start/Stop`) require a live Gateway.

#### Scenario: Installing a plugin while Gateway is offline
- **WHEN** `gateway_offline` is `true` and the user presses `i` on an available plugin in `Settings -> + Plugins`
- **THEN** the install flow opens (not blocked by offline read-only guard) and available rows remain undimmed

### Requirement: Non-Blocking Background Update Check
At startup (when not disabled by `MONOHARNESS_NO_UPDATE_CHECK=1` or test builds), the TUI SHALL run a fail-silent 5-second background check against the GitHub latest release API and store `available_update: Option<UpdateNotice>` when a newer semver tag is detected, rendering a non-intrusive indicator (`↑ vX.Y.Z available (mono update)`) in the chat header, `Settings -> Runtime`, and `/status`.

#### Scenario: Update banner renders only when a newer version is detected
- **WHEN** `available_update` is `Some(UpdateNotice { version: "v0.9.0", .. })` vs `None`
- **THEN** the chat header, `Settings -> Runtime`, and `/status` show the update notice when `Some` and omit it when `None`
