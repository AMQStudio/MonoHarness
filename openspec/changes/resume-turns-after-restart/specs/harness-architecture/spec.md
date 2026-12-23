## ADDED Requirements

### Requirement: A restart settles open actions and continues unfinished turns
After a restart the runtime SHALL settle every action that has no final receipt by asking its plugin for the
state, recording `unknown` when the plugin cannot tell or does not answer in time. It MUST NOT dispatch the
action again. Each turn without a terminal state SHALL then wake exactly once with those receipts and a note
that the process restarted. Turns waiting for approval, an answer or a schedule SHALL keep waiting, and a turn
stopped by the owner SHALL stay stopped.

#### Scenario: Restart while a tool runs
- **WHEN** the process stops while one of two tools of a turn is running and starts again
- **THEN** the open action gets its real or an `unknown` receipt, the turn wakes once, and the tool is not executed a second time

#### Scenario: Restart while the model is thinking
- **WHEN** the process stops during a model call and starts again
- **THEN** the turn makes the model call again and the user receives a reply

#### Scenario: Message recorded but not yet handled
- **WHEN** an addressed message was recorded and the process stopped before a turn started
- **THEN** a turn starts for it after the restart

#### Scenario: The turn itself causes the crash
- **WHEN** a turn is interrupted by two restarts with no successful action in between
- **THEN** it ends as failed with a visible reason instead of waking again
