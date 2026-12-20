# tui-config-without-files Specification

## Purpose

Defines in-surface typed configuration editors routed through `config.apply`, Valve toggle explanations, and primary/advanced settings tiers.

## Requirements

### Requirement: Every Configuration Key Is Editable in the TUI
Every key read from `monoharness.toml`, `tui.toml`, `secrets.toml` and `plugins/<id>.toml` SHALL be auto-discovered into `/settings` from Gateway's `config.schema` (plus TUI's local `tui.toml` schema descriptors and `DynamicTomlDoc` for `plugins/<id>.toml`), except keys on a documented exclusion list with a reason, and a test SHALL enforce this coverage.

#### Scenario: Coverage test catches a missing key
- **WHEN** a new key is added to the config parser without a schema descriptor row or exclusion entry
- **THEN** the settings coverage test fails and names the key.

#### Scenario: New schema descriptor appears automatically in `/settings`
- **WHEN** a new editable `SettingDescriptor` is registered in `config.schema`
- **THEN** `/settings` renders a row and matching typed editor for that descriptor without requiring hand-coded row boilerplate in `monoharness-tui`.

### Requirement: Typed Field Editors
Settings SHALL edit enums with a searchable selector, numbers with a range check, secrets with a masked editor that reveals on `Ctrl+R`, lists with add/edit/delete/reorder, maps with key/value rows, and paths with an exists check.

#### Scenario: Number out of range
- **WHEN** the user enters a value above a number field's maximum
- **THEN** the edit is rejected with the allowed range and the saved value is unchanged.

#### Scenario: List reorder
- **WHEN** the user moves the second item of a list field up
- **THEN** the saved list has the two items swapped.

### Requirement: Settings Writes Go Through Config Apply
Every settings edit SHALL be applied with the admin method `config.apply`, and secrets SHALL be written without being echoed back to the client, so an attached TUI edits the daemon's configuration the same way a hosting TUI does.

#### Scenario: Attached TUI edits a toggle
- **WHEN** a TUI attached to `monoharness serve` changes a valve toggle
- **THEN** the daemon's `monoharness.toml` changes, a `.bak` is written, and the daemon's next turn uses the new value.

### Requirement: Embeddings and Model Tabs Cover All Keys
The Embeddings section SHALL edit backend, model path, endpoint, dimension and timeout, and the Model tab SHALL edit temperature, output limits, budget, `output_limit_param`, extra headers and usage paths (exposing technical tuning keys under the `Advanced` tier so they remain editable via `"Show Advanced"` or search).

#### Scenario: Output limit parameter
- **WHEN** the user reveals Advanced settings (or searches `output_limit_param`) and selects `max_completion_tokens` for `output_limit_param`
- **THEN** `[model]` stores it and the next request body uses that parameter name.

### Requirement: Valve Toggles Explain Themselves
Each valve toggle row SHALL show a one-line plain-language description of what it switches, sourced directly from its `config.schema` descriptor.

#### Scenario: Description footer
- **WHEN** a valve toggle row is focused
- **THEN** the footer under the list shows that toggle's schema description.

### Requirement: Two-Tier Primary and Advanced Settings Display
`/settings` SHALL present a UX-first two-tier view driven by `SettingDescriptor.tier`: by default it SHALL display only `Primary` settings (~15–20 everyday controls covering Providers & Model, Plugins & Pairing, Valve & RBAC, People/Links, Soul basics, and Appearance), while keeping `Advanced` technical knobs (such as `model.usage_paths`, `model.output_limit_param`, `embed.*`, `soul.seed`, and `runtime.*`) hidden behind an explicit `"Show Advanced"` toggle or search.

#### Scenario: Default `/settings` view hides low-level technical knobs
- **WHEN** a user opens `/settings` without enabling `"Show Advanced"` or entering a search query
- **THEN** everyday `Primary` controls (such as `soul.name`, `soul.language`, `soul.timezone`, `model.provider`, `model.model`, `valve.mode`, `valve.guest_access`, and Valve rule toggles) are visible, while `Advanced` keys (such as `model.usage_paths`, `embed.dim_d`, and `soul.seed`) are hidden.

#### Scenario: Toggling `"Show Advanced"` reveals all Advanced descriptors
- **WHEN** the user toggles `"Show Advanced"` in `/settings`
- **THEN** `Advanced` descriptors appear in their sections tagged as `[Advanced]` and can be edited with their schema-driven typed editors; toggling it off hides them again.

### Requirement: Automatic Live and Restart-Required Hints from Schema
In `/settings` and the TUI Command Palette, settings derived from `config.schema` with `ApplyMode::Live` SHALL render cleanly without repetitive `[Live]` row badges, while settings with `ApplyMode::RestartRequired` SHALL display an amber `[Restart]` badge on the row and a `[Restart required]` hint in the focused footer strip and Command Palette detail, matching Gateway's reload behavior.

#### Scenario: Focused row displays schema apply mode hint
- **WHEN** the user focuses `soul.language` (`apply_mode: Live`) and then focuses `runtime.action_timeout_ms` (`apply_mode: RestartRequired`) in `/settings`
- **THEN** `soul.language` renders cleanly without a `[Live]` badge on its row or footer, while `runtime.action_timeout_ms` displays a `[Restart]` badge on its row and `[Restart required]` in its focused footer strip derived directly from `config.schema`.
