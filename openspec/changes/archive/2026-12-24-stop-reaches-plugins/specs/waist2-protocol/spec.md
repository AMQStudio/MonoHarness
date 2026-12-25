## ADDED Requirements

### Requirement: Stopping a turn cancels its actions at the body
When the user stops a turn, every unfinished action of that turn SHALL settle exactly once as
`failed` with `termination_reason = canceled_by_core`, and Gateway SHALL send `action/cancel` to the
body running it. Stop SHALL NOT wait for the body. Actions of other turns and other souls SHALL NOT
be affected. Actions waiting for approval SHALL be withdrawn and can no longer be approved.

#### Scenario: Stop during a long command
- **WHEN** the user stops a turn while a plugin runs a shell command for it
- **THEN** the command and its child processes end, and the action has one `canceled_by_core` receipt

#### Scenario: Another conversation of the same soul is answering
- **WHEN** the user stops the turn of one conversation while the soul answers in another one
- **THEN** only the stopped conversation's model call and actions are cancelled

#### Scenario: Body ignores the cancel
- **WHEN** the body never answers `action/cancel` or reports the action as done afterwards
- **THEN** the cancelled receipt stays the only one and the soul can run its next turn at once

#### Scenario: Background job of the stopped turn
- **WHEN** the turn waits for a background job of a settled action
- **THEN** the body gets `action/cancel` for that action, ends a job that only moved to the background because it was slow, and keeps one that was started in the background on purpose
