## ADDED Requirements

### Requirement: Worker tasks appear as cards in the message that started them
The chat SHALL show each worker as a card with title, state, current activity and result. The card SHALL open the
worker's transcript read-only and allow stopping that task. Internal task places MUST NOT appear in the chat list.
The view while running and after reload SHALL be the same.

#### Scenario: Reload during a task
- **WHEN** the user reloads the page while two tasks run
- **THEN** both cards show the same state as before the reload

#### Scenario: Stop one task
- **WHEN** the user stops one of two tasks
- **THEN** that card shows it was stopped and the other task continues
