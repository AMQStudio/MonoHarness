# Change: Connect the guardrails that exist but never run

## Why

Four protections are specified, coded and unit-tested, but no production code feeds or calls them.

| Protection | What is missing | Effect today |
|---|---|---|
| Cross-audience refusal | `active_context_audience` in the Guardrails snapshot is never written, so `is_cross_audience_action` always answers "no". It also compares the action's own label, not who can read the destination place | A probe with production-built Guardrails delivered a private owner turn's message into a room with a guest, without approval. By reading, untrusted turns are not stopped by this rule either |
| Plugin hooks that can deny an action | `[[contributes.events.hooks]]` is parsed and documented; `narrow_hook_decision` and `add_secondary_hook` have no production caller | A security plugin's "deny" is silently ignored |
| Private history before an account link | `can_access_historical_actor_item` is only called by a test; `VisibleScope::allows` does not know when an account was linked | With `identity.retroactive_merge = false` (the default) a newly linked account can still be shown the person's earlier private items |
| Risk of a tool | `capability_risk_metadata` is never written, so risk is guessed by searching for English words ("pay", "transfer", "secret") in the capability id | A tool named in another language, or neutrally, gets the wrong risk; this also breaks the no-word-list rule |

## What Changes

- The core tells Guardrails who reads the **destination place** of a message that leaves its
  conversation, and Guardrails compares them with the audience of the running turn.
- The gateway asks declared `guardrails.before_action` hooks right before dispatch. A hook can only
  turn "allowed" into "refused".
- Percepts from a linked account carry the link time. Private items older than the link are hidden from
  that account unless they came from the same place.
- Tool risk comes from the capability's declared flags. The word search is deleted.

## Impact

- Specs: `valve`, `extension-api`, `gateway`.
- Code: valve snapshot and risk lookup, gateway dispatch, percept intake, `VisibleScope`.
- Breaking: a capability without a declared `kind` is treated as a write. Record in `CHANGELOG.md`.
- Not part of this change: quiet hours, daily cap and digests (`proactive-delivery`), Stop reaching
  plugins (already being fixed elsewhere).
