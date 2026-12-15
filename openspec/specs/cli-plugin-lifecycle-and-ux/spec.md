# cli-plugin-lifecycle-and-ux Specification

## Purpose

Defines zero-copy-paste CLI plugin lifecycle, pairing, secret management, and read-only official catalog commands without raw chat bypass.

## Requirements

### Requirement: Built-In Command Registry Excludes Separate Approval Commands
`CommandRegistry` SHALL pre-register `/help`, `/whoami`, and `/roles` without separate `/approve` or `/deny` slash-command permissions, leaving approval and denial entirely to Valve and native adapter `approval.prompt` -> `approval/resolve` flows.

#### Scenario: `/help` indexes informational built-ins and plugin commands without `/approve` or `/deny`
- **WHEN** `CommandRegistry::new()` is queried for built-in commands or `/help` output
- **THEN** `/help`, `/whoami`, and `/roles` are indexed according to caller RBAC tier, and `/approve` and `/deny` are absent from the built-in command list.

### Requirement: Zero-Copy-Paste Plugin Lifecycle, Pairing, and Secret CLI
The `monoharness` CLI SHALL provide `plugin <list|install|enable|disable|remove>`, `pair <plugin-id>`, and `secret <list|set|unset>` subcommands that manage `monoharness.toml` (via format-preserving `toml_edit` after backup) and `secrets.toml` (`0600` permissions, including `[env]` forwarded into spawned plugins with redaction) without requiring manual TOML editing or `.env` sourcing.

#### Scenario: Installing, toggling, and removing a plugin updates `monoharness.toml` cleanly
- **WHEN** the operator runs `monoharness plugin install`, `disable`, `enable`, `list`, and `remove`
- **THEN** `monoharness.toml` is backed up and updated via `toml_edit` with the corresponding `[plugins.<id>]` table while preserving existing config sections and comments.

#### Scenario: `secrets.toml` `[env]` entries forward into spawned plugins under `monoharness serve`
- **WHEN** a plugin token is stored under `[env]` in `secrets.toml` via `monoharness secret set --env` and `monoharness serve` spawns a stdio plugin
- **THEN** the spawned plugin receives that environment variable without manual shell export and `monoharness secret list` prints only key names without exposing values.

### Requirement: Read-Only Official Catalog CLI Query
The CLI SHALL provide `monoharness plugin catalog [id]` (`--json` supported) reading the same
embedded official catalog the Gateway serves: no ID lists all entries, an ID shows one
entry, an unknown ID fails. The command is read-only — no download, install, execution, or
`monoharness.toml` modification. Existing plugin lifecycle commands SHALL NOT change; offline
fixture install/upgrade/rollback stays within those existing commands.

#### Scenario: Listing the official catalog
- **WHEN** the operator runs `monoharness plugin catalog --json`
- **THEN** the output contains `telegram` and `whatsapp` entries with publisher, version,
  Waist-2 compatibility, requested access, unverified artifact metadata, and computed
  `approved_for_online_install` false, and `monoharness.toml` is untouched.

#### Scenario: Friendly text leads, technical detail follows, locale selectable
- **WHEN** the operator runs `monoharness plugin catalog whatsapp`
- **THEN** output leads with the unprefixed title `WhatsApp` and its Indonesian summary,
  followed by a technical detail line (id, Waist-2 range, pairing, verification).
- **WHEN** the operator adds `--locale en`
- **THEN** the English summary is shown instead of the Indonesian one.
- **WHEN** the operator adds an unsupported explicit `--locale fr`
- **THEN** the English summary is shown by fallback.

#### Scenario: Showing one entry and rejecting an unknown ID
- **WHEN** the operator runs `monoharness plugin catalog whatsapp`
- **THEN** only the whatsapp entry is shown with pairing required.
- **WHEN** the operator runs `monoharness plugin catalog does-not-exist`
- **THEN** the command exits non-zero and installs nothing.

#### Scenario: Fixture install, upgrade, and rollback stay offline and reversible
- **WHEN** the operator installs `telegram` with `--command` pointing at a local fixture
  file, then reinstalls with a second fixture file (upgrade), then reinstalls the first
  fixture file (rollback)
- **THEN** `monoharness.toml` reflects each step via the existing backed-up writer, no fixture
  is executed, and `plugin remove telegram` restores the pre-install state.

### Requirement: Operational CLI surface without plain-text chat
The `monoharness` CLI SHALL provide `tui`, `serve`, `log`, `replay`, `approvals`, `link`, `conformance`, `inspector`, `export-learning`, `plugin`, `pair`, `secret`, and `update` subcommands, and SHALL NOT provide a `chat` subcommand. Invoking `monoharness chat ...` SHALL fail as an unknown subcommand with a non-zero exit code and SHALL NOT fall back to any alias, shim, or TUI redirect.

#### Scenario: Help lists essential commands and no chat
- **WHEN** the operator runs `monoharness --help`
- **THEN** the listed subcommands include `serve`, `plugin`, `log`, `replay`, and `update`, and do not include `chat`

#### Scenario: mono chat is rejected cleanly
- **WHEN** the operator runs `monoharness chat --message hello`
- **THEN** the process exits non-zero reporting an unrecognized subcommand, without bootstrapping a chat session
