# Spec Delta: `config-schema-registry`

## ADDED Requirements

### Requirement: Compile-Time Struct Reflection Auto-Discovery (`JsonSchema`)
`crates/gateway` and `crates/tui` SHALL auto-discover `SettingDescriptor` entries (key, title/label, description, typed `SettingKind`, numeric bounds, enum options, defaults, `tier`, `apply_mode`, and `security_sensitive`) directly by walking `schemars::JsonSchema` generated from `GatewayConfig` and `TuiPreferences` structs, and SHALL read and diff non-secret config values generically by dotted key path over serialized config JSON without per-key match tables.

#### Scenario: Adding a new field to a `JsonSchema` config struct auto-discovers it
- **WHEN** a new typed field with doc comments is added to a `#[derive(Serialize, JsonSchema)]` configuration struct walked by `descriptors_from_json_schema`
- **THEN** the walker emits a matching `SettingDescriptor` with its dotted key, inferred `SettingKind`, bounds/enum options, default value, and fail-safe defaults (`SettingTier::Advanced`, `ApplyMode::RestartRequired`) with zero manual registration code.

#### Scenario: Generic JSON value diffing drives `ReloadReport::restart_required` without a per-key match table
- **WHEN** any `RestartRequired` field on `GatewayConfig` changes between old and new configs
- **THEN** `restart_required_keys(&old, &new)` detects the difference via generic dotted-path JSON comparison and includes that key automatically.
