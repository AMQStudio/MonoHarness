# Tasks

## 1. OpenSpec Governance
- [x] 1.1 Create `proposal.md`, `design.md`, `tasks.md`, and `specs/provider-fallback-and-lab-sim/spec.md` under `openspec/changes/provider-fallback-and-lab-sim/`.
- [x] 1.2 Validate the change strictly with `openspec validate provider-fallback-and-lab-sim --strict`.

## 2. Multi-Provider Fallback & Circuit Breaker (`crates/gateway`)
- [x] 2.1 Add `ModelFallbackConfig` (`targets`, `failure_threshold`, `cooldown_secs`, `backoff_base_ms`, `max_retries`) to `crates/gateway/src/config/mod.rs` and parse/validate `[model.fallback]` in `crates/gateway/src/config/model.rs`.
- [x] 2.2 Project `model.fallback.*` in `GatewayConfig::to_json_tree()`, register keys in `crates/gateway/src/config_keys.rs` and `crates/gateway/src/config_schema.rs`, and update `crates/gateway/src/souls.rs` patch allowlist if applicable.
- [x] 2.3 Implement thread-safe `CircuitBreakerRegistry` (`Closed`, `Open { opened_at }`, `HalfOpen`), `ProviderFailureClass` transient vs non-transient classification, bounded exponential backoff + deterministic jitter, `DiagnosticSink` events, and actual `(provider, model)` `PersistedModelUsage` attribution in `crates/gateway/src/provider.rs`.
- [x] 2.4 Wire `build_model_routes` fallback targets and add unit/integration tests (`circuit_breaker_opens_on_transient_failures_fails_over_and_recovers_via_half_open`, `fallback_does_not_trip_on_non_transient_auth_errors`, `model_fallback_toml_parses_and_exposes_config_schema`).

## 3. Pareto Efficiency Telemetry (`crates/lab`)
- [x] 3.1 Add `ParetoEfficiencyMetrics`, `ParetoEfficiencyInput`, `compute_pareto_efficiency(...)`, and Pareto dominance gating helpers in `crates/lab/src/pareto.rs` and re-export in `crates/lab/src/lib.rs`.
- [x] 3.2 Add test `pareto_efficiency_metrics_and_dominance_gating`.

## 4. Offline SIM Optimizer Ledger & CLI (`crates/lab`)
- [x] 4.1 Implement `SimLedger`, `SimProblemEntry`, `SimAttemptRecord`, `ModelCondition`, and `classify_model_condition` in `crates/lab/src/sim.rs` and export in `crates/lab/src/lib.rs`.
- [x] 4.2 Wire `monoharness-lab sim <init|record|status|select-pareto|export>` in `crates/lab/src/main.rs` with `ensure_not_sealed_path` and zero paid API calls.
- [x] 4.3 Add test `lab_sim_ledger_roundtrip_negative_transfer_classification_and_cli_smoke`.

## 5. Verification & Commit
- [x] 5.1 Run `rustfmt --edition 2024 --check` on every modified `.rs` file.
- [x] 5.2 Run `cargo test -p monoharness-gateway -p monoharness-lab`, `cargo test -p monoharness-tui --test it settings_labels`, and `cargo clippy -p monoharness-gateway -p monoharness-lab --all-targets -- -D warnings`.
- [x] 5.3 Tick all tasks in `tasks.md`, validate with `openspec validate provider-fallback-and-lab-sim --strict`, and commit changes cleanly.
