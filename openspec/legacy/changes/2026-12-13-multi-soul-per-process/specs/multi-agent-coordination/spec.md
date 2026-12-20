## ADDED Requirements

### Requirement: Cross-soul delegation chain
Inter-soul delegation SHALL carry an explicit chain {tenant_id, origin_soul_id, delegator_soul_id, hop_count, visited_souls} with configurable depth bound. Exceeding depth or revisiting a soul SHALL fail closed with a recorded refusal in both soul logs. Chain elements SHALL derive from edge attestation, never from model text.

#### Scenario: Delegation cycle across souls fails closed
- **WHEN** soul A delegates to B and B delegates back toward A beyond the visited set
- **THEN** the revisiting delegation is refused, no task executes, and both souls record the refusal with full chain

#### Scenario: Depth bound stops long chains
- **WHEN** hop_count reaches the configured maximum
- **THEN** further delegation is refused ERR_SOUL_BOUND-equivalent with chain recorded

#### Scenario: Cancellation and restart outcomes are recorded, never silent
- **WHEN** a running delegation is cancelled or the gateway restarts mid-task
- **THEN** cancellation is requested without falsely claiming immediate stop, restart reconciles the task to unknown, and both soul logs record the outcome with chain provenance

### Requirement: Default-deny sharing with provenance
Souls SHALL share no places, visibility, or linked actors by default. Sharing SHALL exist only where the human owner explicitly configures shared places or links. Inter-soul percepts SHALL record origin soul, delegation chain, automated_peer attestation, and taint in the receiving soul log; trust segments SHALL NOT classify peer-originated content as soul-originated.

#### Scenario: Unshared souls cannot see each other
- **WHEN** soul A acts in a place not shared with soul B
- **THEN** B receives no percept, recall, or commitment from that act

#### Scenario: Shared place preserves provenance
- **WHEN** soul A addresses soul B in an owner-configured shared place
- **THEN** B records the percept attributed to A with chain and attestation, applies loop brakes, and answers under its own Valve/RBAC
