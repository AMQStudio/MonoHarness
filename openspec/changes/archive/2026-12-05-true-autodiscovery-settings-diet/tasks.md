# Tasks

## 1. Compile-Time `schemars` Auto-Discovery in `crates/gateway`

- [x] 1.1 Add `schemars = "1.2"` to `crates/gateway/Cargo.toml` and derive `Serialize` + `JsonSchema` on `GatewayConfig` and its sub-structs (`crates/gateway/src/config/*.rs`) with doc-comment titles/descriptions, `#[schemars(range(...))]`, and minimal `#[schemars(extend(...))]` metadata (strictly provider-neutral). Verify compilation with `cargo check -p monoagens-gateway`.
- [x] 1.2 Implement the generic `descriptors_from_json_schema(...)` walker and `json_value_at_key(...)` in `crates/gateway/src/config_schema.rs`, replacing the ~1,700 lines of manual `SettingDescriptor` entries and replacing `diff_gateway_config_key` with generic JSON diffing over `serde_json::to_value`. Add a unit test proving a synthetic `#[derive(Serialize, JsonSchema)]` struct field is auto-discovered with zero manual registration. Verify with `cargo test -p monoagens-gateway --lib config_schema` and `config_keys`.
- [x] 1.3 Simplify `crates/gateway/src/concierge.rs` value inspection to reuse `json_value_at_key(&serde_json::to_value(&cfg), key)` instead of manual per-key match arms. Verify with `cargo test -p monoagens-gateway --test it concierge`.

## 2. Shared `schemars` Auto-Discovery & Value Lookup Diet in `crates/tui`

- [x] 2.1 Add `schemars = "1.2"` to `crates/tui/Cargo.toml`, derive `JsonSchema` on `TuiPreferences`, `ConversationPrefs`, and preference enums (`ThemePreset`, `MessageLayout`, `SidebarMode`, `MotionMode`, `ShimmerMode`, `IconMode`, `NotifyMode`), and replace the hand-written `tui_settings_schema()` in `crates/tui/src/config.rs` with `monoagens_gateway::descriptors_from_json_schema(&schemars::schema_for!(TuiPreferences), ...)`.
- [x] 2.2 Replace manual per-key value match tables in `crates/tui/src/settings.rs` and `crates/tui/src/settings_fields.rs` with generic `json_value_at_key` lookup over serialized `GatewayConfig` and `TuiPreferences`. Verify with `cargo test -p monoagens-tui`.

## 3. Workspace Verification & LOC Measurement

- [x] 3.1 Run `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p monoagens-gateway --lib`, `cargo test -p monoagens-gateway --test it -- --test-threads=1`, `cargo test -p monoagens-reason -p monoagens-valve -p monoagens-cli -p monoagens-tui`, and confirm net LOC reduction and 0 regressions.

## Workflow follow-up

- Archive `true-autodiscovery-settings-diet` once implemented and verified.
