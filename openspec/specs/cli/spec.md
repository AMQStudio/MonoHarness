# cli Specification

## Purpose

The `monoharness` CLI provides owner and developer entry points for interactive chat, deterministic
log inspection and replay, `PendingApproval` review with canonical `H_act` rendering, bilateral
cross-body linking, public conformance TCK runs, Lab ablations, and live trace inspection.

## Requirements

### Requirement: Interactive chat and clean first-run bootstrap
`monoharness chat` SHALL boot Gateway, Cedar Valve, and `body-cli` against the configured data store
(`--config` / `MONOHARNESS_HOME`). On an unconfigured system, it SHALL write default `monoharness.toml`,
report its path and required env secrets on stderr, and exit non-zero.

#### Scenario: First-run bootstrap creates config cleanly without credentials
- **WHEN** `monoharness chat` starts with no existing config or provider credentials
- **THEN** it generates valid default `monoharness.toml`, prints missing env settings to stderr, and exits non-zero

### Requirement: Machine-readable audit log, explanation, and offline replay
`monoharness log` (filterable by place, source, kind, time, and `--explain <event>`), `monoharness
replay`, and `monoharness lab` SHALL support `--json` structured stdout output, emit errors to stderr
with non-zero status, and verify logged decisions deterministically without model calls.

#### Scenario: Explaining a silent turn and replaying offline
- **WHEN** the owner executes `monoharness log --explain <id> --json` followed by `monoharness replay`
- **THEN** structured JSON reveals exact signals, threshold terms, and door verdicts, and offline replay exits zero

### Requirement: Approvals, bilateral linking, conformance, and inspector commands
The CLI SHALL expose `monoharness approvals` (inspect canonical `H_act` JSON, grant/deny held
actions), `monoharness link` (initiate/verify `R-44` dual-nonce actor challenges), `monoharness
conformance` (drive Core and Body TCKs), and `monoharness inspector` (stream `traceparent` traces and
active Cedar bundles).

#### Scenario: Granting a pending approval and validating an external body
- **WHEN** the owner runs `monoharness approvals grant <approval_id>` and a developer runs `monoharness conformance body --target <cmd> --level must --json-report compatibility.json`
- **THEN** the gateway verifies `H_act` atomically before child execution and the TCK outputs structured `compatibility.json` results exiting non-zero on failure

### Requirement: The soul starts with the configured prior and replays with the recorded one
`monoharness.toml` SHALL accept an optional `[soul] prior = "<path>"`. `monoharness chat` and the
gateway SHALL load that prior through the shared prior loader of `core-and-lab` (Decision 20), or
the built-in default when the key is absent, and SHALL fail start-up on an unknown key, an
out-of-range disposition or an unreadable path. `monoharness replay` SHALL take the prior from the
log's `prior_loaded` events and SHALL NOT accept or apply a prior of its own.

#### Scenario: The owner changes the prior between sessions and replays
- **WHEN** the owner chats under the default prior, sets `[soul] prior` to an edited file, chats again, then runs `monoharness replay`
- **THEN** the log holds a `prior_loaded` event for each prior, and replay reproduces every decision of both sessions and exits zero
