## MODIFIED Requirements

### Requirement: Communicative Acts Are Gated Behind Pending Tool Acts in the Same Batch
Core SHALL allow a single opening and meaningful interim progress in the originating turn, withhold premature final replies while required actions remain, and require final chat.speak after their receipts settle. A provider finish token alone MUST NOT settle outstanding work.

#### Scenario: Model emits a progress update and a tool together
- **WHEN** a thought opens the task and issues two independent tool actions
- **THEN** the opening appears once before the actions, and one continuation follows their receipts including an empty successful result

#### Scenario: Model emits `workspace.read` and `chat.speak` in the same batch
- **WHEN** a thought includes a file read and an unverified answer about that file
- **THEN** the final answer is withheld until a receipt-driven wake can establish the contents

## ADDED Requirements

### Requirement: Sessionless task continuity and completion
Each wake SHALL assemble a fresh bounded context from the visible original goal, scoped working memory, evidence and remaining work. The agent SHALL use a structured plan for dependent long-running tasks, verify and deliver each requested output, and avoid replaying the entire conversation or silently accepting an unfinished draft. Repeated non-progress MUST end in bounded recovery or explicit failure.

#### Scenario: Mixed output request
- **WHEN** a request needs several deliverables and one job is still running
- **THEN** verified results remain available, unfinished work stays active, and no success is emitted before each requested output is delivered

#### Scenario: Distinct active work
- **WHEN** two places of one soul run actions concurrently
- **THEN** receipt cues, recovery and wake events cannot settle unrelated work or bypass VisibleScope
