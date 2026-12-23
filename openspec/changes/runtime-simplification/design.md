# Design

## Files after the split

| File | Holds | From |
|---|---|---|
| `runtime/mod.rs` | the owner loop, nothing else | `run_core_owner_task` (372 lines) |
| `runtime/handle.rs` | `GatewayHandle`, commands and their replies | handle and command enum |
| `runtime/start.rs` | start and shutdown | `start` (217) |
| `runtime/soul.rs` | `Soul`, opening a soul, config overlay, access narrowing | `ensure_soul_bundle`, `apply_soul_config_overlay`, `apply_rbac_*` |
| `runtime/wake.rs` | one model call per place and audience, waiting triggers | `WakeCoordinator` |
| `runtime/dispatch.rs` | effects to plugins and model | `dispatch_step_effects`, `spawn_model_effect` |
| `runtime/approvals.rs` | the one approval path | two paths today |
| `runtime/memory_admin.rs` | inventory, statistics, hard forget over all souls | `*_all_stores` |
| `provider/routes.rs` | routes and live model | route part of `provider.rs` |
| `provider/prepare.rs` | building a request | `prepare_request_with_route`, attachments |
| `provider/execute.rs` | running it, cancel, retry, usage | `execute_prepared_inner` in four steps |
| `core/turn/acts/*.rs` | one file per act: speak, act, think, believe, consolidate | `handle_model_result_input` |

No new trait and no generic layer. `Soul` is a plain struct; functions take `&mut Soul`.

## One kind of soul

Today the default soul may use a store type and a Guardrails type chosen by the caller, others use fixed ones. The runtime
becomes generic over nothing: souls use `Box<dyn Store>` and `Box<dyn DoorController>`. Both traits exist with several
implementations. One virtual call per store read is far below the cost of the read.

The Guardrails value belongs to the `Soul`, so nothing is swapped around a step and no log is replayed on a switch.

## What is deleted, and the expected size

| Deleted | Lines |
|---|---|
| `DoorsSlot` with its forwarding code | 135 |
| `handle_resolve_approval_extra` (second approval path) | 120 |
| Doubled commands, handle methods and `_inner` helpers | about 100 |
| Two-way matches on `SoulBundle`, `bundle_events`, `bundle_epoch`, `default_core_mut` | about 120 |
| `auto_resolve_send_media_paths` (changes nothing) | about 45 |
| New module headers and imports | +80 |
| **Net** | **about −440** |

Counted by earlier changes and not here: `refresh_coalesced_plan` (181, `loop-hot-path`), `speak_only.rs` (204,
`loop-behaviour`), unused functions (1,344, `remove-unused-code`). Together about 2,150 production lines less.
These numbers are estimates from reading, except the counted functions.

Rule of thumb for the result: no file above 1,000 production lines, no function above 150.

## Safety

Moving and changing never happen in one commit. A move commit contains only moved lines (check with
`git diff --color-moved`). Golden prompts, golden API and the event fixtures are the proof of equal behaviour.
