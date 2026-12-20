# Design

## Context

See `proposal.md`. `schemars 1.2` is already pinned in workspace `Cargo.lock` (used in `crates/protocol`). `crates/gateway/src/config_schema.rs` currently spans 2,186 LOC because every field of `GatewayConfig` is manually re-declared as a `SettingDescriptor` struct literal and manually matched in `diff_gateway_config_key`, while `crates/tui/src/config.rs` manually re-declares all 19 `TuiPreferences` fields and `settings.rs`/`settings_fields.rs`/`concierge.rs` maintain separate per-key value lookup match arms.

## Goals / Non-Goals

**Goals:**
- Derive `SettingDescriptor` lists automatically from `schemars::schema_for!(T)` using one shared `descriptors_from_json_schema` walker in `crates/gateway/src/config_schema.rs`.
- Keep the external `ConfigSchema` JSON contract, `config.schema` RPC payload, `Primary`/`Advanced` tiers, `Live`/`RestartRequired` apply modes, `security_sensitive` parity with Valve, and all 501 existing tests 100% intact.
- Cut ~1,800–2,300+ LOC of manual boilerplate cleanly.

**Non-Goals:**
- Altering `monoagens.toml` or `tui.toml` file formats, TUI interaction semantics, or `crates/core` / `crates/protocol`.

## Decisions

### 1. Derive `Serialize` + `JsonSchema` on `GatewayConfig` (and `JsonSchema` on `TuiPreferences`)
- Use `schemars 1.2` attributes directly on struct fields:
  - `/// # Friendly Label\n/// Plain-language description.` -> populates JSON Schema `title` and `description` automatically.
  - `#[schemars(range(min = ..., max = ...))]` -> populates `minimum`/`maximum` automatically.
  - `#[schemars(extend("x-tier" = "primary", "x-apply" = "live", "x-section" = "...", "x-subsection" = "...", "x-view" = "...", "x-path" = "exists"|"any", "x-template-key" = "..."))]` -> attaches minimal domain metadata only where it differs from fail-safe defaults (`tier = Advanced`, `apply_mode = RestartRequired`, `section = top_level_segment`, `security_sensitive = is_security_sensitive_config_key(key)`).
- Keep a compact ~25-line list for `secrets.toml` metadata (`Secret` descriptors never live on `GatewayConfig` by invariant) and documented `exclusions`.

### 2. One Generic `descriptors_from_json_schema` Walker + `json_value_at_key`
- Export `pub fn descriptors_from_json_schema(root_schema: &schemars::Schema, default_json: &serde_json::Value, opts: &SchemaWalkOptions) -> Vec<SettingDescriptor>` and `pub fn json_value_at_key<'a>(root: &'a Value, key: &str) -> Option<&'a Value>` from `monoagens_gateway::config_schema`.
- Walker resolves `$defs` / `$ref`, unwraps `Option<T>` (`anyOf` / `oneOf` with `null` -> sets `optional: true`), maps JSON Schema `boolean` -> `Bool`, `enum`/`oneOf` strings -> `Enum`, `integer`/`number` + `minimum`/`maximum` -> `Number`, `array` -> `List`, `object` with `additionalProperties` -> `Map` or template sub-fields, `string` (with `x-path` or `PathBuf`) -> `Path` / `Text`, and populates `default_value` directly from `json_value_at_key(default_json, &key)`!
- `restart_required_keys(old, new)` serializes `old` and `new` once to `serde_json::Value` and checks `json_value_at_key(&old_v, &d.key) != json_value_at_key(&new_v, &d.key)` for every `ApplyMode::RestartRequired` descriptor (eliminating `diff_gateway_config_key` completely!).
- `concierge.rs::system.config_inspect` and `tui/src/{settings,settings_fields}.rs` use `json_value_at_key` directly instead of per-key `match` arms.

### 3. Provider-Neutrality Preservation
- All doc comments and `#[schemars(...)]` strings in `crates/gateway/src/` MUST remain strictly provider-neutral (zero brand names like Anthropic/Gemini) so `reason_suite::source_scan_provider_and_gateway_sources_are_provider_neutral` continues to pass.

## Risks / Trade-offs

- **Key naming mismatch between `GatewayConfig` Rust fields and `monoagens.toml` keys** (e.g., `persons` vs `[[person]]`, `valve.rules.*` flattened into `[valve].*`, `rbac` flattened into `[roles]`/`[places]`/`[permission_bases]`) → Handle cleanly with `#[serde(flatten)]` / `#[serde(rename = "...")]` on `GatewayConfig` or a small `#[derive(JsonSchema)]` schema projection struct for flattened/table sections (`roles`, `places`, `permission_bases`, `person`, `plugins`), verified by the existing 100% parser-leaf coverage test (`config_keys::tests::parser_keys_are_listed`) and `every_setting_descriptor_matches_valve_security_sensitivity_classification`.
