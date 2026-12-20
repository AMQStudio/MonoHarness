# Spec Delta

## MODIFIED Requirements

### Requirement: Gateway Commands Answer Guests Without the Model
`/help`, `/whoami` and `/link` sent from an adapter SHALL be answered by the gateway with zero model calls for any admitted sender, including guests without `agent.converse`, listing only the commands and tools their permissions allow. When `[valve] guest_access` is `false`, `/whoami` for an unregistered sender SHALL report that they may NOT use the agent (`use the agent: no`).

#### Scenario: Guest asks whoami
- **WHEN** a guest sends `/whoami`
- **THEN** the reply names their account, role `guest`, and whether they may use the agent, and no model call is made.

#### Scenario: Guest asks whoami when guest_access is disabled
- **WHEN** `[valve] guest_access = false` and an unregistered sender sends `/whoami`
- **THEN** the reply reports role `guest`, `registered: no (guest)`, and `use the agent: no` with zero model calls.

## ADDED Requirements

### Requirement: Refused Guest DM Receives a Concise Notice
When the inbound door refuses a direct-message percept from an unregistered sender (`unknown_audience` or `agent_not_permitted`), the Gateway SHALL send a concise, rate-limited notice back to that DM via `chat.speak` with zero model calls so the sender is not met with unexplained silence.

#### Scenario: Guest DM refused at inbound door gets a notice
- **WHEN** a guest without `agent.converse` (or with `guest_access = false`) sends `"Halo Mono"` in a 1:1 DM
- **THEN** no model call is made, the refusal is recorded in the event log, and the sender receives a concise access notice in the same DM.
