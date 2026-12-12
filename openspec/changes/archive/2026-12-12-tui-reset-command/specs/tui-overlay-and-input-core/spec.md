# Spec Delta

## ADDED Requirements

### Requirement: Reset Modal Input Isolation
The `/reset` modal SHALL be a blocking overlay on the single `OverlayStack`: while open, keyboard, paste, and mouse input route only to it (typed confirmation only into its input), background composer/chat input is unreachable, and clicking outside SHALL NOT dismiss it (only Esc/Cancel close). On close, focus returns to the composer as before opening.

#### Scenario: Typing in the modal never reaches the composer
- **WHEN** the reset modal is open with a composer draft behind it and the user types text or pastes
- **THEN** only the modal's confirmation input changes and the composer draft is byte-identical afterwards.
