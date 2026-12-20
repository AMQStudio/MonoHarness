# Spec Delta

## ADDED Requirements

### Requirement: Promises Tab
`/promises` and the palette command SHALL open a grouped promises
panel (Overdue, Due today, Upcoming, Recently resolved capped at 10)
fed by the `promises.list` RPC.

#### Scenario: Empty promise list
- **WHEN** no promises exist
- **THEN** the localized empty text shows instead of rows

### Requirement: Promise Row And Jump
Each row SHALL show a status glyph, truncated promise text,
counterpart, and a relative due label with absolute time. Enter SHALL
open the linked chat when mapped, otherwise show a toast.

#### Scenario: Unmapped promise enter
- **WHEN** the user presses Enter on a promise with no linked chat
- **THEN** a "no linked chat" toast appears and the tab stays open
