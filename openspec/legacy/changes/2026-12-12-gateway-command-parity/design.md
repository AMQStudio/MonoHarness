# Design

## Current shape
- `CommandRegistry` (pure, sync) + `percept_commands` interceptors for
  whoami/link/status/context on the remote path; `owner.command_run`
  for the admin/TUI path. `/status` was a registry stub overridden by
  the percept interceptor.

## Chosen shape
- `SlashData { promises: Option<Vec<PromiseListItem>>, now_ms,
  status_text, doctor_text, usage_text, plugins_text, model_text }`
  threaded through new `try_handle_*_with_data` variants; existing
  entry points pass `SlashData::default()` (promises `None` =
  unavailable on that surface).
- Remote path: `CommandRuntimeSnapshot` gains `promises` + `now_ms`;
  the owner task refreshes a shared snapshot on NextDue/ListPromises
  control arms. Percept interceptors render B texts from the snapshot.
- Admin path: `command_run` becomes async, awaits `promises_list`,
  derives B texts from `owner.status()`.
- `CommandOutcome::Handled` gains `actions: Vec<CommandAction>`
  (empty for plain replies). Pending actions: `Arc<Mutex<...>>` map +
  counter in the registry; opaque `act-<n>` ids; TTL 600_000 ms;
  callback re-validates actor/RBAC/freshness and consumes once.
- C commands intercepted before spec lookup: `/reset` non-owner ->
  plain refusal; other screen-only names -> one TUI line.

## Inventory (A/B/C)
- A already gateway-backed: help, whoami, link, roles, context,
  status (text interceptor), promises (new).
- B new text equivalents: doctor, usage, plugins, model.
- C TUI-only: exit quit q lab settings log approvals people policy
  activity events reload retry chats resume effort setup provider
  valve clear attach detach copy new rename delete as group dm
  brain, reset (destructive).

## Deferred
- Telegram inline buttons + generic callback forwarding: inventory in
  worker_done; sibling dispatch. WhatsApp pagination stays numeric.
- Amendment 14's Promises tab (spec not received): TUI `/promises`
  works via gateway text reply meanwhile.
