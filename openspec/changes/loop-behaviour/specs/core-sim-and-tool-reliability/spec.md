## MODIFIED Requirements

### Requirement: Per-Place Tool-Call Anti-Loop and Stall Detector
From the third identical call with an identical result in a turn, Core SHALL run the call and add to its result how
often it was repeated. Core SHALL refuse with `reason_code = "tool_loop_brake"` a call whose capability and target
already failed five times in the turn, and an identical `receipt.read` from the third time. Counts SHALL reset when a
person sends a new message.

#### Scenario: Identical and ping-pong tool loops trip brake and reset on human percept
- **WHEN** a call to the same target fails five times in a turn without a new message from a person
- **THEN** the next such call is refused with `reason_code = "tool_loop_brake"`, and a new message from a person resets the count

#### Scenario: Same successful call again
- **WHEN** the model repeats the same call and gets the same result for the third time
- **THEN** the call runs and its result ends with a note that it was the same three times

#### Scenario: Polling a job
- **WHEN** repeated identical calls return changing results
- **THEN** no note is added

#### Scenario: Success after failures
- **WHEN** a call to a target succeeds after earlier failures on it
- **THEN** its failure count starts again from zero
