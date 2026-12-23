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

## Real differences found between the default and extra paths

Audited before unifying `SoulBundle::Default` / `SoulBundle::Extra`, `DoorsSlot`, `handle_control_routed` /
`handle_control_command`, and `handle_resolve_approval` / `handle_resolve_approval_extra`:

| Area | Default path | Extra path | Unified rule |
|---|---|---|---|
| `ResolveApproval` sync | skipped `sync_peer_loop_state` and `set_model_context_window`; passed `ctx.router.all_capabilities()` | ran `sync_peer_loop_state`, `set_model_context_window`, and `soul_capability_view(ctx, soul_id)` | Every soul runs `sync_runtime_state` (with `soul_capability_view`), `sync_state_epoch`, `sync_peer_loop_state`, `set_model_context_window`, and uses its own budget |
| `ResolveApproval` `action_owners` cleanup | removed only on denial (`!params.approved`) | inserted on approved dispatch, then removed unconditionally on `Ok(_)` | Every soul removes from `action_owners` on `Ok(_)` after dispatch or denial |
| `ResolveApproval` bundle check & trace | did not call `revalidate_soul_bundle`; logged `control-resolve-reply` | called `revalidate_soul_bundle` (refuses tombstoned souls); did not log `control-resolve-reply` | Non-default souls still run `revalidate_soul_bundle`; every soul logs `control-resolve-reply` |
| `process_envelope` language | left `ctx.soul_language` as default soul's language | swapped `ctx.soul_language` around `process_one` | Every `Soul` holds its own `language` and passes it uniformly |
| `ReloadValve` | updated global router/config/model_exec and default core timezone (`handle_control_command` copy was dead) | reloaded each extra soul's timezone, valve, render config, language, and plugins when `plugins_changed` | One `ReloadValve` arm updates globals and every `Soul` |
| `SeedSessionMessages` | published `publish_soul_seq` in `handle_control_routed` (`handle_control_command` copy did not) | published `publish_soul_seq` | One arm seeds and publishes `publish_soul_seq` |
| `Shutdown` | drained usage, checkpointed WALs, shut down soul supervisors (`handle_control_command` copy skipped all three) | drained usage, checkpointed WALs, shut down supervisors | One arm handles all three across every `Soul` |
| `HardForget` | scrubbed all live + cold stores + `user_memory` and synced `doors.sync_state_epoch` (`handle_control_command` copy scrubbed only default and skipped epoch sync) | scrubbed and synced epoch | One arm scrubs every `Soul`, cold stores, and `user_memory`, syncing each soul's `doors.sync_state_epoch` |
| `LivePendingApprovalIds` | checked `has_live_approval_manager()`, ensured all souls, merged ids (`handle_control_command` copy checked default only) | contributed `pending_approval_pairs()` | One arm checks default `has_live_approval_manager()`, ensures all souls, merges ids from every `Soul` |
| Other doubled arms (`ReadEventsForSoul`, `ReadEventsAfterSeq`, `LastSeqForSoul`, `GetEventForSoul`, `HasUnfinishedWork`, `OpenTurns`, `TurnReport`, `ListPromisesForSoul`, `Commitment`, `ListLearnedSkillsForSoul`, `MemoryInventory`, `AllSoulsMemoryStats`, `ListStoreActors`) | identical behaviour | identical behaviour | One arm per command looking up `souls.get(soul_id)` |

