# tui-policy-inspector Specification

## Purpose

Defines the read-only policy inspector displaying effective Valve/RBAC rules and source locations in parity with the CLI inspector.

## Requirements

### Requirement: Read-Only Policy View
`/policy` SHALL show the active Valve rule toggles with their state from `policy.get` (sourced from the running gateway's `GatewayConfig`, not a local TUI-only file read), the two absolute lines, the active Cedar rules, and the RBAC summary, with no editing actions.

#### Scenario: Toggle state shown
- **WHEN** a valve toggle is off in the running gateway's configuration and `/policy` opens (in hosting or attached mode)
- **THEN** `policy.get` returns that toggle as off and `/policy` lists it as off and offers no edit key.

### Requirement: Matches the CLI Inspector
The content of `/policy` SHALL be produced from the same `PolicyReport` data as `monoharness inspector`, including all 8 `[valve]` rule toggle states.

#### Scenario: Same rules as the CLI
- **WHEN** both `/policy` and `monoharness inspector` are run against the same configuration and data directory
- **THEN** the set of Cedar rule identifiers and all 8 Valve rule toggle states listed are identical.

### Requirement: Rule Source Text
Pressing Enter on a rule SHALL show its source text.

#### Scenario: Open a rule
- **WHEN** the user presses Enter on a listed rule
- **THEN** its source text is displayed and Esc returns to the list.
