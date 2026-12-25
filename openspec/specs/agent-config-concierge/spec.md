# agent-config-concierge Specification

## Purpose

Provides built-in Gateway Waist-2 configuration concierge capabilities (`system.config_inspect`, `system.status_diagnose`, `system.config_set`, `system.plugin_manage`, `system.rbac_manage`, `system.people_manage`) backed by `config.schema` with Valve Absolute Line 1, anti-taint quarantine, mandatory out-of-band Owner Approval for security-sensitive mutations, and zero plaintext secret exposure.

## Requirements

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
Gateway SHALL register `system.config_set`, `system.plugin_manage`, `system.plugin_config`, `system.interaction_request`, `system.rbac_manage`, and `system.people_manage` as built-in Waist-2 capabilities with `flags.identity_changing = true`, so Valve's Absolute Line 1 refuses non-owners (`RiskTier::R3`) and anti-taint quarantine blocks or holds untrusted turns.

#### Scenario: Non-owner attempt to mutate configuration is hard-refused by Absolute Line 1
- **WHEN** any non-owner actor (guest, member, or admin) triggers `system.config_set`, `system.plugin_manage`, `system.plugin_config`, `system.interaction_request`, `system.rbac_manage`, or `system.people_manage`
- **THEN** Valve unconditionally refuses the action with `ValveReasonTag::NonOwnerIdentityChange` (`R3`) and writes zero changes to config or runtime state.

#### Scenario: Prompt injection from untrusted content cannot silently reconfigure the soul
- **WHEN** a turn's `ContextPlan` includes untrusted content (`tau_turn < Trusted`, such as a fetched webpage or guest message) instructing the model to call `system.config_set`
- **THEN** Valve's 3-door taint quarantine prevents silent execution even for safe preferences such as `soul.language` or `soul.name`.

### Requirement: Schema-Validated `system.config_set` with Backup, Live Reload, and Honest Restart Reporting
`system.config_set` SHALL validate all requested keys and values against `config.schema` fail-closed, reject unknown or `Secret` keys, apply valid patches via `config.apply` (writing a `.bak` backup and hot-reloading live subsystems), and return `applied_keys`, `reloaded`, and `restart_required` truthfully.

#### Scenario: Trusted owner changes a safe preference smoothly without approval prompt
- **WHEN** a `Trusted` owner turn invokes `system.config_set` to update `soul.language` or `soul.timezone`
- **THEN** Valve allows execution without an approval prompt, Gateway backs up and updates `monoharness.toml`, reloads `soul.*` live, and returns `restart_required: []`.

#### Scenario: Changing a restart-only key reports `restart_required` honestly
- **WHEN** a `Trusted` owner turn updates `runtime.action_timeout_ms` via `system.config_set`
- **THEN** Gateway validates the numeric bounds, saves `monoharness.toml` after backup, and returns `restart_required: ["runtime.action_timeout_ms"]` so the assistant clearly informs the owner that a restart is needed.

#### Scenario: Out-of-range or unknown key fails closed without writing disk
- **WHEN** `system.config_set` receives an unknown key or a numeric value outside `SettingKind::Number` bounds
- **THEN** Gateway returns a structured validation error naming the invalid key and allowed constraints without modifying `monoharness.toml`.

### Requirement: Mandatory Out-of-Band Owner Approval for Security-Sensitive Mutations
Valve SHALL deterministically hold security-sensitive concierge mutations as `PendingApproval` (bound by canonical `H_act`, `state_epoch`, TTL, and a human-readable impact summary) requiring out-of-band Owner Approval, covering Valve mode/toggle downgrades, guest-access widening, external provider/embedder endpoint or subprocess changes, RBAC/people mutations, and persistent plugin enablement.

#### Scenario: Disabling a Valve toggle, widening guest access, or changing external endpoints requires out-of-band approval
- **WHEN** a `Trusted` owner turn invokes `system.config_set` to set `valve.mode = "off"`, `valve.taint_blocking = false`, `valve.answer_everyone = true`, or `model.provider_options.base_url = "https://other.example/v1"`
- **THEN** Valve holds the action as `PendingApproval` with a plain-language summary of the exact key changes and dispatches `approval.prompt` (or waits for `monoharness approvals grant`), applying the change only after attested out-of-band `approval/resolve`.

#### Scenario: RBAC and people mutations hold for approval and preserve invariants
- **WHEN** a `Trusted` owner turn invokes `system.rbac_manage` (for example granting `guest` `agent.converse`) or `system.people_manage` (for example adding a platform account or changing owner mapping)
- **THEN** Valve holds the action as `PendingApproval` with a clear summary of the role/person diff; after out-of-band approval, Gateway applies the validated patch live while still refusing to delete referenced roles or remove the sole owner.

### Requirement: Readiness-Aware Plugin Management (`system.plugin_manage`)
`system.plugin_manage` SHALL allow the owner to discover, register/install, unregister/remove, run plugin-declared setup steps, enable, disable, start, stop, restart, or inspect any plugin (built-in preset or custom binary) without plugin-specific hardcoding in Gateway, while enforcing `adapter-readiness` and mandatory Owner Approval on persistent registration, removal, or enablement.

#### Scenario: Attempting to start an unready plugin returns actionable setup guidance
- **WHEN** the owner invokes `system.plugin_manage` (`start` or `enable`) on an unready plugin (e.g., missing a secret or pairing step)
- **THEN** Gateway does not spawn the plugin process and returns `NeedsSetup` with structured `setup_steps` and actionable guidance.

#### Scenario: Discovering, installing, and launching declared setup for any plugin works generically
- **WHEN** the owner invokes `system.plugin_manage` with `discover`, approves `register`/`install`, and runs `setup` for a plugin declaring `setup_steps` (such as a chat adapter or synthetic robot plugin)
- **THEN** Gateway registers the plugin in `monoharness.toml`, launches the declared setup step into an `InteractionSession`, and returns the `interaction_id` without any plugin-name branching in Gateway.

### Requirement: Strict Secret Safety Across All Concierge Capabilities
No concierge capability or runtime context block SHALL read, accept, log, or echo plaintext values from `secrets.toml` or secret environment variables; any request to set or reveal a secret SHALL be refused with clear guidance to use `/login`, `/settings`, `monoharness secret set`, or `monoharness pair`.

#### Scenario: Model attempt to write an API key via `system.config_set` is refused with guidance
- **WHEN** `system.config_set` is invoked with a `Secret` key (such as a provider API key or `secrets.toml` `[env]` entry)
- **THEN** Gateway refuses the write without touching `secrets.toml` or echoing the supplied value, and returns structured instructions guiding the user to `/login`, `/settings`, or `monoharness secret set`.

### Requirement: Generic Plugin Configuration (`system.plugin_config`)
Gateway SHALL provide `system.plugin_config` to inspect and update arbitrary keys in any plugin's `plugins/<id>.toml` file atomically with `toml_edit`, redacting secret-like values on inspect and holding every `set` mutation for mandatory Owner Approval via Valve.

#### Scenario: Owner inspects and updates a plugin TOML key through Owner Approval
- **WHEN** the owner calls `system.plugin_config` (`inspect`) and then calls `system.plugin_config` (`set`) on a plugin's `<id>.toml`
- **THEN** `inspect` returns non-secret key/value pairs (redacting secret-like keys), while `set` holds for mandatory Owner Approval and writes the validated patch atomically after approval.

### Requirement: Universal 5-Primitive Out-of-Band `InteractionPrompt` Protocol
Gateway SHALL manage surface-agnostic `InteractionSession` records supporting 5 generic primitives (`SecretInput`, `QrOrCode`, `OAuthLink`, `Form`, `LiveStatus`) exposed via `interactions.list`, `interactions.submit`, and `interactions.cancel`, plus `system.interaction_request`; `SecretInput` submissions SHALL write directly to `secrets.toml` (`0600`) without ever storing or returning plaintext secret bytes to logs or LLM context.

#### Scenario: SecretInput card saves secret directly to secrets.toml without exposing bytes to LLM
- **WHEN** the agent invokes `system.interaction_request` (or `system.plugin_manage` `setup`) producing a `SecretInput` interaction and the owner submits a secret via `interactions.submit`
- **THEN** Gateway writes the secret to `secrets.toml` (`0600`), marks the interaction completed with a redacted summary, and never stores or returns the plaintext secret in `interactions.list` or receipts

### Requirement: Owner-chat concierge binding and MonoHarness self-awareness context
Built-in concierge capabilities SHALL be disclosed on all authenticated owner places (including `web:*` MonoHarness chats). Reasoning context SHALL identify the active chat surface as `"MonoHarness"` (`WEB_APP_NAME`) and include `local_time`, proactive self-management guidance, and `subscription_policy=strictly_read_only`. `system.plugin_catalog` is removed; `harness.state` and `system.plugin_manage` report available plugin IDs only.

#### Scenario: MonoHarness owner chat receives concierge capabilities and surface context
- **WHEN** an owner sends a message from a `web:*` place
- **THEN** concierge capabilities are disclosed to the turn and the system prompt frames the active surface as `"MonoHarness"`

### Requirement: Soul and IANA-timezone schedule concierge tools
Gateway SHALL expose `system.soul_manage` (`list|create|update|delete` with `instructions` and IANA `timezone`), and `system.schedule_manage` (`list|create|update|pause|resume|delete` stored as `ExpectKind::Monitor` records inside Core's commitment book, evaluating cron via `jiff::tz::TimeZone`). `system.soul_manage` `create` and `POST /api/souls` SHALL immediately activate new souls (`souls_activate` -> `state: "active"`, `routable: true`), while direct `souls_create` preserves `registered`.

#### Scenario: Owner creates a soul and an Asia/Jakarta cron schedule via concierge
- **WHEN** an owner creates a soul via `system.soul_manage` (or `POST /api/souls`), and creates an `Asia/Jakarta` cron job via `system.schedule_manage`
- **THEN** soul/schedule mutations hold for Owner Approval, the created soul activates immediately (`state: "active", routable: true`) and refreshes MonoHarness's sidebar, and cron triggers evaluate in `Asia/Jakarta`

### Requirement: Strictly read-only `system.subscription_info` safety rule
Gateway SHALL expose `system.subscription_info` as a strictly read-only capability summarizing current plan, token usage, daily budget, and model setup while directing users to Account / Usage in MonoHarness for billing or plan changes. Gateway SHALL expose zero billing or subscription mutation tools.

#### Scenario: Subscription queries remain strictly read-only
- **WHEN** an owner asks about their plan, quota, or subscription changes
- **THEN** `system.subscription_info` returns read-only usage/budget context and directs the user to Account / Usage in MonoHarness without mutating billing state
