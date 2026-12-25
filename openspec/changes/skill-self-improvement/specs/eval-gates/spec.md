## ADDED Requirements

### Requirement: The skill check is fixed, isolated and partly hidden
The check SHALL compare the old and new version on the same recorded cases with the same model. Tools SHALL answer only from
recordings. The writer of a candidate MUST NOT see held-back cases or their results, and nothing that learns MAY change
cases, thresholds or the check itself.

#### Scenario: Tool call without a recording
- **WHEN** a version calls a tool in a way that was not recorded
- **THEN** the call is answered as unavailable and no real tool runs

#### Scenario: Too few cases
- **WHEN** a skill has fewer than six cases
- **THEN** no candidate is written or adopted
