# Spec Delta

## ADDED Requirements

### Requirement: Sidebar Generation Spinner
The sidebar row of a chat with a running turn SHALL show the spinner
glyph in the status cell; no other row spins. MotionMode Full animates,
Reduced swaps at >=1s, Off shows a static glyph.

#### Scenario: Busy chat spins, idle chats do not
- **WHEN** a turn runs in chat A
- **THEN** only A's row shows spinner frames and frames change per tick (Full)

### Requirement: Fired Promise Grouping And Badges
Chats with fired, unacknowledged promises SHALL pin above pinned chats,
most recently fired first, with `●` badges capped at `9+`. Opening the
chat acknowledges its fired promises.

#### Scenario: Ack on open clears badges only
- **WHEN** the user opens a fired chat
- **THEN** its badges clear but a future promise link on it persists

### Requirement: Future Promise Affordance
Chats linked to a future promise SHALL show `◷` and a relative due
label without leaving recency order. Ordinary chats show neither.

#### Scenario: Due label boundaries
- **WHEN** a promise is due today/tomorrow/in 3 days/overdue
- **THEN** the label reads "HH:MM" / "besok" / "3 hari lagi" / "terlambat"
