# Design

## Context

See `proposal.md` for motivation and scope. Assumes Change 1 (`runtime-wiring-fixes-and-cleanup`) is archived first (so all 8 `[valve]` rule toggles live in `GatewayConfig`, `ReloadReport::restart_required` exists, and `plugins/soul-tuning` has been removed).

Currently:
- `crates/gateway/src/config_keys.rs` holds flat `&[&str]` lists (`CONFIG_KEYS`, `SECRET_KEYS`) checked against `GatewayConfig` parser leaves, carrying zero types, labels, descriptions, tiers, or apply modes.
- `crates/gateway/src/owner.rs` maintains a separate restart-key comparison list for `ReloadReport::restart_required`.
- `crates/cli/src/commands/plugin.rs` (`BUILTIN_PRESETS`) and `crates/tui/src/config.rs` duplicate the built-in plugin catalog.
- `crates/tui/src/settings.rs` and `crates/tui/src/settings_fields.rs` hand-code every setting row, enum list, numeric bound, description, and field dispatch.

Architectural invariants (`ARCHITECTURE.md`):
- `crates/core` and `crates/protocol` MUST NOT change and MUST remain completely unaware of `monoagens.toml`, schemas, or TUI presentation.
- `crates/gateway` stays UI-agnostic (owns `monoagens.toml` & `secrets.toml` schema + plugin presets; does NOT know `tui.toml` Appearance/Keybindings keys).

## Goals / Non-Goals

**Goals:**
- Make `crates/gateway` the single source of truth for all `monoagens.toml`/`secrets.toml` setting metadata (`SettingDescriptor`), live-vs-restart classification, and built-in plugin presets.
- Expose `config.schema` over the Gateway admin RPC so attached TUIs, CLI tools, and Change 3's concierge capabilities consume identical metadata.
- Reduce `crates/tui/src/settings*.rs` boilerplate dramatically via a generic schema-driven renderer while preserving all existing specialized 2-pane hubs (`Providers`, `Plugins`, `RBAC`, `People`) and in-place sub-editors.
- Deliver a clean 2-tier UX (`Primary` default view + `"Show Advanced"` toggle & auto-revealing `/` / `Ctrl+K` search) with automatic `[Live]` / `[Restart required]` hints.

**Non-Goals:**
- Removing specialized purpose-built UX screens (Provider Login/Model Picker, Plugin Detail/Pairing, RBAC 2-pane ON/OFF Toggle Matrix, People/Links Editor).
- Adding conversational agent tools for reading/mutating config (deferred to Change 3: `agent-config-concierge`).
- Generating Rust structs from external JSON Schema files at build time (a compact, statically typed Rust descriptor table in `crates/gateway` is simpler, compile-time checked, and zero-dependency).

## Decisions

### 1. Declarative `ConfigSchema` & `SettingDescriptor` in `crates/gateway`
- **Choice:** Evolve `crates/gateway/src/config_keys.rs` (or introduce `crates/gateway/src/config_schema.rs` re-exported from `lib.rs` with `config_keys.rs` delegating to it) to define serializable types:
  ```rust
  #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
  pub struct ConfigSchema {
      pub schema_version: u32,
      pub sections: Vec<SectionDescriptor>,
      pub settings: Vec<SettingDescriptor>,
      pub exclusions: Vec<ExcludedSetting>,
      pub plugin_presets: Vec<BuiltinPluginPresetDto>,
  }

  pub struct SettingDescriptor {
      pub key: String,              // e.g. "soul.language", "valve.quiet_hours"
      pub label: String,            // e.g. "Language", "Quiet Hours"
      pub description: String,      // Plain user-friendly explanation
      pub section: String,          // "soul" | "model" | "providers" | "valve" | "rbac" | "people" | "plugins" | "embeddings" | "runtime" | "secrets"
      pub kind: SettingKind,        // Bool | Enum { options } | Number { min, max, integer, unit } | Text { placeholder, multiline } | Path { must_exist } | List { item_kind } | Map { value_kind } | Secret { env_fallback }
      pub tier: SettingTier,        // Primary | Advanced
      pub apply_mode: ApplyMode,    // Live | RestartRequired
      pub default_value: Option<serde_json::Value>,
      pub managed_by_view: Option<String>, // e.g. Some("providers" | "plugins" | "rbac" | "people") for structured tables edited by dedicated hubs
  }
  ```
- **Rationale:**
  - Every metadata field needed by TUI (`label`, `description`, `kind`, `tier`, `apply_mode`, `default_value`), Gateway (`apply_mode` -> `ReloadReport::restart_required`), and Change 3's concierge agent (`label`, `description`, `kind`, `apply_mode`, `default_value`) lives in one typed Rust structure.
  - `parser_keys_are_listed` continues walking `GatewayConfig` parser leaves (and `secrets.toml` keys) and asserts every leaf is either in `schema.settings` or `schema.exclusions` (with non-empty `reason`), preserving 100% compile+test-time coverage.
  - `managed_by_view` cleanly distinguishes scalar/collection keys rendered by the generic schema list from structured multi-object tables (`[[person]]`, `[rbac.*]`, `[plugins.*]`, `[providers.*]`) edited in dedicated 2-pane hubs (`People`, `RBAC`, `Plugins`, `Providers`) without losing schema coverage.
- **Alternative considered:** Auto-deriving JSON Schema via `schemars`. Rejected because `schemars` does not naturally express `Primary`/`Advanced` UX tiers, `Live`/`RestartRequired` reload semantics, plain-language descriptions, or `managed_by_view` routing without heavy custom attributes that end up harder to maintain than a clean descriptor registry verified by the parser-leaf test.

### 2. Primary vs. Advanced Tier Partitioning (~15–20 Primary Controls)
- **Choice:** Classify everyday user-facing keys as `SettingTier::Primary` and low-level engineering/tuning knobs as `SettingTier::Advanced`:
  - **`Primary` (~18 everyday scalar/toggle controls + dedicated hubs):**
    - *Soul basics:* `soul.name`, `soul.language`, `soul.timezone`
    - *Model & Providers:* `model.provider`, `model.model`, `model.reasoning_effort`, `model.daily_token_budget` (plus dedicated `Providers` hub for login/API keys)
    - *Valve & Safety:* `valve.mode`, `valve.guest_access`, and the 8 Valve rule toggles (`valve.cedar_abac`, `valve.line2_scope`, `valve.taint_blocking`, `valve.pending_approval`, `valve.budget_guard`, `valve.chain_brake`, `valve.quiet_hours`, `valve.proactive_cap`)
    - *Structured Hubs (always primary tabs):* `Providers`, `Plugins` (enable/start/stop/pair/install), `RBAC` (2-pane ON/OFF matrix), `People` (persons & links)
    - *Appearance (TUI-local `tui.toml` schema):* theme, icons, message layout, timestamps
  - **`Advanced` (hidden until `"Show Advanced"` toggle or `/` / `Ctrl+K` search):**
    - *Model tuning:* `model.temperature`, `model.max_tokens`, `model.output_limit_param`, `model.extra_headers`, `model.usage_paths`, `model.purposes.*`, `model.provider_options.*`, `model.prices.*`
    - *Valve tuning:* `valve.max_chain_wakes`
    - *Soul/Core internals:* `soul.seed`, `soul.core_config`, `soul.model_path`, `soul.expected_blake3`, `soul.online_adaptation`
    - *Embeddings:* `embed.backend`, `embed.model_path`, `embed.endpoint`, `embed.dim_d`, `embed.timeout_ms`
    - *Runtime & Identity internals:* `data_dir`, `runtime.action_timeout_ms`, `runtime.hook_timeout_ms`, `runtime.idle_tick_ms`, `identity.link_challenge_ttl_s`, `identity.link_max_attempts`
    - *TUI Advanced (`tui.toml`):* keybindings overrides, scrollback/debug options
- **Rationale:** First-time and non-technical users see only understandable, high-impact controls; power users still have 1-keystroke access (`a` toggle, `/` search, or `Ctrl+K` jump) to 100% of configuration keys.

### 3. Single Source of Truth for `apply_mode` (`Live` vs. `RestartRequired`)
- **Choice:** Implement `monoagens_gateway::config_schema::restart_required_keys(old: &GatewayConfig, new: &GatewayConfig) -> Vec<String>` by iterating all `SettingDescriptor` entries where `apply_mode == ApplyMode::RestartRequired` (or checking changed keys against `apply_mode_for_key(key)`), replacing the separate ad-hoc list added in Change 1's `owner.rs`.
- **Rationale:** Guarantees that any `[Live]` badge rendered in `/settings` is truthful and any `[Restart required]` badge matches `ReloadReport::restart_required` with zero drift.

### 4. Unified Built-In Plugin Preset Registry (`crates/gateway/src/plugin_presets.rs`)
- **Choice:** Move `BuiltinPluginPreset` (`id`, `label`, `description`, `kind`, `binary`, `default_args`, `default_deps`, `default_optional_deps`, `required_secrets`, `supports_pairing`, `build_hint`) and the shared binary discovery helper (`resolve_plugin_binary`) into `crates/gateway/src/plugin_presets.rs`. Both `crates/cli/src/commands/plugin.rs` and `crates/tui/src/config.rs` / `plugin_detail.rs` import it from `monoagens_gateway`, and `config.schema` serializes `plugin_presets` for attached clients.
- **Rationale:** Eliminates 2-way drift between `monoagens plugin install` and TUI's plugin installer; preserves the exact 10 built-in presets remaining after Change 1 removes `soul-tuning`.

### 5. Generic Schema-Driven `/settings` Renderer in `crates/tui`
- **Choice:**
  - Add `GatewayClient::config_schema(&self) -> Result<ConfigSchema, String>` in `crates/tui/src/client.rs` (calling admin RPC `config.schema` when connected, falling back to `monoagens_gateway::config_schema()` when offline/unbooted).
  - Merge Gateway's `ConfigSchema` with TUI's compact `tui_settings_schema()` (`tui.toml` descriptors) into one `SchemaSettingsIndex`.
  - Replace manual per-field match arms in `crates/tui/src/settings.rs` and `crates/tui/src/settings_fields.rs` with a generic descriptor-driven row builder and editor dispatcher keyed by `SettingKind`:
    - `Bool` -> immediate toggle via `config.apply`
    - `Enum` -> in-place searchable `Selector`
    - `Number { min, max, integer }` -> in-place `TextInput` with numeric/range validation
    - `Text` / `Path` -> in-place `TextInput` (with path-exists check for `Path`)
    - `List` -> in-place list editor (add/edit/delete/reorder)
    - `Map` -> in-place key/value editor
    - `Secret` -> in-place masked `TextInput` (`Ctrl+R` reveal, routed via `secrets.set` without echoing)
  - Keep `DynamicTomlDoc` (`toml_edit`-backed) for plugin-private `plugins/<id>.toml` files on the Plugin Detail page, reusing the exact same generic `SettingKind` editors!
  - Store `show_advanced: bool` (default `false`) on `SettingsState`. When `search_query` is non-empty (or when `Ctrl+K` jumps to an `Advanced` key), `Advanced` matches are shown automatically with an `[Advanced]` badge.
  - Render `[Live]` (muted green/cyan) or `[Restart required]` (amber) badges on rows and in the contextual footer strip alongside `descriptor.description`.

## Risks / Trade-offs

- **[Risk] Schema-driven value reading/patching for dotted TOML keys (`a.b.c`) must handle optional/absent tables cleanly** → Mitigation: Provide a unit-tested generic dot-path reader (`value_at_key(&toml::Value, key)`) and patch builder (`patch_for_key(key, json_value)`) in `crates/gateway` / `crates/tui` that creates intermediate TOML tables cleanly and respects `default_value` when absent.
- **[Risk] Existing TUI tests in `crates/tui/tests/it/settings_labels.rs` or `overlay_focus.rs` might expect an `Advanced` key to be visible immediately upon opening `/settings`** → Mitigation: Audit and update TUI integration tests to assert both the clean default `Primary` view AND explicit `"Show Advanced"` / `/` search / `Ctrl+K` reveal of `Advanced` keys.
- **[Risk] Attached TUI talking to an older daemon without `config.schema`** → Mitigation: If `config.schema` returns JSON-RPC `-32601 Method not found`, fall back gracefully to the compiled-in `monoagens_gateway::config_schema()` with a debug log entry.
