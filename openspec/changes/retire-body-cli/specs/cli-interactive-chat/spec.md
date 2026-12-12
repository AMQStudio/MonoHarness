# cli-interactive-chat Specification

## REMOVED Requirements

### Requirement: Interactive line-by-line chat REPL with backward-compatible batch mode
**Reason**: The plain-text `monoagens chat` REPL duplicated the TUI, which is the single interactive terminal chat surface. Retired with `body-cli` per owner direction for a clean pre-release cutover.
**Migration**: Use `monoagens tui` (or bare `monoagens` in a TTY) for interactive chat. `monoagens chat` is an unknown subcommand and exits non-zero; no alias, shim, or redirect is provided.

### Requirement: Live neural decision trace summary and optional model path override
**Reason**: `--show-brain`/chat `--model` were properties of the retired plain-text chat command, not of the shared runtime. The TUI exposes brain/decision telemetry through its own panels.
**Migration**: Use `monoagens tui --model <path>` for model override and the TUI observability views for decision traces.

### Requirement: `monoagens chat` Supports Optional Capability Plugin Loading
**Reason**: `--with-plugins` on `chat` existed only to connect capability plugins alongside `body-cli`. Capability plugins now connect through `monoagens serve` (configured `[plugins.*]`) and the TUI (`tui --with-plugins`).
**Migration**: Run `monoagens serve` with `[plugins.<id>]` configured, or launch `monoagens tui --with-plugins`.

### Requirement: Batch chat mode surfaces turn failures and non-action completions
**Reason**: Batch `--message` failure/think-only polling was specific to the retired chat loop. Machine-facing log/replay/serve commands are unchanged.
**Migration**: Use `monoagens serve` plus a connected body for scripted message flow, and `monoagens log`/`replay` for offline turn inspection.

### Requirement: Chat mode records a rotating runtime log file
**Reason**: `<data_dir>/logs/chat.log` was written only by the retired chat session. Gateway diagnostics remain available through the shared run-log/diagnostic seams used by `serve` and the TUI.
**Migration**: Inspect `<data_dir>/logs/` run logs from `serve`/TUI sessions.

### Requirement: Batch Turn Polling Ignores Unrelated Boot Decisions
**Reason**: `inspect_turn_events` was internal polling logic of the retired batch chat loop; deleting the loop deletes the requirement. Boot-decision handling in Core/Gateway runtime is unaffected.
**Migration**: None applicable; no public surface remains.
