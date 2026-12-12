# Proposal — multi-soul-per-process

## Why

MonoSaaS tenant environments need several souls (the undeletable Mono default plus tenant bots) inside one dedicated tenant process, reusable by TUI and channels, with explicit RBAC, constrained delegation, provenance, and approvals; per-account storage limits (500 MB class) are owned entirely by MonoSaaS/infrastructure — this change adds no storage-quota enforcement or accounting to MonoHarness. Today exactly one soul exists per gateway process: one Core, store, config, and Valve snapshot per data_dir, no soul registry or lifecycle methods, single-soul TUI assumptions, and bot management limited to A2A edge guards. This change specifies the multi-soul runtime without implementing it: one bounded ingress queue and one dispatcher consumer routing to independent per-soul Core/state/store/identity/Valve bundles (user-selected option), preserving the existing one-queue-one-consumer invariant literally; no ARCHITECTURE.md change.

## What Changes

- Soul registry in GatewayOwner: per-soul bundles (Core, segmented store dir, CoreConfig, SoulConfig, identity epoch, Valve/RBAC snapshot derivation, budgets, wake stats, per-soul plugin instances/settings/permissions and capability/body routing over shared binaries) under the tenant data_dir; Mono default soul migrated automatically and undeletable by anyone.
- Single dispatcher: existing bounded ingress stays the only queue; one consumer task routes each input to its target soul serially (per-soul fairness partitions, round-robin idle/sleep ticks), replacing the one-Core owner task. Per-soul queues/consumers are explicitly NOT introduced (would need an owner invariant amendment).
- New admin methods souls.list/get/create/update/delete and souls.grant/grant_revoke (soul_id additive on turn/commands/interactions; absent means default soul). Bot create/configure requires an auditable human-owner grant or policy approval bound to exact tenant/soul/operation/diff/epoch/expiry; bots are never treated as owner; count and rate bounds enforced; every attempt audited (requester bot, authorizing owner, redacted config, outcome). Cross-tenant create/configure refused.
- Isolation honesty: multi-soul separation is a software boundary, not a tenant security boundary. Tenants MUST run as separate OS identities/processes; untrusted plugins/bodies never receive the owner socket; same-UID deployment is documented insufficient.
- Cross-soul sharing default-deny with explicit owner-configured sharing only; delegation chains carry hop/visited guards and provenance; loops, duplicates (idempotency keys), and resource exhaustion fail closed with explicit errors, never silent truncation.
- Model routing: initial default meta/muse-ember-1.1:free via OpenRouter; each soul independently configurable to another explicitly owner-authorized model; automatic fallback to any paid model is forbidden always, and an unavailable configured model fails explicitly. Secrets ephemeral/redacted in status, audit, and config views.
- Storage quotas: NONE in MonoHarness. Per-account 500 MB limit (byte conversion externally configured) enforcement and accounting are entirely MonoSaaS/infrastructure responsibility across all writers; the harness has no quota checker, reservation, accounting, signal/API, quota-based refusal, or startup dependency, and surfaces raw filesystem/storage I/O errors honestly. (Separate sibling workspace plugin per-actor limits remain exactly as configured there — possibly below the account limit — and are not harness tenant enforcement; see design Decision 7.)

## Capabilities

### New Capabilities

None (registry/dispatch land in existing gateway capabilities).

### Modified Capabilities

- `gateway-multi-body-daemon`: soul registry, single-dispatcher routing and fairness, crash/recovery, per-soul status/events.
- `gateway-admin`: souls.* methods, error codes, additive soul_id routing params, audit visibility.
- `rbac-default-deny-and-discovery`: owner grants for bot management, approval binding, bounds, escalation refusal, cross-tenant refusal.
- `multi-agent-coordination`: cross-soul delegation chain, default-deny sharing, provenance across cores.
- `tui-gateway-ownership`: soul selection/switching with in-process and socket parity, default-soul compatibility.

## Impact

- Spec-only in this change: gateway runtime/owner/admin, Valve RBAC/approvals, TUI client. No core cognitive-loop semantics change (multiple existing Core instances) and no Waist-2 wire change at all (additive optional params on gateway admin methods only, which are not Waist-2).
- Sequencing: lands after or alongside `waist-valve-and-bodies` Phase B consolidation (protocol-and-waist2); must not edit other active changes. No deploy, no paid calls; benchmarks are methodology-only here (baseline: idle local single-soul debug scripted run, no plugins/network, RBAC off — 3.144s wall, 69928 KiB peak RSS, 0.131s CPU; no multi-soul capacity conclusion drawn).
