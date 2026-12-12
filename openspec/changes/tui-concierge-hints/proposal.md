# Proposal: `tui-concierge-hints`

## Why
Amendment 10's hero shows only the symbol + greeting. The agent should
proactively offer the obvious next step on arrival (pending approval,
unfinished setup, today's promises, no plugins) and gently resurface
after mid-chat lulls — disciplined, budgeted, never modal.

## What Changes
- Mid-chat lull hints only: after >=3 min idle in a non-empty chat, a
  budgeted muted hint replaces the composer placeholder (dismiss /
  ignore suppression, 30-day retirement persisted in conv prefs).
  Arrival chips were removed at owner request — proactive serving
  applies once the user is already chatting.
- Setting `concierge_level: off|arrival|lulls` (default `arrival`) in
  `ConvPrefs`; off/arrival show no lull hints (hero remains).

## Impact
- Capability: `interactive-tui` only. Zero gateway/model calls.
