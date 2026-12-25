# Design

## What is proactive

A turn whose root is not a person's message: a monitor, an event from a plugin, a finished background job without a
waiting turn, or idle thinking. Exceptions, which are never held:

- a reminder at a time the person asked for;
- a reply to an approval or question.

The gateway fills `current_wake_hint` from the turn's root and commitment: `is_proactive_notification`,
`is_single_shot_promise`, `is_recurring_monitor`, and `chain_wakes` (number of soul-caused wakes since the last human
message, read from the turn state).

## Digests

A held act becomes a commitment with the next digest time of the recipient's time zone. The normal timer wakes it. All
held items for one person and place become **one** message, written by the model in one call, with the held texts as
input. If the person writes first, waiting items are shown to the model as context in that turn, and are closed when
the reply covers them; the rest stays.

`drain_due_digests`, `reconsider_digests_from_events` and the separate queue in Guardrails are deleted: the commitment book is
the only place for waiting things (already required by `harness-architecture`). Restart needs no special code.

## Bot loops

Guardrails read `consecutive_automated_turns_by_place` and the automated actors from core state at every inbound
decision. `replay_peer_loop_from_events` (77 lines) and its test are replaced by a gateway test.

## Inputs without a writer

`embodied_places`, `current_urgency`, `action_urgencies`, `active_recipient`, `physical_presences`: no producer and no plan for one.
They are deleted with the branches that read them, including the emergency override: today nothing can declare an emergency.
If a plugin needs one later, it comes back as a declared capability flag with a real producer.
