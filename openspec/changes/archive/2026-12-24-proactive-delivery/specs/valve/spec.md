## ADDED Requirements

### Requirement: Proactive messages are recognised by their cause and held messages are delivered
The gateway SHALL mark a turn as proactive when its root cause is not a person's message, and SHALL give this and the
number of self-caused wakes to Guardrails. A message held for quiet hours or the daily cap SHALL be stored in the
commitment book with its delivery time and delivered in one digest per person and place. A reminder the person asked for
MUST be sent at its time.

#### Scenario: Monitor result during quiet hours
- **WHEN** a monitor wants to notify the user during their quiet hours
- **THEN** nothing is sent then, and the content arrives in the next digest

#### Scenario: Requested reminder during quiet hours
- **WHEN** the user asked to be reminded at a time inside quiet hours
- **THEN** the reminder is sent at that time

#### Scenario: Restart before the digest
- **WHEN** the process restarts while messages are held
- **THEN** they are still delivered in the next digest, once

### Requirement: Bot-loop protection uses the core's count
Guardrails SHALL take the number of consecutive automated turns in a place from the core's state for every inbound
decision, without a second count of their own.

#### Scenario: Two bots in one room
- **WHEN** two automated actors keep answering each other up to the configured limit
- **THEN** further automated turns are refused until a person speaks
