# Design

Order at startup, for each soul:

1. Core replays the log and lists turns without a terminal marker, and their actions without a final receipt.
   This uses the same turn state as normal operation.
2. The gateway starts plugins. When a plugin is ready, it receives one `state/query` for its open actions,
   with a 5 s limit. Plugins that do not start within the normal readiness time count as "cannot tell".
3. Answers are submitted as ordinary receipts. "Cannot tell" becomes `unknown`.
4. When all actions of a turn are settled, the normal join wakes it. A turn with no open action (it was waiting
   for the model) wakes directly.
5. The wake carries a `turn.recovery` marker with `{"reason":"restart"}`. The prompt then says, in English:
   the process restarted; actions marked unknown may have happened; check with a read before repeating them.

Turns waiting for approval, a question or a scheduled commitment are already restored and are not woken.
A turn the owner stopped stays stopped.

An addressed message that was recorded but never started a turn starts one now, instead of being marked
processed. Several such messages in one place start one turn together.

If a turn already has two restart markers with no new successful receipt in between, it ends with
`turn.failed` and reason `restart_loop`, so a crash caused by the turn itself cannot repeat forever.

Why not resend: an effect such as sending mail may have happened. Hermes takes the same position
(`effect_fence.py`): calls that may have run are not submitted again.
