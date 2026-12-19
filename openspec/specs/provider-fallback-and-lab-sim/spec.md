# provider-fallback-and-lab-sim Specification

## Purpose

Defines opt-in multi-provider fallback with circuit breaking and transient failure classification in Gateway, alongside Pareto efficiency telemetry and the offline SIM optimization ledger (`SIM.json`) in Lab.

## Requirements

### Requirement: Optional [model.fallback] configuration and schema exposure
Gateway SHALL support an optional `[model.fallback]` configuration section (`targets: Vec<String>` in `"provider:model"` format, `failure_threshold: u32` defaulting to `3`, `cooldown_secs: u64` defaulting to `60`, `backoff_base_ms: u64` defaulting to `500`, and `max_retries: u32` defaulting to `2`) with strict range and target format validation, `CONFIG_KEYS` registration, and `ConfigSchema` metadata under the `model` section.

#### Scenario: Valid [model.fallback] TOML parses and exposes ConfigSchema entries
- **WHEN** `monoharness.toml` declares `[model.fallback]` with valid `"provider:model"` targets and bounded numeric parameters
- **THEN** `parse_config_str` populates `cfg.model.fallback` with the parsed values and defaults, `to_json_tree()` projects `model.fallback.*`, and `config_schema()` exposes descriptors for all five keys

#### Scenario: Malformed [model.fallback] target or out-of-range parameter is rejected
- **WHEN** `[model.fallback]` contains a target not matching `"provider:model"` (empty provider or model, or missing colon) or out-of-range thresholds
- **THEN** configuration parsing fails with a typed `ConfigError` naming the offending `model.fallback.*` key

### Requirement: Circuit breaker state machine and transient failover
Gateway SHALL maintain a thread-safe `CircuitBreakerRegistry` (`Closed`, `Open { opened_at }`, `HalfOpen`) keyed by `(provider_id, model_id)`. Transient failures (`RateLimit`, `Timeout`, `Server`) SHALL retry with bounded exponential backoff plus jitter, open the circuit at `failure_threshold`, fail over across `[primary, ...fallback.targets]`, probe via `HalfOpen` after `cooldown_secs`, emit `DiagnosticSink` events, and attribute actual `(provider, model)` usage.

#### Scenario: Circuit breaker opens on transient failures, fails over, and recovers via HalfOpen
- **WHEN** the primary provider fails with `RateLimit` or `Server` errors reaching `failure_threshold`
- **THEN** the primary circuit transitions to `Open`, subsequent calls fail over directly to the configured fallback target, `PersistedModelUsage` records the fallback `(provider, model)`, `DiagnosticSink` logs the circuit open and failover events, and once `cooldown_secs` elapses the next call probes the primary in `HalfOpen` and closes the circuit on success

### Requirement: Non-transient errors fail closed without fallback
Non-transient failures (`ProviderFailureClass::Authentication`, `ProviderFailureClass::InvalidOutput`) SHALL fail closed without opening the circuit or invoking fallback targets.

#### Scenario: Non-transient authentication error fails closed without tripping fallback
- **WHEN** the primary provider returns `ProviderFailureClass::Authentication`
- **THEN** Gateway does not retry or invoke fallback targets, leaves the primary circuit `Closed`, and returns the failure immediately

### Requirement: Pareto efficiency telemetry and dominance gating
`pareto` in `monoharness-lab` SHALL provide `ParetoEfficiencyMetrics` (`success_per_1k_tokens`, `success_per_usd`, `p50_latency_ms`, `p95_latency_ms`, `tool_calls_per_task`, `tool_retry_rate`), `compute_pareto_efficiency(...)`, and a Pareto dominance gating helper for candidate comparison across success rate, effective tokens, USD cost, and `p95` latency.

#### Scenario: Efficiency telemetry computes ratios and dominance gating rejects dominated candidates
- **WHEN** `compute_pareto_efficiency` is given task completion counts, token usage, cost, latencies, and tool call/retry counts
- **THEN** it computes exact finite ratios (`0.0` when denominators are zero) and `p50`/`p95` percentiles, and dominance gating identifies candidates that are worse or equal on all objectives and strictly worse on at least one

### Requirement: Offline SIM ledger, negative-transfer detection, and CLI
`monoharness-lab` SHALL implement an offline `SimLedger` (`SIM.json` preserving accepted and rejected attempts grouped by `root_cause`), `classify_model_condition` (`Universal` vs `ModelSpecific(model)`), and the `monoharness-lab sim <init|record|status|select-pareto|export>` CLI with zero paid API calls and `lab/scenarios/sealed/` path rejection.

#### Scenario: Offline SIM ledger round-trips, classifies model condition, and executes CLI subcommands
- **WHEN** a user runs `sim init`, `sim record`, `sim status`, `sim select-pareto`, and `sim export` against a local `SIM.json` path
- **THEN** `SIM.json` persists all recorded problem entries and attempts (including rejected attempts), `classify_model_condition` promotes universal fixes and quarantines model-specific regressions to `ModelSpecific`, `select-pareto` picks an undominated candidate, and any path referencing `lab/scenarios/sealed/` is rejected
