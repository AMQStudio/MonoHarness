# Design: TUI UX Overhaul Inspired by `omp`

## Architectural Principles
- **Runtime scope**: Changes stay strictly inside `crates/tui`. `crates/core`, `crates/protocol`, and `crates/gateway` remain untouched.
- **Zero drift with `schemars` auto-discovery**: Adding `ThemePreset::Terminal` with doc comments (`/// # Terminal (Native)`) automatically propagates into `tui_settings_schema()`, `/settings -> Appearance -> Theme`, and `Ctrl+K` palette without manual descriptor tables.
- **Preserve test isolation**: In-memory unit/integration tests that construct `TuiAppState::new(...)` to verify disk-backed config editing without booting a Gateway default `gateway_offline: false`; the live runtime (`crates/tui/src/runtime.rs`) sets `state.gateway_offline = client.is_none()` immediately on boot and updates it on every reconnect/boot attempt.

## Key Decisions

### 1. `ThemePreset::Terminal` (Default)
- Uses `Color::Reset` for `bg`, `fg`, `sidebar_bg`, `status_bg`, and `modal_bg` so the TUI inherits the user's terminal background and default text color seamlessly (matching `omp`'s transparent canvas).
- Uses standard ANSI 16 semantic colors (`Color::Cyan` accent, `Color::DarkGray` dim/separator/bubble surface, `Color::White` bubble text, `Color::Green`/`Color::Yellow`/`Color::Red` status colors) so it adapts cleanly to dark/light terminal themes like Dracula, Catppuccin, Tokyo Night, or Nord.
- Existing RGB presets (`Titanium`, `Slate`, `Terracotta`, `Light`) remain selectable in `/settings -> Appearance -> Theme`.

### 2. Full-Width Default & Honest Sidebar
- `SidebarMode::default()` changes from `Auto` to `Closed` so terminals open full-width (zero permanent 30-column tax, zero modal-vs-sidebar text collision).
- `Ctrl+B` toggles between `Open` and `Closed` and persists to `tui.toml` as before.
- In `render_sidebar`, `PLUGINS` renders only `state.plugins.iter().filter(|p| p.installed)`. When empty, it renders a quiet dim `(none installed)` line instead of fabricating 4 uninstalled presets with red `Stopped` dots.
- `/chats` and `/resume` open a chat-only `Palette` (`open_chats_palette()`), giving instant fuzzy chat switching without needing the sidebar.

### 3. Honest Offline Mode & Settings Lock
- Add `pub gateway_offline: bool` to `TuiAppState` (default `false`; set to `client.is_none()` in `runtime.rs` after startup and after `try_boot_after_reload`).
- Helper `TuiAppState::is_runtime_settings_locked(&self) -> bool` returns `self.gateway_offline && self.config_error.is_none()`.
  - When `config_error.is_some()`, runtime settings stay unlocked so the user can repair malformed `monoagens.toml` and run `/retry`.
  - When `is_runtime_settings_locked()` is true:
    - `SettingsTab::Appearance` and `SettingsTab::Providers` remain fully interactive.
    - Clicking `provider.*` / `model.provider` / `model.model`, or running `/provider` / `/model` / `/setup` while `gateway_offline`, opens the offline-capable `SetupWizardState` directly (zero `! The gateway is not running` toast).
    - Gateway-runtime tabs (`SoulBrain`, `Model`, `Valve`, `Rbac`, `Plugins`, `Runtime`) render a clear amber lock banner at the top (`Gateway offline — open Providers or run /setup to unlock runtime settings`) and treat rows/toggles as read-only (activating a locked row shows a calm non-error toast directing the user to `Providers` or `/setup`).
- Welcome screen (`render_chat_feed`) and status band (`render_status_bar`) check `state.gateway_offline`:
  - Offline: hollow dim/yellow `○` dot, `offline · no-model`, and honest welcome subtitle guiding the user to `/setup` or `/settings → Providers`.
  - Online: green `●` dot (or spinner), active model, Valve mode, token usage %, cost (when present), active chat title, and pending approvals badge.

### 4. Quiet Restart-Only Badges in `/settings`
- On `/settings` rows (`settings_ui.rs::render_settings_main`), suppress `[Live]` completely; render only an amber `[Restart]` badge when `row.apply_mode == Some(ApplyMode::RestartRequired)`.
- In the `/settings` footer description strip, omit `[Live]` and render bold amber `[Restart required]` only for `ApplyMode::RestartRequired` rows.
- In `open_palette` (`ui_global.rs`), omit `[Live]` from setting detail strings and include `[Restart required]` only when `ApplyMode::RestartRequired`.
- Keep `ApplyMode::badge()` unchanged in `crates/gateway/src/config_schema.rs` so `system.config_inspect` and concierge contracts remain intact.
