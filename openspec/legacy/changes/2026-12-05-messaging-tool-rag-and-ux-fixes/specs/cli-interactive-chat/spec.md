# Spec Delta

## ADDED Requirements

### Requirement: Batch Turn Polling Ignores Unrelated Boot Decisions
`inspect_turn_events` in `monoagens chat` SHALL only report `TurnPollOutcome::SilentProcessed` when an `EventKind::Thought` for the turn has been recorded alongside `DecisionOutcome::Processed` (or when a `Decision` directly targets the submitted percept as non-`Go`), preventing asynchronous boot `BodyState` decisions from causing premature exit with empty responses.

#### Scenario: Boot BodyState Processed event does not prematurely terminate batch turn
- **WHEN** `before_events` is captured while `Input::BodyState` is still draining and emits `EventKind::Decision { outcome: Processed }` before the user's model reply arrives
- **THEN** `inspect_turn_events` returns `None` and continues waiting until the actual reply or `Thought` completion arrives.
