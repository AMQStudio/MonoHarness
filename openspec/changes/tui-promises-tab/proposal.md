# Proposal: `tui-promises-tab`

## Why
Amendment 14: promises are scattered (sidebar badges from A11, gateway
`/promises` text from A15) with no dedicated TUI surface to scan and
jump from.

## What Changes
- New `Panel::Promises` governance view (`views/promises.rs`) over the
  existing `promises.list` RPC (no gateway changes): Overdue /
  Due today / Upcoming / Recently resolved (capped) groups.
- Entry points: `/promises` slash, palette command (via slash list).
- Enter jumps to the linked chat when mapped, else a toast.
- Group/relative-time strings added to both locale TOML files.

## Impact
- Capability: `interactive-tui` only. RPC is active-only today, so
  Recently resolved renders when/if resolved items appear in RPC
  payloads (parser tolerates an optional state field); group logic
  and cap are implemented and tested regardless.
