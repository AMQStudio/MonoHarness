## 1. Generic `InteractionPrompt` Engine & Admin RPC (`crates/gateway`)
- [x] 1.1 Create `crates/gateway/src/interactions.rs` defining `InteractionKind` (`SecretInput`, `QrOrCode`, `OAuthLink`, `Form`, `LiveStatus`), `InteractionSession`, `InteractionState`, `InteractionManager`, zero-secret `submit` handling, and generic NDJSON setup-subprocess streaming with cancellation cleanup.
- [x] 1.2 Attach `InteractionManager` to `GatewayOwner` (`crates/gateway/src/owner.rs`) and wire `interactions.list`, `interactions.submit`, and `interactions.cancel` in `crates/gateway/src/admin.rs`.

## 2. Self-Describing Plugin Setup & Reference WhatsApp JSON Stream
- [x] 2.1 Extend `Readiness` in `crates/gateway/src/readiness.rs` with backwards-compatible `setup_steps: Vec<PluginSetupStep>` and `config_schema: Option<Value>`, plus generic fallback derivation from `needs` (`env:<KEY>`, `pairing`) with zero plugin-name hardcoding.
- [x] 2.2 Upgrade `plugins/whatsapp/src/main.rs` (`status --json` and `pair --json`) to declare `setup_steps` and emit standard NDJSON `qr_or_code` / `live_status` / `completed` / `failed` events.

## 3. Generic Concierge Capabilities & Valve Gating
- [x] 3.1 Extend `system.plugin_manage` in `crates/gateway/src/concierge.rs` with `discover`, `register`/`install`, `unregister`/`remove`, and `setup` (launching declared `setup_steps` into `InteractionManager`).
- [x] 3.2 Add `system.plugin_config` (`inspect` + `set` on `plugins/<id>.toml` via `toml_edit` with secret redaction) and `system.interaction_request` to `crates/gateway/src/concierge.rs` and curated labels in `crates/gateway/src/capabilities.rs`.
- [x] 3.3 Update `crates/valve/src/approvals.rs` (`requires_mandatory_owner_approval`) for `system.plugin_manage` (`register`/`install`/`unregister`/`remove`/`enable`), `system.plugin_config` (`set`), and `system.interaction_request`.

## 4. TUI Inline Interactive Cards (`crates/tui`)
- [x] 4.1 Add `qrcode = { version = "0.14", default-features = false }` to `crates/tui/Cargo.toml` and wire `interactions_list`/`interactions_submit`/`interactions_cancel` on `GatewayClient` (`crates/tui/src/client.rs`).
- [x] 4.2 Add `ActiveInteractionCard` state, key handling (masked `SecretInput` + `Ctrl+R` reveal, `Form` selection, `LiveStatus` confirm, `Esc` cancel), and inline rendering (including compact half-block Unicode QR for `QrOrCode`) in `crates/tui/src/{state.rs,render.rs,runtime.rs}`.

## 5. Verification & Release Build
- [x] 5.1 Add unit and integration tests across `crates/valve`, `crates/gateway`, `plugins/whatsapp`, and `crates/tui` (including a synthetic non-chat plugin e.g. robot/IoT proving zero hardcoding).
- [x] 5.2 Run `cargo clippy --workspace --all-targets -- -D warnings`, targeted & integration tests across `valve`, `gateway`, `tui`, `cli`, `whatsapp`, and rebuild `cargo build --release -p monoagens-cli -p body-whatsapp`.
