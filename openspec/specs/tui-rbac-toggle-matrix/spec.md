# tui-rbac-toggle-matrix Specification

## Purpose

Replaces manual string-list RBAC editing with a plugin-detected Simple ON/OFF 2-pane toggle matrix, locked owner-only rows, live deterministic explanation, and gateway-synchronized config reads.

## Requirements

### Requirement: Plugin-Detected Simple ON/OFF Toggle Matrix
The Settings -> RBAC role editor SHALL render as a 2-pane `HubFrame` powered by `capabilities.list`, listing Roles and auto-detected plugin/domain groups (`Core`, connected/cached plugins with running/stopped status and counts, plus `Custom patterns`) on the left, Simple ON/OFF toggles (`[✓]`/`[ ]` plus `[🔒]` owner-only) on the right, and a pinned deterministic `RbacConfig::evaluate` Inspector.

#### Scenario: Enabling `agent.converse` and `chat.speak` for `guest` without typing IDs
- **WHEN** the owner opens Settings -> RBAC -> `guest` and toggles `Allow Conversation (agent.converse)` under `Core` and `Send Messages (chat.speak)` under `whatsapp` with `Space` or mouse click
- **THEN** both render `[✓]`, `config.apply` persists them to `[roles.guest].allow`, and the Inspector immediately reflects `ALLOW`.

### Requirement: Safe Explicit-List Materialization & Master Group Toggle
Toggling a plugin group header SHALL switch all non-owner-only capabilities of that plugin ON (`[✓]`) or OFF (`[ ]`), showing `[–]` when partial. Unchecking one capability from a wildcard group SHALL materialize the remaining enabled capabilities explicitly in `roles.<name>.allow` (never writing hidden `deny` rules), while `Custom patterns` edits globs or explicit denies via inline footer `TextInput`.

#### Scenario: Unchecking one capability from a wildcard group materializes explicit allow list
- **WHEN** `roles.guest.allow` contains `chat.*` and the owner unchecks `Delete Messages (chat.delete)` in the `whatsapp` group
- **THEN** `roles.guest.allow` is updated via `config.apply` to the explicit list of remaining `chat.*` capabilities without `chat.delete` and without creating an unexpected `deny` entry.

### Requirement: Actors, Places, and Gateway-Synchronized Config Reads
RBAC Actor role assignments and Place rules SHALL use the same 2-pane `HubFrame` toggle/pattern UX with zero nested popup stacking. When connected to a gateway (`!gateway_link.is_empty()`), the TUI SHALL synchronize configuration reads through `GatewayClient::config_get()` rather than reading `monoharness.toml` directly off disk bypassing the daemon.

#### Scenario: Attached TUI reflects daemon config via `config.get`
- **WHEN** an attached TUI connects to a running `monoharness serve` daemon and opens Settings -> RBAC
- **THEN** the displayed roles and toggles reflect the daemon's `config.get` response.

### Requirement: Filled Matrix Pane With Honest Severity and Plain Summary
Selecting a role SHALL immediately list its capabilities grouped by domain with subheaders (custom patterns last), each row showing allow/deny state; no state SHALL render a blank matrix. Neutral INFO/help text SHALL use muted styling (red only for refusals, amber for holds). A plain-language sentence SHALL summarize the selected role under the pane header.

#### Scenario: Matrix is filled at open and wraps at narrow width
- **WHEN** the user opens RBAC at 120x30 and at 80x24 and selects `guest`
- **THEN** both renders show capability rows for `guest` grouped by domain, the INFO/contextual line is not red when nothing is selected, and no matrix row exceeds the panel width.

#### Scenario: Stacked layout below 80 columns
- **WHEN** the terminal is narrower than 80 columns
- **THEN** the roles/domains rail stacks above the matrix instead of side-by-side, and matrix text is not clipped at the right edge.

### Requirement: Action Row Clarity and Focus Cycle
Footer chips SHALL carry visible shortcut labels with existing keys preserved, and Tab SHALL cycle Rail -> Matrix -> Actions with a visible focus indicator (Esc closes from anywhere). Delete-role danger styling SHALL apply only when the action is enabled.

#### Scenario: Keyboard-only chip activation
- **WHEN** the user presses Tab to the Actions stage, moves to a chip, and presses Enter
- **THEN** the same action fires as clicking that chip, and Tab again returns focus to the rail.
