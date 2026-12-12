# Design

## Inventory
- No gateway hint API exists (`cues.rs` is timing-only); all logic is
  TUI-local in new `crates/tui/src/concierge.rs`.
- Chip inputs already in state: `gov.pending_count`, `gateway_offline`,
  A11 `state.promises`, `state.plugins` (Running states).
- Routes exist: `open_gov(Panel::Approvals)`, `open_setup_wizard()`,
  chat switch (mouse path), `settings.open_tab(Plugins)`.
- Settings UI is schema-driven (`select_spec_from_schema`), so adding
  fields to `ConvPrefs` (notify.rs) wires the Conversation tab.

## Rules
Chips (cap 3, priority order): pending approval -> setup incomplete ->
promise due today (mapped chat) -> no plugin running -> starter pool
(date-hash rotation like A10 greetings). Navigation chips route;
starter chips prefill the composer. Activation sets `hero_dismissed`.

## Lull budgets (constants in concierge.rs)
- Idle threshold 180_000 ms (injected clock via `gov.now()`), no turn
  running, chat non-empty, hero not showing, level == lulls.
- Max 1 per chat per type per 900_000 ms; max 3 per session hour.
- Esc or ✕ click dismisses: type retired for the session. Typing over
  a showing hint counts an ignore; 3 ignores retire the type 30 days
  (persisted `ConvPrefs.concierge_retired_until`).

## Rejected
- ProgressNote-tied lulls: that cue is busy-turn progress, not idle.
- Clickable-in-chip navigation for unmapped promises: skip rule.
