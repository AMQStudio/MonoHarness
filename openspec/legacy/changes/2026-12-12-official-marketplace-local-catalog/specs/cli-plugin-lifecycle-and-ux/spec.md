# Spec Delta

## ADDED Requirements

### Requirement: Read-Only Official Catalog CLI Query
The CLI SHALL provide `monoagens plugin catalog [id]` (`--json` supported) reading the same
embedded official catalog the Gateway serves: no ID lists all entries, an ID shows one
entry, an unknown ID fails. The command is read-only — no download, install, execution, or
`monoagens.toml` modification. Existing plugin lifecycle commands SHALL NOT change; offline
fixture install/upgrade/rollback stays within those existing commands.

#### Scenario: Listing the official catalog
- **WHEN** the operator runs `monoagens plugin catalog --json`
- **THEN** the output contains `telegram` and `whatsapp` entries with publisher, version,
  Waist-2 compatibility, requested access, unverified artifact metadata, and computed
  `approved_for_online_install` false, and `monoagens.toml` is untouched.

#### Scenario: Friendly text leads, technical detail follows, locale selectable
- **WHEN** the operator runs `monoagens plugin catalog whatsapp`
- **THEN** output leads with the unprefixed title `WhatsApp` and its Indonesian summary,
  followed by a technical detail line (id, Waist-2 range, pairing, verification).
- **WHEN** the operator adds `--locale en`
- **THEN** the English summary is shown instead of the Indonesian one.
- **WHEN** the operator adds an unsupported explicit `--locale fr`
- **THEN** the English summary is shown by fallback.

#### Scenario: Showing one entry and rejecting an unknown ID
- **WHEN** the operator runs `monoagens plugin catalog whatsapp`
- **THEN** only the whatsapp entry is shown with pairing required.
- **WHEN** the operator runs `monoagens plugin catalog does-not-exist`
- **THEN** the command exits non-zero and installs nothing.

#### Scenario: Fixture install, upgrade, and rollback stay offline and reversible
- **WHEN** the operator installs `telegram` with `--command` pointing at a local fixture
  file, then reinstalls with a second fixture file (upgrade), then reinstalls the first
  fixture file (rollback)
- **THEN** `monoagens.toml` reflects each step via the existing backed-up writer, no fixture
  is executed, and `plugin remove telegram` restores the pre-install state.
