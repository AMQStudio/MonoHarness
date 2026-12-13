# Design: `tui-multibot-sidebar-and-scoped-settings`

## 1. Soul-Grouped Sidebar & Navigation
- **Tree Model (`render.rs`, `state.rs`)**:
  - `TuiAppState` tracks `collapsed_souls: BTreeSet<String>`, `sidebar_focused: bool`, and `sidebar_cursor: usize`.
  - When `souls` is populated, non-deleted souls render in registry order; when empty (offline/legacy), a single group renders using `selected_soul_display()`.
  - Each soul group renders: `SoulHeader` (`▾`/`▸`, display name, active `•` indicator, unmapped fired promise badge if active), followed (when expanded or chat search active) by its chats (`visible_chats_ordered` filtered by `soul_id`, with legacy `soul_id: None` bound to default soul) and `+ New Chat` (`SidebarNewChat(soul_id)`).
  - `+ New Bot` renders at the bottom of the soul tree (`HitTarget::SidebarNewBot`), opening `Panel::Souls` directly in the `PromptFor::SoulCreateName` flow.
  - `PLUGINS` header renders `PLUGINS (<soul>)` when `souls.len() > 1` (or `PLUGINS` otherwise), showing `active_soul_plugins()`.
- **Soul-Aware Chat Selection**:
  - `select_sidebar_chat(&mut self, chat_id: &str)` resolves the target chat's `soul_id` (falling back to `default_soul_id`), invokes `try_switch_soul` if different (blocking cleanly with toast if a turn is busy), activates `chat_id` for that soul, acks promises, persists chats, and returns `AppAction::RefreshSoulScoped` when the soul changed.
  - Shared across mouse click, sidebar keyboard `Enter`, `Shift+Up`/`Shift+Down`, and `/chats` / `Ctrl+K` `PaletteTarget::Chat`.
- **Keyboard & Mouse Parity**:
  - `HitTarget` gains `SidebarSoul(String)`, `SidebarNewChat(String)`, `SidebarNewBot`, and `ScopeTab(usize)`; `HitRegions` records matching rectangles for sidebar clicks and tests.
  - `Tab` (when composer is empty and slash menu is closed) or `BackTab` / `Alt+Left` toggles `sidebar_focused` when the sidebar is visible; `Up`/`Down`/`Left`/`Right`/`Enter`/`Space`/`Esc` navigate and activate rows in the sidebar tree without breaking `Ctrl+Left`/`Ctrl+B` sidebar toggle.

## 2. Scoped `/settings` (`Global` vs `Bot: <name>`)
- **Scope Model (`settings.rs`, `settings_ui.rs`)**:
  - `SettingsScope` enum: `Global` | `Bot { soul_id: String, display_name: String, is_default: bool }`.
  - Top Scope Bar rendered inside `HubFrame` between header and tab bar (`[ Global (Gateway) ] | [ Bot: Mono ] | [ Bot: Sushi ] ...`), clickable via `HitTarget::ScopeTab(idx)` and cycleable via `[` / `]` (and `Tab` on non-RBAC tabs).
  - Opening `/settings` highlights `Bot: <active_soul>` on `SoulBrain` (unless a `config_error` targets a Global tab); `/plugins` and `/valve` highlight `Bot: <active_soul>` on `Plugins` / `Valve`.
  - Tabs per scope:
    - `Global`: `Appearance`, `Model` (global default model + `embed.*`), `Providers`, `Plugins` (binaries & marketplace), `Runtime` (timeouts, storage, paths, update notice).
    - `Bot: <name>`: `SoulBrain` (identity + `user_memory` + `places` + `/souls` link), `Model` (per-bot pin + `model.reset_inherit`), `Valve`, `Rbac`, `Plugins` (per-soul enable/disable & secrets).
- **Inherited vs Override & Dual Config Cache**:
  - `SettingsModalState` caches `global_cfg: Option<GatewayConfig>`, `scoped_soul_cfg: Option<GatewayConfig>`, `scoped_soul_raw: Option<Value>`, and `scoped_soul_id: Option<String>` from `config.get` (`toml` + `soul_config`).
  - For non-default bots, model/provider rows display `Inherited from Global (<val>)` vs `Override: <val>` based on whether `scoped_soul_raw` defines an override, with a `Reset Model Pin to Inherit Global` (`model.reset_inherit`) action sending `souls.update` with `Value::Null` fields.
  - `settings_write_ctx()` routes `Global` and default-soul writes through `config.apply` (`soul_id = None`), and extra-soul writes through `souls.update` (`soul_id = Some(id)`, `expected_epoch`). `catalog_soul_ctx()` honors the open Settings scope.

## 3. RBAC Domains Filtering (`views/rbac/catalog.rs`)
- `CapabilityCatalog::from_json_and_plugins` and `CapabilityCatalog::fallback` skip `PluginUiEntry` items where `!p.installed`, so uninstalled presets never materialize `[0/0]` ghost domains. `sync_rbac_view` passes the active soul's installed/configured plugins.

## 4. Offline Plugin Install Parity (`plugin_detail.rs`, `settings_ui.rs`, `views/marketplace.rs`, `runtime.rs`)
- `SettingsTab::Plugins` and `plugin.*` rows remain interactive (`!is_row_locked_offline`) when Gateway is offline; only runtime process controls (`Space: Start/Stop`, detail `Start`/`Stop`/`Restart`) require a live Gateway.
- `begin_install` also checks `installed_plugin_binary_path`, and when no local binary exists for an official release-backed plugin (`official_release_repo`), `InstallFlow` triggers `marketplace.install` on `Enter`.
- When `client` is `None` in `runtime.rs`, `MarketplaceCatalog`, `MarketplaceInfo`, and `MarketplaceInstall` execute locally via `monoharness_gateway::marketplace` + `apply_config_patch_to_file` and reload TUI config/plugins on completion.

## 5. Non-Blocking Background Update Check
- Startup spawns a 5s-timeout `curl` check against `MONO_UPDATE_CHECK_URL` / `https://api.github.com/repos/{MONO_GITHUB_REPO}/releases/latest` (skipped when `MONOHARNESS_NO_UPDATE_CHECK=1` or `cfg!(test)`).
- Semver comparison (`is_newer_version`) matches `crates/cli/src/commands/update.rs` against `env!("CARGO_PKG_VERSION")`.
- On newer tag, `RuntimeEvent::UpdateAvailable(UpdateNotice)` populates `state.available_update` and renders subtly in the chat header, `Settings -> Runtime`, and `/status`.
