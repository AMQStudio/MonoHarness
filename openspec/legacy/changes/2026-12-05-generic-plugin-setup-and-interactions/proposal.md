# Change: Generic Self-Describing Plugin Setup & Universal Interactive Cards

## Why
Non-technical users should be able to ask the agent to install, configure, pair, connect, and troubleshoot any plugin (chat adapters, MCP servers, voice, smart home, ROS2 robots, or future 3rd-party bodies) purely through conversation — without ever opening `/settings` or running CLI commands. Hardcoding plugin-specific workflows (`whatsapp`, `telegram`, `robot`) inside Gateway or UIs would violate MonoHarness's Waist-2 generality and break on every new plugin category.

## What Changes
- **Universal 5-Primitive `InteractionPrompt` Protocol (`crates/gateway/src/interactions.rs` + Admin RPC)**:
  - Introduce surface-agnostic `InteractionKind` primitives (`SecretInput`, `QrOrCode`, `OAuthLink`, `Form`, `LiveStatus`) managed by `GatewayOwner` and exposed via Admin RPC (`interactions.list`, `interactions.submit`, `interactions.cancel`).
  - `SecretInput` writes directly to `secrets.toml` (`0600`) inside Gateway and stores only `"Secret saved (redacted)"` — zero secret bytes ever enter `InteractionSession`, logs, or LLM context.
  - Generic NDJSON setup-subprocess runner streams `InteractionKind` events from any plugin binary declaring `setup_steps` and can auto-enable/start the plugin upon completion.
- **Self-Describing Plugin Setup (`crates/gateway/src/readiness.rs` + `plugins/whatsapp`)**:
  - Extend `Readiness` (backwards-compatible) with declarative `setup_steps` and optional `config_schema`, with automatic generic fallback from legacy `needs` (`env:<KEY>`, `pairing`) and zero plugin-name hardcoding in Gateway.
  - Upgrade `plugins/whatsapp` (`status --json` + `pair --json`) to declare `setup_steps` and emit standard NDJSON `qr_or_code` / `live_status` / `completed` / `failed` frames.
- **Full Generic Concierge Capabilities & Valve Gating (`crates/gateway/src/concierge.rs`, `crates/valve/src/approvals.rs`)**:
  - Extend `system.plugin_manage` with `discover`, `register` (alias `install`), `unregister` (alias `remove`), and `setup` (launching a plugin's declared `setup_step` as an `InteractionSession`).
  - Add `system.plugin_config` (`inspect` and `set` for any `plugins/<id>.toml`, redacting secret-like keys and requiring Owner Approval on `set`).
  - Add `system.interaction_request` (owner-only, lets the agent surface a `SecretInput`, `Form`, `OAuthLink`, or `LiveStatus` card directly to the user).
  - Update Valve mandatory approval rules so `register`/`install`/`unregister`/`remove`/`enable` and `system.plugin_config` `set` ALWAYS hold for Owner Approval.
- **TUI Inline Interactive Cards (`crates/tui`)**:
  - Wire `interactions_list`/`interactions_submit`/`interactions_cancel` on `GatewayClient` and render active `InteractionSession` cards inline above the composer for all 5 primitives (masked `SecretInput` with `Ctrl+R` reveal, live Unicode half-block QR + code for `QrOrCode`, `OAuthLink`, `Form`, and `LiveStatus`).

## Impact
- **Affected specs**: `agent-config-concierge`, `interactive-tui`
- **Affected crates**: `crates/gateway`, `crates/valve`, `crates/tui`, `plugins/whatsapp` (zero edits to `crates/core` or `crates/protocol`).
