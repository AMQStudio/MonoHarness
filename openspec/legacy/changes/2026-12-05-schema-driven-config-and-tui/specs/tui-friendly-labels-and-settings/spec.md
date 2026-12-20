# Spec Delta: `tui-friendly-labels-and-settings`

## MODIFIED Requirements

### Requirement: Human-Friendly Labels (`Friendly Label (tech.id)`) Across RBAC, Settings, and Valve
Every RBAC capability, Valve toggle, and Settings row SHALL display `Friendly Label (tech.id)`. Settings and Valve labels and descriptions SHALL come from `config.schema` (plus local `tui.toml` descriptors) rather than a separate TUI-local label table, unknown plugin capabilities SHALL use deterministic Title-Case humanization, and search SHALL match both label and ID.

#### Scenario: Searching by either friendly label or technical ID finds the same capability
- **WHEN** the user filters RBAC capabilities by `"send"` or by `"chat.speak"`
- **THEN** `Send Messages (chat.speak)` matches in both cases.

#### Scenario: Unknown third-party capability gets deterministic friendly label
- **WHEN** a plugin registers `pdf.read_page` with no curated label override
- **THEN** it renders as `Read Page (pdf.read_page)`.

#### Scenario: Settings row renders label and description from `config.schema`
- **WHEN** `/settings` renders a Gateway configuration key such as `valve.guest_access` or `soul.timezone`
- **THEN** the row displays `<descriptor.label> (<descriptor.key>)` and the contextual footer displays `descriptor.description` directly from `config.schema`.
