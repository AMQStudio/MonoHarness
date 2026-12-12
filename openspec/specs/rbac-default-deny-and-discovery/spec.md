# rbac-default-deny-and-discovery Specification

## Purpose

Enforces fail-closed default-deny RBAC evaluation for non-owners, deduplicates capability listings across connected bodies, filters owner-only capabilities from `/help`, and exposes plugin-grouped capability discovery metadata.

## Requirements

### Requirement: RBAC Is Default-Deny for Non-Owners
When RBAC is configured, `RbacConfig::evaluate*` SHALL deny non-owner actors unless matched by a role `allow` pattern or an explicit `[permission_bases]` entry satisfied by their tier (and not blocked by place or role `deny`). The owner remains `Allow` (or `Hold` under explicit `ApprovalMode::Strict`).

#### Scenario: Guest allowlist blocks unlisted capabilities
- **WHEN** `guest` role has `allow = ["chat.*", "web.search", "web.fetch", "agent.converse"]` and `[permission_bases]` is empty
- **THEN** evaluating `workspace.run`, `workspace.write`, `pdf.delete`, and `soul_tuning.set_mode` for a guest returns `RbacDecision::Deny`, while `chat.speak`, `web.search`, `web.fetch`, and `agent.converse` are permitted.

#### Scenario: Explicit permission base still grants tier-based access
- **WHEN** `[permission_bases]` sets `"web.search" = "member"` and an actor holds a `member`-tier role without `"web.search"` in `role.allow`
- **THEN** `"web.search"` is permitted for that `member` actor and denied for a `guest`-tier actor.

### Requirement: Capabilities Are Deduplicated and Filtered by Line 1 in `/help`
`BodyRouter::all_capabilities()` SHALL deduplicate capabilities by `CapabilityId`. `CommandRegistry::render_help` SHALL exclude capabilities marked `flags.identity_changing == true` for non-owners and list each permitted capability at most once.

#### Scenario: Guest `/help` across multiple bodies
- **WHEN** `body-tui`, `body-whatsapp` (both declaring `chat.speak` and `approval.prompt`), `workspace`, `pdf-reader`, `web-search`, and `soul-tuning` (declaring `identity_changing` `soul_tuning.set_mode`) are connected, and a guest with `allow = ["chat.*", "web.search", "web.fetch", "agent.converse"]` sends `/help`
- **THEN** `/help` lists `chat.*`, `web.search`, and `web.fetch` once each, excludes `approval.prompt` and `soul_tuning.set_mode`, excludes `workspace.*` and `pdf.*`, and emits zero duplicate entries.

### Requirement: Enriched Plugin-Grouped Capability Discovery (`capabilities.list`)
`GatewayOwner::capabilities_list` SHALL return plugin/domain `groups` (`core` plus configured/connected plugins with `id`, `label`, `kind`, `running`, `body_id`, and capability entries carrying `id`, `display_name`, `description`, `flags`, `risk_tier`, `owner_only`) alongside a deduplicated flat `capabilities` array.

#### Scenario: Core and connected plugin capabilities include friendly names and metadata
- **WHEN** `capabilities.list` is queried while `whatsapp` is running
- **THEN** `groups` starts with `core` (`agent.converse`, `display_name: "Allow Conversation"`) followed by `whatsapp` (`running: true`) with each capability's `description`, `flags`, `risk_tier`, and `owner_only`.

### Requirement: Cached Capabilities Keep Stopped Plugins Discoverable
Connected bodies' discovered capabilities SHALL be persisted to `<data_dir>/capability_cache.json` so installed-but-stopped plugins remain listed in `capabilities.list` with `running: false`.

#### Scenario: Stopped plugin stays visible in `capabilities.list`
- **WHEN** a plugin such as `telegram` was previously discovered and is later stopped (`running: false`)
- **THEN** `capabilities.list` still includes the `telegram` group with `running: false` and its cached capability metadata from `<data_dir>/capability_cache.json`.

### Requirement: Owner grants authorize bot soul management
Bots MAY create or configure same-tenant souls only under a live human-owner grant or policy approval; a bot SHALL never be treated as owner. Grants SHALL bind bot soul, allowed operations, scope patterns, max creates, rate, and expiry, and SHALL be issued and revoked only by the human owner (admin socket/TUI).

#### Scenario: Granted bot creates within scope
- **WHEN** a granted bot creates a soul whose diff falls inside grant scope before expiry
- **THEN** creation proceeds, the soul epoch starts at 1, and audit records requester bot, authorizing owner grant, redacted config, and outcome

#### Scenario: Grantless or out-of-scope bot refused
- **WHEN** a bot without a covering grant attempts create/configure/delete, or exceeds grant scope
- **THEN** the operation is refused fail-closed, no state changes, and the attempt is audited with reason

### Requirement: Approval binding to exact management action
Soul-management approvals SHALL bind tenant, target soul or create, operation, redacted diff hash, target epoch, expiry, and requester via canonical H_act. Resolution SHALL re-validate epoch, expiry, and grant liveness; any mismatch SHALL refuse execution. Identity-changing, delete, and privilege-escalating operations SHALL require Strict owner approval regardless of grant auto-approval.

#### Scenario: Stale approval cannot execute
- **WHEN** an approval is resolved after the target epoch advanced or after expiry
- **THEN** execution is refused ERR_GRANT_STALE and the stale attempt is audited

#### Scenario: Approval for one diff cannot authorize another
- **WHEN** a resolved approval is replayed against a different config diff hash
- **THEN** execution is refused and no soul state changes

### Requirement: Bounds prevent escalation and exhaustion
The system SHALL enforce configurable hard bounds: max souls per tenant, creates per requester per hour, delegation depth, and per-soul pending approvals. Effective permissions of a created soul SHALL NOT exceed grant scope intersected with tenant policy. Bound excess SHALL refuse explicitly with recorded reason.

#### Scenario: Count and rate bounds refuse creation
- **WHEN** tenant soul count or a bot creation rate bound is reached
- **THEN** further creates fail ERR_SOUL_BOUND, existing souls are unaffected, and refusals are auditable

#### Scenario: Created soul cannot exceed grant scope
- **WHEN** a bot-created soul attempts a capability outside its grant intersect tenant policy
- **THEN** Valve default-deny refuses it exactly as for any unprivileged actor in that soul
