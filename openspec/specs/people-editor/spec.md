# people-editor Specification

## Purpose

Defines operator editing of people and platform accounts along with optional display names and role context inside `VisibleScope`.

## Requirements

### Requirement: People and Accounts Are Editable in the TUI
`/people` SHALL let the owner create and delete persons, mark a person as owner (exactly one owner), add and remove platform accounts (`body_id` + `account_id`) picked from senders seen in the event log or typed, and assign roles; every change SHALL be written through `config.apply` to `[[person]]` and take effect on the next message without a restart. The settings coverage test SHALL include the `[[person]]` owner and accounts keys.

#### Scenario: Owner adds their WhatsApp account
- **WHEN** the owner opens `/people`, selects the owner person and adds the recent sender `wa:user:6285111242960@s.whatsapp.net` for `body-whatsapp`
- **THEN** `[[person]]` for the owner lists that account, and the next WhatsApp message from it is handled as the owner.

#### Scenario: Promote a guest
- **WHEN** the owner picks a guest from recent senders and creates a person with role `family`
- **THEN** that sender's next message is attested with role `family`, not `guest`.

### Requirement: Optional Person Display Name and Role Context Within `VisibleScope`
`[[person]]` entries in `monoharness.toml` SHALL accept an optional `name` string (registered in `CONFIG_KEYS` and covered by TUI settings tests). Gateway SHALL project each person's optional `name` and their `RoleDefinition` `label`/`context` into prompt rendering strictly for actors already present in the current wake's `VisibleScope` (`Δ_NI = 0`).

#### Scenario: Owner's configured name and role appear in their own wake but never leak to guests
- **WHEN** `[[person]]` configures `actor_id = "per_owner"`, `owner = true`, `name = "Muqsith"`
- **THEN** an owner wake renders `per_owner` with human label `Muqsith` (and role `owner`), while an unregistered guest DM wake contains zero occurrences of `"Muqsith"` in its rendered prompt
