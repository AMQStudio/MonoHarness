# Change: Split the runtime by responsibility and treat all souls alike

## Why

- `gateway/runtime.rs` has 5,084 production lines, `gateway/provider.rs` 2,385. `handle_model_result_input` in the core is
  one function of 1,502 lines, and `execute_prepared_inner` one of 478.
- The default soul is a special case: `SoulBundle::Default` and `SoulBundle::Extra` appear in 44 places in the runtime.
  Commands exist twice (`read_events` and `read_events_for_soul`, `promises_list` and `promises_list_for_soul`), and
  approving an action has two implementations. A fix in one is easily missed in the other.
- `DoorsSlot` is 135 lines that only forward calls to one of two identical kinds of value.

## What Changes

- One `Soul` struct holds a soul's core, Guardrails, language, wake state and config. The default soul is one entry.
- Every command takes a soul id. The doubled commands and the second approval path are deleted.
- `runtime.rs`, `provider.rs` and the act handler are split by responsibility.
- Behaviour, wire messages, events and prompts stay byte-identical.

## Impact

- Spec: `slim-core-harness`. No user-visible change.
- Merge last among the runtime changes, after `loop-hot-path`, `loop-behaviour` and `remove-unused-code`, because those
  delete parts that would otherwise be moved first.
