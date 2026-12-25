## ADDED Requirements

### Requirement: The cost of a turn does not grow with history
Handling a message, a receipt or a model result SHALL read a number of stored events bounded by the size of the
current turn and the configured conversation tail, not by the size of the log. State kept to achieve this MUST
be rebuilt identically by replaying the log.

#### Scenario: Large history
- **WHEN** the same two-tool turn runs on a log with 1,000 events and on a log with 100,000 events
- **THEN** both runs read the same bounded number of stored events and build the same prompt for the same recent conversation

#### Scenario: Restart
- **WHEN** the process restarts in the middle of a turn
- **THEN** the rebuilt turn state equals the state before the restart
