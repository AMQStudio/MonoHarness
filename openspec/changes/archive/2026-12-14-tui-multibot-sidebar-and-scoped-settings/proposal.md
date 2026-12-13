# Proposal: `tui-multibot-sidebar-and-scoped-settings`

## Why
Multi-soul / multi-bot workflows in `crates/tui` currently suffer from five UX friction points reported during testing:
1. The left sidebar renders a flat single-soul `CHATS` list, forcing a manual `/souls` detour to switch bots, and mixes global vs active-soul plugin visibility.
2. `/settings` mixes Gateway-global preferences (providers, API keys, global defaults, TUI/daemon runtime) with per-bot overrides (identity, model pin, Valve, RBAC, per-soul plugins) into one flat tab strip without a scope selector or inherited-vs-override clarity.
3. `/rbac` pollutes the Domains rail with uninstalled built-in preset plugins (`[0/0]` ghost entries such as `ROS2 Bridge`, `Sim Actuator`, `Voice`, `A2A Bridge`, uninstalled `Telegram`, etc.).
4. `Settings -> + Plugins` and `/marketplace` block plugin installation when Gateway is offline, even though `mono plugin install` works directly without a running Gateway.
5. The TUI provides no non-blocking background update check for new GitHub releases (`AMQStudio/MonoHarness`).

## What Changes
- **Soul-Grouped Sidebar & Active Soul Header**: Group chats under collapsible Soul/Bot headers (`▾ Mono`, `▾ Sushi`) with active soul indicator (`•`), per-soul `+ New Chat`, bottom `+ New Bot` entry, soul-scoped `PLUGINS (<Soul>)` section, active soul name in chat header/composer/status bar, and full keyboard (`Up`/`Down`/`Left`/`Right`/`Enter`/`Space`) + mouse hit-testing parity. Selecting a chat under another soul automatically switches `selected_soul_id` and opens that chat.
- **Scoped `/settings` (Global vs Per-Bot)**: Add a top Scope Bar (`[ Global (Gateway) ] | [ Bot: <name> ] ...`, switchable via `Tab` / `[` / `]` or click), highlighting the active soul when opened from chat, filtering tabs per scope, showing `Inherited from Global (<model>)` vs `Override: <model>` with easy reset-to-inherit, and routing edits cleanly via `config.apply` (Global / default soul) vs `souls.update` (extra souls).
- **RBAC Domains Filtering**: Restrict `/rbac` Domains list to `Core Agent`, plugins actually installed/configured for the active soul (or with live discovered capabilities), and `* Custom patterns`.
- **Offline Plugin Install Parity**: Unlock `Settings -> + Plugins` and `/marketplace` (`i` / `g` / `b`) when Gateway is offline by reusing `monoharness_gateway::marketplace` + `apply_config_patch_to_file`, keeping only runtime lifecycle actions (`Space: Start/Stop`) gated on a live Gateway.
- **Background Update Check**: Run a non-blocking, fail-silent 5s GitHub releases check at startup (disabled under `MONOHARNESS_NO_UPDATE_CHECK=1` and tests) and show a subtle `↑ vX.Y.Z available (mono update)` indicator in the chat header, `Settings -> Runtime`, and `/status`.
- **i18n Parity**: Add localized strings to `crates/tui/locales/{en,id}.toml` and `locale.rs`, keeping English as the default with zero hardcoded scenario heuristics.

## Impact
- Scope: `crates/tui` only (reusing existing `monoharness_gateway` APIs and `souls.update` / `config.apply` RPCs).
- Existing tests: Preserves `Ctrl+Left`/`Ctrl+B` sidebar toggle, `Shift+Up/Down` chat switching, `Shift+Delete` confirm, and all RBAC/settings contract tests.
