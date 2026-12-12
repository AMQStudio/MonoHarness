# Design

## Seams (inventory on origin/main f161a34b)
- `promises.list` RPC (owner-only) returns active `PromiseListItem`s
  sorted by due; TUI sidebar already polls it into `state.promises`.
- Panel switcher: `views/mod.rs` `Panel` + `GovState` (open/due_requests/
  apply/handle_key/view_model/scroll_by), modelled on `status.rs`.
- Palette commands derive from `available_slash_commands()` and submit
  via `execute_slash_command`, so a slash arm + list entry suffice.

## View
- `PromisesView` stores parsed rows (condition, counterpart derivation
  vs owner actor, due/expiry, overdue/due_woken, places, optional
  resolved state), poll-refreshes every ~2 s while open.
- Pure `group_rows(items, now, offset)` → group headers + items;
  Recently resolved capped at 10.
- Relative labels localized via new UiStrings due_* keys (sidebar
  `due_label` remains Indonesian-only legacy for badges).

## Jump
- Enter emits `AppAction::OpenPromiseChat(id)`; state maps places to a
  local chat (same rule as sidebar badges), switches + acks + closes
  the panel, or toasts `promises_no_linked_chat`.
