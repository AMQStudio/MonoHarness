# config-schema-registry Specification

## Purpose

Defines a declarative single-source-of-truth configuration schema registry (`config.schema`) and unified built-in plugin preset registry in Gateway, ensuring parser coverage, live-vs-restart parity, and shared metadata across Gateway, CLI, TUI, and downstream tooling.

## Requirements

### Requirement: Declarative Single-Source-of-Truth Configuration Schema
`monoharness-gateway` SHALL maintain a declarative registry of `SettingDescriptor` entries covering every configuration key parsed from `monoharness.toml` and `secrets.toml` (or listing non-UI exclusions with reasons). Each descriptor SHALL carry `key`, `label`, plain-language `description`, `section`, typed `kind`, `tier` (`Primary`/`Advanced`), `apply_mode` (`Live`/`RestartRequired`), and non-secret `default_value`, verified by a parser-coverage test.

#### Scenario: New parser key without a schema descriptor fails coverage verification
- **WHEN** a new key is added to `GatewayConfig` parsing without a matching `SettingDescriptor` or documented exclusion entry
- **THEN** the Gateway schema coverage test fails and names the unregistered key.

#### Scenario: Secret descriptors never carry plaintext values
- **WHEN** the schema registry is serialized to JSON
- **THEN** every `Secret` descriptor contains metadata only (`key`, `label`, `description`, `kind`, `tier`, `apply_mode`, optional environment variable hint) and contains zero plaintext secret values.

### Requirement: Gateway `config.schema` Admin RPC
The Gateway admin RPC surface SHALL expose `config.schema` alongside `config.get`, `config.apply`, and `config.reload`, returning the versioned schema payload containing section ordering, all `SettingDescriptor` entries, and built-in plugin preset metadata.

#### Scenario: Attached client retrieves live schema over admin socket
- **WHEN** an attached TUI or admin client invokes `config.schema`
- **THEN** Gateway returns a deterministic JSON payload listing sections, all `SettingDescriptor` entries with their `kind`, `tier`, `apply_mode`, `label`, `description`, and `default_value`, plus built-in plugin presets.

### Requirement: Schema-Derived `restart_required` Classification Parity
`GatewayOwner`'s `ReloadReport::restart_required` computation in `config.apply` and `config.reload` SHALL derive whether a changed configuration key requires a restart directly from the `SettingDescriptor.apply_mode` metadata in the configuration schema rather than maintaining a separate hand-coded restart-key list.

#### Scenario: Restart-required badge matches `ReloadReport.restart_required` identically
- **WHEN** a key whose `SettingDescriptor.apply_mode` is `RestartRequired` (such as `runtime.action_timeout_ms` or `embed.backend`) is modified via `config.apply`
- **THEN** `ReloadReport.restart_required` includes that key, whereas modifying a `Live` key (such as `soul.language` or `valve.quiet_hours`) applies immediately with an empty `restart_required` list.

### Requirement: Unified Built-In Plugin Preset Registry
`monoharness-gateway` SHALL expose a single canonical registry of built-in plugin presets (`id`, `label`, `description`, `kind`, `tier` [`Production` | `Experimental`], binary name, default arguments, dependencies, and secret/pairing hints) consumed by both `monoharness-cli` (`monoharness plugin`) and `monoharness-tui` (`/settings` -> Plugins) instead of independent per-crate preset tables.

#### Scenario: CLI and TUI report identical built-in plugin catalog
- **WHEN** `monoharness plugin list --json` and TUI `/settings` -> Plugins enumerate built-in presets
- **THEN** both source their entries from the single Gateway registry with identical IDs, kinds, tiers (`Production` for `telegram`, `whatsapp`, `web-search`, `workspace`, `pdf-reader`, `mcp-bridge`, `cli`; `Experimental` for `a2a-bridge`, `ros2-bridge`, `voice`), binary names, and default arguments.

### Requirement: Compile-Time Struct Reflection Auto-Discovery (`JsonSchema`)
`monoharness-gateway` and `monoharness-tui` SHALL auto-discover `SettingDescriptor` entries (key, title/label, description, typed `SettingKind`, numeric bounds, enum options, defaults, `tier`, `apply_mode`, and `security_sensitive`) directly by walking `schemars::JsonSchema` generated from `GatewayConfig` and `TuiPreferences` structs, and SHALL read and diff non-secret config values generically by dotted key path over serialized config JSON without per-key match tables.

#### Scenario: Adding a new field to a `JsonSchema` config struct auto-discovers it
- **WHEN** a new typed field with doc comments is added to a `#[derive(Serialize, JsonSchema)]` configuration struct walked by `descriptors_from_json_schema`
- **THEN** the walker emits a matching `SettingDescriptor` with its dotted key, inferred `SettingKind`, bounds/enum options, default value, and fail-safe defaults (`SettingTier::Advanced`, `ApplyMode::RestartRequired`) with zero manual registration code.

#### Scenario: Generic JSON value diffing drives `ReloadReport::restart_required` without a per-key match table
- **WHEN** any `RestartRequired` field on `GatewayConfig` changes between old and new configs
- **THEN** `restart_required_keys(&old, &new)` detects the difference via generic dotted-path JSON comparison and includes that key automatically.
