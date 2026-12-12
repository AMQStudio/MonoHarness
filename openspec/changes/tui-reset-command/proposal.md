# Proposal: `tui-reset-command`

## Why

There is no way from the TUI to erase memory: the store's `hard_forget`
(R-34) exists but is unreachable by users. A `/reset` command with an
explicit scope window and typed confirmation makes erasure deliberate,
auditable, and safe against accidents.

## What Changes

- **`/reset` command** opens a modal listing scopes in order: **All**,
  **Your Data**, and **A person's data** (submenu of known persons from
  `people.list`: owner + linked identities).
- **Scope definitions (coordinator-locked):**
  - *Your Data* = all actor_ids linked to the current person (people.list
    resolution). Never events merely addressed to the user.
  - *All* = every actor enumerated from the store.
  - *Per-person* = exactly that person's linked actor_ids.
- **Inventory before deletion:** the modal shows counts per scope
  (events affected; local chats affected for All/Your Data) fetched from
  a new read-only gateway admin method `memory.inventory`. Deletion runs
  through one atomic gateway admin method `memory.forget`, which
  re-validates the typed confirmation server-side and executes the
  store's existing `hard_forget` (physical scrub across hot.db, FTS5,
  sealed shards, vectors, attachments; tombstone epoch recorded; live
  purge, serve does not restart).
- **Typed confirmation:** All requires typing `RESET`, Your Data
  requires `YOUR DATA`, a person requires typing that person's name.
  No single-click wipe. Esc/Cancel closes with zero changes; focus
  returns to the composer.
- **Local chats:** cleared on All and Your Data (TUI-side, after gateway
  success). Per-person reset of someone else leaves local chats
  untouched, and the modal text says so explicitly.
- **Survivors:** identity/config/secrets files are not memory and are
  untouched. Capability cache is derived data rebuilt from surviving
  events by the existing forget projection path.

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `interactive-tui`: `/reset` command and modal with scope inventory
  and typed confirmation.
- `tui-overlay-and-input-core`: the reset modal joins the single
  overlay stack with existing focus/paste isolation rules.

## Impact

- **Crates:** `crates/tui` (modal + slash command + client calls),
  `crates/gateway` (admin methods `memory.inventory` / `memory.forget`
  on the existing admin socket), `crates/store` (actor inventory query
  beside `hard_forget`). No protocol/Core changes.
- **Safety:** destructive; gateway re-validates confirmation text and
  resolves scope server-side (client cannot supply raw actor lists).
  Auditability via the existing forget tombstone + report
  (epoch, counts, residue scan).
