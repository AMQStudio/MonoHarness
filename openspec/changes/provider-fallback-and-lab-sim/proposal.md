# Proposal

## Why

Single-provider model calls in MonoHarness Gateway fail turns outright on transient `429` rate-limit, `5xx` server, or timeout faults, and the Lab harness lacks per-task efficiency telemetry (`success_per_1k_tokens`, `success_per_usd`, `p50`/`p95` latency, tool retry rate) and an offline SIM optimization ledger (`SIM.json`) with cross-model negative-transfer detection. Adding circuit-broken multi-provider fallback in Gateway and Pareto efficiency + offline SIM optimization in Lab improves runtime resilience and enables reproducible, cost-aware harness evaluation without any paid live calls.

## What Changes

- Add optional `[model.fallback]` configuration in `crates/gateway` (`targets`, `failure_threshold`, `cooldown_secs`, `backoff_base_ms`, `max_retries`) with strict validation, `CONFIG_KEYS` inventory registration, and `ConfigSchema` metadata so `/settings -> Model` exposes it cleanly.
- Implement a thread-safe `CircuitBreakerRegistry` (`Closed`, `Open { opened_at }`, `HalfOpen`) keyed by `(provider_id, model_id)` in `crates/gateway/src/provider.rs`, classifying transient failures (`RateLimit`, `Timeout`, `Server`) vs fail-closed non-transient failures (`Authentication`, `InvalidOutput`).
- Execute bounded exponential backoff + deterministic jitter retries and ordered failover across `[primary, ...fallback.targets]`, emitting `DiagnosticSink` events on circuit open/half-open/failover and recording the actual `(provider, model)` in `PersistedModelUsage` and `DailyBudgetTracker`.
- Extend `crates/lab/src/pareto.rs` with `ParetoEfficiencyMetrics` (`success_per_1k_tokens`, `success_per_usd`, `p50_latency_ms`, `p95_latency_ms`, `tool_calls_per_task`, `tool_retry_rate`), `compute_pareto_efficiency(...)`, and Pareto dominance gating helpers for SIM candidate selection.
- Add offline `SimLedger` (`SIM.json` schema), cross-model negative-transfer classification (`classify_model_condition`: `Universal` vs `ModelSpecific(model)`), and the `monoharness-lab sim <init|record|status|select-pareto|export>` CLI subcommand in `crates/lab` with zero paid API calls and strict `lab/scenarios/sealed/` exclusion.

## Capabilities

### New Capabilities
- `provider-fallback-and-lab-sim`: Multi-provider fallback with circuit breaker and transient failure classification in Gateway, plus Pareto efficiency telemetry and offline SIM optimization ledger (`SIM.json`) in Lab.

### Modified Capabilities
<!-- None: existing single-provider, RBAC, and Lab benchmark invariants remain intact; fallback is strictly opt-in via [model.fallback]. -->

## Impact

- `crates/gateway`: `src/config/model.rs`, `src/config/mod.rs`, `src/config_schema.rs`, `src/config_keys.rs`, `src/provider.rs`, `src/lib.rs`, and `src/souls.rs` (patch allowlist parity if needed).
- `crates/lab`: `src/pareto.rs`, `src/sim.rs`, `src/lib.rs`, and `src/main.rs`.
- `crates/tui`: `tests/it/settings_labels.rs` (only if config-schema coverage test needs registration; expected automatic via `config_schema`).
