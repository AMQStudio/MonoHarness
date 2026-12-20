# Proposal

## Why

A full codebase QA and graph audit revealed critical runtime wiring gaps where UI controls and governance operations appear to succeed while silently failing to take effect in the running gateway, alongside dead or unwired plugins and scaffolding that inflate LOC and mislead users. Fixing these runtime truthfulness bugs and removing dead code first establishes a clean, single-source-of-truth foundation before simplifying `/settings` into a schema-driven TUI (Change 2) and adding conversational agent config assistance (Change 3).

## What Changes

- **Fix Valve rule toggle wiring (P0):** Parse all 8 `[valve]` rule toggles (`cedar_abac`, `line2_scope`, `taint_blocking`, `pending_approval`, `budget_guard`, `chain_brake`, `quiet_hours`, `proactive_cap`) in `GatewayConfig`, apply them uniformly in `monoagens serve`, `monoagens chat`, and TUI-hosted startup via a shared Gateway bootstrap helper, hot-reload them in `ValveDoorController::reload_valve`, and expose them from `policy.get` / `monoagens inspector`.
- **Fix live `IdentityResolver` desync on `links.*` (P0):** Route `links.initiate`, `links.verify`, and `links.unlink` admin methods directly to the running Gateway's live `IdentityResolver` seam instead of opening and dropping an ephemeral resolver from disk, so links and revocations take effect immediately without restart.
- **Fix `config.apply` / `config.reload` hot-reload gaps and add honest `restart_required` reporting (P1):** Hot-reload `soul.*` (`soul.name`, `soul.language`, `soul.timezone`) into `Valve`, `OwnerTaskContext`, `BodyRouter::CommandContext`, and `RenderRuntimeConfig`; remove redundant double `BodyRouter::apply_config` calls; and include `restart_required: Vec<String>` in `ReloadReport` so TUI clearly notifies the user when a saved change requires a restart (`embed.*`, `runtime.*`, `soul.seed`, etc.).
- **Remove unwired `plugins/soul-tuning` (**BREAKING** for configs referencing `plugin-soul-tuning`):** Remove the `plugins/soul-tuning` crate, workspace entry, CLI/TUI built-in presets, and capability labels because Core/Gateway/Reason never consume its persisted mode or `talkativeness_offset`.
- **Clean up dead/unwired code and fail-closed mock fallback (P1):**
  - Remove dead `crates/tui/src/graphics.rs`, `GatewayOwner::provider_hook` / `set_provider_rebuild_hook`, and dead `SettingsTab::icon()`.
  - Exclude unwired `identity.retroactive_merge` from TUI `/settings` (with documented exclusion reason) until recall enforces `can_access_historical_actor_item`.
  - Make `plugin-a2a-bridge` fail closed when `--a2a-host` / `MONOAGENS_A2A_HOST` is omitted unless an explicit `--mock-in-memory` flag is passed (matching `plugin-ros2-bridge`).
  - Deduplicate `truncate_to_width` across TUI widgets into `crates/tui/src/width.rs`.

### Out of Scope
- Schema-driven `/settings` auto-discovery and TUI settings simplification (planned in Change 2: `schema-driven-config-and-tui`).
- Conversational agent configuration concierge capabilities (planned in Change 3: `agent-config-concierge`).
- Hardware integrations for experimental plugins (`plugins/ros2-bridge`, `plugins/voice`) and Core turn refactoring (`context_emit.rs`, `actions.rs`).

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `config-reload`: Parse and hot-reload all 8 `[valve]` rule toggles in `GatewayConfig`/`ValveDoorController`, hot-reload `soul.*` settings live across Gateway/Valve/Owner/Renderer, and return explicit `restart_required` keys in `ReloadReport`.
- `tui-people-and-links`: Require `links.initiate`, `links.verify`, and `links.unlink` to update the running Gateway's live `IdentityResolver` immediately rather than only appending to disk via an ephemeral instance.
- `tui-policy-inspector`: Require `policy.get` and `monoagens inspector` to report the 8 `[valve]` rule toggles from `GatewayConfig` so `/policy` always matches the live Valve in both hosting and attached modes.
- `capability-plugins-port`: Remove the unwired `plugin-soul-tuning` requirement and plugin crate.

## Impact

- **Crates & Plugins:** `crates/gateway` (`config/valve.rs`, `config_keys.rs`, `seams.rs`, `runtime.rs`, `owner.rs`, `identity.rs`, `governance/mod.rs`, `governance/links.rs`, `governance/inspector.rs`, `capabilities.rs`), `crates/cli` (`common.rs`, `commands/plugin.rs`), `crates/tui` (`runtime.rs`, `settings.rs`, `settings_fields.rs`, `settings_ui.rs`, `config.rs`, `views/policy.rs`, `core/labels.rs`, `widgets/*`, delete `graphics.rs`), `plugins/a2a-bridge` (`src/main.rs`), delete `plugins/soul-tuning/`.
- **Workspace & Docs:** `Cargo.toml`, `AGENTS.md`, `README.md`, `docs/messaging-bodies.md`.
- **Tests:** Update `settings_complete_tests.rs`, `rbac_toggle_matrix.rs`, `ownership_tests.rs`, `guest_tests.rs`, and add regression tests for live Valve toggle reload, live link/unlink resolution, and `restart_required` reporting.
