# gateway-multi-body-daemon Specification

## ADDED Requirements

### Requirement: No built-in `body-cli` preset
The built-in plugin preset registry SHALL NOT contain a `cli` preset or a `body-cli` binary entry. Plugin listing/install surfaces (CLI `plugin list` and TUI plugin settings) SHALL NOT offer `body-cli`.

#### Scenario: Preset listing excludes cli/body-cli
- **WHEN** the operator lists built-in presets through `monoagens plugin list` or the preset registry API
- **THEN** no preset with id `cli` and no preset whose binary is `body-cli` is present, and all remaining production and experimental presets are still listed

### Requirement: Persisted body and place naming survives chat retirement
Retiring `body-cli` and `monoagens chat` SHALL NOT rename or invalidate persisted identifiers: stored `BodyId` values (including historical `"body-cli"`), `cli:terminal` / `cli:chat:*` place ids, and recorded event kinds/details SHALL remain readable by `monoagens log`, `monoagens replay`, and `export-learning` over existing data directories.

#### Scenario: Archive replay over a log containing body-cli events succeeds
- **WHEN** `monoagens replay` runs against a data directory whose recorded events reference `BodyId` `"body-cli"` or place `cli:terminal`
- **THEN** replay completes without unknown-body or unknown-place errors caused by the retirement
