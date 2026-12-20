## 1. Native Terminal Theme (`ThemePreset::Terminal`)
- [x] 1.1 Add `ThemePreset::Terminal` as `#[default]` in `crates/tui/src/theme.rs` using `Color::Reset` canvas/chrome backgrounds and ANSI 16 semantic colors, updating `ALL`, `label()`, `as_str()`, `next()`, and `ThemePalette::for_preset_with_no_color()`.
- [x] 1.2 Update `TuiPreferences::default()` in `crates/tui/src/config.rs` to default `theme` to `ThemePreset::Terminal` and `sidebar` to `SidebarMode::Closed`.

## 2. Full-Width Canvas, Honest Sidebar, `/chats` & `/setup`, and Palette Discoverability
- [x] 2.1 Remove the fake 4-uninstalled-plugins fallback in `render_sidebar` (`crates/tui/src/render.rs`) and display a quiet `(none installed)` empty line when no plugins are installed.
- [x] 2.2 Add `open_chats_palette()` (`crates/tui/src/ui_global.rs`) and wire `/chats`, `/resume`, and `/setup` commands in `crates/tui/src/state.rs` (including slash autocomplete entries with live hints).
- [x] 2.3 Surface `ctrl+k palette` in the composer hint bar and welcome tips (`crates/tui/src/render.rs`).

## 3. Honest Offline Status & Gateway-Offline Settings Lock
- [x] 3.1 Add `gateway_offline: bool` and `is_runtime_settings_locked()` to `TuiAppState` (`crates/tui/src/state.rs`), synced from `client.is_none()` during startup and `try_boot_after_reload` in `crates/tui/src/runtime.rs`.
- [x] 3.2 Update welcome screen and status band in `crates/tui/src/render.rs` to show honest offline status (`○ offline · no-model`, setup guidance) whenever `state.gateway_offline` is true.
- [x] 3.3 Lock Gateway-runtime tabs (`SoulBrain`, `Model`, `Valve`, `Rbac`, `Plugins`, `Runtime`) as read-only with an amber offline banner in `crates/tui/src/settings_ui.rs` when `is_runtime_settings_locked()` is true, while keeping `Appearance` and `Providers` interactive and routing offline `/model`, `/provider`, and provider rows to `SetupWizardState` without `! The gateway is not running` error toasts.

## 4. Quiet Restart-Only Badges in `/settings` and Palette
- [x] 4.1 Remove `[Live]` badge rendering from `/settings` rows, footer strip (`crates/tui/src/settings_ui.rs`), and Command Palette details (`crates/tui/src/ui_global.rs`), rendering only `[Restart]` (row) / `[Restart required]` (footer/palette) for `ApplyMode::RestartRequired`.

## 5. Verification & Release Build
- [x] 5.1 Update affected unit/integration tests and add new contract tests in `crates/tui` covering `ThemePreset::Terminal`, `SidebarMode::Closed` default, honest empty plugins sidebar, `/chats` & `/setup`, honest offline welcome/status/settings lock, and quiet restart-only badges.
- [x] 5.2 Run `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p monoagens-tui`, `cargo test -p monoagens-gateway --lib`, and rebuild `cargo build --release -p monoagens-cli`.
- [x] 5.3 Smoke-test the updated release binary in tmux (fresh install + `/settings` + `/chats`) to visually verify all fixes.
