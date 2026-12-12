# config-reload Specification

## Purpose

Provides live configuration and secrets reload from disk via `config.reload` and `/reload`, and clarifies `/retry` behavior between startup errors and active sessions.

## Requirements

### Requirement: Live `config.reload` Admin RPC and `/reload` Command
`GatewayOwner` and the admin socket SHALL expose `config.reload` to re-read `monoharness.toml` and `secrets.toml`, validate fail-closed, and hot-reload changed Valve (mode, chain brake, guest access, all 8 per-rule toggles, RBAC, and Persons), `soul` runtime metadata (`name`, `language`, `timezone`), `PluginSupervisor`, and `ModelProvider` routes returning `ReloadReport`. The TUI SHALL expose `/reload` in hosting and attached modes.

#### Scenario: Editing `monoharness.toml` on disk and running `/reload`
- **WHEN** the owner updates `[roles.guest]` in `monoharness.toml` on disk while the gateway is running and executes `/reload` in the TUI
- **THEN** `config.reload` applies the updated RBAC rules live to Valve and `BodyRouter::command_ctx`, refreshes TUI config/plugin/capability state, and shows a confirmation notice without restarting.

#### Scenario: Invalid `monoharness.toml` fails closed on `/reload`
- **WHEN** `monoharness.toml` contains a syntax or validation error and `/reload` is run
- **THEN** `config.reload` returns an error without replacing the running Valve, plugins, or provider routes, and the TUI displays the error cleanly.

#### Scenario: Changing `soul.language` or `soul.timezone` reloads live
- **WHEN** the owner changes `soul.language` or `soul.timezone` via `config.apply` or `/reload`
- **THEN** the running gateway updates Valve recipient timezones, runtime notice language, `/status`/`/context` command metadata, and model prompt rendering metadata for the next turn without restarting.

### Requirement: `/retry` Retries Failed Boot or Last Turn
In the TUI, `/retry` SHALL trigger `RetryBoot` when `config_error` is active, and SHALL retry the last failed or interrupted user turn when the gateway is already running (showing a clear notice if no prior turn exists).

#### Scenario: `/retry` in active session vs config error
- **WHEN** the gateway is running and the owner runs `/retry` after a failed/interrupted turn
- **THEN** the TUI resubmits that last turn; if no prior turn exists, it shows a non-error toast indicating there is no turn to retry (and suggests `/reload` to reload config).

### Requirement: Unified Valve Rule Toggles Across Gateway, CLI, and Live Reload
`GatewayConfig` SHALL parse all 8 optional boolean `[valve]` rule toggles (`cedar_abac`, `line2_scope`, `taint_blocking`, `pending_approval`, `budget_guard`, `chain_brake`, `quiet_hours`, `proactive_cap`) with deterministic defaults (`quiet_hours = false`, `chain_brake = false`, all others `true`), apply them identically across `monoharness serve` and TUI-hosted startup, and hot-reload them in `config.apply` and `config.reload`.

#### Scenario: Toggling a Valve rule via `config.apply` takes effect on the next turn
- **WHEN** an attached or hosting TUI sets `[valve].taint_blocking = false` or `[valve].quiet_hours = true` via `config.apply`
- **THEN** `monoharness.toml` is updated after backup, `ReloadReport.valve` is `true`, and the running Valve enforces the updated toggle on the very next turn.

#### Scenario: `monoharness serve` honors `[valve]` rule toggles on cold start
- **WHEN** `monoharness.toml` sets `[valve].quiet_hours = true` or `[valve].proactive_cap = false` and `monoharness serve` starts
- **THEN** the daemon boots its Valve with those exact rule toggle states instead of hardcoded defaults.

### Requirement: Honest `restart_required` Reporting on Non-Live Config Changes
`ReloadReport` returned by `config.apply` and `config.reload` SHALL include a `restart_required` list naming any changed configuration keys that cannot be hot-reloaded in place (such as `embed.*`, `runtime.*`, `soul.seed`, `soul.core_config`, `soul.model_path`, `soul.expected_blake3`, `soul.online_adaptation`, `data_dir`, and `identity.link_*`), and the TUI SHALL display a clear restart-required notice whenever `restart_required` is non-empty.

#### Scenario: Editing a restart-only setting informs the user honestly
- **WHEN** the owner changes `runtime.action_timeout_ms` or `embed.backend` via `config.apply`
- **THEN** `monoharness.toml` is saved after backup, `ReloadReport.restart_required` includes the changed key, and the TUI toast explicitly states that a restart is required for the change to take effect.
