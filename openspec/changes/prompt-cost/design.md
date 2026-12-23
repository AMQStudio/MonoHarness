# Design

## What the model sees

- **Direct tools**: every enabled capability the actor may use that is not `on_demand`, sorted by id. Schema:
  the capability's own payload, or `{payload: string}` when it declares none.
- **On-demand tools**: one line each in the stable part of the prompt, `id: short description`, sorted by id.
- `tool.describe {ids}` returns the full description as a normal tool result.
- `tool.call {id, payload}` becomes an ordinary act for that capability id. Guardrails, approvals, receipts and
  the UI see the real capability, never `tool.call`.

This is the pattern skills already use: a one-line index plus `skill.read`.

If more than 24 direct tools exist, the rest (last by id) move to the on-demand list. The number only decides
where a tool is listed; every tool stays reachable. The gateway's search index stays for `tool.describe` with
a free-text query when the on-demand list itself is longer than 100 entries.

## Envelope fields

| Field | Used by | After this change |
|---|---|---|
| `places` | routing | the triggering place for speech, the capability's own place for tools |
| `people` | addressing in groups | stays on `chat.speak` only |
| `motivation`, `confidence_0_20` | speaking bar for unaddressed turns | stay on `chat.speak`, only when the turn was not addressed |
| `used_ids` | provenance | the core records the ids that were in context |
| `human_prompt` | approval card | stays on tools that are not read-only, with a one-line description |

A value sent anyway is still accepted, so models that learned the envelope keep working.

## When the list may change

The direct list is computed from enabled plugins, permissions and the place. It changes only when one of those
changes, never because of the text of a message. Per-message plugin rules (`required_when`) that need a tool
to appear add a line to the end of the prompt, not to the tool list.

## Which built-in tools are on demand

All `system.*` administration capabilities except scheduling and asking the user. The list is a flag in their
descriptors, not a rule in the kernel.

## Risks

- One more round trip for administration tasks. Accepted: they are rare and not time-critical.
- A model may not find an on-demand tool. Check with the live model on a fixed set of ten administration
  requests before merging: all ten must reach the right capability.
