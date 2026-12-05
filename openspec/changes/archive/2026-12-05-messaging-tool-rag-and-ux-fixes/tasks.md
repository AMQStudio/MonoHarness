# Tasks

## 1. Tool-RAG Pinning, Internal Capability Exclusion & RBAC Disclosure Filtering

- [x] 1.1 Merge multi-body `CapabilityDescriptor` places in `ToolRagIndex::to_core_catalog` (`crates/gateway/src/prequeue.rs`) and `CoreState::register_capability_item` / `BodyState` projection (`crates/core/src/state/mod.rs`), mark `chat.speak` with `is_static_core: true` and `owner_signed: true`, and exclude `"approval.prompt"` from LLM tool disclosure in both `prequeue.rs` and `crates/core/src/context.rs` (`select_tools_for_context_with_ucb`, which also pins active `chat.speak` without `PreQueueService`).
- [x] 1.2 Enforce RBAC and Line-1 (`identity_changing` for non-owners) capability filtering and permitted backfill in `Valve::pass1_context` (`crates/valve/src/valve.rs`), and synchronize `active_wake_snapshots.disclosed_capabilities` in `crates/core/src/turn/context_emit.rs` after `doors.context(&mut plan)`.

## 2. `/whoami`, Guest & Failure Fallbacks, Typing Cues & WhatsApp Read Receipts

- [x] 2.1 Fix `agent_converse_permitted` (`crates/valve/src/rbac.rs`) and `whoami` (`crates/gateway/src/percept_commands.rs`) so unregistered senders report `use the agent: no` when `guest_access = false`.
- [x] 2.2 Add rate-limited user-visible fallback notices in `crates/gateway/src/runtime.rs` + `crates/gateway/src/waist2.rs` for external messaging places when an inbound guest DM is refused (`unknown_audience` / `agent_not_permitted`), a turn records `EventKind::Failure`, or `chat.speak` is refused at the action door without a delivered reply.
- [x] 2.3 Forward `WorkingCue` and `ProgressNote` events from `CueRecorder` to connected adapters declaring `chat.typing` via `BodyRouter::spawn_typing_cue` (`crates/gateway/src/waist2.rs`, `crates/gateway/src/runtime.rs`), make `body-telegram` treat `{"state":"paused"}` as a clean no-op, and default `auto_mark_read = true` in `plugins/whatsapp/src/config.rs`.

## 3. Capability-Aware Action Routing, Strict TUI Body, Schemas & Receipt Follow-Up

- [x] 3.1 Update `BodyRouter::dispatch_action` (`crates/gateway/src/waist2.rs`) to verify the target body declares `action.capability_id` and fall back to a unique connected capability provider (rewriting `places` to its declared capability place), and update `handle_tui_waist2_line` (`crates/tui/src/client.rs`) to return `ReceiptOutcome::Refused` (`ERR_UNSUPPORTED_CAPABILITY`) for unsupported capabilities.
- [x] 3.2 Add compact JSON payload schemas to `CapabilityDescriptor.description` in `plugins/web-search`, `plugins/workspace`, `plugins/pdf-reader`, `plugins/soul-tuning`, `plugins/whatsapp`, and `plugins/telegram`.
- [x] 3.3 Persist `Receipt.reason_code` and `Receipt.detail` in `EventKind::Receipt` payloads and `recent_receipt_cues` (`crates/core/src/turn/step.rs`, `crates/core/src/state/mod.rs`), and wake follow-up reasoning for non-communicative tool receipts at the originating conversation place.

## 4. CLI Batch Race, Envelope Unwrapping, Startup Sleep Deferral, Timestamps & Docs

- [x] 4.1 Fix `inspect_turn_events` in `crates/cli/src/commands/chat.rs` so unrelated boot `DecisionOutcome::Processed` events cannot trigger premature `SilentProcessed` exit.
- [x] 4.2 Unwrap plain messaging-adapter JSON text envelopes (`{"type":"text",...,"text":"..."}`) cleanly in `crates/reason/src/render.rs`.
- [x] 4.3 Defer overdue idle sleep consolidation in `GatewayRuntime` (`crates/gateway/src/runtime.rs`, `crates/core/src/lib.rs`) until `startup_at + sleep_idle_ms` without delaying wait or expectation timers.
- [x] 4.4 Normalize skewed live adapter percept timestamps in `BodyRouter::handle_percept_emit` (`crates/gateway/src/waist2.rs`) and align `docs/messaging-bodies.md` §2 with the OpenSpec guest identity contract.

## 5. Live Retest Regressions (QA round 3)

- [x] 5.1 Redirect communicative acts whose places never hosted a conversation (e.g. adapter system places such as `wa:system`) to the wake's conversation place in `crates/core/src/turn/step.rs`, so replies are never swallowed by adapter system probes.
- [x] 5.2 Carry the conversation place into model-wait lifecycle cues (`crates/gateway/src/provider.rs`) so `working_cue` -> `chat.typing` fires while the model is thinking.
- [x] 5.3 Never serve `body/discover` or `body/heartbeat` from the persisted idempotency cache in `plugins/kit/src/runtime.rs`, so upgraded plugin capability descriptors propagate after restart.
- [x] 5.4 Send WhatsApp 1:1 read receipts without the group-only `participant` sender and log `mark_read` failures instead of discarding them (`plugins/whatsapp/src/main.rs`), and stamp ingested receipts with the Core input time when the body-reported timestamp is missing (0) or in the future (`crates/core/src/turn/step.rs`).
- [x] 5.5 Add `Doors::observe_item_audiences` (default no-op; implemented by `Valve` and forwarded by `DoorsAdapter`, `ValveDoorController`, `TuiDoorController`, `CliInteractiveDoorController`) and call it from `run_context_door_and_emit` with the logged audiences of every plan item, so events appended earlier in the same Core step (the tool receipt triggering a follow-up wake) are not stripped by Valve Line-2 as unknown-audience items and stay citable under `citation_lock`. Record receipts of non-communicative tool actions at the originating thought's conversation place (same audience), and stop Core/Valve gate refusals (actor `core`) from degrading capability health in the self-card (`crates/core/src/ports.rs`, `crates/core/src/turn/context_emit.rs`, `crates/core/src/turn/step.rs`, `crates/core/src/state/mod.rs`, `crates/valve/src/valve.rs`, `crates/gateway/src/seams.rs`, `crates/tui/src/runtime.rs`, `crates/cli/src/commands/chat.rs`).
- [x] 5.6 Scope gateway-generated direct-reply (`cmd-<nonce>-<n>`), typing-cue (`typing-<nonce>-<n>`), and shutdown (`shutdown-<nonce>-<body_id>`) action IDs and idempotency keys with a per-`BodyRouter` random 64-bit hex run nonce and per-instance sequence counters (`crates/gateway/src/waist2.rs`), preventing collisions with persisted plugin-kit idempotency caches (`waist2_body_state.json`) across `monoagens serve` restarts.

## 6. Verification

- [x] 6.1 Add unit and integration tests covering every fix across `core`, `valve`, `reason`, `gateway`, `tui`, `cli`, and `plugins/whatsapp`.
- [x] 6.2 Run `openspec validate messaging-tool-rag-and-ux-fixes --strict`, `cargo clippy --workspace -- -D warnings`, workspace tests, and standalone `plugins/whatsapp` tests.
