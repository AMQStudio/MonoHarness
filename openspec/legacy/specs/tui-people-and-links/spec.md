# tui-people-and-links Specification

## Purpose

Defines historical TUI people management, owner-only identity linking/unlinking with confirmation, and live identity re-resolution.

## Requirements

### Requirement: People View
`/people` SHALL list persons with their platform accounts and roles.

#### Scenario: Person with two accounts
- **WHEN** a person has a WhatsApp and a Telegram account in the configuration
- **THEN** `/people` shows the person with both accounts and their role.

### Requirement: Link Initiate and Verify
`/people` SHALL initiate and verify an account link with the same behaviour as `monoharness link`, showing the instructions or code it produces.

#### Scenario: Initiate then verify
- **WHEN** the user initiates a link for a person and then verifies with the code
- **THEN** the account appears under that person and the result matches `monoharness link` on the same data.

### Requirement: Unlink With Confirmation
Unlinking an account SHALL ask for confirmation and SHALL change nothing when declined.

#### Scenario: Decline unlink
- **WHEN** the user chooses unlink and declines
- **THEN** the account remains linked.

### Requirement: Owner-Only Changes
Link changes SHALL be accepted only from the owner's connection.

#### Scenario: Non-owner connection rejected
- **WHEN** a link method is called from a connection that is not the owner's admin socket or in-process client
- **THEN** it returns an error and changes nothing.

### Requirement: Live Identity Resolution After Link Mutations
`links.initiate`, `links.verify`, and `links.unlink` admin methods SHALL operate on the running gateway's live `IdentityResolver` instance (in addition to persisting to `identity_events.jsonl`), so newly verified links and unlinked accounts take effect immediately on the next inbound percept without restarting the gateway.

#### Scenario: Verifying a bilateral link applies immediately in the running gateway
- **WHEN** the owner completes `links.initiate` and `links.verify` through the admin API or `/people` while the gateway is running
- **THEN** the next inbound percept from the linked `(body_id, account_id)` immediately resolves to the target canonical person without restarting the gateway.

#### Scenario: Unlinking an account revokes live resolution immediately
- **WHEN** the owner calls `links.unlink` through the admin API or `/people` while the gateway is running
- **THEN** the next inbound percept from that `(body_id, account_id)` no longer resolves to the previously linked person without restarting the gateway.
