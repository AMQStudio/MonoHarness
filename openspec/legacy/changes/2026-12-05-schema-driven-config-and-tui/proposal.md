# Proposal

## Why

Configuration metadata, validation ranges, human-friendly labels, hot-reload vs. restart classification, and built-in plugin presets are currently duplicated across `crates/gateway/src/config_keys.rs`, `crates/gateway/src/owner.rs`, `crates/cli/src/commands/plugin.rs`, `crates/tui/src/config.rs`, `crates/tui/src/settings.rs`, and `crates/tui/src/settings_fields.rs`. Adding a single setting requires hand-editing multiple tables across crates, while `/settings` exposes dozens of low-level technical knobs alongside everyday controls—overwhelming non-technical users and creating drift between Gateway reload behavior and TUI UI copy.

## What Changes

- **Single-source-of-truth `config.schema` in `crates/gateway`:**
  - Replace the flat key-name array in `crates/gateway/src/config_keys.rs` with a declarative `SettingDescriptor` registry carrying `key`, `label`, plain-language `description`, `section`, typed `kind` (`Bool`, `Enum`, `Number{min,max}`, `Text`, `Path`, `List`, `Map`, `Secret`), `tier` (`Primary` vs `Advanced`), `apply_mode` (`Live` vs `RestartRequired`), and `default_value` (plus documented exclusions with reasons).
  - Expose `config.schema` on the Gateway admin RPC (alongside `config.get`, `config.apply`, and `config.reload`) and derive `ReloadReport::restart_required` directly from the same `apply_mode` metadata so UI hints and runtime reload behavior cannot diverge.
  - Retain automated parser-coverage verification ensuring every key parsed by `GatewayConfig` and `secrets.toml` is registered as a schema descriptor or documented exclusion.
- **Unified built-in plugin preset registry in `crates/gateway`:**
  - Consolidate the built-in plugin preset definitions (`telegram`, `whatsapp`, `web-search`, `workspace`, `pdf-reader`, `cli`, `mcp-bridge`, `a2a-bridge`, `ros2-bridge`, `voice`) into a single registry in `crates/gateway` consumed by `crates/cli/src/commands/plugin.rs`, `crates/tui/src/config.rs`, and `config.schema`, removing duplicated preset lists.
- **Schema-driven auto-discovery `/settings` in `crates/tui`:**
  - Replace hand-coded setting row definitions and field-editor boilerplate (`settings.rs` / `settings_fields.rs`) with a generic schema-driven renderer backed by `config.schema`, TUI's local `tui.toml` schema descriptors, and `DynamicTomlDoc` for `plugins/<id>.toml`.
  - Introduce a UX-first 2-tier view: show `Primary` everyday controls (~15–20 settings across Providers & Model, Plugins & Pairing, Valve & RBAC, People/Links, Soul basics, and Appearance) by default, and keep `Advanced` technical knobs (`usage_paths`, `output_limit_param`, `embed.*`, `soul.seed`, `runtime.*`, etc.) hidden behind an explicit `"Show Advanced"` toggle or automatic search reveal (`/` and `Ctrl+K`).
  - Render `[Live]` and `[Restart required]` badges automatically from `config.schema` metadata on every row and contextual footer.

### Out of Scope
- Runtime wiring bug fixes and removal of `plugins/soul-tuning` (assumed completed and archived in Change 1: `runtime-wiring-fixes-and-cleanup`).
- Conversational agent configuration inspection and mutation capabilities (planned in Change 3: `agent-config-concierge`).
- Any changes to `ARCHITECTURE.md`, `crates/protocol`, or `crates/core` (Core remains completely unaware of configuration schemas, TOML files, or TUI presentation).

## Capabilities

### New Capabilities
- `config-schema-registry`: Declarative Gateway configuration schema registry (`SettingDescriptor`), `config.schema` admin RPC, parser-coverage invariant, unified live-vs-restart classification, and shared built-in plugin preset registry.

### Modified Capabilities
- `tui-config-without-files`: Drive `/settings` rows, typed editors, 2-tier `Primary`/`Advanced` visibility, `[Live]`/`[Restart required]` badges, and coverage checks from `config.schema` (+ local `tui.toml` schema + `DynamicTomlDoc`) instead of hand-coded TUI row tables.
- `tui-friendly-labels-and-settings`: Source Settings row labels and descriptions from `config.schema` descriptors while preserving `Friendly Label (tech.id)` formatting, in-place sub-editors, and contextual footer strips.
- `tui-settings-interaction`: Allow `/` search inside `/settings` and `Ctrl+K` command palette to match and jump directly to both `Primary` and `Advanced` schema settings (auto-revealing `Advanced` matches).
- `tui-plugin-management`: Source built-in plugin catalog entries and guided install presets from the unified Gateway preset registry rather than a TUI-local hardcoded list.

## Impact

- **Crates:**
  - `crates/gateway`: `config_keys.rs` (evolved into declarative schema registry or `config_schema.rs` re-exported cleanly), `plugin_presets.rs` (shared built-in preset registry), `owner.rs` (`config_schema()` + schema-derived `restart_required`), `admin.rs` / `governance/mod.rs` (`config.schema` RPC method).
  - `crates/cli`: `commands/plugin.rs` (consume unified `monoagens_gateway` built-in plugin preset registry).
  - `crates/tui`: `client.rs` (`config_schema()` RPC method), `config.rs` (remove duplicated plugin presets; keep small `tui.toml` descriptor list), `settings.rs`, `settings_fields.rs`, `settings_ui.rs`, `settings_runtime.rs`, `palette.rs`, `core/labels.rs`, `plugin_detail.rs`.
- **Tests:** `crates/gateway` schema-vs-parser coverage and `config.schema` RPC tests; `crates/tui/tests/it/settings_labels.rs` (schema completeness, 2-tier Primary/Advanced toggle & search reveal, `[Live]`/`[Restart required]` badges, typed editors); `crates/cli` plugin preset consistency tests.
