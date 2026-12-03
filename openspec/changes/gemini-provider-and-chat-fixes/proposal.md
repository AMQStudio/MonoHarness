# Proposal

## Why

Live end-to-end QA against Google Gemini uncovered four bugs blocking real-world model execution, CLI batch diagnostics, and audit accuracy: the built-in `gemini` catalog entry routed through the OpenAI-compatible adapter sends `"store": false` (rejected with HTTP 400 `Unknown name "store"`) and suffers from OpenAI-compat schema mismatches, `monoagens chat --message` ignores `Failure` events and exits `0` with empty output after polling for the full timeout, a single malformed `act` field (`act: "chat.speak"`) drops the entire turn with no repair retry, and failure/config/chat audit records emit `"unknown"` place, stale default `100000` budget limits, and no runtime log file. Replacing Gemini's OpenAI-compat routing with a dedicated native Gemini API provider and fixing the batch failure loop, schema-repair retry, and audit/logging gaps resolves all four issues together.

## What Changes

- **Dedicated Native `generate_content_api` Dialect (`GenerateContentModelProvider`)**:
  - Introduce `Dialect::GenerateContentApi` (`"generate_content_api"`) and implement a dedicated provider-neutral `GenerateContentModelProvider` (`GenerateContentModelConfig`) targeting the native `generateContent` REST API (`POST {base}/models/{model}:generateContent` and `:streamGenerateContent?alt=sse`) with `x-goog-api-key` authentication, `system_instruction`, `contents`, `generationConfig` (`maxOutputTokens`, `temperature`, `responseMimeType: "application/json"`, `responseJsonSchema` with `oneOf`→`anyOf` normalization), `usageMetadata` extraction, and SSE stream folding (`GenerateContentStreamFolder`).
  - Switch the built-in `gemini` entry in `catalog.toml` from `dialect = "openai_chat"` (`.../v1beta/openai`) to `dialect = "generate_content_api"` (`https://generativelanguage.googleapis.com/v1beta`), keeping `OpenAiModelProvider`'s `"store": false` behavior intact for OpenAI-compatible providers.
- **CLI `monoagens chat` Batch Failure Detection & Runtime Log**:
  - Update `cmd_chat` batch/piped mode to inspect `EventDetail::Failure` and `think`-only `DecisionOutcome::Processed` events since `before_events` (matching interactive mode), failing promptly instead of sleeping ~60–74 s and exiting `0` with `"status": "ok", "responses": []`.
  - In batch mode, exit with status code `1` on turn failure or timeout, print `[error <component>] <detail>` in text mode, and emit `"status": "error"` with an `"errors"` array in `--json` mode.
  - Attach a rotating `RunLog` file at `<data_dir>/logs/chat.log` mirrored from `DiagnosticSink` during `monoagens chat`.
- **Single Schema-Repair Retry on `InvalidOutput` (`FailedWake`)**:
  - Keep `parse_thought_output_with_options` strict, and add at most one bounded schema-repair retry in `GatewayModelExecutor` when a `Reason` or `Consolidate` call fails with `ProviderFailureClass::InvalidOutput` and `failed_wake.is_some()`, passing the offending output and `FailedWake` field diagnostic back to the model within the remaining turn timeout/cancellation guard.
- **Core Failure Place & `ConfigLoaded` Budget Audit Fixes**:
  - Update `Input::ModelFailure` handling in `Core` (`step.rs`) to resolve the causing event (`request_id`) and `active_wake_snapshots` so `EventKind::Failure` records the actual `place`, `audience`, `origin_actor`, `taint`, and `caused_by` instead of hardcoding `PlaceId::new("unknown")`.
  - Synchronize `CoreConfig::daily_budget_limit` with `[model].daily_token_budget` inside `GatewayConfig::load_core_config` so `EventKind::ConfigLoaded` records the configured budget limit instead of the `100_000.0` default.

## Capabilities

### New Capabilities

_(none — all changes extend or fix existing documented capabilities)_

### Modified Capabilities

- `model-provider-catalog`: Add the dedicated `generate_content_api` wire dialect (`GenerateContentModelProvider`) and route the built-in `gemini` catalog entry through Google's native REST API (`generateContent` / `streamGenerateContent`) with `responseJsonSchema` (`anyOf`) support instead of `openai_chat`.
- `cli-interactive-chat`: Make batch `monoagens chat --message` / piped execution detect `Failure` and `think`-only completions promptly, return non-zero exit codes and `--json` error status on failures/timeouts, and write runtime diagnostics to `<data_dir>/logs/chat.log`.
- `runtime-hotfixes`: Add bounded 1× schema-repair retry on `FailedWake` output parse errors, preserve causing-event `place` and provenance on `EventKind::Failure`, and synchronize `ConfigLoaded.daily_budget_limit` with `[model].daily_token_budget`.

## Impact

- **`crates/reason`**: `catalog.rs` (`Dialect::GenerateContentApi`), `catalog.toml` (`gemini` entry), new `model/generate_content.rs`, `model/sse.rs` (`GenerateContentStreamFolder`), `model/mod.rs`, `parse.rs` (`anyof_response_schema` helper for `responseJsonSchema`), `lib.rs`, plus catalog/provider/streaming tests.
- **`crates/gateway`**: `provider.rs` (`Dialect::GenerateContentApi` wiring and bounded 1× schema-repair retry in `GatewayModelExecutor::execute_prepared_cancellable`), `config.rs` (`load_core_config` syncing `daily_budget_limit` from `model.daily_token_budget` and optional `"generate_content_api"` dialect parsing for custom providers).
- **`crates/core`**: `turn/step.rs` (`Input::ModelFailure` causing-event / `active_wake_snapshots` place & metadata resolution).
- **`crates/cli`**: `commands/chat.rs` (batch failure/`Processed` polling, exit code `1` + `--json` error reporting, and `RunLog` attachment to `<data_dir>/logs/chat.log`).
- **Breaking / Contract notes**: None for `OpenAiModelProvider` (`"store": false` stays unchanged). `monoagens chat --message --json` adds `"status": "error"` and `"errors"` only when a batch turn fails or times out (existing `"status": "ok", "responses": [...], "events_recorded": N` shape is preserved on success).
