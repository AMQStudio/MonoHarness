# Design

Order at startup, for each soul:

1. Core replays the log and lists turns without a terminal marker, and their actions without a final receipt.
   This uses the same turn state as normal operation.
2. The gateway starts plugins and then sends each soul one `ResumeTurns` input. Every open action gets one
   `state/query` to each connected plugin that offers its capability, until one knows the result. The limit is
   5 s for an action, including the time its plugin needs to connect. A plugin that answers "in flight" may
   still send its own receipt within that time.
3. Answers are submitted as ordinary receipts. "Cannot tell" becomes `unknown`.
4. When all actions of a turn are settled, the normal join wakes it. A turn with no open action (it was waiting
   for the model) wakes directly.
5. The wake carries a `turn.recovery` marker with `{"reason":"restart"}`. The prompt then says, in English:
   the process restarted; actions marked unknown may have happened; check with a read before repeating them.

Turns waiting for approval, a question or a scheduled commitment are already restored and are not woken.
A turn the owner stopped stays stopped.

An addressed message that was recorded but never started a turn starts one now, instead of being marked
processed. Several such messages in one place start one turn together.

A held action counts as open only when the log has the owner's approval for it: then it may have run. Other
held actions (waiting for approval, expired, kept for quiet hours) never ran and stay as they are.

Background jobs stop with the plugin that ran them, so a turn that waited only for a job wakes too.

If a turn already has a restart marker with no progress since then (a successful receipt, an answered question
or a finished background job), the next restart ends it with `turn.failed` and reason `restart_loop`, so a
crash caused by the turn itself cannot repeat forever.

Only messages with a turn id (web chat) have turn markers. In other conversations open actions are settled and
wake the conversation, and unhandled messages are handled, but an interrupted model call is not repeated.

Why not resend: an effect such as sending mail may have happened. Hermes takes the same position
(`effect_fence.py`): calls that may have run are not submitted again.
