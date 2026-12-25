## ADDED Requirements

### Requirement: A greeting has a fixed prompt budget
The cost gate SHALL include a fixed greeting on a soul without plugins and fail when its request grows beyond
the recorded size budget or needs more than one blocking model call.

#### Scenario: A change adds text to every prompt
- **WHEN** a change makes the greeting request larger than its budget
- **THEN** the cost gate fails and names the prompt section that grew
