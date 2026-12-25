# Design

## Every whole-log read, and its replacement

| Where | Reads today | Replacement |
|---|---|---|
| `find_requested` | whole log | `CoreState.open_turns`: request id → turn |
| `for_event`, `LogicalTurn::read` | everything after the turn's root | the turn's state, folded as events are appended |
| context assembly (`context_emit`) | whole log every wake | `read_place_tail(place, kinds, before, limit)` and the turn's own event ids |
| `refresh_coalesced_plan` (gateway) | whole log again | asks the core to rebuild the plan for the waiting trigger; the 181-line copy is deleted |
| `bundle_events` on soul switch | whole log | Guardrails state is kept per soul, so nothing is replayed |
| `events_since`, `events_since_soul` (web) | whole log per poll | `read_events_after(cursor)` |
| `spawn_queued_or_immediate_turn`, `chat_handler` maximum id | whole log | the log's last sequence number |
| approval cache | replay on each action or receipt | apply only new events |

`CoreState.open_turns` holds what `LogicalTurn` computes today. The existing fold function is applied to one
event at a time, in the append path. A closed turn is removed. Replay at start builds the same state, so
"state equals replay" stays testable.

`read_place_tail` is one new method on the `Store` trait with an SQL and an in-memory implementation.

## Waiting instead of polling

The owner already sees every append. It publishes the new last sequence number per soul on a
`tokio::sync::watch` channel. The turn driver and the event stream wait on it, then read from their cursor. A
tab with nothing to show does nothing. A slow reader only skips numbers, never events, because it reads from
its own cursor.

## Targets

On the same machine and probe, release build not required:

| | 1,000 | 10,000 | 100,000 |
|---|---|---|---|
| Core time for the two-tool web turn | ≤ 10 ms | ≤ 10 ms | ≤ 15 ms |
| Whole-log reads per turn | 0 | 0 | 0 |
| Log reads by an idle tab per minute | 0 | 0 | 0 |

Tests count rows read, not milliseconds, so they do not depend on machine load.
