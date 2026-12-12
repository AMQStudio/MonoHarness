# Proposal: `gateway-command-parity`

## Why
Slash commands typed outside the TUI (WhatsApp, Telegram, other
bodies) mostly fall through to the agent or to "unknown". The owner
wants `/promises` and the full TUI slash surface to work everywhere,
with text equivalents where no screen can exist.

## What Changes
- Gateway `/promises`: VisibleScope-filtered (owner sees all; others
  only promises naming them), grouped Overdue/Due today/Upcoming,
  paginated (20/page, numeric arg + structured Prev/Next actions).
- Parity B text equivalents: `/doctor`, `/usage`, `/plugins`,
  `/model` read-only summaries (`/status` already text-capable).
- Parity C: screen-only TUI commands reply with one plain line naming
  the Mono TUI; `/reset` from a non-owner remote actor is refused.
- Structured output (A15b): handlers return `CommandOutput { text,
  actions }`; pending actions live in an in-memory registry (10 min
  TTL) re-validated on every callback (actor, RBAC, freshness,
  idempotency). Telegram button rendering is inventory-only this
  change (adapter follow-up dispatched separately).

## Impact
- Capabilities: `gateway-admin`, `interactive-tui` (TUI `/promises`
  already forwards unknown slash commands to the gateway).
