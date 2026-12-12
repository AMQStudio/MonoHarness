# Spec Delta

## ADDED Requirements

### Requirement: /promises Slash Command
The gateway SHALL answer `/promises [page]` from any body with
scope-filtered promises grouped Overdue / Due today / Upcoming,
20 per page, plain text.

#### Scenario: Guest sees only own promises
- **WHEN** a non-owner actor runs `/promises`
- **THEN** only promises naming that actor are listed

### Requirement: Structured Command Output And Pending Actions
Handled outcomes SHALL carry `CommandOutput { text, actions }`.
Action callbacks SHALL re-validate actor, RBAC and TTL (10 min) and
execute at most once.

#### Scenario: Foreign or expired action denied
- **WHEN** a callback arrives from another actor or after TTL
- **THEN** the reply is a plain refusal and nothing executes

### Requirement: Parity Fallbacks
Screen-only TUI commands invoked remotely SHALL reply with one line
naming the Mono TUI; `/reset` from a non-owner remote actor SHALL be
refused plainly.

#### Scenario: Screen-only command from WhatsApp
- **WHEN** a remote actor runs `/settings` from WhatsApp
- **THEN** the reply is one plain line saying it lives in the Mono TUI
