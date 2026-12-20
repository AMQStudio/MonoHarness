# Design: Generic Self-Describing Plugin Setup & Universal Interactive Cards

## Core Principle: Zero Plugin Hardcoding in Gateway or Clients
Gateway and client UIs (TUI, future Closed Web Chat App, messaging adapters) MUST NEVER branch on plugin names (`if id == "whatsapp"`, `if id == "ros2"`). Instead:
1. **Plugins self-describe** their readiness, `setup_steps`, and optional `config_schema` via `status --json` (and legacy `needs: ["env:<KEY>"]` / `["pairing"]` map generically onto the same `PluginSetupStep` representation).
2. **Gateway orchestrates** a small, timeless set of **5 generic `InteractionKind` primitives** (`SecretInput`, `QrOrCode`, `OAuthLink`, `Form`, `LiveStatus`) over Admin RPC (`interactions.list`, `interactions.submit`, `interactions.cancel`).
3. **Every client surface renders those 5 primitives natively** (inline interactive boxes in TUI, rich chat cards in the upcoming Web Chat App, adaptive media/buttons/one-time links in Telegram/WhatsApp).

## Security & Valve Invariants
- **Zero Secret Leakage to LLM**: `SecretInput` submissions go straight from the client UI to Gateway's `interactions.submit`, which calls `owner.secrets_set_named` / `owner.secrets_set` (`0600` `secrets.toml`), clears the incoming value, and records only `InteractionState::Completed { summary: "Secret saved (redacted)" }`.
- **Absolute Line 1 + Anti-Taint**: `system.plugin_manage`, `system.plugin_config`, and `system.interaction_request` are declared `identity_changing = true`, so non-owners are deterministically refused (`R3`) and tainted turns are quarantined.
- **Mandatory Owner Approval**:
  - `system.plugin_manage`: `register` / `install`, `unregister` / `remove`, and `enable` ALWAYS hold for out-of-band Owner Approval.
  - `system.plugin_config`: `set` ALWAYS holds for out-of-band Owner Approval (protecting plugin allowlists, endpoints, and hardware/robot parameters).
  - `system.plugin_manage` `setup` and `system.interaction_request` present an explicit interactive card that the Owner themselves must submit or cancel (zero silent mutation).

## Generic Streaming Setup Subprocess Contract (NDJSON)
When a plugin declares a `setup_step` with `kind: "subprocess_stream"` and `command_args` (e.g. `["pair", "--json"]`), Gateway spawns the plugin binary with `build_plugin_env(&plugin_id, &env_ctx)` and reads stdout line-by-line as JSON objects:
- `{"event":"qr_or_code","qr_data":"...","code":"...","expires_in_secs":60}`
- `{"event":"oauth_link","url":"https://...","code":"..."}`
- `{"event":"live_status","message":"...","progress_pct":50}`
- `{"event":"completed","summary":"..."}`
- `{"event":"failed","error":"..."}`
Each event updates the live `InteractionSession` in memory so TUI/Web clients render real-time progress without blocking the Gateway event loop. Cancelling the interaction kills the child process cleanly (`kill_on_drop(true)`).
