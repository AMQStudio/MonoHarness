# Spec Delta: `tui-people-and-links`

## ADDED Requirements

### Requirement: Live Identity Resolution After Link Mutations
`links.initiate`, `links.verify`, and `links.unlink` admin methods SHALL operate on the running gateway's live `IdentityResolver` instance (in addition to persisting to `identity_events.jsonl`), so newly verified links and unlinked accounts take effect immediately on the next inbound percept without restarting the gateway.

#### Scenario: Verifying a bilateral link applies immediately in the running gateway
- **WHEN** the owner completes `links.initiate` and `links.verify` through the admin API or `/people` while the gateway is running
- **THEN** the next inbound percept from the linked `(body_id, account_id)` immediately resolves to the target canonical person without restarting the gateway.

#### Scenario: Unlinking an account revokes live resolution immediately
- **WHEN** the owner calls `links.unlink` through the admin API or `/people` while the gateway is running
- **THEN** the next inbound percept from that `(body_id, account_id)` no longer resolves to the previously linked person without restarting the gateway.
