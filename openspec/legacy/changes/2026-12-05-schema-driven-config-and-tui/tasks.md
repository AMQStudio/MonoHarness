# Tasks

## 1. Declarative `config.schema` Registry & Unified Plugin Presets in `crates/gateway`

- [x] 1.1 Define `ConfigSchema`, `SectionDescriptor`, `SettingDescriptor`, `SettingKind` (`Bool`, `Enum`, `Number`, `Text`, `Path`, `List`, `Map`, `Secret`), `SettingTier` (`Primary`, `Advanced`), `ApplyMode` (`Live`, `RestartRequired`), and `ExcludedSetting` in `crates/gateway/src/config_schema.rs` (migrating `crates/gateway/src/config_keys.rs` to delegate to it), covering every `monoagens.toml` and `secrets.toml` key with plain-language descriptions, `Primary`/`Advanced` tiers, `Live`/`RestartRequired` apply modes, and zero plaintext secret defaults. Verify with `cargo test -p monoagens-gateway config_keys` confirming 100% parser-leaf coverage and zero secret leaks.
- [x] 1.2 Create the unified built-in plugin preset registry in `crates/gateway/src/plugin_presets.rs` covering all 10 built-in presets with explicit `PluginTier` (`Production`: `telegram`, `whatsapp`, `web-search`, `workspace`, `pdf-reader`, `mcp-bridge`, `cli`; `Experimental`: `a2a-bridge`, `ros2-bridge`, `voice`) plus binary discovery helpers, and include `plugin_presets` in `ConfigSchema`. Verify with unit tests in `crates/gateway` (`cargo test -p monoagens-gateway plugin_presets`).
- [x] 1.3 Wire `config.schema` admin RPC in `crates/gateway/src/owner.rs` and `crates/gateway/src/admin.rs` (alongside `config.get`/`config.apply`/`config.reload`), and replace the ad-hoc restart-key list in `ReloadReport::restart_required` with `config_schema::restart_required_keys(&old, &new)` derived directly from `ApplyMode::RestartRequired`. Verify with gateway integration tests (`cargo test -p monoagens-gateway ownership_tests`) confirming `config.schema` JSON round-trip and exact parity between `ApplyMode::RestartRequired` and `ReloadReport::restart_required`.

## 2. Unify CLI & TUI Built-In Plugin Presets

- [x] 2.1 Refactor `crates/cli/src/commands/plugin.rs` to consume `monoagens_gateway::plugin_presets` instead of maintaining a local `BUILTIN_PRESETS` table. Verify with `cargo test -p monoagens-cli plugin`.
- [x] 2.2 Refactor `crates/tui/src/config.rs` and `crates/tui/src/plugin_detail.rs` to consume `monoagens_gateway::plugin_presets` (and `config.schema` preset metadata when attached), removing duplicated TUI plugin preset definitions. Verify with `cargo test -p monoagens-tui` confirming guided install, missing-binary build hints, and confirmed remove continue passing.

## 3. Schema-Driven `/settings` Renderer, 2-Tier Display & Live/Restart Badges in `crates/tui`

- [x] 3.1 Add `GatewayClient::config_schema()` in `crates/tui/src/client.rs` (with graceful `-32601` fallback to compiled-in `monoagens_gateway::config_schema()`) and define TUI's compact `tui_settings_schema()` for `tui.toml` keys in `crates/tui/src/config.rs`. Verify with unit tests confirming merged schema coverage across `monoagens.toml`, `secrets.toml`, and `tui.toml`.
- [x] 3.2 Replace hand-coded setting row arrays and per-field editor dispatch in `crates/tui/src/settings.rs`, `crates/tui/src/settings_fields.rs`, `crates/tui/src/settings_ui.rs`, and `crates/tui/src/settings_runtime.rs` with a generic schema-driven renderer backed by `SettingDescriptor` (for `monoagens.toml`/`secrets.toml`/`tui.toml`) and `DynamicTomlDoc` (for `plugins/<id>.toml`), removing duplicated setting label/description tables from `crates/tui/src/core/labels.rs`. Verify typed editing (`Bool`, `Enum`, `Number` range bounds, `Text`, `Path`, `List` reorder, `Map`, masked `Secret` with `Ctrl+R`) and `config.apply` persistence via `cargo test -p monoagens-tui settings`.
- [x] 3.3 Implement UX-first 2-tier visibility (`show_advanced: bool`, default `false`) in `/settings`: render only `Primary` settings (~15–20 everyday controls plus dedicated hubs) by default, add an explicit `"Show Advanced"` toggle, surface automatic `[Live]` / `[Restart required]` badges on every row and footer strip from `SettingDescriptor.apply_mode`, and wire `/` instant search plus `Ctrl+K` command palette (`crates/tui/src/palette.rs`) to search across both `Primary` and `Advanced` descriptors and auto-reveal `[Advanced]` matches. Verify with `TestBackend` contract tests in `crates/tui/tests/it/settings_labels.rs` and `overlay_focus.rs` (`cargo test -p monoagens-tui`).

## 4. Workspace Verification

- [x] 4.1 Run `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test -p monoagens-gateway -p monoagens-cli -p monoagens-tui` and confirm zero warnings, 100% parser-key schema coverage, and all tests passing.

## Workflow follow-up

- Archive `schema-driven-config-and-tui` once implemented and verified, then apply Change 3 (`agent-config-concierge`).
