# Design

## Inventory
- No gateway hint API exists (`cues.rs` is timing-only); all logic is
  TUI-local in `crates/tui/src/concierge.rs`.
- Settings UI is schema-driven, so `ConvPrefs` fields wire the
  Conversation tab automatically.

## Owner revision (2026-12-12)
Arrival chips on the hero (`[1] Lanjutkan setup` etc.) were removed at
owner request: proactive serving applies once the user is already
chatting, not on arrival. Remaining scope is the mid-chat lull hint.

## Lull budgets (constants in concierge.rs)
- Idle threshold 180_000 ms (injected clock via `gov.now()`), no turn
  running, chat non-empty, hero not showing, level == `lulls`.
- Presentation: muted line replacing the composer placeholder
  ("<text> · Esc sembunyikan ✕"); disappears on typing/click.
- Max 1 per chat per type per 900_000 ms; max 3 per session hour.
  Esc or ✕ click dismisses: type retired for the session. Typing over
  a showing hint counts an ignore; 3 ignores retire the type 30 days
  (persisted `ConvPrefs.concierge_retired_until`).

## Levels
`off` = nothing; `arrival` = nothing (legacy value retained);
`lulls` = lull hints. The greeting hero itself is not a hint.
