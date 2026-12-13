# Proposal

## Why

Multi-soul support in MonoHarness currently leaves P0 privacy and functional gaps: `hard_forget` does not scrub `UserMemoryStore` or extra souls' live/cold stores, non-default souls cannot pin a differing model/provider or apply nested TUI Settings/Model Picker patches, the Admin Socket pre-dispatch guard blocks non-default soul RPCs and subscriptions, `soul_supervisors` leak on shutdown while per-soul config/RBAC/Valve settings are ignored, and CLI/TUI surfaces lack `mono souls`/`delegations`/`user-memory` and an online plugin marketplace view. Closing these gaps makes multi-soul per-process production-complete across Gateway, CLI, and TUI.

## What Changes

- Complete `hard_forget` (`R-37`) across `UserMemoryStore`, the default core store, and all extra souls' live and cold on-disk stores (`souls/{soul_id}/`), including `ListStoreActors` and `MemoryInventory` coverage.
- Wire per-soul differing model/provider routing via `LiveModel::set_soul_routes`, refresh/evict `soul_routes` cleanly on `LiveModel::replace` / `config.apply` with strict no-silent-fallback-to-paid-model enforcement, and surface per-soul classify titler routes.
- Align `souls.update` / `allowlist_patch` with TUI Settings and Model Picker nested JSON merge-patch schemas (with validation and redaction) and update `TuiAppState` snapshot overlay and epoch tracking.
- Fix the Admin Socket pre-dispatch guard and subscription checks so known routable non-default souls work across `commands.run`, `interactions.*`, `secrets.set`, `plugins.*`, `capabilities.list`, `events.*`, `turn.cancel`, `usage.get`, governance RPCs, and subscriptions (`body.attach`, `logs/cues/preview/plugins/activity.subscribe`) with `InProcess`/`Socket` parity.
- Shut down all `soul_supervisors` cleanly in `ControlCommand::Shutdown` and `GatewayRuntime::shutdown`, honor per-soul `language`, `timezone`, `display_name`, `provider`, plugin settings/permissions, and RBAC/Valve derivation in `ensure_soul_bundle`, and reload live extra-soul doors on `ControlCommand::ReloadValve`.
- Add CLI subcommands `mono souls` (`list`, `get`, `create`, `update`, `delete`, `grant`, `revoke`), `mono delegations`, and `mono user-memory` with `--json` support, add a TUI Online Plugin Marketplace view (`marketplace.catalog`, `marketplace.info`, `marketplace.install`), and remove stale slice-1 copy in `crates/tui/src/views/souls.rs`.

## Capabilities

### New Capabilities
- `multi-soul-complete-and-privacy`: Complete multi-soul erasure (`hard_forget`), per-soul model routing and config/RBAC/Valve/plugin runtime isolation, Admin Socket and TUI Settings/Model Picker parity, CLI soul/delegation/user-memory management, and TUI online plugin marketplace installation.

### Modified Capabilities
<!-- None: existing single-soul and catalog invariants remain intact; multi-soul completeness is captured in the new capability spec above. -->

## Impact

- `crates/gateway`: `user_memory.rs`, `runtime.rs`, `provider.rs`, `souls.rs`, `admin.rs`, `owner.rs`, `governance/mod.rs`, `marketplace.rs`, `lib.rs`, and `tests/it/soul_isolation_tests.rs`.
- `crates/tui`: `client.rs`, `settings_runtime.rs`, `settings_ui.rs`, `catalog_ui.rs`, `views/mod.rs`, `views/souls.rs`, `views/marketplace.rs`, `state.rs`, `runtime.rs`, `render.rs`, and `tests/it/souls.rs`.
- `crates/cli`: `lib.rs`, `commands/mod.rs`, `commands/souls.rs`, `commands/plugin.rs`, and CLI integration tests.
