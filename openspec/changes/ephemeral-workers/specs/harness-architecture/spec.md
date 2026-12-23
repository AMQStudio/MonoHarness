## ADDED Requirements

### Requirement: A soul may run short-lived workers with narrower rights
The model SHALL be able to start a worker with a goal and context. The worker SHALL run the same turn loop in its own
private place with the parent's audience and trust level, with permissions no wider than the parent's. It MUST NOT speak
to people or start workers. It SHALL share the soul's daily budget within its own share.

#### Scenario: Worker asks for more than the parent has
- **WHEN** a worker calls a capability the parent may not use
- **THEN** the call is refused and nothing is executed

#### Scenario: Untrusted text in the parent
- **WHEN** a turn that has read untrusted text starts a worker
- **THEN** the worker and its report are treated as untrusted as well

#### Scenario: Approval inside a worker
- **WHEN** a worker proposes an action that needs approval
- **THEN** the approval appears in the parent's chat with the task title, and only that worker waits

### Requirement: The parent receives only the report
A worker SHALL end with one `TaskReport`, delivered as the result of the parent's call. If it ends without one, the
runtime SHALL build an `incomplete` report from recorded events without a model call. The worker's transcript
MUST NOT enter the parent's prompt.

#### Scenario: Three workers in one step
- **WHEN** a turn starts three workers in one step
- **THEN** they run at the same time and the parent wakes once with three reports

#### Scenario: User writes while workers run
- **WHEN** the user sends a message while the turn waits for workers
- **THEN** the turn answers it at once, knowing which tasks are still running

#### Scenario: Worker reaches its share of the budget
- **WHEN** a worker has used its share
- **THEN** it is asked to report what it has, and its report says what is missing
