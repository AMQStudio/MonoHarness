# multi-soul-complete-and-privacy Specification

## Purpose

Defines end-to-end multi-soul privacy erasure (`hard_forget`), per-soul model routing and config/RBAC/Valve/plugin runtime isolation, Admin Socket and TUI parity, CLI `souls`/`delegations`/`user-memory` management, and the TUI online plugin marketplace view.

## Requirements

### Requirement: Complete hard_forget across core, extra souls, and UserMemoryStore
`UserMemoryStore` SHALL support atomic actor erasure with tombstone and zero-residue byte-scan verification, and `ControlCommand::HardForget` SHALL scrub matching events across the default store, all live and cold on-disk `souls/{soul_id}/` stores, and `UserMemoryStore`.

#### Scenario: memory.forget scrubs extra souls and UserMemoryStore
- **WHEN** `per_alice` has events in the default store, a live extra soul store, a cold on-disk extra soul store, and facts in `UserMemoryStore`, and `memory.forget` runs for `per_alice`
- **THEN** matching events and facts are erased from all four stores, raw byte scans report clean, and `UserMemoryStore::facts_for` returns empty for `per_alice`

### Requirement: Per-soul differing model pin and config.apply route refresh
Gateway SHALL route each non-default soul using its own pinned provider and model via `LiveModel::set_soul_routes`, SHALL re-derive or evict `soul_routes` on `LiveModel::replace` / `config.apply` without cloning stale routes, and SHALL fail closed without falling back to the default provider.

#### Scenario: Differing model pin routes to soul's model and fails closed without key
- **WHEN** an extra soul pins a differing model with a valid provider configuration
- **THEN** turns for that soul invoke the pinned model while the default soul continues using its own model
- **WHEN** an extra soul pins a provider lacking credentials or `config.apply` invalidates its route
- **THEN** the soul's turn fails closed and never falls back to the default soul's provider

### Requirement: TUI Settings and Model Picker compatibility with souls.update
`souls.update` SHALL accept and JSON-merge-patch both flat keys and nested TUI Settings and Model Picker config patches with strict validation and secret redaction, and TUI SHALL overlay `soul_config` snapshots and advance soul epochs after updates.

#### Scenario: Non-default soul updates succeed from TUI Settings and Model Picker
- **WHEN** an operator edits `soul.language`, `valve`, or picks a model in Model Picker for a non-default soul
- **THEN** `souls.update` merges and redacts the patch, increments `epoch`, and `config.get` reflects the updated `soul_config` without dropping unrelated fields

### Requirement: Admin Socket and InProcess parity for non-default souls
The Admin Socket pre-dispatch and subscription checks SHALL allow registered routable non-default `soul_id` values across operational RPCs, governance RPCs, and subscriptions while preserving `ERR_SOUL_NOT_FOUND` for unknown or tombstoned souls and parity with `InProcessClient`.

#### Scenario: Scoped RPCs and subscriptions succeed for registered soul and refuse unknown soul
- **WHEN** a client calls `commands.run`, `events.since`, `events.query`, `capabilities.list`, `turn.cancel`, `usage.get`, `interactions.submit`, `promises.list`, `activity.list`, `people.list`, `policy.get`, or `preview.subscribe` with a registered `soul_id` over the Admin Socket
- **THEN** the call succeeds with soul-scoped behavior matching `InProcessClient`, while an unknown or tombstoned `soul_id` returns `ERR_SOUL_NOT_FOUND`

### Requirement: Clean soul supervisor shutdown and full per-soul runtime config
Gateway shutdown SHALL shut down all `soul_supervisors`, `ensure_soul_bundle` SHALL honor per-soul `language`, `timezone`, `display_name`, `provider`, plugin settings, and RBAC/Valve config, and `ReloadValve` SHALL reload all live extra-soul doors.

#### Scenario: Extra soul honors per-soul config, reloads doors, and shuts down supervisors
- **WHEN** an extra soul is created with custom `language`, `timezone`, `display_name`, `valve`, `rbac`, and `plugins` and is booted and later shut down or reloaded via `ReloadValve`
- **THEN** its prompts, notices, doors, and plugin supervisors use the soul's config, `ReloadValve` updates live extra-soul doors, and shutdown stops every per-soul supervisor cleanly

### Requirement: CLI souls, delegations, and user-memory management
The CLI SHALL provide `souls` (`list`, `get`, `create`, `update`, `delete`, `grant`, `revoke`), `delegations`, and `user-memory` subcommands with `--json` output, and TUI SHALL remove stale slice-1 copy in the Souls panel.

#### Scenario: CLI manages souls, delegations, and user-memory with --json
- **WHEN** a user runs `monoharness --json souls list`, `souls create`, `souls update`, `souls delete`, `delegations list`, and `user-memory list`
- **THEN** each subcommand exits cleanly with valid JSON reflecting the persisted registry and shared user-memory state

### Requirement: TUI Online Plugin Marketplace view
TUI SHALL provide a Marketplace view that queries `marketplace.catalog` and `marketplace.info` and triggers plugin installation so official production plugins (`web-search`, `mcp-bridge`, `workspace`, `telegram`, `whatsapp`) are installable from TUI.

#### Scenario: TUI Marketplace lists and installs an official production plugin
- **WHEN** the operator opens `/marketplace`, inspects `web-search`, and triggers install against a Gateway configured with mock or release assets
- **THEN** the binary is verified and installed and `[plugins.web-search]` is written to `monoharness.toml`

### Requirement: An App Speaks to the Assistant It Is Linked To
Messages of an app that is linked to one assistant SHALL go to that assistant, and its answers SHALL go out through that app. The main assistant MAY read those chats for the owner; other assistants SHALL NOT. A change of the assistant (character, name, model) SHALL NOT end the link.

#### Scenario: A question arrives at an app of another assistant
- **WHEN** WhatsApp is linked to the assistant Mia and somebody writes there
- **THEN** Mia gets the message with herself as the one who is addressed, and the main assistant gets none

#### Scenario: The assistant is changed while its app is linked
- **WHEN** the owner changes the character of Mia
- **THEN** the program of her app goes on, without a new link
