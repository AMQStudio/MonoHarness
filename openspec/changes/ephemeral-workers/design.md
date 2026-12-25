# Design

## When to do what

| Work | Form |
|---|---|
| Answer, or a few tool calls whose results matter to the conversation | in the turn itself (the normal case) |
| Reading a lot to return a little; two or three independent questions | worker |
| One long command, a build, a render | background job of that tool; no worker |
| Something that depends on time or another person | commitment (schedule, event, promise), no running turn |

The model decides, guided by the tool's description. There is no classifier and no mode.

## A worker is a turn

`task.start {title, goal, context, tools?}` becomes an action like any other:

1. Guardrails check it like every act.
2. The core opens place `task:<action id>` with the parent's audience, and starts a turn there. Its trigger is the goal
   and context. The parent's conversation is not copied; the worker sees the goal, the soul's identity and
   recall for the same audience.
3. The worker ends with `task.report`, whose payload is a `TaskReport`. If it ends without one, the existing
   deterministic report is built from its events with status `incomplete`.
4. The report is the receipt of the parent's action. The step's normal join wakes the parent.

Because everything is events, replay, restart (`resume-turns-after-restart`), usage and cost work without new code.

## Limits

| Limit | Rule |
|---|---|
| Permissions | the parent's effective permissions ∩ `tools`. Never more. Approvals appear in the parent's chat with the task title |
| Trust | the worker starts with the parent's taint; the report carries the worker's taint back |
| Speech | a worker cannot speak to people; only `task.report` leaves it |
| Depth | 1. `task.start` is not offered inside a worker |
| Number | 3 active per soul, further ones wait (already specified) |
| Budget | shares the soul's daily budget; default share per worker is a quarter of what is left. At the limit the worker is asked to report now; its current thinking is not cut off |
| Model | the soul's model and effort. A cheaper model only if the owner configures one |

## Waiting

If a step contains only `task.start` calls, the turn enters the existing `turn.waiting_background` state. It wakes when
all tasks of that step are settled, or when the user writes. In the second case the prompt lists the running tasks and
their last activity. The turn can finish while tasks run if the model says so to the user; a later report then
starts a new turn in the same place, marked as follow-up.

Stop on the parent stops its workers. A single task can be stopped from its card.

## What the user sees

A task card in the parent's message: title, state, current activity, elapsed time, then the result. Opening it shows the
worker's transcript, read-only. The card is the existing background part with a link to the task's place.
Internal places `task:*` do not appear in the chat list.

## Relation to named souls

Delegation to another soul stays an owner decision with its own chain rules. Its watcher, which reads the receiver's
whole log on a timer, is replaced by the same settle path. Letting the model address named souls is left out.

## Left out

Workers that start workers, workers that talk to each other, worktrees per worker (a workspace plugin matter), and
choosing workers automatically.
