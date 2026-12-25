# Change: A restart never silently ends a turn

## Why

A probe against the current core shows what happens when the process stops in the middle of a turn:

- One of two tools was in flight: after reopening, `recover_startup` and 20 minutes of ticks, the turn is
  still "in flight", nothing wakes it, and no failure is recorded.
- A model call was in flight: the same. The only marker is `turn.started`.

The user sees a chat that never answers. `run_startup_recovery` marks unconsumed inputs as processed without
waking anyone and only handles overdue promises. The protocol already has `state/query`, and the gateway has
`query_body_state`, but nothing calls it.

## What Changes

- At startup the gateway settles every action that was in flight: it asks the plugin with `state/query`, and
  records the real receipt, or an `unknown` receipt when the plugin cannot tell.
- An action is never sent again automatically.
- Each unfinished turn wakes once, with the settled receipts and one line saying the process restarted.
- A turn that was interrupted twice without progress fails visibly.

## Impact

- Spec: `harness-architecture`. Code: core startup recovery, gateway startup.
- No new event kind: `turn.recovery` gets a payload.
- Not part of this change: resuming half-streamed model text (the model call is simply made again).
