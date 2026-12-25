# Multi-Soul Runtime, Privacy Erasure & Admin Parity

> Source of truth: the `souls`, `user_memory`, `runtime`, `provider`, `admin` and `marketplace` modules of `monoharness-gateway`; `commands::souls` in `monoharness-cli`.

MonoHarness runs multiple isolated souls inside a single Gateway process while preserving the one-queue-one-consumer invariant (`IngressQueue` + `run_core_owner_task`).

---

## 1. Per-Soul Runtime, Model Routing & Shutdown

- **Isolated Stores & Config (`ensure_soul_bundle`):** Each assistant runs through one unified `struct Soul` (up to `MAX_SOULS_PER_TENANT = 8`); secondary assistants open their own `SegmentedStore` under `<data_dir>/souls/<soul_id>/`, honor their own `display_name`, `language` (`en`/`id`), `timezone`, `model.alias`, per-assistant plugin allowlists/settings/secrets (`souls/<id>/secrets.toml`), and per-assistant RBAC & Valve door state.
- **Per-Soul Differing Model Pins & `config.apply` Refresh (`provider` in `monoharness-gateway`):** `LiveModel::set_soul_routes` / `remove_soul_routes` route each soul to its pinned model alias from `models.toml` with strict credential checks (`require_soul_catalog_credentials`) and **zero silent fallback** to the default soul's provider. `LiveModel::replace` / `replace_with_souls` and `GatewayHandle::rebuild_model` re-derive or evict `soul_routes` cleanly on `config.apply`.
- **Valve Reload & Clean Supervisor Shutdown:** `ControlCommand::ReloadValve` reloads doors across all live `Soul` instances, and `ControlCommand::Shutdown` / `GatewayRuntime::shutdown` stops every per-soul supervisor in `soul_supervisors` cleanly.

---

## 2. Complete `hard_forget` (`R-37`) Across All Souls & `UserMemoryStore`

`UserMemoryStore` (`user_memory` in `monoharness-gateway`, backed by `SegmentedStore` at `<data_dir>/user_memory/`) implements `all_facts`, `list_actors`, `inventory_events`, and atomic `hard_forget_actors` (delegating to `forget` in `monoharness-store`).

When `ControlCommand::HardForget`, `ListStoreActors`, or `MemoryInventory` runs via `handle_control_routed` in `runtime` in `monoharness-gateway`, erasure executes across:
1. The default core store (`<data_dir>/`),
2. All live secondary `Soul` stores,
3. All cold on-disk `<data_dir>/souls/<soul_id>/` stores, and
4. `UserMemoryStore` (`<data_dir>/user_memory/`),

with tombstone + SQLite `secure_delete` / `VACUUM` + snapshot rebuild + `raw_byte_scan_dir` verification confirming zero erased byte residue.

---

## 3. Admin Socket Parity, Plugin Catalog & CLI

- **Main Assistant Config & `souls.update`:** `souls.update` (`souls` in `monoharness-gateway`) accepts flat registry keys and nested patches (`soul`, `model`, `valve`, `rbac`, `plugins`) with validation and shared `is_secret_key` redaction (preserving non-secret numeric budget/token fields). For the default assistant (`Mono`), model, approval mode, character, timezone, and language are stored in the app's own `[model]`, `[valve]`, and `[soul]` tables.
- **Admin Socket & `InProcessClient` Parity (`admin` in `monoharness-gateway`):** Registered non-default `soul_id` targets work identically over both the Unix Admin Socket and `InProcessClient` across `commands.run`, `interactions.submit`, `secrets.set`, `plugins.*`, `capabilities.list`, `events.query`, `events.since`, `turn.cancel`, `usage.get`, governance RPCs (`promises.list`, `activity.list`, `people.*`, `rbac.*`, `approvals.list`, `policy.inspect`, `policy.get`), `body.attach`, and subscriptions (`logs.subscribe`, `cues.subscribe`, `preview.subscribe`, `plugins.subscribe`, `activity.subscribe`). Unknown or tombstoned souls fail closed with `-32010 ERR_SOUL_NOT_FOUND`.
- **External Plugin Catalog:** WebUI Settings → Plugins (shown as **Apps**) and `mono plugin catalog` query `marketplace.catalog` / `marketplace.info` using the optional `plugin_catalog_url` (`schema_version: 2`, empty by default), and `marketplace.install` installs prebuilt releases verified by `SHA256SUMS.txt` or local binary paths. The workspace (`crates/workspace`) is built into `monoharness`. MCP servers are configured separately under `[mcp_servers.*]` and connected directly by the gateway's MCP client.
- **CLI Subcommands (`commands::souls` in `monoharness-cli`):**
  - `mono souls <list|get|create|update|delete|grant|revoke|grants>`
  - `mono delegations <list|get|submit|cancel>`
  - `mono user-memory <list|record|forget>`
  All three support `--json` and work against a running Gateway socket with offline fallback.
