## ADDED Requirements

### Requirement: Web streams read only new events
The turn driver and the event stream SHALL wait for the runtime to announce new events and then read from their
own cursor. They MUST NOT read the whole log or poll it on a timer.

#### Scenario: Idle tab
- **WHEN** a browser tab is open and nothing happens
- **THEN** the web server reads no stored events for it

#### Scenario: Slow browser
- **WHEN** a browser reads more slowly than events are recorded
- **THEN** it receives every event in order, continuing from its cursor
