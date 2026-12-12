## ADDED Requirements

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
