# Multi-Soul Runtime, Privacy Erasure & Admin Parity

> Source of truth: [`crates/gateway/src/souls.rs`](../crates/gateway/src/souls.rs), [`crates/gateway/src/user_memory.rs`](../crates/gateway/src/user_memory.rs), [`crates/gateway/src/runtime.rs`](../crates/gateway/src/runtime.rs), [`crates/gateway/src/provider.rs`](../crates/gateway/src/provider.rs), [`crates/gateway/src/admin.rs`](../crates/gateway/src/admin.rs), [`crates/gateway/src/marketplace.rs`](../crates/gateway/src/marketplace.rs), [`crates/cli/src/commands/souls.rs`](../crates/cli/src/commands/souls.rs), [`crates/tui/src/views/souls.rs`](../crates/tui/src/views/souls.rs), and [`crates/tui/src/views/marketplace.rs`](../crates/tui/src/views/marketplace.rs).

MonoHarness runs multiple isolated souls inside a single Gateway process while preserving the one-queue-one-consumer invariant (`IngressQueue` + `run_core_owner_task`).

---

## 1. Per-Soul Runtime, Model Routing & Shutdown

- **Isolated Stores & Config (`ensure_soul_bundle`):** Each non-default soul (`SoulBundle::Extra`, up to `MAX_SOULS_PER_TENANT = 8`) opens its own `SegmentedStore` under `<data_dir>/souls/<soul_id>/`, honors its own `display_name`, `language` (`en`/`id`), `timezone`, `provider`, `model`, per-soul plugin allowlists/settings/secrets, and per-soul RBAC & Valve door state.
- **Per-Soul Differing Model Pins & `config.apply` Refresh ([`crates/gateway/src/provider.rs`](../crates/gateway/src/provider.rs)):** `LiveModel::set_soul_routes` / `remove_soul_routes` route each soul to its pinned provider and model with strict credential checks (`require_soul_catalog_credentials`) and **zero silent fallback** to the default soul's provider. `LiveModel::replace` / `replace_with_souls` and `GatewayHandle::rebuild_model` re-derive or evict `soul_routes` cleanly on `config.apply`.
- **Valve Reload & Clean Supervisor Shutdown:** `ControlCommand::ReloadValve` reloads doors across all live `SoulBundle::Extra` instances, and `ControlCommand::Shutdown` / `GatewayRuntime::shutdown` stops every per-soul supervisor in `soul_supervisors` cleanly.

---

## 2. Complete `hard_forget` (`R-37`) Across All Souls & `UserMemoryStore`

`UserMemoryStore` ([`crates/gateway/src/user_memory.rs`](../crates/gateway/src/user_memory.rs), backed by `SegmentedStore` at `<data_dir>/user_memory/`) implements `all_facts`, `list_actors`, `inventory_events`, and atomic `hard_forget_actors` (delegating to [`crates/store/src/forget.rs`](../crates/store/src/forget.rs)).

When `ControlCommand::HardForget`, `ListStoreActors`, or `MemoryInventory` runs via `handle_control_routed` in [`crates/gateway/src/runtime.rs`](../crates/gateway/src/runtime.rs), erasure executes across:
1. The default core store (`<data_dir>/`),
2. All live `SoulBundle::Extra` stores,
3. All cold on-disk `<data_dir>/souls/<soul_id>/` stores, and
4. `UserMemoryStore` (`<data_dir>/user_memory/`),

with tombstone + SQLite `secure_delete` / `VACUUM` + snapshot rebuild + `raw_byte_scan_dir` verification confirming zero erased byte residue.

---

## 3. Admin Socket / TUI Parity, Marketplace & CLI

- **TUI Settings & Model Picker Compatibility:** `souls.update` ([`crates/gateway/src/souls.rs`](../crates/gateway/src/souls.rs)) accepts and RFC 7396 JSON-merge-patches both flat registry keys and nested TUI Settings / Model Picker patches (`soul`, `model`, `providers`, `valve`, `rbac`, `plugins`) with validation and shared `is_secret_key` redaction (preserving non-secret numeric budget/token fields). TUI overlays `soul_config` snapshots and syncs soul epochs on model updates.
- **Admin Socket & `InProcessClient` Parity ([`crates/gateway/src/admin.rs`](../crates/gateway/src/admin.rs)):** Registered non-default `soul_id` targets work identically over both the Unix Admin Socket and `InProcessClient` across `commands.run`, `interactions.submit`, `secrets.set`, `plugins.*`, `capabilities.list`, `events.query`, `events.since`, `turn.cancel`, `usage.get`, governance RPCs (`promises.list`, `activity.list`, `people.*`, `rbac.*`, `approvals.list`, `policy.inspect`, `policy.get`), `body.attach`, and subscriptions (`logs.subscribe`, `cues.subscribe`, `preview.subscribe`, `plugins.subscribe`, `activity.subscribe`). Unknown or tombstoned souls fail closed with `-32010 ERR_SOUL_NOT_FOUND`.
- **TUI Online Plugin Marketplace (`/marketplace`):** [`crates/tui/src/views/marketplace.rs`](../crates/tui/src/views/marketplace.rs) (`Panel::Marketplace`, also reachable via `m` from Plugins settings) queries `marketplace.catalog` / `marketplace.info` and triggers `marketplace.install` for official published plugins (`telegram`, `whatsapp`, `workspace`, `web-search`, `mcp-bridge`) using shared SHA-256 / source primitives in [`crates/gateway/src/marketplace.rs`](../crates/gateway/src/marketplace.rs).
- **CLI Subcommands ([`crates/cli/src/commands/souls.rs`](../crates/cli/src/commands/souls.rs)):**
  - `mono souls <list|get|create|update|delete|grant|revoke|grants>`
  - `mono delegations <list|get|submit|cancel>`
  - `mono user-memory <list|record|forget>`
  All three support `--json` and work against a running Gateway socket with offline fallback.
