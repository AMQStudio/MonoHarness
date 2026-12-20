# Spec Delta

## ADDED Requirements

### Requirement: Reasoning and Consolidation Calls Retry Once on Schema Validation Failure
When a `Reason` or `Consolidate` model call returns `InvalidOutput` with a `FailedWake` diagnostic (such as an unknown `act` kind or missing required field), the Gateway model executor SHALL issue at most one bounded repair retry carrying the diagnostic before emitting `Input::ModelFailure`.

#### Scenario: Wrong act kind recovers on the single repair retry
- **WHEN** a model initially replies with `{"protocol_version":{"major":1,"minor":0},"acts":[{"act":"chat.speak",...}]}` (`unknown act kind 'chat.speak'`) and replies with valid `act: "act"` JSON on the repair prompt
- **THEN** the Gateway executes two model calls, records both in diagnostics and token budget tracking, and submits `Input::ModelResult` with the repaired acts to Core

#### Scenario: Repeated schema violation emits ModelFailure after one retry
- **WHEN** both the initial call and the single repair retry fail schema validation with `FailedWake`
- **THEN** the Gateway stops after two total attempts and submits `Input::ModelFailure` to Core

### Requirement: Model Failure Events Preserve Causing Place and Provenance
When Core records `Input::ModelFailure` for a non-zero `request_id`, it SHALL resolve the causing event and active wake snapshot to stamp the resulting `EventKind::Failure` record with the actual `place`, `audience`, `origin_actor`, `taint`, and `caused_by` rather than `"unknown"`.

#### Scenario: Model failure during a CLI turn carries cli:terminal place
- **WHEN** a model call triggered by a percept at `PlaceId("cli:terminal")` fails and submits `Input::ModelFailure { request_id, .. }`
- **THEN** the stored `EventKind::Failure` record has `place == "cli:terminal"` and includes `request_id` in `caused_by`

### Requirement: ConfigLoaded Reflects Configured Daily Token Budget
`GatewayConfig::load_core_config` SHALL synchronize `CoreConfig::daily_budget_limit` with `[model].daily_token_budget` so `EventKind::ConfigLoaded` records the configured budget limit rather than the static `100_000.0` default.

#### Scenario: Custom daily_token_budget appears in ConfigLoaded event
- **WHEN** `monoagens.toml` sets `[model].daily_token_budget = 2000000` and the Gateway boots
- **THEN** the recorded `EventKind::ConfigLoaded` event detail has `daily_budget_limit == 2_000_000.0`
