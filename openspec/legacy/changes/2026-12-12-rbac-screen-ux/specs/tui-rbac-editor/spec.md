# Spec Delta

## ADDED Requirements

### Requirement: You vs Editing Role Header and Opening Default
The RBAC screen header SHALL distinguish the role being edited from the current actor's role (`editing role: X` plus `You: Y`, `You: unknown` when unresolvable). Opening the screen SHALL select the current actor's role when resolvable, falling back to guest/fallback only when unresolvable.

#### Scenario: Owner opens RBAC and sees themselves as You
- **WHEN** the owner (actor with explicit `owner` role) opens Settings -> RBAC
- **THEN** the header contains both `editing role: owner` and `You: owner`, and the initial selection is `owner`, not `guest`.

### Requirement: Grouped Role List With Legend and Tier Delete Protection
The roles rail SHALL group roles under `Tier templates` and `Custom roles` headings (tier template = name matches base tier), keep `+ New role` in the custom section, and show a legend explaining `[fb]`, allowed/not-allowed glyphs. Delete-role SHALL be visibly disabled for tier templates with a hint that tier templates cannot be deleted.

#### Scenario: Guest is grouped and protected
- **WHEN** the user views the roles rail with default roles and tries to delete `guest`
- **THEN** `guest` appears under `Tier templates`, the legend line is present, the Delete chip is disabled, and no delete confirmation arms.
