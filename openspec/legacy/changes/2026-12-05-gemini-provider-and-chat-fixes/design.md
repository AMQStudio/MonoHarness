# Design

## Context

Live QA against Gemini exposed four distinct failures across four layers (`reason`, `gateway`, `core`, and `cli`). See `proposal.md` for motivation and `specs/` for the normative behavior contracts.

Key existing invariants and constraints:
- `OpenAiModelProvider` has explicit tests asserting `"store": false` in its request JSON; changing that globally is unnecessary once `gemini` has its own native dialect.
- `strict_thought_batch_schema()` and `strict_classification_verdict_schema()` generate JSON Schema Draft 2020-12 (`$schema`, `oneOf` for tagged enums, `additionalProperties: false`, explicit `required`) validated by `jsonschema::validator_for` in `crates/reason/tests/it/reason_suite.rs`.
- `parse_thought_output_with_options()` in `crates/reason/src/parse.rs` intentionally enforces strict `R | null` decoding and returns structured `FailedWake` diagnostics naming the offending field (`acts[0].act`, etc.).
- `Core::step` (`crates/core/src/turn/step.rs`) is sans-IO and deterministic; `Input::ModelResult` already looks up `core.store().get(request_id)` and `core.state().active_wake_snapshots.get(&request_id)`, whereas `Input::ModelFailure` currently hardcodes `PlaceId::new("unknown")`.

## Goals / Non-Goals

**Goals:**
- Route the built-in `gemini` catalog entry through a dedicated provider-neutral `Dialect::GenerateContentApi` (`GenerateContentModelProvider`) speaking the `generateContent` / `streamGenerateContent?alt=sse` REST API.
- Recover cleanly from single-shot schema/field mistakes (such as `act: "chat.speak"`) via one bounded repair retry in `GatewayModelExecutor` while keeping `parse.rs` strict.
- Make `monoagens chat --message` (text and `--json`) and piped mode fail fast on `Failure` events, exit `0` promptly on `think`-only turns, and write `<data_dir>/logs/chat.log`.
- Preserve causing `place` and provenance on `EventKind::Failure` and record the configured `[model].daily_token_budget` in `EventKind::ConfigLoaded`.

**Non-Goals:**
- Modifying `OpenAiModelProvider` to stop sending `"store": false` (OpenAI-compatible providers keep `"store": false`).
- Adding heuristic act-kind rewriting or silent schema relaxation inside `crates/reason/src/parse.rs`.
- Adding a Gemini-specific external SDK dependency; `GenerateContentModelProvider` uses the existing `reqwest::blocking::Client` and `sse::read_sse` already used by `openai.rs` and `messages.rs`.

## Decisions

### Decision 1: Dedicated `Dialect::GenerateContentApi` and `GenerateContentModelProvider`
- **Choice**: Add `Dialect::GenerateContentApi` (`"generate_content_api"`) to `crates/reason/src/model/catalog.rs`, switch `gemini` in `catalog.toml` to `dialect = "generate_content_api"` and `base_url = "https://generativelanguage.googleapis.com/v1beta"`, and implement `GenerateContentModelProvider` (`crates/reason/src/model/generate_content.rs`) with provider-neutral naming to satisfy `source_scan_provider_and_gateway_sources_are_provider_neutral`.
- **Alternatives considered**:
  - *Conditional `"store"` flag in `OpenAiModelProvider` + keeping Gemini on `/v1beta/openai`*: Rejected because Gemini's OpenAI-compat layer still mishandles `oneOf` schemas, lacks native `usageMetadata` (`cachedContentTokenCount`, `thoughtsTokenCount`) fidelity, and a dedicated native REST provider was requested.
- **Wire details**:
  - **URLs**: Normalize any optional `models/` prefix off `request.model`, then post to `{base}/models/{model}:generateContent` (blocking) or `{base}/models/{model}:streamGenerateContent?alt=sse` (streaming). `CatalogEntry::chat_endpoint` returns `{base}/models` for `GenerateContentApi`; `GenerateContentModelProvider` normalizes any trailing `/` or `/models` suffix on `base_url`.
  - **Auth & Redaction**: Pass the key in `x-goog-api-key` header (never in URL query parameters for generation calls); scrub secrets on every error via `redact_secrets`.
  - **Payload**:
    - Merge `System` and `Developer` messages into top-level `"system_instruction": { "parts": [{ "text": ... }] }`.
    - Map `User` (`"user"`) and `Assistant` (`"model"`) messages into `"contents"`, encoding `Image` and `AudioVoice` attachments as `"inline_data": { "mime_type", "data" }` and other attachment slots as text placeholders matching `messages.rs`.
    - Populate `"generationConfig"` with `maxOutputTokens`, optional `temperature`, and for strict schema modes `responseMimeType: "application/json"` plus `responseJsonSchema: anyof_response_schema(...)`.
    - Leave `thinkingConfig` unset by default because `generateContent` rejects `thinkingConfig` on models that do not support thinking.
  - **Schema conversion (`anyof_response_schema`)**: Recursively convert `"oneOf"` arrays into `"anyOf"` and strip `"$schema"` keys while preserving `strict_thought_batch_schema()` untouched for Draft 2020-12 and OpenAI.
  - **Response & SSE decoding**: Skip `part.thought == Some(true)` parts if returned by thinking models, concatenate visible text parts from `candidates[0].content.parts`, map `usageMetadata` (`promptTokenCount`, `candidatesTokenCount` + `thoughtsTokenCount` into `TokenUsage`), and fold `:streamGenerateContent?alt=sse` chunks through a new `GenerateContentStreamFolder` in `crates/reason/src/model/sse.rs` before handing off to `decode_model_response`.

### Decision 2: Single Bounded Schema-Repair Retry in `GatewayModelExecutor`
- **Choice**: Keep `parse.rs` strict; in `GatewayModelExecutor::execute_prepared_cancellable`, if a `ModelPurpose::Reason` or `ModelPurpose::Consolidate` call fails with `ProviderFailureClass::InvalidOutput` and `failure.failed_wake.is_some()`, issue at most one synchronous-on-worker repair retry before claiming completion.
- **Alternatives considered**:
  - *Retrying inside `Core::step` via a new `Effect::Model` loop*: Adds state-machine complexity and risks double-recording `WakeStarted` / replay churn.
  - *Rewriting `act: "chat.speak"` silently in `parse.rs`*: Only masks one symptom and weakens the strict `R | null` contract.
- **Execution details**:
  - On the first `InvalidOutput` with `FailedWake`, record the failed attempt in `DiagnosticSink` (and any token usage in `DailyBudgetTracker`), check `!call.is_claimed()` and remaining timeout (`remaining_ms > 500`), then build a repair `ModelRequest` appending:
    1. `Assistant`: the raw invalid text (if available / bounded, or a short summary when absent from `ModelCallFailure`) — wait: `ModelCallFailure` does not currently carry `raw_text`! Adding `pub raw_text: Option<String>` (default `None`, populated in `decode_model_response`) lets the repair prompt show the model its exact invalid JSON (bounded to e.g. 4 KiB) alongside the `FailedWake` error (`field` + `reason`, plus valid `act` kind reminder when `field.ends_with(".act")`).
    2. `User`: concise repair instruction naming `fw.field` and `fw.reason`.
  - Defer `PreviewHub` `PreviewEnd` publication until the final attempt finishes, and on attempt 2 disable streaming preview (`provider.invoke`) so partial broken JSON from attempt 1 is not interleaved with attempt 2 drafts (or clear/overwrite cleanly on completion).
  - If attempt 2 succeeds, emit `Input::ModelResult`; if it fails or times out, emit `Input::ModelFailure`.

### Decision 3: `monoagens chat` Batch Failure/Completion Loop & `chat.log`
- **Choice**: Extract a shared turn-completion poller in `crates/cli/src/commands/chat.rs` used by batch mode (checking `rendered_bubbles` plus `EventDetail::Failure` and `DecisionOutcome::Processed` without `Action` every 20 ms / every 4th 5 ms poll instead of 40 polls).
- **Behavior**:
  - When a `Failure` event is observed (or `max_wait_polls` expires), record the error string, print `[error {component}] {detail}` to `err` (unless `--json`), and finish `cmd_chat` with exit code `1`.
  - In `--json` mode, emit `"status": "error"` and `"errors": [...]` alongside `"responses"` and `"events_recorded"` whenever any turn failed or timed out; preserve `"status": "ok"` when all turns succeeded (including `think`-only / `Silent` turns).
  - In `cmd_chat` (via `boot_gateway_runtime` or directly after boot), instantiate `RunLog::new(clock, handle.diagnostics().clone(), Some(store_dir.join("logs").join("chat.log")))` and call `runlog.attach_diagnostics(handle.diagnostics())`, matching `serve` (`gateway.log`) and `tui` (`tui.log`).

### Decision 4: `Input::ModelFailure` Provenance & `ConfigLoaded` Budget Sync
- **Choice**:
  - In `crates/core/src/turn/step.rs` (`Input::ModelFailure`), look up `core.store().get(request_id)` (when `request_id.as_u64() != 0`) and `core.state().active_wake_snapshots.get(&request_id)`. When `Some(cause)` is found, build `EventRecord::derived_from(&cause, EventKind::Failure, now, ActorId::new("core"), wake_place.unwrap_or_else(|| cause.place.clone()), cause.audience.clone(), Some(cause.taint), ...)`. Otherwise, fall back to `wake_place` if present, or `PlaceId::new("unknown")`.
  - In `crates/gateway/src/config.rs` (`GatewayConfig::load_core_config`), set `loaded.config.daily_budget_limit = self.model.daily_token_budget as f64;` before `loaded.config.validate()` and digest computation.

## Risks / Trade-offs

- **Mock/test catalog assertions**: `crates/reason/tests/it/catalog_tests.rs` currently asserts `("gemini", Dialect::OpenAiChat, "https://generativelanguage.googleapis.com/v1beta/openai")` -> Update this test and add dedicated `generate_content_api` tests.
- **Repair retry latency & token spend**: On a persistent schema violation, total model calls for that wake become `2` instead of `1` -> Bounded strictly to `1` retry, skipped if cancelled or remaining turn timeout is insufficient, and both calls are audited in `DiagnosticSink` and `DailyBudgetTracker`.
- **`chat --message --json` exit code on failure**: Scripts checking exit code `0` for a failing provider will now receive exit code `1` and `"status": "error"` -> Directly fixes Bug #2; successful silent/think-only turns still return `0` and `"status": "ok"`.
- **Gemini `raw_text` on `ModelCallFailure`**: Adding `raw_text: Option<String>` with `#[serde(default)]` to `ModelCallFailure` is backward-compatible for serialization, and must be initialized in all `ModelCallFailure { ... }` struct literals across `crates/reason`, `crates/gateway`, and `crates/lab` -> Checked via compiler across the workspace.
