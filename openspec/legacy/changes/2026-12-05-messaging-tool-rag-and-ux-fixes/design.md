# Design

## Architectural Alignment

All fixes strictly uphold `ARCHITECTURE.md` invariants:
- **Core remains generic and RBAC-agnostic**: Core never inspects roles, persons, or platforms. Policy filtering of disclosed tools happens in the **Valve Context Door** (`Valve::pass1_context`), and Core synchronizes its `WakeSnapshotRecord.disclosed_capabilities` with the filtered `ContextPlan` returned by `doors.context`.
- **Gateway remains platform-agnostic**: `working_cue -> chat.typing` dispatches a single generic JSON payload `{"state":"composing","action":"typing"}` only to connected bodies that declare `"chat.typing"`. Capability-aware action routing uses only `BodyConnection::capabilities()` and `CapabilityDescriptor::places`.
- **Protocol skin stays unchanged**: No new fields are added to Waist-2 protocol structs; tool payload schemas are communicated via `CapabilityDescriptor.description` and receipt details via existing `Receipt.reason_code` / `Receipt.detail` stored into `EventRecord.payload`.
- **Nothing fails silently**: Inbound guest refusals, turn `Failure` events, and refused `chat.speak` actions emit rate-limited, user-visible fallback notices on external messaging places without triggering loops or LLM calls.

## Key Design Decisions

### 1. Tool-RAG Pinning, Multi-Body Merging & Internal Capability Exclusion
- `ToolRagIndex::to_core_catalog` merges descriptors with the same `CapabilityId` (unioning and deduplicating `places`, OR-ing flags, keeping non-empty descriptions), marks `chat.speak` with `is_static_core: true` and `owner_signed: true`, and excludes `"approval.prompt"`.
- `CoreState::register_capability_item` and `EventKind::BodyState` projection merge `places` when multiple bodies advertise the same `CapabilityId` instead of overwriting earlier bodies' places.
- `select_tools_for_context_with_ucb` excludes `"approval.prompt"` and pins active `"chat.speak"` into `static_core` even when `PreQueueService` is disabled (`embed.backend = none`).

### 2. Context-Door RBAC Tool Disclosure Filtering
- In `Valve::pass1_context`, when `ValveMode != Off` and `plan.sections.trigger` identifies a non-owner triggering actor (`origin_actor`):
  - Remove any capability from `static_core_caps` and `dynamic_caps` if `cap.flags.identity_changing` (Line 1) or if active RBAC evaluates `RbacDecision::Deny` for `(caller, place, cap.id)`.
  - Remove any `procedures` whose `required_cap_ids` include a denied capability.
  - If denied capabilities were removed from `dynamic_caps`, backfill permitted non-internal capabilities from `self.snapshot.capabilities` (preferring those covering `plan.place`) up to the prior dynamic count so attacker-chosen keywords cannot crowd out legitimate tools.
  - Refresh `plan.static_prefix_digest`.
- In `run_context_door_and_emit` (`crates/core/src/turn/context_emit.rs`), recompute `active_wake_snapshots[trigger_id].disclosed_capabilities` from `plan.sections.static_core_caps` and `plan.sections.dynamic_caps` after `doors.context(&mut plan)` returns.

### 3. Accurate `/whoami` & User-Visible Failure / Guest Fallbacks
- `agent_converse_permitted` returns `false` when `!registered && !guest_access` (matching the inbound door's `unknown_audience` gate), and `whoami` displays `no (guest access disabled)` vs `no (agent.converse not granted)`.
- In `run_core_owner_task`, after each `core.step` appends `new_events`, a lightweight helper inspects `new_events` for:
  1. `EventKind::Failure` on a place owned by an external messaging body (a body declaring `chat.speak`, excluding local `cli:*` / `tui:*` places that already render errors natively),
  2. `EventKind::DoorVerdict { door: DoorKind::Action, verdict }` refusing `chat.speak` when no `chat.speak` was dispatched in `effects`,
  3. `EventKind::DoorVerdict { door: DoorKind::Inbound, verdict }` with `refuse: unknown_audience` or `refuse: agent_not_permitted` on a DM place (`!place.contains(":group:")`).
  When triggered, Gateway dispatches a concise fallback reply via `BodyRouter::spawn_direct_reply`, guarded by a bounded per-place cooldown for repeated inbound guest denials to prevent reply-flooding.

### 4. `working_cue` -> `chat.typing` Forwarding & WhatsApp Read Receipts
- `BodyRouter::spawn_typing_cue(place, composing)` looks up the body owning `place`; if that body declares `"chat.typing"`, it dispatches `ActionExecuteParams` with `{"state":"composing","action":"typing"}` (or `{"state":"paused"}` on stop).
- `GatewayRuntime::start` spawns a cue-forwarding task subscribed to `CueRecorder` (aborted cleanly on shutdown) that forwards `WorkingCue` and `ProgressNote` events with `place: Some(p)` to `router.spawn_typing_cue(p, true)`.
- `body-telegram::execute_typing` treats `{"state":"paused"}` as an immediate `Done` no-op (Telegram has no pause action; typing auto-expires).
- `plugins/whatsapp/src/config.rs` changes the default `auto_mark_read` from `false` to `true`.

### 5. Capability-Aware Action Routing, Strict TUI Body, Schemas & Receipt Follow-Up
- `BodyRouter::dispatch_action` resolves the target body in priority order:
  1. Body owning `primary_place` if it declares `action.capability_id`.
  2. Body owning any other place in `action.places` if it declares `action.capability_id`.
  3. Unique connected body declaring `action.capability_id`, rewriting `ActionExecuteParams.places` to that body's declared place(s) for that capability.
  4. Otherwise settle immediately with `ReceiptOutcome::Refused` (`ERR_CAPABILITY_NOT_SUPPORTED` / `ERR_UNKNOWN_PLACE`) listing valid places if any.
- `handle_tui_waist2_line` (`crates/tui/src/client.rs`) returns `ReceiptOutcome::Refused` (`ERR_UNSUPPORTED_CAPABILITY`) for any capability other than `chat.speak` and `approval.prompt`.
- Built-in plugins (`web-search`, `workspace`, `pdf-reader`, `soul-tuning`, `whatsapp`, `telegram`) include compact JSON payload schemas directly in `CapabilityDescriptor.description`.
- In `Core::execute_turn` (`Input::Receipt`), non-empty `receipt.reason_code` / `receipt.detail` is persisted into `EventRecord.payload` (capped at 4096 bytes) and reflected in `recent_receipt_cues` (capped at 240 chars). When a non-communicative tool action (`!flags.communicative`) settles without a linked expectation wake, Core resolves the originating conversation place from the causing thought/percept and triggers a follow-up reasoning wake (governed by normal context door & chain brakes) with the receipt in context so the model can deliver results or recover from an invalid-payload refusal.

### 6. CLI Batch Race, Envelope Rendering, Startup Sleep Deferral, Timestamps & Docs
- `inspect_turn_events` in `crates/cli/src/commands/chat.rs` only returns `TurnPollOutcome::SilentProcessed` when `EventKind::Thought` was recorded in `slice` alongside `DecisionOutcome::Processed` (or when a `Decision` targets the submitted percept directly as `Silent`/`DoorBlocked`/`Withheld`), preventing boot `BodyState` `Processed` events from causing premature exit.
- `crates/reason/src/render.rs` unwraps plain messaging-adapter JSON text envelopes (`{"type":"text",...,"text":"..."}`) into readable text (with optional quoted reply line) while preserving structured JSON for non-text events (`media`, `poll_vote`, `reaction`, etc.).
- `run_core_owner_task` records `startup_at = ctx.clock.now()` and defers pure sleep `next_due` ticks until `startup_at + sleep_idle_ms` while keeping wait and expectation timers immediate.
- `BodyRouter::handle_percept_emit` clamps/normalizes live adapter percept timestamps that deviate from `self.clock.now()` by more than `2_000 ms` (preventing WSL/platform clock skew from inverting event timestamps), while keeping deterministic virtual-clock tests passing when timestamps are aligned.
- `docs/messaging-bodies.md` §2 is updated to match `openspec/specs/guest-access` and `openspec/specs/people-editor`.
