# Spec Delta

## ADDED Requirements

### Requirement: Communicative Acts Are Gated Behind Pending Tool Acts in the Same Batch
When a single `Thought` batch contains both one or more non-communicative tool acts and one or more communicative acts, Core SHALL execute the non-communicative tool acts first and withhold the premature communicative acts so the final user-visible reply is produced only in the receipt-driven follow-up wake.

#### Scenario: Model emits `workspace.read` and `chat.speak` in the same batch
- **WHEN** a `Thought` outputs `[workspace.read("qa-note.txt"), chat.speak("The file says ...")]`
- **THEN** Core dispatches `workspace.read`, withholds the premature `chat.speak` with a recorded audit event, and wakes follow-up reasoning once the `workspace.read` receipt arrives
