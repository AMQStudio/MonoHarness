# Design

## Context

See `proposal.md` for motivation and scope. A codebase-wide Gortex graph audit identified two P0 runtime wiring bugs caused by duplicated configuration and state paths between `crates/gateway`, `crates/cli`, and `crates/tui`, plus several P1 unwired features and dead code leftovers:

1. **Valve toggle split-brain:** `crates/tui/src/settings.rs` (`ValveRuleTogglesState`) parses 8 `[valve]` booleans directly from `monoagens.toml`, while `crates/gateway/src/config/valve.rs` only parses `mode`, `max_chain_wakes`, and `guest_access`. Consequently, `monoagens serve`, `monoagens chat`, `GatewayOwner::reload_from_parsed`, `ValveDoorController::reload_valve`, and `policy.get` all ignore those 8 toggles.
2. **Ephemeral `IdentityResolver` in governance RPC:** `crates/gateway/src/governance/mod.rs` handles `links.initiate`, `links.verify`, and `links.unlink` by calling `links::open_resolver(...)`, mutating a temporary resolver, writing `identity_events.jsonl`, and dropping it—leaving the live `IdentityResolver` inside `GatewayRuntime` (`seams.identity`) stale until restart.
3. **Partial hot-reload without restart signaling:** `GatewayOwner::reload_from_parsed` updates model routes, Valve/RBAC/persons, and plugins, but skips `soul.*` (`soul.name`, `soul.language`, `soul.timezone`), double-calls `BodyRouter::apply_config` during `reload_valve`, and returns no structured signal when restart-only keys change.
4. **Dead / unwired code:** `plugins/soul-tuning` (never read by Core/Gateway/Reason), `crates/tui/src/graphics.rs` (0 callers), `GatewayOwner::provider_hook` (test-only leftover), `SettingsTab::icon()` (0 callers), `identity.retroactive_merge` exposed in `/settings` despite 0 production callers of `can_access_historical_actor_item`, silent mock fallback in `plugins/a2a-bridge/src/main.rs`, and 3 identical copies of `truncate_to_width` in `crates/tui/src/widgets/`.

## Goals / Non-Goals

**Goals:**
- Establish a single source of truth in `crates/gateway` for all 8 `[valve]` rule toggles, Valve construction, and `PolicyReport` toggle reporting.
- Route `links.*` mutations through the running Gateway's live `IdentityResolver`.
- Hot-reload `soul.*` cleanly across Valve, `OwnerTaskContext`, `BodyRouter`, and `RenderRuntimeConfig`, and return structured `restart_required` keys from `ReloadReport`.
- Remove `plugins/soul-tuning` and verified dead code without disturbing `ARCHITECTURE.md` invariants or Waist-1/Waist-2 contracts.

**Non-Goals:**
- Redesigning `/settings` into schema-driven auto-discovery (Change 2: `schema-driven-config-and-tui`).
- Adding conversational config capabilities for the agent (Change 3: `agent-config-concierge`).
- Rewriting `crates/core/src/turn/actions.rs` or `context_emit.rs`.

## Decisions

### 1. Move all 8 Valve Rule Toggles into `ValveGatewayConfig` and unify Valve boot helper
- **Choice:** Add `ValveRuleToggles` (the 8 booleans with defaults matching `ValveConfig::default()`: `quiet_hours = false`, others `true`) directly to `ValveGatewayConfig` in `crates/gateway/src/config/mod.rs`, parse them in `crates/gateway/src/config/valve.rs`, register all 8 keys in `crates/gateway/src/config_keys.rs`, map them in one shared `monoagens_gateway::build_valve_config(&GatewayConfig) -> ValveConfig` and `build_valve_snapshot(&GatewayConfig, &ActorId, Time) -> ValveSnapshot`, copy them in `ValveDoorController::reload_valve`, and include them in `PolicyReport`.
- **Rationale:** Eliminates the TUI-private TOML parser (`ValveRuleTogglesState::load_from_config`) and ensures `monoagens serve`, `monoagens chat`, TUI-hosted startup, `config.apply`, `config.reload`, `/policy`, and `monoagens inspector` cannot diverge.
- **Alternative considered:** Keeping `ValveRuleTogglesState` in TUI and forwarding it as an extra RPC parameter. Rejected because `monoagens serve` and `monoagens chat` would still miss the toggles on cold start.

### 2. Expose live `IdentityResolver` access on `IdentitySeam` for `governance/mod.rs`
- **Choice:** Add a default method `fn as_resolver(&self) -> Option<&crate::identity::IdentityResolver> { None }` on `IdentitySeam` and implement `Some(self)` for `IdentityResolver`. In `crates/gateway/src/governance/mod.rs`, `people.list`, `links.initiate`, `links.verify`, and `links.unlink` use `owner.handle().seams().identity.as_deref().and_then(IdentitySeam::as_resolver)` first, falling back to `links::open_resolver(...)` only if no live `IdentityResolver` is wired.
- **Rationale:** Preserves object safety of `IdentitySeam`, requires zero changes to `monoagens-protocol` or `monoagens-core`, and guarantees immediate live link/unlink enforcement on the very next inbound percept while still persisting to `identity_events.jsonl`.
- **Alternative considered:** Re-reading `identity_events.jsonl` on every inbound percept. Rejected due to unnecessary disk I/O on the hot path.

### 3. Live `soul.*` reload + structured `ReloadReport::restart_required`
- **Choice:**
  - Store `soul_language: Arc<RwLock<String>>` (or update `OwnerTaskContext.soul_language` via `ControlCommand::ReloadValve` / `ReloadRuntimeConfig`) and update `model_exec.reload_render_config(&new_cfg)` + `router.apply_config(&new_cfg)` whenever `old.soul != new_cfg.soul`, `old.valve != new_cfg.valve`, `old.rbac != new_cfg.rbac`, `old.persons != new_cfg.persons`, or `old.model.daily_token_budget != new_cfg.model.daily_token_budget`.
  - Remove the redundant `self.router.apply_config(config)` call in `GatewayHandle::reload_valve` (keeping the single owner-task call in `handle_control_command` so ordering matches Valve reload).
  - Add `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub restart_required: Vec<String>` to `ReloadReport` and compute changed non-live keys by comparing `old` vs `new_cfg` (`embed.*`, `runtime.*`, `soul.seed`, `soul.core_config`, `soul.model_path`, `soul.expected_blake3`, `soul.online_adaptation`, `data_dir`, `identity.link_challenge_ttl_s`, `identity.link_max_attempts`).
  - Surface `restart_required` in TUI's `SettingsEvent` toast message (e.g., `"Saved — restart required for: embed.backend, runtime.action_timeout_ms"`).
- **Rationale:** Zero ambiguity for users; lays the exact groundwork for Change 2's schema-level `Live` vs `RestartRequired` badges.

### 4. Remove `plugins/soul-tuning` and verified dead code cleanly
- **Choice:**
  - Delete `plugins/soul-tuning/`, remove from workspace `Cargo.toml`, CLI/TUI built-in plugin preset lists, curated capability labels, and docs (`AGENTS.md`, `README.md`, `docs/messaging-bodies.md`). Update tests that used `soul_tuning.set_mode` as a fixture capability ID to use a generic synthetic `identity_changing` capability or existing plugin ID where appropriate.
  - Delete `crates/tui/src/graphics.rs` and its `pub mod graphics;` export.
  - Remove `GatewayOwner::provider_hook`, `ProviderHook`, `set_provider_rebuild_hook`, and update the stale `config_apply` doc comment and `ownership_tests.rs`.
  - Remove dead `SettingsTab::icon()`.
  - Remove `identity.retroactive_merge` row from `crates/tui/src/settings.rs` and add it to the documented exclusion list in `crates/tui/src/settings_fields.rs` with reason `"unwired: recall does not yet filter by historical link timestamps"`.
  - In `plugins/a2a-bridge/src/main.rs`, require `--a2a-host` / `MONOAGENS_A2A_HOST` or an explicit `--mock-in-memory` flag; otherwise print a clear error to stderr and exit 1.
  - Consolidate the 3 identical `truncate_to_width` copies in `crates/tui/src/widgets/{hub_frame,menu_list,tab_bar}.rs` into `crates/tui/src/width.rs`.

## Risks / Trade-offs

- **Existing user configs referencing `[plugins.soul-tuning]`** → `PluginSupervisor` already surfaces missing plugin binaries cleanly as unavailable without crashing the gateway; we also document the removal clearly in `proposal.md` and `README.md`.
- **Tests asserting `soul-tuning` in RBAC/guest fixtures** → Tests that only need an `identity_changing: true` capability fixture can keep a synthetic capability ID (e.g., `identity.change_mode` or `config.set_identity`) so security test coverage remains 100% intact.
- **Additive JSON field `restart_required` on `ReloadReport`** → Uses `skip_serializing_if = "Vec::is_empty"` and `#[serde(default)]`, keeping wire compatibility with any existing JSON consumers when all changed keys are hot-reloaded.
