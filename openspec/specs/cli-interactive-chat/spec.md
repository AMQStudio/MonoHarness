# cli-interactive-chat Specification

## Purpose
TBD - created by archiving change cli-interactive-chat-repl. Update Purpose after archive.

## Requirements

### Requirement: Interactive line-by-line chat REPL with backward-compatible batch mode
`monoagens chat` SHALL run a live line-by-line interactive REPL when `--messages` is empty and `stdin` is a terminal (or `--interactive` is passed), submitting each entered line immediately and printing replies without waiting for EOF, while preserving existing `--message`, `--json`, and piped non-TTY behavior.

#### Scenario: Interactive commands switch rooms, group audiences, and speakers live
- **WHEN** a user enters `/group room:ta owner,budi,sari` and `/as budi` followed by an unaddressed message and then a message mentioning `@mono` without pre-declaring `--actors`
- **THEN** the CLI dynamically registers simulated actors into the interactive Valve session, preserves the active `body-cli` channel `PlaceId` while displaying the group room label, builds percepts with the multi-party `Audience` and speaker `ActorId`, leaves `addressees` empty for casual group chatter, and populates `soul` in `addressees`/`named` when `@mono` or `@soul` is mentioned

#### Scenario: Batch `--message` and `--json` behavior remains backward compatible
- **WHEN** `monoagens chat --message "hello" --json` executes
- **THEN** it processes the provided messages non-interactively and emits the existing JSON payload schema without prompt text

### Requirement: Live neural decision trace summary and optional model path override
`monoagens chat` SHALL accept an optional `--model <path>` override for `soul.model_path` and SHALL display a compact per-turn neural status summary (`outcome`, `reason`, `compute_tier`, `p_go`, `p_user_correction`) when interactive mode or `--show-brain` is enabled without altering JSON output.

#### Scenario: Brain summary reflects recorded DecisionTrace per turn
- **WHEN** a chat turn completes with `--show-brain` enabled
- **THEN** the CLI prints the turn's recorded `DecisionOutcome`, `DecisionReason`, optional `ComputeTier`, and probabilities read from the event log

### Requirement: `monoagens chat` Supports Optional Capability Plugin Loading
`monoagens chat` SHALL support a `--with-plugins` flag that connects configured `kind = "capability"` plugins from `monoagens.toml` alongside `body-cli` without starting external messaging adapters (`kind = "adapter"`).

#### Scenario: Batch CLI chat invokes `workspace.write` with `--with-plugins`
- **WHEN** the owner runs `monoagens chat --with-plugins --message "..."` with `[plugins.workspace]` configured
- **THEN** `plugin-workspace` connects, its capabilities are disclosed to the model subject to RBAC, and `body-whatsapp`/`body-telegram` are not started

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

### Requirement: Batch Turn Polling Ignores Unrelated Boot Decisions
`inspect_turn_events` in `monoagens chat` SHALL only report `TurnPollOutcome::SilentProcessed` when an `EventKind::Thought` for the turn has been recorded alongside `DecisionOutcome::Processed` (or when a `Decision` directly targets the submitted percept as non-`Go`), preventing asynchronous boot `BodyState` decisions from causing premature exit with empty responses.

#### Scenario: Boot BodyState Processed event does not prematurely terminate batch turn
- **WHEN** `before_events` is captured while `Input::BodyState` is still draining and emits `EventKind::Decision { outcome: Processed }` before the user's model reply arrives
- **THEN** `inspect_turn_events` returns `None` and continues waiting until the actual reply or `Thought` completion arrives.
