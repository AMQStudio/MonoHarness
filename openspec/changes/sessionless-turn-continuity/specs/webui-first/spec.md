## ADDED Requirements

### Requirement: One ordered assistant response per user prompt
The shared kit SHALL render opening, progress, expandable tool activity, task and job status, clarification, confirmed artifact and file cards, and the final response in chronological order inside one assistant message. Completed Thought MUST stop animating without a success check. Only safe public summaries and sanitized details may be displayed. One toolbar SHALL appear at termination.

#### Scenario: Replay after tools
- **WHEN** an opening precedes a tool and a later message introduces more tools before final speech
- **THEN** live, reconnect and history preserve order and update existing cards by identity without duplicate text or toolbars

#### Scenario: Durable file and inline visual
- **WHEN** an artifact write succeeds and an inline visual is also shown
- **THEN** the referenced artifact opens by ID exactly once and the transient visual is not registered as another artifact
