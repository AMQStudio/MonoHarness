# Design

## Inventory
- Spinner frames exist: `BRAILLE_FRAMES` + `spinner_glyph(MotionMode)`
  in `crates/tui/src/effects.rs` (Off already static `◐`). Reused.
- Busy state: `TurnState::chat_id()` names the running turn's chat.
  Busy set seeded from it; future concurrent turns extend the set.
- Ordering: `chat_search::visible_chats` sorts pinned-first (stable).
  Fired-unacked group goes above pinned; promise-linked non-fired stay
  in existing relative order.
- Promises: core `ExpectationRecord { kind: Promise, due_ms, expiry_ms,
  is_overdue, due_woken, places, people, condition }` in
  `ExpectationBook`. Gateway had NO promise surface (no admin method,
  no control command). TUI local chats carry `place_id`.

## Plumbing chosen
- New `ControlCommand::ListPromises` + `GatewayHandle::promises_list()`
  + governance method `promises.list` returning
  `{promises: [PromiseListItem]}` (active Promise-kind records sorted
  by due). TUI polls it on the runtime tick and diffs transitions;
  newly-due detection is TUI-side (no new push event needed).
- Mapping rule: a promise links to the first sidebar chat (in display
  order) whose `place_id` is in the promise's `places`. Unmapped fired
  promises surface as a toast + a count badge on the CHATS header; no
  fake chat is invented.
- Ack state is session-local in the TUI (`acked promise ids` per chat):
  opening a chat acks its fired promises (badges clear, link persists).
  A promise leaves the snapshot when core fulfils/expires/cancels it
  (record no longer active), so rows revert to plain chats.

## Presentation
- Spinner occupies the row prefix cell (layout never shifts):
  busy -> spinner glyph; else active pointer / blank.
  Full = animated frames; Reduced = frame from turn elapsed seconds
  (>=1s swaps); Off = static `◐`.
- Fired badges: `●` repeated min(n,9), `+` suffix when n>9, warning
  color. Future due: `◷` accent + due label muted, right-aligned;
  title truncates first at narrow widths.
- Due label formatter (pure, offset minutes injected): overdue ->
  "terlambat"; today -> "HH:MM"; tomorrow -> "besok"; else "N hari lagi".

## Rejected
- Push event from gateway clock: polling diff on existing tick is
  smaller and reuses the snapshot path; latency <= poll interval.
