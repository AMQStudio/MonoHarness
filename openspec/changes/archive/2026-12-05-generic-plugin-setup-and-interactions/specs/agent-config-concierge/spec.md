## MODIFIED Requirements

### Requirement: Owner-Only Mutating Concierge Capabilities Enforced by Absolute Line 1 and Anti-Taint
Gateway SHALL register `system.config_set`, `system.plugin_manage`, `system.plugin_config`, `system.interaction_request`, `system.rbac_manage`, and `system.people_manage` as built-in Waist-2 capabilities with `flags.identity_changing = true`, so Valve's Absolute Line 1 refuses non-owners (`RiskTier::R3`) and anti-taint quarantine blocks or holds untrusted turns.

#### Scenario: Non-owner attempt to mutate configuration is hard-refused by Absolute Line 1
- **WHEN** any non-owner actor (guest, member, or admin) triggers `system.config_set`, `system.plugin_manage`, `system.plugin_config`, `system.interaction_request`, `system.rbac_manage`, or `system.people_manage`
- **THEN** Valve unconditionally refuses the action with `ValveReasonTag::NonOwnerIdentityChange` (`R3`) and writes zero changes to config or runtime state.

#### Scenario: Prompt injection from untrusted content cannot silently reconfigure the soul
- **WHEN** a turn's `ContextPlan` includes untrusted content (`tau_turn < Trusted`, such as a fetched webpage or guest message) instructing the model to call `system.config_set`
- **THEN** Valve's 3-door taint quarantine prevents silent execution even for safe preferences such as `soul.language` or `soul.name`.

### Requirement: Readiness-Aware Plugin Management (`system.plugin_manage`)
`system.plugin_manage` SHALL allow the owner to discover, register/install, unregister/remove, run plugin-declared setup steps, enable, disable, start, stop, restart, or inspect any plugin (built-in preset or custom binary) without plugin-specific hardcoding in Gateway, while enforcing `adapter-readiness` and mandatory Owner Approval on persistent registration, removal, or enablement.

#### Scenario: Attempting to start an unready plugin returns actionable setup guidance
- **WHEN** the owner invokes `system.plugin_manage` (`start` or `enable`) on an unready plugin (e.g., missing a secret or pairing step)
- **THEN** Gateway does not spawn the plugin process and returns `NeedsSetup` with structured `setup_steps` and actionable guidance.

#### Scenario: Discovering, installing, and launching declared setup for any plugin works generically
- **WHEN** the owner invokes `system.plugin_manage` with `discover`, approves `register`/`install`, and runs `setup` for a plugin declaring `setup_steps` (such as a chat adapter or synthetic robot plugin)
- **THEN** Gateway registers the plugin in `monoagens.toml`, launches the declared setup step into an `InteractionSession`, and returns the `interaction_id` without any plugin-name branching in Gateway.

## ADDED Requirements

### Requirement: Generic Plugin Configuration (`system.plugin_config`)
Gateway SHALL provide `system.plugin_config` to inspect and update arbitrary keys in any plugin's `plugins/<id>.toml` file atomically with `toml_edit`, redacting secret-like values on inspect and holding every `set` mutation for mandatory Owner Approval via Valve.

#### Scenario: Owner inspects and updates a plugin TOML key through Owner Approval
- **WHEN** the owner calls `system.plugin_config` (`inspect`) and then calls `system.plugin_config` (`set`) on a plugin's `<id>.toml`
- **THEN** `inspect` returns non-secret key/value pairs (redacting secret-like keys), while `set` holds for mandatory Owner Approval and writes the validated patch atomically after approval.

### Requirement: Universal 5-Primitive Out-of-Band `InteractionPrompt` Protocol
Gateway SHALL manage surface-agnostic `InteractionSession` records supporting 5 generic primitives (`SecretInput`, `QrOrCode`, `OAuthLink`, `Form`, `LiveStatus`) exposed via `interactions.list`, `interactions.submit`, and `interactions.cancel`, plus `system.interaction_request`; `SecretInput` submissions SHALL write directly to `secrets.toml` (`0600`) without ever storing or returning plaintext secret bytes to logs or LLM context.

#### Scenario: SecretInput card saves secret directly to secrets.toml without exposing bytes to LLM
- **WHEN** the agent invokes `system.interaction_request` (or `system.plugin_manage` `setup`) producing a `SecretInput` interaction and the owner submits a secret via `interactions.submit`
- **THEN** Gateway writes the secret to `secrets.toml` (`0600`), marks the interaction completed with a redacted summary, and never stores or returns the plaintext secret in `interactions.list` or receipts.
