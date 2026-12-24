# waist2-protocol Specification

## Purpose

Defines Waist 2 (`monoharness.body.v1`), the tiny stateless JSON-RPC 2.0 wire contract between
`monoharness-gateway` and all in-process or out-of-process bodies (`TestBody`, CLI, chat, voice,
robotics, MCP/A2A/ROS-2 bridges), preserving the six domain facts, Option A preemption receipts,
and out-of-band attachment transfer (`R-36`, `R-37`, `R-45`, `R-50`).

## Requirements

### Requirement: Twelve stateless JSON-RPC methods define Waist 2
The Waist-2 protocol (`monoharness.body.v1`) SHALL expose at most twelve stateless JSON-RPC 2.0
methods over NDJSON `stdio` or Unix socket: `body/discover`, `body/heartbeat`, `body/shutdown`,
`percept/emit`, `action/execute`, `action/cancel`, `action/receipt`, `approval/resolve`,
`question/answer`, `state/query`, `blob/put`, and `blob/get`, generated from `OpenRPC 1.4.1` and
`JSON Schema Draft 2020-12`.

#### Scenario: Discovery and crash state query avoid implicit session state
- **WHEN** a body connects initially or restarts after an unexpected termination
- **THEN** it advertises deterministic `body/discover` capabilities and answers `state/query` within `5000 ms` with `in_flight`, terminal receipt, or `unknown` without hidden session state

### Requirement: Envelopes separate lifecycle headers from six domain facts
Every Waist-2 envelope SHALL separate transport headers (`idempotency_key`, `protocol_version`,
reverse-DNS `_meta`, `traceparent`) from the six core domain facts. Additive upgrades `(M_msg ==
M_gw && m_msg <= m_gw)` SHALL ignore unknown keys; incompatible versions, undeclared audiences, or
bad transitions SHALL return `-32001` through `-32006`.

#### Scenario: Additive fields and older minor versions remain compatible
- **WHEN** a `1.0` body sends messages carrying unknown reverse-DNS `_meta` keys to a `1.1` gateway
- **THEN** the gateway ignores unknown keys cleanly and processes the envelope without error

#### Scenario: Unsupported version or undeclared audience returns typed error
- **WHEN** a body sends a newer incompatible version or emits a percept missing `audience`
- **THEN** Waist 2 rejects the RPC with `-32004 ERR_UNSUPPORTED_VERSION` or `-32006 ERR_UNDECLARED_AUDIENCE`

### Requirement: Option A receipts preserve five outcomes and preemption metadata
Every `action/execute` invocation SHALL settle in at most one `action/receipt` keyed by
`idempotency_key` and carrying one of the five core outcomes (`done`, `refused`, `held`,
`failed`, `unknown`), optionally paired with Option A fields (`termination_reason`, `progress`,
`delivered_units`). Duplicate or post-timeout receipts SHALL be ignored.

#### Scenario: Idempotency key prevents duplicate side effects on retry
- **WHEN** `action/execute` is delivered three times with an identical `idempotency_key`
- **THEN** the body executes the underlying operation once and returns the matching single `action/receipt`

#### Scenario: Preempted streaming action emits Option A cancellation fields
- **WHEN** `action/cancel` or external speech barge-in halts an in-flight action mid-stream
- **THEN** the body emits one `failed` receipt carrying `termination_reason` (`canceled_by_core` or `preempted_external`), `progress`, and `delivered_units`

### Requirement: Binary attachments split at 256 KiB via digest transfer
Media payloads at or below `256 KiB` MAY ride inline on `percept/emit` and SHALL be stripped by
Gateway before entering Core's queue. Larger media MUST transfer out-of-band via `blob/put` and
`blob/get` (HTTP, Unix socket, or FD pass) under a `10 min` staging TTL, rejecting mismatched
checksums with `-32005 ERR_HASH_MISMATCH`.

#### Scenario: Corrupted out-of-band blob upload fails checksum verification
- **WHEN** `blob/put` receives payload bytes whose SHA-256 digest fails verification
- **THEN** Waist 2 fails the transfer with `-32005 ERR_HASH_MISMATCH` before referencing the blob in any percept

### Requirement: Plugin visual metadata in `body/discover` (`_meta`) and icon endpoint
`monoharness-protocol` (`PluginVisualMetadata`, `AssistantScope`, `PluginConfigField`) SHALL allow plugins to emit `icon_svg`, `assistant_scope` (`all_assistants` | `per_assistant`), and `config_schema` inside `body/discover._meta` (with `#[serde(default)]` backward compatibility for `schema: 1` manifests), surfaced alongside `plugin-metadata.json` in `GET /api/plugins`, `GET /api/marketplace`, and `GET /api/plugins/{id}/icon` (`image/svg+xml`).

#### Scenario: Plugin emits visual metadata in `body/discover`
- **WHEN** a Waist-2 plugin returns `icon_svg`, `assistant_scope`, and `config_schema` in `body/discover._meta`
- **THEN** Gateway validates `icon_svg` against active-content XSS rules and serves it via `GET /api/plugins/{id}/icon` and `GET /api/plugins` without breaking `schema: 1` bodies

### Requirement: Stopping a turn cancels its actions at the body
When the user stops a turn, every unfinished action of that turn SHALL settle exactly once as
`failed` with `termination_reason = canceled_by_core`, and Gateway SHALL send `action/cancel` to the
body running it. Stop SHALL NOT wait for the body. Actions of other turns and other souls SHALL NOT
be affected. Actions waiting for approval SHALL be withdrawn and can no longer be approved.

#### Scenario: Stop during a long command
- **WHEN** the user stops a turn while a plugin runs a shell command for it
- **THEN** the command and its child processes end, and the action has one `canceled_by_core` receipt

#### Scenario: Another conversation of the same soul is answering
- **WHEN** the user stops the turn of one conversation while the soul answers in another one
- **THEN** only the stopped conversation's model call and actions are cancelled

#### Scenario: Body ignores the cancel
- **WHEN** the body never answers `action/cancel` or reports the action as done afterwards
- **THEN** the cancelled receipt stays the only one and the soul can run its next turn at once

#### Scenario: Background job of the stopped turn
- **WHEN** the turn waits for a background job of a settled action
- **THEN** the body gets `action/cancel` for that action, ends a job that only moved to the background because it was slow, and keeps one that was started in the background on purpose
