# Spec Delta

## ADDED Requirements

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
