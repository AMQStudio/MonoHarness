# cli-plugin-lifecycle-and-ux Specification

## ADDED Requirements

### Requirement: Operational CLI surface without plain-text chat
The `monoagens` CLI SHALL provide `tui`, `serve`, `log`, `replay`, `approvals`, `link`, `conformance`, `inspector`, `export-learning`, `plugin`, `pair`, `secret`, and `update` subcommands, and SHALL NOT provide a `chat` subcommand. Invoking `monoagens chat ...` SHALL fail as an unknown subcommand with a non-zero exit code and SHALL NOT fall back to any alias, shim, or TUI redirect.

#### Scenario: Help lists essential commands and no chat
- **WHEN** the operator runs `monoagens --help`
- **THEN** the listed subcommands include `serve`, `plugin`, `log`, `replay`, and `update`, and do not include `chat`

#### Scenario: mono chat is rejected cleanly
- **WHEN** the operator runs `monoagens chat --message hello`
- **THEN** the process exits non-zero reporting an unrecognized subcommand, without bootstrapping a chat session
