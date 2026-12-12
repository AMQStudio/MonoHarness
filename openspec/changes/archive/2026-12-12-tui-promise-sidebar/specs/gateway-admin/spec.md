# Spec Delta

## ADDED Requirements

### Requirement: promises.list Admin RPC
The governance admin surface SHALL expose `promises.list` returning
active promise expectations projected as `{id, due_ms, expiry_ms,
overdue, due_woken, places, people, condition}` sorted by due time.

#### Scenario: Active promises projected, terminal excluded
- **WHEN** `promises.list` is called
- **THEN** only active Promise-kind expectations are returned
