# Design: Multi-Provider Fallback, Pareto Telemetry, and Offline SIM Optimizer

## Context

MonoHarness Gateway executes model calls through `GatewayModelExecutor` (`crates/gateway/src/provider.rs`) using `LiveModel` and `ModelRoutes`. Currently, each turn executes against a single resolved `Route` and surfaces transient HTTP/provider errors (`RateLimit`, `Timeout`, `Server`) directly as `Input::ModelFailure` after inner transport retries. Meanwhile, `crates/lab/src/pareto.rs` computes multi-objective Convex Pareto frontiers over `SystemConfigScore` but lacks per-task efficiency ratios (`success_per_1k_tokens`, `success_per_usd`, `p50_latency_ms`, `tool_calls_per_task`, `tool_retry_rate`) and an offline SIM experiment ledger (`SIM.json`) for tracking iterative harness patches across models.

## Goals / Non-Goals

- **Goals**:
  - Opt-in `[model.fallback]` config parsed and validated in `crates/gateway/src/config/model.rs`, projected via `GatewayConfig::to_json_tree`, and registered in `CONFIG_KEYS` and `ConfigSchema`.
  - Thread-safe `CircuitBreakerRegistry` (`Closed`, `Open { opened_at }`, `HalfOpen`) keyed by `(provider_id, model_id)` using the Gateway `Clock` abstraction for deterministic testing without real sleeps when using virtual clocks.
  - Bounded exponential backoff + deterministic jitter on transient errors (`RateLimit`, `Timeout`, `Server`) and fail-closed behavior on non-transient errors (`Authentication`, `InvalidOutput`).
  - Accurate attribution of the serving `(provider, model)` in `PersistedModelUsage`, `DailyBudgetTracker`, and `DiagnosticSink` records.
  - `ParetoEfficiencyMetrics`, `compute_pareto_efficiency`, and dominance gating in `crates/lab/src/pareto.rs`.
  - Offline `SimLedger` (`SIM.json`), `classify_model_condition`, and `monoharness-lab sim` CLI in `crates/lab/src/sim.rs` and `main.rs`.
- **Non-Goals**:
  - No local exact or semantic LLM response cache (preserves deterministic prompt prefixes and avoids stale/cross-tenant responses).
  - No automatic silent fallback for non-default souls lacking explicit `[model.fallback]` configuration.
  - No paid live API calls inside `monoharness-lab sim`.

## Decisions

### 1. `[model.fallback]` Configuration Schema & Validation
- Add `ModelFallbackConfig` on `ModelConfig` (`fallback: ModelFallbackConfig` with defaults: `targets: vec![]`, `failure_threshold: 3`, `cooldown_secs: 60`, `backoff_base_ms: 500`, `max_retries: 2`).
- Each entry in `targets` MUST be `"<provider>:<model>"` where both `<provider>` and `<model>` are non-empty after trimming (`split_once(':')`), and `<provider>` is `"scripted"` or a valid catalog provider id (`catalog::find`).
- Numeric bounds: `failure_threshold` in `1..=100`, `cooldown_secs` in `1..=86_400`, `backoff_base_ms` in `0..=60_000`, `max_retries` in `0..=10`.
- Register under `ModelSchemaRoot` in `config_schema.rs` as `SettingTier::Advanced` and `ApplyMode::Live` (since `ModelRoutes` is rebuilt live on `config.apply`) so `primary_vs_advanced_tiers_and_template_lookup` and TUI `every_config_key_has_a_settings_row_editor_or_documented_exclusion` pass automatically.

### 2. `CircuitBreakerRegistry` & Failover Execution
- `CircuitState`: `Closed`, `Open { opened_at_ms: u64 }`, `HalfOpen`.
- Keyed by `(String, String)` = `(provider_id, model_id)` in `Arc<Mutex<BTreeMap<(String, String), BreakerEntry>>>`.
- `before_call(provider, model, now_ms)`:
  - `Closed` -> `Allowed`
  - `Open { opened_at_ms }` -> if `now_ms.saturating_sub(opened_at_ms) >= cooldown_secs * 1000`, transitions to `HalfOpen` and returns `ProbeHalfOpen` (returning a flag so caller emits a `DiagnosticSink` log); otherwise returns `RejectedOpen`.
  - `HalfOpen` -> allow probe (or serialize probe; in concurrent turns allow probe if not already probing, or allow single probe).
- `record_success(provider, model)`: resets `consecutive_failures = 0` and transitions `HalfOpen`/`Open` -> `Closed`.
- `record_transient_failure(provider, model, now_ms)`: increments `consecutive_failures`; if state was `HalfOpen` or `consecutive_failures >= failure_threshold`, transitions to `Open { opened_at_ms: now_ms }` and returns whether the circuit newly opened.
- Transient vs non-transient classification via `ProviderFailureClass`:
  - Transient: `ProviderFailureClass::RateLimit | ProviderFailureClass::Timeout | ProviderFailureClass::Server`.
  - Non-transient (fail closed, no retry, no circuit trip, no fallback): `ProviderFailureClass::Authentication | ProviderFailureClass::InvalidOutput` (preserving existing schema-repair retry on `InvalidOutput` for the primary target when applicable).
- Backoff + deterministic jitter:
  - For retry `attempt` (`0..max_retries`), delay `ms = min(backoff_base_ms.saturating_mul(1u64 << attempt.min(10)), 30_000)` plus deterministic jitter derived from `blake3(request_id, attempt, target_idx) % (base / 4 + 1)`.
  - Sleep only when delay > 0 and using `std::thread::sleep` inside the `spawn_blocking` worker when `backoff_base_ms > 0` (capped reasonably; unit tests can set `backoff_base_ms = 0` or small values and advance virtual `Clock` for cooldown testing).
- Build fallback `RouteSpec` entries inside `build_model_routes` (and expose `ModelRoutes::with_fallback` / `add_fallback_target` for deterministic tests using `ScriptedModelProvider` or mock `ModelProvider`s).

### 3. Pareto Efficiency Telemetry (`crates/lab/src/pareto.rs`)
- `ParetoEfficiencyMetrics`:
  - `success_per_1k_tokens: f64`
  - `success_per_usd: f64`
  - `p50_latency_ms: f64`
  - `p95_latency_ms: f64`
  - `tool_calls_per_task: f64`
  - `tool_retry_rate: f64`
- `ParetoEfficiencyInput` struct holding `successful_tasks`, `total_tasks`, `total_tokens`, `total_cost_usd`, `latencies_ms: Vec<f64>`, `total_tool_calls`, `tool_retries`.
- `compute_pareto_efficiency(&ParetoEfficiencyInput) -> ParetoEfficiencyMetrics` using nearest-rank percentile computation and zero-safe division.
- `SimCandidatePoint` (`id`, `passed`, `total`, `e_tok`, `cost_usd`, `p95_latency_ms`) and `is_pareto_dominated(candidate, frontier)` / `select_pareto_candidates(candidates)` maximizing pass rate (`passed / total`) and minimizing `(e_tok, cost_usd, p95_latency_ms)`.

### 4. Offline SIM Ledger & CLI (`crates/lab/src/sim.rs`, `main.rs`)
- `SimLedger`: `problems: Vec<SimProblemEntry>` matching `SIM.json` schema (`id`, `root_cause`, `failure_taxonomy`, `opened_round`, `model_condition`, `attempts`).
- `SimAttemptRecord`: `round`, `what`, `files`, `predicted`, `fixed`, `missed`, `passed`, `total`, `e_tok`, `cost_usd`, `p95_latency_ms`, `pareto_dominated`, `accepted`, `reason`.
- `ModelCondition`: `Universal` | `ModelSpecific(String)` (serialized cleanly in JSON).
- `classify_model_condition(observations: &[ModelTransferObservation], ni_margin: f64) -> ModelCondition`:
  - Evaluates pass-rate deltas (`candidate_rate - baseline_rate`) per tested model.
  - If all tested models show non-inferiority (`delta >= -ni_margin`) and at least one model improves (or all remain non-inferior across >= 2 models), classifies as `Universal`; if a candidate passes on one model (`delta > 0`) while regressing beyond `-ni_margin` on another model, quarantines to `ModelSpecific(best_model)`.
- CLI `monoharness-lab sim <init|record|status|select-pareto|export>` enforces `ensure_not_sealed_path` on all `--ledger` / `--out` / `--input` paths and runs 100% offline.

## Risks / Trade-offs

- **Primary retry + fallback latency**: Bounded by `max_retries`, `backoff_base_ms`, and `timeout_ms` so turns remain responsive; `backoff_base_ms = 0` allows instant deterministic tests.
- **TUI config schema parity**: Adding fields to `ModelConfig` requires matching entries in `CONFIG_KEYS`, `GatewayConfig::to_json_tree`, and `config_schema.rs`; running `cargo test -p monoharness-tui --test it settings_labels` verifies zero drift.
