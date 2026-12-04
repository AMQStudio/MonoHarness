# Proposal

## Why

End-to-end live QA across WhatsApp, TUI, and CLI batch exposed a cluster of critical reliability, security, and UX failures:

1. **Permanent reply muting (`chat.speak not disclosed`) & internal `approval.prompt` leakage:** `ToolRagIndex::to_core_catalog` marks `chat.speak` with `is_static_core: true` but `owner_signed: false`, while Core's `select_tools_for_context_with_ucb` requires `is_static_core && owner_signed` to enter static core. Once multiple plugins are connected, `chat.speak` is crowded out of top-8 dynamic capabilities and refused at the action door, permanently muting the bot; meanwhile gateway-internal `approval.prompt` is disclosed to the model and chosen as a broken reply channel in the TUI.
2. **Tool disclosure ignores RBAC:** Non-owner callers (e.g. `member`) are disclosed owner-only and denied tools (`soul_tuning.set_mode`, `workspace.write/edit`), leaking tool surface and allowing attacker-chosen keywords to crowd out permitted tools.
3. **`/whoami` contradicts `guest_access = false` & silent failures across chat channels:** `agent_converse_permitted` returns `true` when `guest_access == false` and the sender is unregistered, making `/whoami` report `"use the agent: yes"` before the inbound door silently refuses messages with `unknown_audience`. More broadly, provider failures (HTTP 503), refused replies, and blocked guests produce total silence in external chat channels.
4. **No native typing indicator while thinking & read receipts off by default:** `working_cue` (1 s) only notifies local TUI/CLI subscribers and is never dispatched as `chat.typing` to connected messaging adapters; WhatsApp defaults `auto_mark_read = false`.
5. **Place-only action routing, TUI fake `Done` ack, missing payload schemas, and dropped receipt details:** Calling `web.search` with `places: ["cli:terminal"]` routes to `body-tui`, which silently returns `ReceiptOutcome::Done` for any capability. Calling `web.search` with `places: ["cap:web-search"]` fails on payload shape because capability descriptions omit expected JSON schemas, and Core drops `receipt.reason_code` / `receipt.detail` and never wakes reasoning for non-communicative tool receipts.
6. **CLI batch boot-event race, raw JSON envelopes, startup sleep consolidation, clock skew, and identity docs mismatch:** `inspect_turn_events` exits early on unrelated boot `DecisionOutcome::Processed` events; adapter JSON envelopes (`{"type":"text","message_id":...,"text":...}`) are rendered verbatim to the model; restarting `monoagens serve` on an idle store immediately triggers sleep `Consolidate` + `Classify` calls; platform timestamps mix with skewed local clocks; and `docs/messaging-bodies.md` §2 contradicts the OpenSpec guest identity contract.

## What Changes

- **Tool-RAG Pinning, Internal Capability Exclusion & Context-Door RBAC Filtering**:
  - Merge `places` across multi-body capability registrations in `ToolRagIndex::to_core_catalog` and `CoreState::register_capability_item`, mark `chat.speak` as pinned static core (`is_static_core: true, owner_signed: true`, and also pin `chat.speak` in Core when `pre_queue_service` is absent), and exclude gateway-internal `approval.prompt` from LLM tool disclosure.
  - Enforce RBAC and Absolute Line 1 (`identity_changing` for non-owners) filtering in `Valve::pass1_context` on `plan.sections.static_core_caps`, `plan.sections.dynamic_caps`, and `plan.sections.procedures`, backfilling permitted capabilities when denied tools are stripped, and synchronize Core's `active_wake_snapshots.disclosed_capabilities` after `doors.context(&mut plan)`.
- **Accurate `/whoami`, Guest & Failure User-Visible Fallbacks**:
  - Fix `whoami` / `agent_converse_permitted` so unregistered senders when `guest_access = false` report `"no (guest access disabled)"` instead of `"yes"`.
  - Send concise, rate-limited, non-looping fallback notices via `BodyRouter::spawn_direct_reply` on external messaging adapters when a turn ends in `EventKind::Failure`, when `chat.speak` is refused at the action door with no delivered reply, or when an unregistered DM sender is refused by the inbound door (`unknown_audience` / `agent_not_permitted`).
- **Native `working_cue` -> `chat.typing` Dispatch & WhatsApp Read Receipts**:
  - Subscribe a gateway cue-forwarding task to `CueRecorder` that dispatches generic `chat.typing` (`{"state":"composing","action":"typing"}`) on `WorkingCue` and `ProgressNote` to any adapter declaring `chat.typing` for that place, and ignores `paused` cleanly in `body-telegram`.
  - Default `auto_mark_read = true` in `plugins/whatsapp/src/config.rs` so WhatsApp shows blue ticks on processed messages.
- **Capability-Aware Action Routing, Strict TUI Capability Check, Tool Schemas & Receipt Follow-Up**:
  - Update `BodyRouter::dispatch_action` to prefer a body owning the target place that declares `action.capability_id`, and fall back to a unique connected capability provider (rewriting `params.places` to its declared capability place) instead of misrouting tool calls to chat bodies; refuse cleanly with `ERR_CAPABILITY_NOT_SUPPORTED` when unsupported.
  - Update `handle_tui_waist2_line` (`crates/tui/src/client.rs`) to return `ReceiptOutcome::Refused` (`ERR_UNSUPPORTED_CAPABILITY`) for any capability other than `chat.speak` and `approval.prompt`.
  - Include compact JSON payload schemas in capability `description` strings for built-in capability plugins (`web-search`, `workspace`, `pdf-reader`, `soul-tuning`) and messaging bodies (`whatsapp`, `telegram`).
  - Persist `receipt.reason_code` and `receipt.detail` into `EventKind::Receipt.payload` and `recent_receipt_cues` in Core, and wake follow-up reasoning on non-communicative tool receipts (bounded by chain brakes) so the model receives tool outputs or refusal diagnostics and answers the user.
- **CLI Batch Race, Envelope Rendering, Startup Sleep Deferral, Timestamps & Docs**:
  - Fix `inspect_turn_events` in `crates/cli/src/commands/chat.rs` so `SilentProcessed` requires a `Thought` event (or percept-matched terminal decision), eliminating premature exit from boot `BodyState` events.
  - Unwrap simple messaging-adapter JSON text envelopes (`{"type":"text",...,"text":"..."}`) cleanly in `crates/reason/src/render.rs` when rendering percepts to the model.
  - Defer idle sleep `Tick` scheduling in `GatewayRuntime` until `startup_at + sleep_idle_ms` (without delaying open waits or due expectations) so restarts do not immediately burn tokens on `Consolidate` + `Classify`.
  - Normalize skewed live adapter percept timestamps in `BodyRouter::handle_percept_emit` when platform clocks drift from the gateway clock beyond a tolerance, preserving monotonic event ordering.
  - Update `docs/messaging-bodies.md` §2 to accurately reflect the OpenSpec guest identity contract (`guest-access` + `people-editor`) alongside `monoagens link resolve` `per_<hex>` derivation.

## Capabilities

### New Capabilities

_(none — all changes extend or fix existing documented capabilities)_

### Modified Capabilities

- `guest-dm-converse`: Guarantee `chat.speak` is pinned as static core across multi-body catalogs and without `PreQueueService`, exclude internal `approval.prompt` from model tool disclosure, and filter disclosed capabilities by RBAC/Line-1 in the Valve context door.
- `guest-access`: Make `/whoami` accurately reflect `guest_access = false`, and deliver a concise user-visible notice when a guest DM is refused at the inbound door.
- `messaging-bodies-telegram-whatsapp`: Dispatch `working_cue` / `progress_note` to adapters declaring `chat.typing`, default WhatsApp `auto_mark_read = true`, unwrap text envelopes in prompt rendering, normalize skewed adapter timestamps, and align `docs/messaging-bodies.md` §2.
- `runtime-hotfixes`: Add capability-aware routing in `BodyRouter::dispatch_action`, refuse unsupported capabilities in `body-tui`, embed payload schemas in plugin capability descriptions, preserve receipt `reason_code`/`detail` with non-communicative tool follow-up wakes, deliver user-visible chat fallbacks on turn/action failures, and defer startup idle sleep consolidation.
- `cli-interactive-chat`: Fix the boot-event race in `inspect_turn_events` so batch mode never exits early on unrelated `DecisionOutcome::Processed` events.

## Impact

- **`crates/core`**: `context.rs`, `state/mod.rs`, `turn/context_emit.rs`, `turn/step.rs`, `lib.rs`
- **`crates/valve`**: `valve.rs`, `rbac.rs`
- **`crates/reason`**: `render.rs`
- **`crates/gateway`**: `prequeue.rs`, `waist2.rs`, `runtime.rs`, `percept_commands.rs`
- **`crates/tui`**: `client.rs`
- **`crates/cli`**: `commands/chat.rs`
- **`plugins/`**: `whatsapp`, `telegram`, `web-search`, `workspace`, `pdf-reader`, `soul-tuning`
- **`docs/`**: `messaging-bodies.md`
