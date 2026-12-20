# Change: TUI UX Overhaul Inspired by `omp`

## Why
Hands-on testing of the compiled `monoagens` TUI against `omp` (fresh install and configured workflows) uncovered five high-friction UX flaws:
1. **Hardcoded opaque RGB backgrounds only**: `ThemePreset` only offered 4 solid RGB themes (`Titanium`, `Slate`, `Terracotta`, `Light`) that paint over the user's terminal colors instead of blending natively with the terminal theme.
2. **Stale, noisy, space-wasting sidebar on by default**: `SidebarMode::Auto` permanently consumes 30 columns on wide terminals, displays 4 uninstalled presets with bright red `Stopped` dots on fresh installs, gets sliced mid-word by overlays, and duplicates quick chat/plugin navigation.
3. **Dishonest offline status and jarring red error toasts**: When the Gateway is not running (e.g., fresh install after skipping Setup Wizard), the welcome screen claims `+ MonoAgens · ready`, the status bar lights a green `● gpt-4o-mini` dot, and clicking Gateway-backed actions/settings explodes with `! The gateway is not running` instead of calmly locking runtime settings and guiding the user to `/setup` or `Providers`.
4. **Green `[Live]` badge spam in `/settings`**: ~85% of settings are hot-reloadable, so repeating bright green `[Live]` on every row creates heavy visual noise; only settings that actually require a restart need an amber warning badge.
5. **Hidden Command Palette and chat switching without sidebar**: `Ctrl+K` Command Palette was omitted from the composer hint bar, and switching chats without opening the sidebar had no dedicated `/chats` (or `/resume`) picker shortcut.

## What Changes
- **Native Terminal Theme (`ThemePreset::Terminal`, default)**: Add `ThemePreset::Terminal` using `Color::Reset` (transparent background/foreground) plus standard ANSI 16 accent/status colors, auto-discovered into `/settings -> Appearance -> Theme` via `schemars`, and set it as the default theme.
- **Full-Width Canvas by Default + Honest Sidebar + `/chats` & `/setup`**:
  - Default `SidebarMode` to `SidebarMode::Closed` (100% full-width canvas out of the box; `Ctrl+B` still toggles the drawer on demand).
  - Remove the fake 4-uninstalled-plugins fallback in `render_sidebar`; display only actually installed/configured plugins (or a quiet `(none installed)` empty state).
  - Add `/chats` (and `/resume` alias) opening a chat-focused fuzzy picker, plus `/setup` to re-launch the Setup Wizard anytime.
  - Surface `ctrl+k palette` in the composer hint bar and welcome tips.
- **Honest Offline Mode & Read-Only Runtime Lock in `/settings`**:
  - Track live offline state (`gateway_offline: bool`) in `TuiAppState` synced from `runtime.rs` boot/attach/reload lifecycle.
  - Render honest offline indicators on the welcome screen (`○ MonoAgens · offline`) and status band (`○ offline · no-model`) when disconnected, and a cleaner compact status band when online.
  - When `gateway_offline && config_error.is_none()`, keep `Appearance` and `Providers` editable (with provider/model selection opening Setup Wizard offline instead of throwing `! The gateway is not running`), and lock Gateway-runtime tabs (`Soul & Brain`, `Model`, `Valve`, `RBAC`, `Plugins`, `Runtime`) as read-only with a clear top banner explaining how to unlock via `/setup` or `Providers`.
- **Quiet Restart-Only Badges in `/settings`**:
  - Remove `[Live]` badges from `/settings` rows and footer strips; render only an amber `[Restart]` badge on rows (and `[Restart required]` in the footer) when `ApplyMode::RestartRequired`. Keep `ApplyMode::badge()` intact in `crates/gateway` for RPC/concierge contracts.

## Impact
- **Affected specs**: `interactive-tui`, `tui-config-without-files`
- **Affected crates**: `crates/tui` only (zero changes to `crates/core`, `crates/protocol`, or `crates/gateway` runtime invariants).
- **Tests**: Updated and expanded `crates/tui` unit and integration tests covering `ThemePreset::Terminal`, `SidebarMode::Closed` default + honest empty plugins state, `/chats`/`/resume`/`/setup`, honest offline welcome/status/settings lock, and quiet restart-only badges.
