# Spec Delta

## ADDED Requirements

### Requirement: No Arrival Chips
The greeting hero SHALL NOT render proactive suggestion chips.
Proactive serving happens mid-chat via lull hints only.

#### Scenario: Offline fresh boot shows greeting only
- **WHEN** no provider is configured and the hero shows
- **THEN** no setup/plugin/starter chips render

### Requirement: Lull Hint Budgets
A lull hint SHALL appear only after 180s idle with no running turn in a
non-empty chat (level `lulls`), at most once per type per chat per
15 min and 3 per session hour. Dismiss retires the type for the
session; 3 ignores retire it for 30 days.

#### Scenario: Idle timer fires once, then budget blocks
- **WHEN** the user idles past threshold twice within 15 min in one chat
- **THEN** the lull hint shows only the first time

### Requirement: Concierge Level Setting
`concierge_level: off|arrival|lulls` (default `arrival`) SHALL gate
lull hints while leaving the greeting hero untouched.

#### Scenario: Off suppresses lull hints, hero remains
- **WHEN** level is `off` and the user idles in a chat
- **THEN** no lull hint appears
