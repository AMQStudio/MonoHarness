# config-reload Specification

## MODIFIED Requirements

### Requirement: Unified Valve Rule Toggles Across Gateway, CLI, and Live Reload
`GatewayConfig` SHALL parse all 8 optional boolean `[valve]` rule toggles (`cedar_abac`, `line2_scope`, `taint_blocking`, `pending_approval`, `budget_guard`, `chain_brake`, `quiet_hours`, `proactive_cap`) with deterministic defaults (`quiet_hours = false`, `chain_brake = false`, all others `true`), apply them identically across `monoagens serve` and TUI-hosted startup, and hot-reload them in `config.apply` and `config.reload`.

#### Scenario: Toggling a Valve rule via `config.apply` takes effect on the next turn
- **WHEN** an attached or hosting TUI sets `[valve].taint_blocking = false` or `[valve].quiet_hours = true` via `config.apply`
- **THEN** `monoagens.toml` is updated after backup, `ReloadReport.valve` is `true`, and the running Valve enforces the updated toggle on the very next turn.

#### Scenario: `monoagens serve` honors `[valve]` rule toggles on cold start
- **WHEN** `monoagens.toml` sets `[valve].quiet_hours = true` or `[valve].proactive_cap = false` and `monoagens serve` starts
- **THEN** the daemon boots its Valve with those exact rule toggle states instead of hardcoded defaults.
