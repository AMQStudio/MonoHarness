# Tasks

## 1. Dedicated Native `generate_content_api` Dialect

- [x] 1.1 Add `Dialect::GenerateContentApi` (`"generate_content_api"`) to `crates/reason/src/model/catalog.rs`, update `CatalogEntry::chat_endpoint` and `crates/reason/src/model/catalog.toml` so `gemini` uses `dialect = "generate_content_api"` and `base_url = "https://generativelanguage.googleapis.com/v1beta"`, update `crates/reason/tests/it/catalog_tests.rs`, and verify `cargo test -p monoagens-reason --test it catalog_tests` passes.
- [x] 1.2 Add `anyof_response_schema` in `crates/reason/src/parse.rs` (converting `oneOf` to `anyOf` and stripping `$schema` without altering `strict_thought_batch_schema()`), add `GenerateContentStreamFolder` in `crates/reason/src/model/sse.rs`, and implement `GenerateContentModelConfig` / `GenerateContentModelProvider` in `crates/reason/src/model/generate_content.rs` (exported in `crates/reason/src/model/mod.rs` and `crates/reason/src/lib.rs`) supporting `generateContent`, `streamGenerateContent?alt=sse`, `x-goog-api-key`, `system_instruction`, `contents` (text + `inline_data`), `generationConfig`, `usageMetadata`, and secret-redacted HTTP error classification; verify with unit/integration tests in `crates/reason/tests/it/provider_catalog_tests.rs` and `crates/reason/tests/it/streaming_tests.rs` (`cargo test -p monoagens-reason`).
- [x] 1.3 Wire `Dialect::GenerateContentApi` in `crates/gateway/src/provider.rs` (`build_catalog_provider`) and support `dialect = "generate_content_api"` for custom providers in `crates/gateway/src/config.rs`; add a mock Gemini catalog provider test in `crates/gateway/tests/it/catalog_provider_tests.rs` and verify `cargo test -p monoagens-gateway --test it catalog_provider_tests` passes.

## 2. Schema-Repair Retry & Core Audit Fixes

- [x] 2.1 Add `#[serde(default)] pub raw_text: Option<String>` to `ModelCallFailure` in `crates/reason/src/model/mod.rs` (populated in `decode_model_response`, updated across struct literals), and implement the single bounded schema-repair retry in `GatewayModelExecutor::execute_prepared_cancellable` (`crates/gateway/src/provider.rs`) when `Reason` or `Consolidate` fails with `ProviderFailureClass::InvalidOutput` and `failed_wake.is_some()`; add integration tests verifying 1× recovery (e.g. `act: "chat.speak"`) and stop-after-two-attempts failure in `crates/gateway/tests/it/gateway_tests.rs` (`cargo test -p monoagens-gateway --test it gateway_tests`).
- [x] 2.2 Update `Input::ModelFailure` handling in `crates/core/src/turn/step.rs` to resolve the causing event (`request_id`) and `active_wake_snapshots` so `EventKind::Failure` records the actual `place`, `audience`, `origin_actor`, `taint`, and `caused_by` (falling back to `"unknown"` only when absent); add a test in `crates/core/tests/it/` and verify `cargo test -p monoagens-core` passes.
- [x] 2.3 Synchronize `loaded.config.daily_budget_limit = self.model.daily_token_budget as f64;` in `GatewayConfig::load_core_config` (`crates/gateway/src/config.rs`); add a test asserting `EventKind::ConfigLoaded` carries the configured `[model].daily_token_budget` and verify `cargo test -p monoagens-gateway` passes.

## 3. CLI `monoagens chat` Batch Failure Detection & Runtime Log

- [x] 3.1 Update batch/`stdin` polling in `crates/cli/src/commands/chat.rs` to detect `EventDetail::Failure`, `DecisionOutcome::Processed` without `Action`, and timeouts using a shared helper, print `[error {component}] {detail}` to `stderr` in text mode, return `"status": "error"` with `"errors"` in `--json` mode, and exit with code `1` on failure or timeout; add batch failure and think-only tests in `crates/cli/tests/cli_tests.rs` and verify `cargo test -p monoagens-cli` passes.
- [x] 3.2 Attach a rotating `RunLog` file at `<data_dir>/logs/chat.log` (mirrored from `DiagnosticSink`) during `cmd_chat` in `crates/cli/src/commands/chat.rs`, add a test in `crates/cli/tests/cli_tests.rs` asserting `<data_dir>/logs/chat.log` is created with redacted diagnostic entries, and verify `cargo test -p monoagens-cli` passes.

## 4. Workspace Verification

- [x] 4.1 Run `cargo clippy --workspace -- -D warnings` and `cargo test -p monoagens-reason -p monoagens-core -p monoagens-gateway -p monoagens-cli` to verify zero warnings and all crate tests pass together.

## Workflow follow-up

- Archive the change with `openspec archive gemini-provider-and-chat-fixes` after implementation and review pass.
