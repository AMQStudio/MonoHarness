# Spec Delta: `tui-settings-interaction`

## MODIFIED Requirements

### Requirement: Command Palette
`Ctrl+K` SHALL open a fuzzy palette over commands, all `Primary` and `Advanced` settings rows from `config.schema` (plus local `tui.toml` descriptors), and chats, and Enter SHALL run the command or jump to the settings row or chat (automatically revealing the target row if it belongs to the `Advanced` tier).

#### Scenario: Jump to a setting
- **WHEN** the user presses `Ctrl+K`, types `quiet` and presses Enter on a settings row result
- **THEN** `/settings` opens on that row.

#### Scenario: Jump to an Advanced setting auto-reveals it
- **WHEN** `"Show Advanced"` is off, the user presses `Ctrl+K`, types `usage_paths`, and presses Enter on the `model.usage_paths` result
- **THEN** `/settings` opens directly on `model.usage_paths` with Advanced rows revealed so the user can edit it immediately.

## ADDED Requirements

### Requirement: Instant Search Across Primary and Advanced Settings
Pressing `/` inside `/settings` SHALL search across both `Primary` and `Advanced` descriptors by friendly label, canonical key, and plain-language description, automatically revealing matching `Advanced` settings tagged with `[Advanced]` even when `"Show Advanced"` is off.

#### Scenario: Searching for an Advanced key while in default Primary view
- **WHEN** `"Show Advanced"` is off inside `/settings` and the user presses `/` and types `seed`
- **THEN** `soul.seed` appears in the filtered results tagged `[Advanced]`, and pressing `Esc` clears the search and restores the clean `Primary` view.
