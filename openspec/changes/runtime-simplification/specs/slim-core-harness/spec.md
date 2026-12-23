## ADDED Requirements

### Requirement: Every soul runs on the same path
The runtime SHALL handle the default soul and every other soul with the same code for messages, commands, approvals and
Guardrails. A command SHALL name the soul it is for.

#### Scenario: Approval for two souls
- **WHEN** the default soul and another soul each have a pending approval and the owner approves both
- **THEN** both follow the same checks, record the same kinds of events and run the action once

#### Scenario: Interleaved work
- **WHEN** messages for two souls arrive alternately
- **THEN** no stored log is replayed when the runtime moves from one soul to the other
