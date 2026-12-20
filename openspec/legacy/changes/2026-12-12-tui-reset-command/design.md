# Design: `tui-reset-command`

## Context

Inventory before design:

- Store: `hard_forget(&ForgetSelector)` in `crates/store/src/forget.rs`
  physically scrubs hot.db rows, FTS5, sealed shards (rewritten without
  erased events/actors), vector partitions (rebuilt from survivors),
  attachments (gateway cascade seam), and snapshots, finishing with a
  raw byte-scan residue check. Selector takes `event_ids` and/or
  `actor_ids`; `prior_loaded` events are protected (Decision 20).
  Tombstone epoch is recorded (`record_tombstone: true` in the
  `actors()` constructor). There is no actor enumeration or counting
  API yet; the events tables carry an indexed `actor` column.
- Gateway: admin socket already exposes `people.list` (persons with
  linked actor ids), `config.*`, `events.since`, etc. There is no
  forget RPC. Admin handlers run on `GatewayOwner` with store access
  through the owner task seams used by `cascade_hard_forget`.
- TUI: slash commands dispatch in `execute_slash_command`; modals are
  `OverlayId` entries reconciled from state fields; async gateway
  fetches follow the settings-load action pattern
  (`AppAction` -> runtime `gov_call` -> `RuntimeEvent` -> state apply).
  Local chats live in `LocalChatStore` persisted to `tui_chats.json`
  under the data dir and are keyed to the local user, not per-person.

Coordinator-locked scope definitions (owner may override at review):
Your Data = all actor_ids linked to the current person; All = every
actor enumerated from the store; live purge, no serve restart; local
chats cleared on All/Your Data only.

## Goals / Non-Goals

**Goals:** `/reset` modal with inventory-first counts, typed
confirmation enforced in TUI *and* re-validated by the gateway, one
atomic forget call per wipe, per-person isolation, auditability via
the existing tombstone/report.

**Non-Goals:** undo/restore of purged data; per-message or partial
deletion UI; changing `hard_forget` semantics; touching
identity/config/secrets files; serve restart orchestration.

## Decisions

### D1. Gateway admin surface: `memory.inventory` + `memory.forget`

Two new admin-socket methods on the existing dispatch:

- `memory.inventory({scope, person_id?})` -> `{events, actors,
  local_chats_affected}` (local chats computed TUI-side and merged into
  the modal display; gateway returns events/actors only). Read-only.
- `memory.forget({scope, person_id?, confirmation})` -> validates that
  `confirmation` exactly equals the scope's required string
  (`RESET` / `YOUR DATA` / person display name), resolves actor ids
  server-side, then executes one `hard_forget(ForgetSelector::actors)`
  and returns the `ForgetReport` summary. The client never supplies raw
  actor lists, so scope resolution cannot be forged by the UI layer.

Scope resolution lives in the gateway: `yours` = actor_ids of the
person record containing the calling actor (admin connections are
authenticated to the owner actor); `person` = actor_ids of the named
person; `all` = every distinct actor enumerated from the store.

### D2. Store inventory query beside forget

New `crates/store` helper (in `forget.rs`) counting events per actor
across hot.db and sealed shard DBs, mirroring the forget scan's
matching rules (including `prior_loaded` protection noted in counts
where applicable). `hard_forget` itself is reused unchanged; the
gateway is the only writer.

### D3. Append-only log semantics

No new tombstone *event* type is invented: `hard_forget` already
records a tombstone epoch and rewrites sealed shards/snapshots so the
remaining hash chain stays verifiable, with a raw byte-scan residue
check. `/reset` inherits exactly those semantics; the modal states
that erasure is permanent.

### D4. TUI modal (`OverlayId::ResetModal`)

State `ResetModalState { stage: Scopes | Persons | Confirm, scopes with
counts, selected person, typed input, inventory: Option<...> }` on
`TuiAppState`, reconciled as a blocking overlay (dim backdrop like
other modals, sub-input while typing). Opening via `/reset` fires the
existing async-load pattern: one `memory.inventory` per scope entry is
resolved lazily when a scope is highlighted (counts appear when
loaded; scopes without counts show `…`).

Flow: Scopes list -> choose All/Your Data goes to Confirm stage;
choose "A person's data" goes to Persons list (from `people.list`,
already-loaded people data if present else fetched) -> choose person
goes to Confirm. Confirm stage shows scope definition sentence,
affected counts, local-chats line (cleared for All/Your Data;
explicitly "local chat history is not affected" for per-person),
typed input, and [Reset] [Cancel]. Reset button and Enter are inert
until the typed text matches the required string exactly (same check
gateway repeats). Esc at any stage closes with zero changes (Persons
Esc returns to Scopes). Mouse: click rows/buttons; click outside does
not dismiss this modal (destructive surface: only Esc/Cancel close) —
documented deviation from popup-menu behavior.

On gateway success: toast with report counts; for All/Your Data also
clear local chats TUI-side (fresh single chat, timelines cleared,
persist) *after* the gateway call returns ok. Focus returns to the
composer (routing was only overlaid).

### D5. Failure handling

Inventory/forget gateway errors surface as modal error line + toast;
no local state changes on failure. If the gateway is offline, `/reset`
opens the modal with scopes disabled and an offline note (same honest
offline pattern as settings), never a fake wipe.
