# Spec Delta

## ADDED Requirements

### Requirement: Configured Soul Timezone Feeds Prompt Rendering and Valve Quiet Hours
`monoagens.toml` SHALL support an optional `[soul].timezone` IANA timezone string (defaulting to `"UTC"` and validated on load). Gateway SHALL pass this timezone deterministically into prompt rendering and into Valve quiet-hours evaluation rather than falling back to `"UTC"` when configured.

#### Scenario: Valid and invalid `[soul].timezone` handling
- **WHEN** `monoagens.toml` sets `[soul].timezone = "Asia/Jakarta"`
- **THEN** config loading succeeds, Valve quiet hours evaluate in `Asia/Jakarta`, and rendered prompts display `Asia/Jakarta` local times
- **WHEN** `monoagens.toml` sets `[soul].timezone = "Mars/Olympus"`
- **THEN** config loading fails with a clear invalid-value error on `soul.timezone`

### Requirement: Platform-Agnostic Data-Driven Place Labels and RBAC-Scoped Runtime Telemetry
Gateway SHALL construct prompt-rendering metadata (`place_labels`, active model/effort, discovered model `context_length` when cached, daily budget used/limit, context budget bytes and dropped-item count, caller role, and owner-scoped connected bodies/plugins and degraded capabilities) strictly from plugin-declared metadata, router state, and runtime trackers — without hardcoding platform names or leaking secrets or owner-only topology to non-owners.

#### Scenario: Custom adapter display name propagates to prompt without hardcoded Gateway platform tables
- **WHEN** a custom body `body-matrix` declares `_meta.display_name = "Matrix"` (or `plugins.matrix.display_name`) and owns `mx:dm:1`
- **THEN** Gateway passes the data-driven label `"Matrix"` for `mx:dm:1` into prompt rendering without requiring any hardcoded `"mx"` branch in `crates/gateway`

#### Scenario: Non-owner wake omits owner-only runtime topology and budget internals
- **WHEN** a `guest` or `member` triggers a reasoning wake
- **THEN** the dynamic `[RUNTIME]` block exposes only non-sensitive caller-scoped state (such as caller role and language) and omits owner-only plugin lists, daily budget totals, and degraded internal bodies

### Requirement: Zero-LLM `/status` and Owner-Only `/context` Gateway Commands
Gateway SHALL provide deterministic, zero-LLM `/status` (RBAC-scoped: owners see active model, reasoning mode, daily budget used/limit, timezone, connected plugins/bodies; non-owners see only permitted status summary) and owner-only `/context` (reporting last wake's context budget usage, recalled count, dropped-item count, and static-prefix cache digest) slash commands localized in `en` and `id`.

#### Scenario: Owner runs `/status` and `/context` with zero model calls
- **WHEN** an owner sends `/status` or `/context` from any connected adapter
- **THEN** Gateway replies immediately with zero LLM calls, showing accurate runtime/context telemetry and zero secret values

#### Scenario: Guest cannot inspect owner-only `/context` or budget topology
- **WHEN** an unregistered guest sends `/context`
- **THEN** Gateway refuses the command via RBAC with zero LLM calls and leaks no owner runtime telemetry
