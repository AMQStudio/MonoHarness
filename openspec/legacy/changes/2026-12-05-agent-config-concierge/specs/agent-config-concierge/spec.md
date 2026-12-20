# Spec Delta: `agent-config-concierge`

## Purpose

Provides built-in Gateway Waist-2 configuration concierge capabilities (`system.config_inspect`, `system.status_diagnose`, `system.config_set`, `system.plugin_manage`, `system.rbac_manage`, `system.people_manage`) backed by `config.schema` with Valve Absolute Line 1, anti-taint quarantine, mandatory out-of-band Owner Approval for security-sensitive mutations, and zero plaintext secret exposure.

## ADDED Requirements

### Requirement: Built-In Read-Only Config Inspection and Diagnostics (`system.config_inspect`, `system.status_diagnose`)
Gateway SHALL expose in-process Waist-2 read-only capabilities `system.config_inspect` (returning current non-secret configuration paired with `config.schema` metadata) and `system.status_diagnose` (returning plugin readiness, active Valve mode and toggles, quiet-hours status, budget, and RBAC summary), gated owner-only by default (or explicit RBAC permission base) and never exposing plaintext secrets.

#### Scenario: Owner inspects settings and receives schema descriptions and apply modes
- **WHEN** the owner invokes `system.config_inspect` for section `"soul"` or `"valve"`
- **THEN** Gateway returns current values merged with `config.schema` labels, plain-language descriptions, types, tiers, and `[Live]`/`[Restart required]` apply modes, with `Secret` keys reporting `configured: true/false` only.

#### Scenario: Owner diagnoses why a plugin failed or a guest was refused
- **WHEN** the owner asks why Telegram is stopped or why a guest was denied and the model invokes `system.status_diagnose`
- **THEN** Gateway returns structured plugin readiness reasons (such as `needs: ["secret:TELEGRAM_BOT_TOKEN"]` or `needs: ["pairing"]`), active Valve mode and toggles, RBAC guest `agent.converse` state, and zero plaintext secrets.

#### Scenario: Guest cannot invoke owner-only concierge diagnostics
- **WHEN** an unregistered guest triggers a turn attempting `system.config_inspect` or `system.status_diagnose` without explicit RBAC permission
- **THEN** Valve deterministically denies the action and returns zero owner configuration or topology details.

### Requirement: Owner-Only Mutating Concierge Capabilities Enforced by Absolute Line 1 and Anti-Taint
Gateway SHALL register `system.config_set`, `system.plugin_manage`, `system.rbac_manage`, and `system.people_manage` as built-in Waist-2 capabilities declared with `flags.identity_changing = true`, so Valve's `cvc5`-proven Absolute Line 1 refuses non-owners (`RiskTier::R3`) and Valve's 3-door taint quarantine blocks or holds untrusted/prompt-injected turns.

#### Scenario: Non-owner attempt to mutate configuration is hard-refused by Absolute Line 1
- **WHEN** any non-owner actor (guest, member, or admin) triggers `system.config_set`, `system.plugin_manage`, `system.rbac_manage`, or `system.people_manage`
- **THEN** Valve unconditionally refuses the action with `ValveReasonTag::NonOwnerIdentityChange` (`R3`) and writes zero changes to `monoagens.toml` or runtime state.

#### Scenario: Prompt injection from untrusted content cannot silently reconfigure the soul
- **WHEN** a turn's `ContextPlan` includes untrusted content (`tau_turn < Trusted`, such as a fetched webpage or guest message) instructing the model to call `system.config_set`
- **THEN** Valve's 3-door taint quarantine prevents silent execution even for safe preferences such as `soul.language` or `soul.name`.

### Requirement: Schema-Validated `system.config_set` with Backup, Live Reload, and Honest Restart Reporting
`system.config_set` SHALL validate all requested keys and values against `config.schema` fail-closed, reject unknown or `Secret` keys, apply valid patches via `config.apply` (writing a `.bak` backup and hot-reloading live subsystems), and return `applied_keys`, `reloaded`, and `restart_required` truthfully.

#### Scenario: Trusted owner changes a safe preference smoothly without approval prompt
- **WHEN** a `Trusted` owner turn invokes `system.config_set` to update `soul.language` or `soul.timezone`
- **THEN** Valve allows execution without an approval prompt, Gateway backs up and updates `monoagens.toml`, reloads `soul.*` live, and returns `restart_required: []`.

#### Scenario: Changing a restart-only key reports `restart_required` honestly
- **WHEN** a `Trusted` owner turn updates `runtime.action_timeout_ms` via `system.config_set`
- **THEN** Gateway validates the numeric bounds, saves `monoagens.toml` after backup, and returns `restart_required: ["runtime.action_timeout_ms"]` so the assistant clearly informs the owner that a restart is needed.

#### Scenario: Out-of-range or unknown key fails closed without writing disk
- **WHEN** `system.config_set` receives an unknown key or a numeric value outside `SettingKind::Number` bounds
- **THEN** Gateway returns a structured validation error naming the invalid key and allowed constraints without modifying `monoagens.toml`.

### Requirement: Mandatory Out-of-Band Owner Approval for Security-Sensitive Mutations
Valve SHALL deterministically hold security-sensitive concierge mutations as `PendingApproval` (bound by canonical `H_act`, `state_epoch`, TTL, and a human-readable impact summary) requiring out-of-band Owner Approval, covering Valve mode/toggle downgrades, guest-access widening, external provider/embedder endpoint or subprocess changes, RBAC/people mutations, and persistent plugin enablement.

#### Scenario: Disabling a Valve toggle, widening guest access, or changing external endpoints requires out-of-band approval
- **WHEN** a `Trusted` owner turn invokes `system.config_set` to set `valve.mode = "off"`, `valve.taint_blocking = false`, `valve.guest_access = true`, or `model.provider_options.base_url = "https://other.example/v1"`
- **THEN** Valve holds the action as `PendingApproval` with a plain-language summary of the exact key changes and dispatches `approval.prompt` (or waits for `monoagens approvals grant`), applying the change only after attested out-of-band `approval/resolve`.

#### Scenario: RBAC and people mutations hold for approval and preserve invariants
- **WHEN** a `Trusted` owner turn invokes `system.rbac_manage` (for example granting `guest` `agent.converse`) or `system.people_manage` (for example adding a platform account or changing owner mapping)
- **THEN** Valve holds the action as `PendingApproval` with a clear summary of the role/person diff; after out-of-band approval, Gateway applies the validated patch live while still refusing to delete referenced roles or remove the sole owner.

### Requirement: Readiness-Aware Plugin Management (`system.plugin_manage`)
`system.plugin_manage` SHALL allow the owner to enable, disable, start, stop, restart, or inspect configured plugins while enforcing `adapter-readiness` checks so unready plugins are never started or enabled and instead return structured pairing or secret setup guidance.

#### Scenario: Attempting to start an unready plugin returns actionable setup guidance
- **WHEN** the owner invokes `system.plugin_manage` (`start` or `enable`) on `telegram` while `TELEGRAM_BOT_TOKEN` is unset (or `whatsapp` before pairing)
- **THEN** Gateway does not spawn the plugin process and returns `NeedsSetup` with exact user-facing instructions pointing to `/settings`, `monoagens secret set --env TELEGRAM_BOT_TOKEN`, or `monoagens pair whatsapp`.

### Requirement: Strict Secret Safety Across All Concierge Capabilities
No concierge capability or runtime context block SHALL read, accept, log, or echo plaintext values from `secrets.toml` or secret environment variables; any request to set or reveal a secret SHALL be refused with clear guidance to use `/login`, `/settings`, `monoagens secret set`, or `monoagens pair`.

#### Scenario: Model attempt to write an API key via `system.config_set` is refused with guidance
- **WHEN** `system.config_set` is invoked with a `Secret` key (such as a provider API key or `secrets.toml` `[env]` entry)
- **THEN** Gateway refuses the write without touching `secrets.toml` or echoing the supplied value, and returns structured instructions guiding the user to `/login`, `/settings`, or `monoagens secret set`.
