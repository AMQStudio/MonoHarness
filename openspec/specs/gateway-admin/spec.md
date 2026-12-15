# gateway-admin Specification

## Purpose

Defines Gateway admin RPC methods (`/promises`, souls administration, parity fallbacks, and additive per-soul routing).

## Requirements

### Requirement: /promises Slash Command
The gateway SHALL answer `/promises [page]` from any body with
scope-filtered promises grouped Overdue / Due today / Upcoming,
20 per page, plain text.

#### Scenario: Guest sees only own promises
- **WHEN** a non-owner actor runs `/promises`
- **THEN** only promises naming that actor are listed

### Requirement: Structured Command Output And Pending Actions
Handled outcomes SHALL carry `CommandOutput { text, actions }`.
Action callbacks SHALL re-validate actor, RBAC and TTL (10 min) and
execute at most once.

#### Scenario: Foreign or expired action denied
- **WHEN** a callback arrives from another actor or after TTL
- **THEN** the reply is a plain refusal and nothing executes

### Requirement: Parity Fallbacks
Screen-only TUI commands invoked remotely SHALL reply with one line
naming the Mono TUI; `/reset` from a non-owner remote actor SHALL be
refused plainly.

#### Scenario: Screen-only command from WhatsApp
- **WHEN** a remote actor runs `/settings` from WhatsApp
- **THEN** the reply is one plain line saying it lives in the Mono TUI

### Requirement: promises.list Admin RPC
The governance admin surface SHALL expose `promises.list` returning
active promise expectations projected as `{id, due_ms, expiry_ms,
overdue, due_woken, places, people, condition}` sorted by due time.

#### Scenario: Active promises projected, terminal excluded
- **WHEN** `promises.list` is called
- **THEN** only active Promise-kind expectations are returned

### Requirement: Souls admin methods with explicit errors
The owner admin surface SHALL expose souls.list, souls.get, souls.create, souls.update, souls.delete, souls.grant, and souls.grant_revoke. Responses SHALL never contain secret values (names only). Errors SHALL use ERR_SOUL_NOT_FOUND -32010, ERR_SOUL_FORBIDDEN -32011, ERR_SOUL_BOUND -32012, ERR_TENANT_MISMATCH -32013, ERR_DEFAULT_UNDELETABLE -32014, and ERR_GRANT_STALE -32015; malformed params remain -32602.

#### Scenario: Default soul deletion always refused
- **WHEN** souls.delete targets the Mono default soul from any caller including the owner
- **THEN** the call fails ERR_DEFAULT_UNDELETABLE, the soul remains routable, and the refusal is audited

#### Scenario: Create is idempotent by key
- **WHEN** souls.create is retried with the same idempotency key and requester after a network or socket failure
- **THEN** the original soul and epoch are returned and no duplicate soul is created

#### Scenario: Bot create without grant refused
- **WHEN** a bot soul calls souls.create without a live owner grant covering the operation and config diff
- **THEN** the call fails ERR_SOUL_FORBIDDEN or ERR_GRANT_STALE, nothing is created, and the attempt is audited

### Requirement: Additive soul routing on existing methods
turn.submit, commands.run, and interactions.submit SHALL accept optional soul_id defaulting to the Mono default soul; status SHALL include per-soul entries (state, queue depth, budget, epoch) alongside existing fields. Absent soul_id SHALL behave exactly as today for single-soul installs.

#### Scenario: Single-soul clients unchanged
- **WHEN** an existing TUI or channel client submits turns without soul_id
- **THEN** turns route to the default soul with identical prompts, static prefix, and receipts as before

#### Scenario: Cross-tenant soul reference refused
- **WHEN** a request names a soul_id belonging to another tenant (or no soul in this tenant registry)
- **THEN** the request fails ERR_TENANT_MISMATCH or ERR_SOUL_NOT_FOUND before enqueue and is audited

### Requirement: Delegation task methods and schemas
The admin surface SHALL expose delegations.submit/get/list/cancel. Submit requires target_soul_id and idempotency_key (optional message, reply_to_task_id) and returns unique task_id, request_id, state queued, created_at_ms. Records carry tenant, parties, authenticated requester, provenance, hop/visited, state, timestamps, result/error. States: queued, dispatched, running, succeeded, failed, cancelled, unknown. Duplicate submit with same requester and key returns the original task.

#### Scenario: Duplicate retry returns the same task
- **WHEN** delegations.submit is retried with the same idempotency key and requester
- **THEN** the original task_id and current state are returned and no second task or execution occurs

#### Scenario: Restart marks in-flight tasks unknown
- **WHEN** the gateway restarts with tasks dispatched or running and no recorded result
- **THEN** those tasks become unknown with a recorded reason, terminal tasks are preserved, and nothing is auto-resubmitted

#### Scenario: Cancel queued task
- **WHEN** delegations.cancel targets a queued task
- **THEN** the task becomes cancelled, is never dispatched, and the cancellation is visible in get and list for authorized callers

### Requirement: Scoped tasks, events, and no existence oracle
Task get/list and per-soul streams SHALL be scoped: owner sees all tenant tasks; a soul principal only tasks where it is sender or receiver. Unauthorized, foreign, cross-tenant, and unknown ids SHALL all return ERR_TASK_NOT_FOUND -32020 identically shaped. Message/result text is visible only to sender, receiver, owner. events.since/preview.subscribe accept soul_id (absent = default) and refuse unauthorized scopes indistinguishably.

#### Scenario: Foreign task id is indistinguishable from unknown
- **WHEN** a soul principal requests a task_id belonging to another pair of souls or another tenant
- **THEN** the response is ERR_TASK_NOT_FOUND identical in code and shape to a never-existing id, with no state, parties, or timing-revealing detail

#### Scenario: Stream scope follows selection
- **WHEN** preview.subscribe or events.since names a soul the caller may not observe
- **THEN** subscription is refused without revealing soul contents, and no events from that soul are delivered

### Requirement: Trusted request identity
Sender and requester identity for souls and delegations methods SHALL bind to the authenticated owner socket peer, the dispatcher-authenticated source soul envelope, or a Valve action origin — never to actor, soul, or requester values merely supplied in JSON. Mismatched claimed identity SHALL be refused. Plugin and body actors SHALL require Waist-2 attach attestation; same UID alone SHALL NOT be proof of identity.

#### Scenario: Spoofed sender field refused
- **WHEN** a caller supplies a sender_soul_id or requester that differs from its authenticated principal
- **THEN** the request is refused ERR_SOUL_FORBIDDEN, no task is created, and the attempt is audited

#### Scenario: Owner socket submission is owner-attributed
- **WHEN** the human owner submits a delegation over the owner socket on behalf of a soul
- **THEN** the record carries requester owner plus sender soul, preserving both provenances distinctly

### Requirement: Selected-soul config reads and single mutation path
config.get SHALL accept optional soul_id and return the resolved config for the selected soul in the same familiar shape as today (absent soul_id means default). All per-soul mutations SHALL go through the one epoch-checked audited souls.update path (and souls.create/delete). Legacy config.apply SHALL remain default-soul only for compatibility and SHALL refuse any attempt to mutate a non-default soul, so it cannot bypass grants.

#### Scenario: Selected soul config view
- **WHEN** config.get names a non-default soul the caller may observe
- **THEN** the familiar config shape is returned with soul_id and that soul redacted config patch and epoch applied over the tenant base

#### Scenario: Legacy apply cannot mutate non-default soul
- **WHEN** config.apply names a non-default soul_id
- **THEN** the call is refused directing the caller to souls.update, and no config changes

### Requirement: Approval hold and bound retry semantics
An approval hold SHALL create no side effect on souls, tasks, config, or plugins. approvals.resolve SHALL grant a bound approval recording tenant, requester, operation, full diff hash, epoch, and expiry. Execution SHALL occur only when the original request is retried with the same idempotency key plus approval_id, atomically consuming and revalidating every binding; consumed or mismatched approvals SHALL refuse. Resolution alone SHALL NOT auto-execute.

#### Scenario: Hold has no side effect until bound retry
- **WHEN** a bot soul-management request is held for approval
- **THEN** no soul, task, or config state changes until the caller retries with the granted approval_id and same idempotency key

#### Scenario: Replayed approval refused
- **WHEN** a consumed or epoch-stale approval_id is presented again
- **THEN** execution is refused ERR_GRANT_STALE and no state changes

### Requirement: Scoped reads, notifications, and status
All reads/notifications SHALL be soul-scoped: events, previews/cues, activity, promises, interactions, plugins, usage, commands, turn.cancel, config. Gateway attaches trusted soul_id to its originated preview/cue/chat.speak/approval payloads (Waist-2 envelope unchanged); routing uses gateway-owned associations, never payload claims. Status legacy fields describe the default soul plus additive souls entries.

#### Scenario: No stale cross-soul response
- **WHEN** the selected soul switches and a delayed response for the previous soul arrives
- **THEN** it is dropped or re-scoped by gateway association, never displayed or acted on as the new soul

#### Scenario: Unscoped legacy callers keep working
- **WHEN** an existing client calls scoped methods without soul_id
- **THEN** the default soul scope applies exactly as today

### Requirement: Grant visibility for the owner TUI
The admin surface SHALL expose souls.grant_list returning redacted grant records (ids, bot soul, operations, bounds, expiry, revoked) for the owner TUI, alongside souls.grant and souls.grant_revoke. Grant records SHALL never contain secret values.

#### Scenario: Owner lists grants in TUI
- **WHEN** the owner opens grant management
- **THEN** issued and revoked grants are listed redacted with scope and expiry, and revoke takes effect immediately for subsequent bot requests
