# Design: Multi-Soul Complete & Privacy (`multi-soul-complete-and-privacy`)

## Overview

Closes all remaining P0/P1 multi-soul, privacy, Gateway, CLI, and TUI gaps within `crates/gateway`, `crates/tui`, and `crates/cli` without modifying `crates/store`, `crates/core`, `crates/reason`, or `crates/lab`.

## Architectural Decisions

1. **Complete `hard_forget` (`R-37`) Cascade Across All Soul Stores & `UserMemoryStore`**
   - `UserMemoryStore` (`crates/gateway/src/user_memory.rs`) already wraps a `SegmentedStore` under `{data_dir}/user_memory/`. Exposing `hard_forget_actors`, `list_actors`, and `inventory_events` on `UserMemoryStore` leverages `SegmentedStore::hard_forget`'s atomic SQLite + FTS5 + shard + snapshot rewrite and `raw_byte_scan_dir` verification. `facts_for` filters `ev.kind == EventKind::ActorFacts` so `HardForget` tombstones are never parsed as facts.
   - `ControlCommand::HardForget`, `ControlCommand::ListStoreActors`, and `ControlCommand::MemoryInventory` are handled in `handle_control_routed` (`crates/gateway/src/runtime.rs`) which has access to `bundles` (default + all live `SoulBundle::Extra`), `ctx.soul_data_root` (to discover and scrub cold on-disk `souls/{soul_id}/` stores containing `hot.db`), and `ctx.user_memory`. Extra soul doors sync `core.state().epoch` after erasure.

2. **Per-Soul Model Routing & Fail-Closed Refresh (`provider.rs`, `runtime.rs`)**
   - `SoulBundleArgs` carries `base_config: GatewayConfig`, `provider_secrets: ProviderSecrets`, and `main_provider_override: Option<Arc<dyn ModelProvider>>`.
   - `soul_effective_gateway_config(base, rec)` merges `rec.config_redacted` (both legacy flat keys and nested `soul`/`model`/`providers`/`valve`/`rbac`/`plugins` sections) onto `base`.
   - `ensure_soul_bundle` removes the model refusal and builds soul-specific `ModelRoutes` when a soul pins a differing model or provider (failing closed if provider credentials or build fail), calling `LiveModel::set_soul_routes(target, soul_routes)`.
   - `LiveModel::replace` clears stale `soul_routes` instead of cloning them; `GatewayHandle::rebuild_model` atomically re-derives routes for registered active souls from the updated config/secrets and evicts any soul whose route fails to build (never falling back silently to the default/paid route). `GatewayModelExecutor::execute_prepared_inner` also refuses to fall back to `routes.route(purpose)` when a non-default `soul_id` has no entry in `soul_routes`.
   - `GatewayModelExecutor` stores per-soul `RenderRuntimeConfig` entries so `prepare_request_for_soul` uses the target soul's `language`, `timezone`, `soul_name`, `rbac`, `valve`, and `reasoning_effort`.

3. **`souls.update` Schema Alignment & TUI Snapshot/Epoch Sync**
   - `allowlist_patch` in `crates/gateway/src/souls.rs` validates both legacy flat keys (`display_name`, `language`, `timezone`, `model` as `org/model` string, `provider`, `seed`, `plugins` as string array, `user_memory`, `places`, `plugin_secrets`) and nested TUI Settings / Model Picker patches (`soul`, `model` object, `providers`, `valve`, `rbac`, `plugins` object), rejecting unknown/malformed keys and redacting secret-looking keys via `redact_value`.
   - `SoulRecord::apply` applies `SoulUpdated::config_redacted` using RFC 7396 JSON merge patch (`merge_json_patch`) rather than overwriting unrelated keys.
   - `TuiAppState::apply_live_config_snapshot` overlays `val["soul_config"]` onto `self.gateway_cfg` / `self.model_name` / `self.valve_mode`, and `CatalogUi` / `runtime.rs` refreshes the soul's epoch after `souls_update` model selection.

4. **Admin Socket & `InProcessClient` Parity**
   - `admin.rs` validates `params.soul_id` via `owner.soul_routable_known(sid)` across `dispatch`, `check_body_attach`, and `logs/cues/preview/plugins/activity.subscribe`, returning `ERR_SOUL_NOT_FOUND` only when unknown/tombstoned and keeping `config.apply` restricted to the default soul (`ERR_SOUL_FORBIDDEN`).
   - `GatewayHandle` and `GatewayOwner` provide soul-scoped helpers for `events.since`, `events.query`, `events.explain`, `events.trace`, `activity.list`, `promises.list`, `capabilities.list`, `turn.cancel`, and `plugins.*`, and `InProcessClient` delegates `soul_id` consistently to match `SocketClient`.

5. **Clean Supervisor Shutdown, Full Per-Soul Bundle Config, and `ReloadValve`**
   - `ControlCommand::Shutdown` in `handle_control_routed` drains pending usage across all bundles and shuts down all `ctx.soul_supervisors`. `GatewayHandle::shutdown` / `GatewayRuntime::shutdown` also ensures remaining `soul_supervisors` are shut down.
   - `ensure_soul_bundle` honors `language`, `timezone`, `display_name`, `provider`, per-soul plugin overrides/permissions, and per-soul RBAC/Valve derivation; `process_envelope` swaps `ctx.soul_language` for the step; `ControlCommand::ReloadValve` reloads both default doors and all live `SoulBundle::Extra` doors.

6. **CLI Commands & TUI Online Plugin Marketplace**
   - `crates/cli/src/commands/souls.rs` implements `mono souls`, `mono delegations`, and `mono user-memory` (connecting to `AdminClient` when a live daemon socket exists, falling back cleanly to `SoulRegistry` / `UserMemoryStore` offline, with `--json` output on every subcommand).
   - `crates/gateway/src/marketplace.rs` hosts the shared GitHub Release / `SHA256SUMS.txt` / source-build plugin installer used by both `crates/cli/src/commands/plugin.rs` and `GatewayOwner::marketplace_install` (`marketplace.install` RPC).
   - `crates/tui/src/views/marketplace.rs` (`Panel::Marketplace`, `/marketplace`) queries `marketplace.catalog` / `marketplace.info` and invokes `marketplace.install` so `web-search`, `mcp-bridge`, `workspace`, `telegram`, and `whatsapp` are browsable and installable from TUI.
   - Stale slice-1 copy (`queued: not yet routable to the target soul`) in `crates/tui/src/views/souls.rs` is removed.
