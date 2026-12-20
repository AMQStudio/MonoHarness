# Tasks

## 1. Unified Valve Rule Toggles & Single Gateway Valve Bootstrap

- [x] 1.1 Add all 8 `[valve]` rule toggle booleans (`cedar_abac`, `line2_scope`, `taint_blocking`, `pending_approval`, `budget_guard`, `chain_brake`, `quiet_hours`, `proactive_cap`) to `ValveGatewayConfig` in `crates/gateway/src/config/mod.rs`, parse them in `crates/gateway/src/config/valve.rs`, and register them in `crates/gateway/src/config_keys.rs`. Verify with `cargo test -p monoagens-gateway config`.
- [x] 1.2 Expose a single `build_valve_config(&GatewayConfig)` / `build_valve_snapshot(...)` helper in `crates/gateway`, copy all 8 toggles in `ValveDoorController::reload_valve` (`crates/gateway/src/seams.rs`), and replace duplicated Valve setup in `crates/cli/src/common.rs` and `crates/tui/src/runtime.rs` (deleting TUI's separate `ValveRuleTogglesState` TOML parser). Verify with an integration test confirming `config.apply` toggling `taint_blocking` / `quiet_hours` takes effect on the very next turn and `monoagens serve` cold-starts with configured toggles.
- [x] 1.3 Include all 8 Valve rule toggle states in `PolicyReport` (`crates/gateway/src/governance/inspector.rs`) and update `crates/tui/src/views/policy.rs` to render toggles from `policy.get` rather than reading `monoagens.toml` locally. Verify `/policy` and `monoagens inspector --json` match via `cargo test -p monoagens-gateway inspector` and `cargo test -p monoagens-tui policy`.

## 2. Live `IdentityResolver` Wiring for `links.*`

- [x] 2.1 Add `as_resolver(&self) -> Option<&IdentityResolver>` to `IdentitySeam` (`crates/gateway/src/seams.rs`), implement it on `IdentityResolver` (`crates/gateway/src/identity.rs`), and update `people.list`, `links.initiate`, `links.verify`, and `links.unlink` in `crates/gateway/src/governance/mod.rs` to operate on the live `seams.identity` resolver before falling back to `open_resolver`.
- [x] 2.2 Add a gateway integration test verifying that `links.initiate` + `links.verify` immediately resolves the next inbound percept to the linked person and `links.unlink` immediately revokes resolution without restarting the gateway (`cargo test -p monoagens-gateway identity_tests`).

## 3. Honest Hot-Reload (`soul.*` + `restart_required`)

- [x] 3.1 Hot-reload `soul.name`, `soul.language`, and `soul.timezone` in `GatewayOwner::reload_from_parsed` (`crates/gateway/src/owner.rs`) across `ValveDoorController::reload_valve`, `OwnerTaskContext.soul_language`, `BodyRouter::CommandContext`, and `GatewayModelExecutor::reload_render_config`; remove the redundant duplicate `router.apply_config` call in `GatewayHandle::reload_valve` (`crates/gateway/src/runtime.rs`).
- [x] 3.2 Add `restart_required: Vec<String>` to `ReloadReport` (`crates/gateway/src/owner.rs`) for non-live changed keys (`embed.*`, `runtime.*`, `soul.seed`, `soul.core_config`, `soul.model_path`, `soul.expected_blake3`, `soul.online_adaptation`, `data_dir`, `identity.link_challenge_ttl_s`, `identity.link_max_attempts`) and display an explicit restart-required toast in `crates/tui/src/settings_runtime.rs` / `settings_ui.rs`. Verify with gateway and TUI tests (`cargo test -p monoagens-gateway ownership_tests` and `cargo test -p monoagens-tui settings`).

## 4. Remove Unwired `plugins/soul-tuning`

- [x] 4.1 Delete `plugins/soul-tuning/`, remove it from workspace `Cargo.toml`, remove built-in preset entries in `crates/cli/src/commands/plugin.rs` and `crates/tui/src/config.rs`, remove curated labels in `crates/gateway/src/capabilities.rs` and `crates/tui/src/core/labels.rs`, and update `AGENTS.md`, `README.md`, and `docs/messaging-bodies.md`.
- [x] 4.2 Update RBAC/guest fixture tests that referenced `soul_tuning.set_mode` to use a synthetic `identity_changing: true` capability fixture so all security coverage stays intact (`cargo test -p monoagens-valve` and `cargo test -p monoagens-tui rbac`).

## 5. Dead Code Cleanup, Fail-Closed `a2a-bridge`, and Widget Deduplication

- [x] 5.1 Delete dead `crates/tui/src/graphics.rs` (and its `pub mod graphics;`), dead `SettingsTab::icon()` (`crates/tui/src/settings.rs`), and dead `GatewayOwner::provider_hook` / `set_provider_rebuild_hook` (`crates/gateway/src/owner.rs` + stale doc comment + `ownership_tests.rs`).
- [x] 5.2 Remove unwired `identity.retroactive_merge` row from `crates/tui/src/settings.rs` and add it to the documented exclusion list in `crates/tui/src/settings_fields.rs`; verify `cargo test -p monoagens-tui settings_complete_tests`.
- [x] 5.3 Update `plugins/a2a-bridge/src/main.rs` to fail closed (exit 1 with clear stderr message) when `--a2a-host` / `MONOAGENS_A2A_HOST` is missing unless `--mock-in-memory` is explicitly passed; verify with `cargo test -p plugin-a2a-bridge`.
- [x] 5.4 Deduplicate `truncate_to_width` in `crates/tui/src/widgets/{hub_frame,menu_list,tab_bar}.rs` into `crates/tui/src/width.rs`; verify with `cargo test -p monoagens-tui`.

## 6. Workspace Verification

- [x] 6.1 Run `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test -p monoagens-gateway -p monoagens-valve -p monoagens-cli -p monoagens-tui -p plugin-a2a-bridge` and confirm zero warnings and all tests pass.

## Workflow follow-up

- Archive `runtime-wiring-fixes-and-cleanup` once implemented and verified, then propose Change 2 (`schema-driven-config-and-tui`).
