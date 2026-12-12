# Proposal: `tui-concierge-hints`

## Why
Amendment 10's hero shows only the symbol + greeting. The agent should
proactively offer the obvious next step on arrival (pending approval,
unfinished setup, today's promises, no plugins) and gently resurface
after mid-chat lulls — disciplined, budgeted, never modal.

## What Changes
- Up to 3 state-driven chips under the hero greeting (priority rules,
  starter-prompt pool fills), clickable and keyboard 1/2/3 when the
  composer is empty. Activation routes or prefills and clears the hero.
- Mid-chat lull hint after >=3 min idle (TUI-local timer): muted line
  replacing the composer placeholder; budgets (15 min/type/chat,
  3/session-hour), dismiss retires a type for the session, 3 ignores
  retire it for 30 days (persisted in conv prefs).
- Setting `concierge_level: off|arrival|lulls` (default `arrival`) in
  `ConvPrefs`; off hides chips and lulls (hero remains).

## Impact
- Capability: `interactive-tui` only. Zero gateway/model calls.
