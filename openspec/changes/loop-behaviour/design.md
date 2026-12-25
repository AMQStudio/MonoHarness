# Design

## One step

    collect: receipts of the last step + messages that arrived + notes about progress
    ask the model
    tool calls?  -> run them, wait for all of them, go to collect
    no calls     -> anything waiting or unresolved? -> go to collect (at most once for "unresolved")
                 -> otherwise end

Chat, coding and proactive work use this same loop. A greeting goes through it once.

## Turn identity

The core assigns the turn when it accepts an addressed message, if the channel did not. The gateway stops
treating `web:` places differently. The per-receipt wake path is deleted.

## Messages during a turn

`inbound` appends the message to the turn's `pending_input` instead of returning without effect.
- Tools running: they finish, then the next prompt has receipts first and the message after them.
- Model running: the message is included in the next step. If the model wanted to end, one more step runs.
- Waiting for workers or a background job (`ephemeral-workers`): the turn wakes at once.
- Waiting for an approval or a question: unchanged; an answer to a question is still an answer.

Only people who could start this turn can add to it. In a group, another person's addressed message starts its
own turn. Stop stays the way to interrupt. Several messages are taken together, as the existing batching rule says.

## Notes about progress

`Progress` already knows the failing capability, the count and the receipt. The marker payload carries them:

    {"capability":"…","failures":3,"last_receipt":1234}

The core passes ids and numbers only, because it never reads content. The renderer looks up the error text of that
receipt and writes a short `[PROGRESS]` note at the end of the prompt, in English. The note states facts
and asks for a different approach or a clear explanation to the user. The existing ending (`no_progress`,
`repeated_refusal`) stays, and its message to the user names the last error.

Identical successful call: from the third time in a turn with the same arguments **and the same result** (compared by hash), the
result ends with "same result as before (3 times)". A changed result, such as polling, resets the count. The
existing refusals (five failures on one target, identical `receipt.read`) stay.

## Before ending

The turn's own events decide, never the words of the reply. Unresolved means one of:
- the last action on a capability and target failed or is `unknown`, and nothing later succeeded on it;
- a plan item is still open;
- the reply was marked `progress` or `opening` and no tool was called.

Then one more step runs with a list of these items. Whatever the model answers next is final. If the model says
plainly that something failed, that is a correct ending. There is no judge model and no automatic test run: Hermes
has a coding-only version of this check and leaves it off by default, because it costs a step on harmless turns.

## Parallel tools

The gateway keeps one lock per resource. A capability may declare `resource = "/path"`, a pointer into its
payload; without it, the plugin itself is the resource. `kind = read` and `network` take the lock shared,
`write` and `exec` exclusive. Results are returned as they arrive, each with a reference to its call.

SDK: `run_stdio` handles each request in its own task and writes replies through one writer; `action/cancel` is
handled at once. A plugin may declare `concurrent = false`; then the gateway sends one request at a time, but
still sends cancel immediately. Until a plugin declares support, it is treated as `concurrent = false`.

A preset with `parallel_tool_calls = false` (as the Palepale preset has) still gives one call per step. Whether
the model behind it supports more is a data question for the preset, tested separately.

## Left out

Interrupting a running tool because a message arrived; choosing another model when stuck; running tests automatically.
