# Spec Delta: `gateway-multi-body-daemon`

## MODIFIED Requirements

### Requirement: Platform-Agnostic Data-Driven Place Labels and RBAC-Scoped Runtime Telemetry
Gateway SHALL build prompt-rendering metadata (`place_labels`, active model/effort, cached `context_length`, daily budget, context budget/drops, caller role, and owner-scoped connected/stopped plugin readiness, Valve mode and 8 rule toggles, and RBAC guest-access summary) strictly from plugin metadata, router/supervisor state, and config—without hardcoded platform tables or secret/topology leaks to non-owners.

#### Scenario: Custom adapter display name propagates to prompt without hardcoded Gateway platform tables
- **WHEN** a custom body `body-matrix` declares `_meta.display_name = "Matrix"` (or `plugins.matrix.display_name`) and owns `mx:dm:1`
- **THEN** Gateway passes the data-driven label `"Matrix"` for `mx:dm:1` into prompt rendering without requiring any hardcoded `"mx"` branch in `crates/gateway`

#### Scenario: Non-owner wake omits owner-only runtime topology and budget internals
- **WHEN** a `guest` or `member` triggers a reasoning wake
- **THEN** the dynamic `[RUNTIME]` block exposes only non-sensitive caller-scoped state (such as caller role and language) and omits owner-only plugin lists, readiness reasons, Valve toggle details, RBAC summary, daily budget totals, and degraded internal bodies

#### Scenario: Owner wake receives concise plugin readiness and Valve summary without secrets
- **WHEN** the owner triggers a reasoning wake while `whatsapp` is `NeedsSetup(pairing)`, `telegram` is running, and `valve.quiet_hours` is enabled
- **THEN** the dynamic `[RUNTIME]` block includes soul basics (`name`, `language`, `timezone`), active provider/model, plugin states with readiness reasons, active Valve mode and rule toggles, and RBAC guest status while keeping `static_prefix` byte-identical and containing zero plaintext secrets
