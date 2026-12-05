# Proposal

## Why

Non-technical users ("awam") should be able to ask their assistant in plain language why a message was held, why a guest was refused, why a plugin failed to start, or how to change settings (like switching language, timezone, plugins, or guest permissions) without manually navigating TOML files or deciphering policy internals. With Change 2 (`schema-driven-config-and-tui`) establishing a single-source-of-truth `config.schema`, Gateway can safely expose runtime self-awareness and schema-validated concierge capabilities directly over Waist-2 while preserving Valve's `cvc5`-proven Absolute Lines, anti-taint quarantine, out-of-band Owner Approval, and strict secret isolation.

## What Changes

- **Runtime Self-Awareness Context (`RenderRuntimeConfig` / dynamic `[RUNTIME]` card):**
  - Enrich the owner-scoped dynamic `[RUNTIME]` block (keeping the cacheable `static_prefix` byte-identical and leaking zero owner topology to non-owners) with a concise, zero-secret summary of soul basics (`name`, `language`, `timezone`), active model/provider, connected and stopped/unready plugins with readiness reasons (`needs_pairing`, `needs_secret:<ENV>`), active Valve mode & 8 rule toggles, and RBAC guest-access status.
- **Built-In Gateway Config Concierge Capabilities (in-process Waist-2 body, backed by `config.schema`):**
  - **Read-only inspection capabilities** (owner-only by default / RBAC-gated, never exposing plaintext secrets from `secrets.toml` — only `configured: true/false`):
    - `system.config_inspect`: Returns current non-secret configuration values paired with `config.schema` labels, plain-language descriptions, types, tiers, and `[Live]`/`[Restart required]` apply modes.
    - `system.status_diagnose`: Returns structured plugin readiness/missing-setup guidance, active Valve mode and toggles, quiet-hours status, token budget remaining, and RBAC summary for plain-language troubleshooting.
  - **Owner-only configuration & management capabilities** (all declared `identity_changing: true` so Valve's `cvc5`-proven Absolute Line 1 enforces owner-only access and 3-door taint quarantine blocks prompt-injected reconfiguration):
    - `system.config_set`: Validates non-secret patches against `config.schema`, applies them via `config.apply` (`.bak` backup + live reload), and reports `reloaded` and `restart_required` honestly.
    - `system.plugin_manage`: Enables, disables, starts, stops, restarts, or checks status of configured plugins while honoring `adapter-readiness` and returning actionable pairing/secret setup hints instead of touching secrets.
    - `system.rbac_manage`: Creates/updates/deletes roles, assigns/unassigns actor roles, and edits fallback role, place rules, and permission bases via validated `config.apply` patches while preserving referenced-role and Line 1/2 invariants.
    - `system.people_manage`: Creates/updates/deletes persons, manages platform accounts, and initiates/revokes links via validated `config.apply` + live `IdentityResolver` while preserving the single-owner invariant.
- **Mandatory Out-of-Band Owner Approval (`PendingApproval`) for Security-Sensitive Mutations:**
  - Deterministically hold security-sensitive mutations in Valve as `PendingApproval` (bound by canonical `H_act`, `state_epoch`, TTL, and plain-language diff summary) even for a trusted owner with RBAC allow: disabling or downgrading Valve mode/rule toggles, enabling/widening guest access, changing external provider/embedder endpoints or binaries (`model.provider_options.base_url`, `providers.custom.*`, `embed.endpoint_url`, `embed.program`, `embed.args`), any `system.rbac_manage` or `system.people_manage` mutation, or enabling persistent plugins.
  - Allow safe non-security preference changes (e.g., `soul.name`, `soul.language`, `soul.timezone`, `model.model`, `model.temperature`, `model.max_output_tokens`, `model.output_limits.*`, `valve.quiet_hours`) to apply smoothly for a trusted owner after schema validation (while still blocking non-owners via Line 1 and blocking/holding tainted turns via anti-taint).
- **Strict Secret Safety:**
  - The agent and concierge capabilities NEVER read, accept, log, or echo plaintext values from `secrets.toml` or secret environment variables; when a secret or device pairing is required, responses return explicit user guidance (`/login`, `/settings`, `monoagens secret set`, or `monoagens pair`).

### Out of Scope
- Editing raw secret values or executing interactive QR pairing directly through the LLM.
- Allowing non-owners to modify soul identity, Valve, RBAC, plugins, or people (permanently forbidden by `ARCHITECTURE.md` Absolute Line 1).
- Any changes to `ARCHITECTURE.md`, `crates/protocol`, or `crates/core` (Core sees only opaque capability IDs, flags, and receipts).

## Capabilities

### New Capabilities
- `agent-config-concierge`: Built-in Gateway Waist-2 concierge capabilities (`system.config_inspect`, `system.status_diagnose`, `system.config_set`, `system.plugin_manage`, `system.rbac_manage`, `system.people_manage`) backed by `config.schema`, strict secret safety, Line 1 + anti-taint enforcement, and mandatory out-of-band Owner Approval for security-sensitive mutations.

### Modified Capabilities
- `gateway-multi-body-daemon`: Expand owner-scoped dynamic `[RUNTIME]` telemetry to include concise, zero-secret plugin readiness/stopped reasons, Valve mode and 8 rule toggles, and RBAC guest-access status while keeping `static_prefix` immutable and non-owner wakes isolated (`Δ_NI = 0`).
- `unified-plugins-rbac-approvals`: Ensure Valve's RBAC-first execution path still enforces mandatory out-of-band `PendingApproval` for security-sensitive configuration, RBAC, people, and plugin-enablement mutations while keeping safe owner preferences and normal RBAC-allowed tools prompt-free.

## Impact

- **Crates:**
  - `crates/gateway`: `concierge.rs` (new in-process Waist-2 capability body + handlers), `config_schema.rs` (`security_sensitive` classification + patch validator), `runtime.rs` / `owner.rs` (register built-in concierge body, enrich `RuntimeRenderSnapshot`), `capabilities.rs` (curated friendly labels for `system.*`).
  - `crates/valve`: `approvals.rs` / `valve.rs` (deterministic security-sensitive concierge mutation classification -> mandatory `PendingApproval` with human-readable diff summary + canonical `H_act`, preserving Line 1, anti-taint, and safe-preference fast path).
  - `crates/reason`: `render.rs` (render enriched owner-scoped `[RUNTIME]` plugin readiness & Valve summary without altering `static_prefix`).
- **Tests:** `crates/valve/tests/it/` (Line 1 refusal for non-owners, anti-taint blocking on injected turns, mandatory `PendingApproval` on security-sensitive patches, smooth apply on safe preferences); `crates/gateway/tests/it/` (concierge capability end-to-end tests, secret refusal & zero-echo guarantees, live reload & `restart_required` reporting, owner-only `[RUNTIME]` scoping); `crates/reason/tests/it/render_tests.rs` (static prefix invariance + enriched `[RUNTIME]` rendering).
