# Design

## Audience of the destination

An action's own `audience` label already is the audience of the conversation it comes from: it is inherited
from the thought and the message that started the turn. The missing fact is who reads the destination, and
the core knows that as the participants of a place. So the core tells the door, right before it judges a
communicative action (`Doors::observe_destination(action_id, readers)`), and only when the action leaves the
conversation it started in. `readers` is `None` when a destination has no known participants. These are
opaque actor ids; the core still reads no content and decides nothing.

The conversation is found by following the first cause of the thought back to the message (or background
task) that started the chain. The thought's own place is not enough: a promise about a room is filed under
that room.

Rule: the action is cross-audience when the readers are not all part of its audience label, or are unknown.

- Asked by the owner: one approval card with the place and the text, sent after approval. This does not
  depend on taint, because owner messages from chat adapters arrive as untrusted, and because the card shows
  exactly what would be sent. An RBAC `allow` for the capability does not skip the card.
- Asked by anyone else: refused by the existing rules.
- A `DeclassToken` must cover the readers of the destination; unknown readers cannot be covered.
- A reply in the same conversation never reports a destination, so nothing changes for it.

## Hooks

The core step is synchronous and must stay free of I/O, so hooks run in the gateway at the start of the
dispatch of an action, before any body is chosen. Both ways to get there pass through it: an action the door
allowed, and a held action the owner approved.

1. Select hooks whose `capability_id` matches the action, from plugins of the acting soul or shared ones.
2. Send `hook/decide {event, capability_id, action_id, payload}` to those plugins at the same time, with
   each hook's `timeout_ms` (already clamped to 1..=5000).
3. Any `deny` produces a refused receipt with `reason_code = "plugin_hook_denied"` and the plugin's text.
4. Without a valid answer (timeout, crash, not running, other text) the hook's `on_failure` applies: `allow`
   (default, so one broken plugin never stops the soul) or `deny` (for a plugin whose purpose is protection).
   Either outcome is logged.

A hook is asked only about actions Guardrails allowed and its answer can only stop them, so it cannot widen
anything and needs no reconciling step: `narrow_hook_decision` and the second hook list inside the valve are
deleted. No hook declared means no work and no added latency.

Hooks are registered before the plugin starts and stay registered while it is down; stopping the plugin on
purpose removes them. A plugin with a hook starts with the gateway even when it has activation events. Only
`guardrails.before_action` exists; a manifest with another event, or one that does not parse, keeps the
plugin from starting and shows the reason.

## Linked accounts

`VisibleScope` gets `history_start: Option<HistoryStart>`, set when the latest message in its target place
came from an account linked with `retroactive_merge = false`. An item is hidden when its event is older than
the first event recorded after the link, unless its place is the scope's target place. The boundary is an
event id because every item a scope judges has one, while many have no time; it is looked up once per link and
place. `allows_in` takes the item's place; `allows` is for items without a known place and hides them.
Shared user facts have only a time, so they use the link time.

The gateway knows the link and puts its time on the percept (`linked_since`, never read from the wire).
Accounts mapped in the config file are not links and are unaffected. `can_access_historical_actor_item`, which
nothing called, is deleted.

Known limit: a summary written after the link from older items has a new event id and stays visible.

## Risk

| Declared | Risk |
|---|---|
| `kind = read` or communicative, no other flag | none (R0) |
| `kind = write`, `exec`, `network`, or no `kind` | changes state (R1; needs approval in an untrusted turn) |
| `irreversible`, `identity_changing` or `handles_credentials_or_money` | the owner approves every use (R2) |

The new flag `handles_credentials_or_money` replaces the "pay/secret/cred" search. A physical action (short
approval time) is one with a `sensed_effect` or an embodied place, not one named "actuator" or "ros2". A held
action is known as physical by that short approval time.

`kind` in the manifest was parsed but never reached Guardrails. It is now added to the flags of the connected
plugin; when manifest and `body/discover` disagree, the stricter kind counts. Two bodies that offer the same
capability id are combined the same way. A declared `kind` no longer forces a tool into every prompt.

Built-in tools declare their kind in their descriptors. The two tools the core runs itself are not advertised
by any body, so Guardrails read their flags from the core.

## Left out

Hook results that ask for approval (treat as deny for now), hooks on other events, per-item declassification UI.
