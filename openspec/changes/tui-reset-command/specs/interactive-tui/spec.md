# Spec Delta

## ADDED Requirements

### Requirement: `/reset` Memory Erasure With Scope Inventory and Typed Confirmation
`/reset` SHALL open a modal listing scopes All, Your Data, and A person's data (persons from `people.list`). Each scope SHALL show inventory counts from `memory.inventory` before any deletion. Your Data SHALL mean all actor_ids linked to the current person; All SHALL mean every actor enumerated from the store. Execution SHALL require typed confirmation (`RESET`, `YOUR DATA`, or the person's name) re-validated by the gateway's single atomic `memory.forget` call.

#### Scenario: Cancel leaves everything intact
- **WHEN** the user opens `/reset`, reviews counts, and presses Esc or Cancel
- **THEN** no gateway forget call is made, local chats are unchanged, and focus returns to the composer with any draft intact.

#### Scenario: Your Data wipe clears linked-actor memory and local chats
- **WHEN** the user chooses Your Data, types `YOUR DATA`, and confirms
- **THEN** the gateway purges exactly the current person's linked actors via `hard_forget`, the TUI clears local chats, and a toast reports the purged counts. Other persons' data survives.

#### Scenario: Per-person reset leaves local chat history alone
- **WHEN** the user resets another person's data and confirms with that person's name
- **THEN** only that person's actors are purged, and the confirmation text has stated that local chat history is not affected.
