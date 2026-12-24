# Change: Quiet hours, the daily cap and digests take effect

## Why

Guardrails can hold a proactive message during quiet hours, count it against a daily cap and collect held messages into
digests three times a day. In production none of this happens:

- `is_proactive_notification`, `chain_wakes` and the other wake hints are always at their default, because the gateway
  never sets them. So no message is ever counted as proactive, although the daily cap is on by default.
- `drain_due_digests` and `cancel_queued_digests` have no production caller. If a message were held, it would never be
  delivered.
- The guard against two bots answering each other is fed only in tests. The core keeps the same count and already uses
  it for a softer rule.

Proactive work is a main promise of the product, so it must also know when to be quiet.

## What Changes

- The gateway derives the wake hints from the turn's cause and gives them to Guardrails.
- Held messages are entries in the commitment book and are delivered at the next digest time.
- The bot-loop count comes from the core's state. The second, replayed copy in Guardrails is deleted.

## Impact

- Spec: `valve`. Requires no new setting. With the default settings, unrequested messages beyond the daily cap now wait
  for a digest; quiet hours stay off until the owner turns them on. Record in `CHANGELOG.md`.
- Must be merged as one piece: setting the hint without the delivery would lose messages.
