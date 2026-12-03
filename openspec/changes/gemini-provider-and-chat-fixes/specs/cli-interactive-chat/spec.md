# Spec Delta

## ADDED Requirements

### Requirement: Batch chat mode surfaces turn failures and non-action completions
In non-interactive `--message` and piped `stdin` modes, `monoagens chat` SHALL inspect turn `Failure` events and `think`-only `Processed` completions since the turn began, returning immediately on failure or silent completion and exiting non-zero when a turn fails or times out.

#### Scenario: Batch `--message` fails fast and returns error status on model failure
- **WHEN** `monoagens chat --message "hello" --json` runs with a provider that fails on the turn
- **THEN** batch execution stops waiting shortly after the `Failure` event is recorded instead of waiting the full poll timeout, prints `"status": "error"` with a non-empty `"errors"` array, and exits with code `1`

#### Scenario: Batch `--message` text mode prints failure diagnostics and exits non-zero
- **WHEN** `monoagens chat --message "hello"` runs without `--json` and the turn records a `Failure` event
- **THEN** the CLI writes the failure detail to `stderr` and exits with code `1`

#### Scenario: Batch `--message` stops promptly on think-only turn completion
- **WHEN** a `Go` turn completes with `DecisionOutcome::Processed` and no `Action` event
- **THEN** batch polling exits immediately without waiting for the 60-second timeout and exits with code `0`

### Requirement: Chat mode records a rotating runtime log file
`monoagens chat` SHALL attach a rotating runtime log file at `<data_dir>/logs/chat.log` that mirrors redacted Gateway diagnostics during the session.

#### Scenario: Chat session writes redacted diagnostic lines to chat.log
- **WHEN** `monoagens chat --message "hello"` completes against a provider or fails a model call
- **THEN** `<data_dir>/logs/chat.log` exists and contains redacted runtime diagnostic entries for the session
