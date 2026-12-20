# Proposal: `tui-promise-sidebar`

## Why
While Mono generates in a chat, its sidebar row is static. When a
promise/reminder fires, nothing in the sidebar reacts: the chat does not
surface, and future promises are indistinguishable from ordinary chats.

## What Changes
- Per-chat generation spinner in the sidebar status cell (existing
  braille frames from `effects.rs`, MotionMode-aware), modeled as a set
  of busy chat ids seeded from the single running turn.
- Gateway `promises.list` admin RPC projecting active core promise
  expectations (own commit, sanctioned exception to TUI-only scope).
- Sidebar ordering: fired/unacked chats pin to a top group with `●`
  badges (cap `9+`, ack on open); future-promise chats show `◷` + muted
  relative due label in recency order. Firing reuses toast + notifier.

## Impact
- Capabilities: `interactive-tui`, `gateway-admin` (new method).
- No protocol wire changes; `promises.list` is additive.
