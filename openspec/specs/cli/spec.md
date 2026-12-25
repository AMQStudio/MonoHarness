# cli Specification

## Purpose

The `monoharness` CLI provides owner and developer entry points for the WebUI (`web`, also default
when run bare in a TTY), the multi-plugin daemon (`serve`), deterministic log inspection and
replay, `PendingApproval` review with canonical `H_act` rendering, bilateral cross-body linking,
public conformance TCK runs, plugin/secret/registry/service/soul management, and live trace
inspection.

## Requirements

### Requirement: WebUI default entry point and first-run initialization
`monoharness` (or `monoharness web`) SHALL boot the localhost WebUI, Gateway, and Policy Valve
against the configured data store (`--config`). On first run when `monoharness.toml` does not exist
yet, it SHALL write an initial `models.toml` (only if absent) and `monoharness.toml` referencing it,
print the one-time owner boot link, and serve the onboarding screen instead of exiting non-zero.
`monoharness chat` and `monoharness lab` SHALL NOT exist as subcommands.

#### Scenario: First-run bootstrap creates config cleanly and starts WebUI
- **WHEN** `monoharness web` starts with no existing `monoharness.toml` or provider credentials
- **THEN** it creates `models.toml` and `monoharness.toml`, prints the loopback URL with the owner registration link, and keeps running

### Requirement: Machine-readable audit log, explanation, and offline replay
`monoharness log` (filterable by place, source, kind, time, and `--explain <event>`) and
`monoharness replay` SHALL support `--json` structured stdout output, emit errors to stderr with
non-zero status, and verify logged decisions deterministically without model calls.

#### Scenario: Explaining a silent turn and replaying offline
- **WHEN** the owner executes `monoharness log --explain <id> --json` followed by `monoharness replay`
- **THEN** structured JSON reveals exact signals, threshold terms, and door verdicts, and offline replay exits zero

### Requirement: Approvals, bilateral linking, conformance, and inspector commands
The CLI SHALL expose `monoharness approvals` (inspect canonical `H_act` JSON, grant/deny held
actions), `monoharness link` (initiate/verify `R-44` dual-nonce actor challenges), `monoharness
conformance` (drive Core and Body TCKs), and `monoharness inspector` (inspect `traceparent` traces
and active `PolicyBundle` rules/toggles).

#### Scenario: Granting a pending approval and validating an external body
- **WHEN** the owner runs `monoharness approvals grant <approval_id>` and a developer runs `monoharness conformance body --target <cmd> --level must --json-report compatibility.json`
- **THEN** the gateway verifies `H_act` atomically before child execution and the TCK outputs structured `compatibility.json` results exiting non-zero on failure

### Requirement: The soul starts with the configured prior and replays with the recorded one
`monoharness.toml` SHALL accept an optional `[soul] prior = "<path>"`. The gateway SHALL load that
prior through the shared prior loader of `monoharness-core`, or the built-in default when the key
is absent, and SHALL fail start-up on an unknown key, an out-of-range disposition or an unreadable
path. `monoharness replay` SHALL take the prior from the log's `prior_loaded` events and SHALL NOT
accept or apply a prior of its own.

#### Scenario: The owner changes the prior between sessions and replays
- **WHEN** the owner chats under the default prior, sets `[soul] prior` to an edited file, chats again, then runs `monoharness replay`
- **THEN** the log holds a `prior_loaded` event for each prior, and replay reproduces every decision of both sessions and exits zero
