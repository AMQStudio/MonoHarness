# Spec Delta

## ADDED Requirements

### Requirement: Optional Person Display Name and Role Context Within `VisibleScope`
`[[person]]` entries in `monoagens.toml` SHALL accept an optional `name` string (registered in `CONFIG_KEYS` and covered by TUI settings tests). Gateway SHALL project each person's optional `name` and their `RoleDefinition` `label`/`context` into prompt rendering strictly for actors already present in the current wake's `VisibleScope` (`Δ_NI = 0`).

#### Scenario: Owner's configured name and role appear in their own wake but never leak to guests
- **WHEN** `[[person]]` configures `actor_id = "per_owner"`, `owner = true`, `name = "Muqsith"`
- **THEN** an owner wake renders `per_owner` with human label `Muqsith` (and role `owner`), while an unregistered guest DM wake contains zero occurrences of `"Muqsith"` in its rendered prompt
