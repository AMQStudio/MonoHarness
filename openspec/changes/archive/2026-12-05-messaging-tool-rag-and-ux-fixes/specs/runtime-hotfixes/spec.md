# Spec Delta

## ADDED Requirements

### Requirement: Capability-Aware Action Routing and Strict TUI Capability Rejection
`BodyRouter::dispatch_action` SHALL route an action to a body owning the target place only if that body declares `action.capability_id`, and otherwise route to a unique connected body declaring `action.capability_id` (rewriting `places` to that body's capability place) or settle as `Refused` (`ERR_CAPABILITY_NOT_SUPPORTED`). The TUI Waist-2 body (`handle_tui_waist2_line`) SHALL refuse any capability other than `chat.speak` and `approval.prompt` instead of returning `Done`.

#### Scenario: Tool capability invoked with conversation place routes to capability plugin
- **WHEN** `body-tui` owns `cli:terminal` (`chat.speak`) and `plugin-web-search` owns `cap:web-search` (`web.search`), and an action invokes `web.search` with `places: ["cli:terminal"]`
- **THEN** `BodyRouter::dispatch_action` routes `web.search` to `plugin-web-search` with `places: ["cap:web-search"]` rather than `body-tui`.

#### Scenario: TUI body refuses unknown capability
- **WHEN** `handle_tui_waist2_line` receives `action/execute` for `web.search`
- **THEN** it returns `ReceiptOutcome::Refused` with `ERR_UNSUPPORTED_CAPABILITY` instead of `Done`.

### Requirement: Tool Descriptions Expose Input Payload Schemas and Receipts Preserve Detail
Built-in capability plugins (`web-search`, `workspace`, `pdf-reader`, `soul-tuning`) and messaging bodies SHALL include compact JSON input payload schemas in their `CapabilityDescriptor.description`. Core SHALL persist `Receipt.reason_code` and `Receipt.detail` in `EventKind::Receipt` payloads and `recent_receipt_cues`, and SHALL wake follow-up reasoning on non-communicative tool receipts (bounded by chain brakes) so the model receives tool outputs or refusal reasons.

#### Scenario: Refused web.search receipt preserves reason and detail
- **WHEN** `web.search` returns `ReceiptOutcome::Refused` with `reason_code: "ERR_INVALID_PAYLOAD"` and `detail: "missing field 'query'"`
- **THEN** Core records the detail in the `Receipt` event payload and `recent_receipt_cues` and wakes follow-up reasoning for the originating conversation place.

### Requirement: External Chat Channels Receive User-Visible Fallbacks on Failure
When a turn targeting an external messaging place ends in `EventKind::Failure` or refuses `chat.speak` at the action door without delivering a reply, the Gateway SHALL send a concise fallback message via `chat.speak` so chat users never experience silent failures.

#### Scenario: Model HTTP 503 failure delivers fallback notice to WhatsApp user
- **WHEN** a WhatsApp turn fails with `EventKind::Failure` (`HTTP 503`)
- **THEN** the Gateway sends a concise temporary-error notice to that WhatsApp place via `chat.speak`.

### Requirement: Daemon Startup Defers Idle Sleep Consolidation
When `GatewayRuntime` boots over an existing store with overdue `sleep_due`, it SHALL defer the idle sleep `Tick` until `startup_at + sleep_idle_ms` while continuing to fire wait and expectation timers immediately.

#### Scenario: Restarted daemon does not immediately run Consolidate at boot
- **WHEN** `GatewayRuntime` restarts over a store whose `last_global_activity_ms` is older than `sleep_idle_ms` with `>= sleep_min_episodes` unconsolidated episodes
- **THEN** no `Consolidate` or `Classify` model call is triggered immediately on startup.
