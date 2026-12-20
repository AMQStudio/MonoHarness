# Proposal

## Why

Change 2 (`schema-driven-config-and-tui`) unified configuration metadata into `crates/gateway/src/config_schema.rs`, but hand-wrote every `SettingDescriptor` struct literal (`2,186` LOC) plus manual key-by-key diff/value match tables across `config_schema.rs`, `concierge.rs`, `tui/src/config.rs`, `tui/src/settings.rs`, and `tui/src/settings_fields.rs`. Replacing those manual tables with compile-time `schemars 1.2` (`#[derive(JsonSchema)]`) reflection and generic `serde_json::Value` traversal achieves true zero-boilerplate auto-discovery and cuts ~2,000+ LOC while preserving 100% of existing behavior, UX, and safety invariants.

## What Changes

- **Compile-time `schemars` auto-discovery in `crates/gateway`:**
  - Add `schemars = "1.2"` (already pinned in workspace `Cargo.lock`) to `crates/gateway` and `crates/tui`.
  - Derive `Serialize` + `JsonSchema` on `GatewayConfig` and its configuration structs with concise doc-comment titles/descriptions and `#[schemars(range(...), extend(...))]` metadata directly on fields.
  - Replace the ~1,700 lines of hand-written `SettingDescriptor` entries in `crates/gateway/src/config_schema.rs` with a generic `descriptors_from_json_schema(...)` walker over `schemars::schema_for!(GatewayConfig)` (plus compact secret/exclusion definitions).
  - Replace the hand-coded `diff_gateway_config_key` match table in `config_schema.rs` and manual key-value match tables in `concierge.rs` with generic dotted-path lookup over `serde_json::to_value(&cfg)`.
- **Shared `schemars` auto-discovery and value lookup in `crates/tui`:**
  - Derive `JsonSchema` on `TuiPreferences` / `ConversationPrefs` and enums (`ThemePreset`, `MessageLayout`, `SidebarMode`, `MotionMode`, `ShimmerMode`, `IconMode`, `NotifyMode`) and generate `tui_settings_schema()` directly via `monoagens_gateway::descriptors_from_json_schema(&schemars::schema_for!(TuiPreferences), ...)`, removing the hand-written `tui_settings_schema()` table.
  - Replace manual per-key `match id` value getters in `crates/tui/src/settings.rs` and `crates/tui/src/settings_fields.rs` with generic dotted-path lookup over `serde_json::to_value(&cfg)` / `serde_json::to_value(&prefs)`.

### Out of Scope
- Changing any user-facing `config.schema` wire format, TUI keyboard/mouse interactions, Valve security rules, or `crates/core` / `crates/protocol`.

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `config-schema-registry`: Derive `SettingDescriptor` metadata, types, bounds, defaults, and value diffing automatically from Rust `#[derive(JsonSchema)]` / `Serialize` configuration structs rather than hand-maintained per-key descriptor tables.

## Impact

- **Crates:** `crates/gateway` (`Cargo.toml`, `config/*.rs`, `config_schema.rs`, `concierge.rs`), `crates/tui` (`Cargo.toml`, `config.rs`, `theme.rs`, `notify.rs`, `settings.rs`, `settings_fields.rs`).
- **Expected LOC Impact:** Net reduction of ~1,800–2,300+ non-test Rust LOC across `crates/gateway` and `crates/tui` with zero behavior regression.
