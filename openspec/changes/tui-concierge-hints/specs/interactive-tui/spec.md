# Spec Delta

## ADDED Requirements

### Requirement: Arrival Concierge Chips
On the empty-new-chat hero, up to 3 state-rule chips SHALL render below
the greeting when `concierge_level` is not off. Chips are clickable and
bound to keys 1/2/3 while the composer is empty and the hero is visible.

#### Scenario: Offline fresh boot offers setup
- **WHEN** no provider is configured and the hero shows
- **THEN** a "Lanjutkan setup" chip is present

#### Scenario: Starter chip prefills composer
- **WHEN** the user activates a starter chip
- **THEN** the composer contains its text and the hero is cleared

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
chips and lull hints while leaving the greeting hero untouched.

#### Scenario: Off hides hints, hero remains
- **WHEN** level is `off`
- **THEN** no chips or lull hints render, the greeting hero still does
