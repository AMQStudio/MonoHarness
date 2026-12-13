# Tasks

## 1. Complete `hard_forget` (`R-37`)
- [x] 1.1 Add `list_actors`, `inventory_events`, `all_facts`, and atomic `hard_forget_actors` on `UserMemoryStore` in `crates/gateway/src/user_memory.rs`, filtering `EventKind::ActorFacts` in reads.
- [x] 1.2 Route `ControlCommand::HardForget`, `ListStoreActors`, and `MemoryInventory` through `handle_control_routed` in `crates/gateway/src/runtime.rs` to scrub default core, all live `SoulBundle::Extra`, all cold on-disk `souls/{soul_id}/` stores, and `UserMemoryStore`.
- [x] 1.3 Update `crates/gateway/src/governance/mod.rs` (`memory.forget` / `memory.inventory`) and add unit/integration tests verifying zero residue across default, live extra soul, cold extra soul, and `UserMemoryStore`.

## 2. Per-Soul Model Routing & `config.apply` Route Refresh
- [x] 2.1 Remove the refusal in `ensure_soul_bundle` (`crates/gateway/src/runtime.rs`), wire `LiveModel::set_soul_routes` keyed by `soul_id` with strict no-silent-fallback-to-paid-model enforcement in `crates/gateway/src/provider.rs`, and pass `base_config` / `provider_secrets` via `SoulBundleArgs`.
- [x] 2.2 Fix `LiveModel::replace` so stale `soul_routes` are evicted cleanly and `GatewayHandle::rebuild_model` re-derives/evicts active soul routes on `config.apply` / `config.reload` / `secrets.set`.
- [x] 2.3 Expose per-soul `titler_route` (`metered_classify_route_for_soul`) and add tests for differing model pins, missing-key fail-closed behavior, and `config.apply` refresh.

## 3. TUI Settings/Model Picker Alignment & Admin Socket Parity
- [x] 3.1 Extend `allowlist_patch` and `SoulRecord::apply` (JSON merge patch + validation + redaction) in `crates/gateway/src/souls.rs` to support both flat keys and nested TUI Settings / Model Picker patches (`soul`, `model`, `providers`, `valve`, `rbac`, `plugins`).
- [x] 3.2 Update `TuiAppState::apply_live_config_snapshot` (`crates/tui/src/settings_ui.rs`) and `CatalogUi` / `settings_runtime.rs` so `soul_config` overlays cleanly and soul `epoch` refreshes after Model Picker updates.
- [x] 3.3 Fix `crates/gateway/src/admin.rs` pre-dispatch and subscription checks (`body.attach`, `logs/cues/preview/plugins/activity.subscribe`), wire soul-scoped handlers in `owner.rs` / `runtime.rs` / `governance/mod.rs`, and align `InProcessClient` with `SocketClient` in `crates/tui/src/client.rs`.

## 4. Clean `soul_supervisors` Shutdown & Full Per-Soul Config/Valve/RBAC
- [x] 4.1 Shut down all `ctx.soul_supervisors` cleanly in `ControlCommand::Shutdown` and `GatewayRuntime::shutdown` (`crates/gateway/src/runtime.rs`).
- [x] 4.2 Honor `language`, `timezone`, `display_name`, `provider`, per-soul plugin settings/permissions, and per-soul RBAC/Valve derivation in `ensure_soul_bundle` and per-soul `RenderRuntimeConfig`, and reload live `SoulBundle::Extra` doors in `ControlCommand::ReloadValve`.

## 5. CLI Subcommands & TUI Online Plugin Marketplace
- [x] 5.1 Add `crates/cli/src/commands/souls.rs` and wire `mono souls` (`list`, `get`, `create`, `update`, `delete`, `grant`, `revoke`), `mono delegations`, and `mono user-memory` with `--json` in `crates/cli/src/lib.rs` and `crates/cli/src/commands/mod.rs`.
- [x] 5.2 Share online GitHub Release plugin installation in `crates/gateway/src/marketplace.rs`, expose `marketplace.install` in `owner.rs` / `admin.rs` / `GatewayClient`, and build `crates/tui/src/views/marketplace.rs` (`/marketplace`) calling `marketplace.catalog` / `marketplace.info` + install action.
- [x] 5.3 Remove stale slice-1 copy in `crates/tui/src/views/souls.rs:614-616`.

## 6. Verification & Close-Out
- [x] 6.1 Run `openspec validate multi-soul-complete-and-privacy --strict`.
- [x] 6.2 Add comprehensive offline tests across `gateway`, `cli`, and `tui` and verify `cargo test -p monoharness-gateway -p monoharness-cli -p monoharness-tui` and `cargo clippy -p monoharness-gateway -p monoharness-cli -p monoharness-tui -- -D warnings` pass cleanly.
