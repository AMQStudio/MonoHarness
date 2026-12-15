# runtime-hotfixes Specification

## Purpose

Defines runtime hardening fixes across live model rebuilds, messaging adapter handshakes and rate-limit retries, burst coalescing, daily token budget persistence, error handling, capability routing, and idle sleep deferral.

## Requirements

### Requirement: Model Changes Apply Live in a TUI-Hosted Gateway
When the hosting TUI applies a model, provider or purpose change through `config.apply`, the gateway SHALL rebuild the affected providers before the next model request, exactly as `monoharness serve` does.

#### Scenario: Switch model in the hosting TUI
- **WHEN** the owner selects another model in `/model` in a TUI that hosts the gateway
- **THEN** the next model request uses the new model id and the log has no "provider rebuild hook not wired" line.

### Requirement: Telegram Body Handshakes Immediately and Honours Rate Limits
The Telegram body SHALL answer `body.discover` before any Telegram network call, and SHALL wait at least the `retry_after` seconds Telegram returns before the next `getUpdates` or `getMe`.

#### Scenario: Rate-limited bot token
- **WHEN** Telegram answers `getUpdates` with 429 and `retry_after = 14`
- **THEN** the next `getUpdates` is sent no sooner than 14 s later and the gateway handshake has already succeeded.

### Requirement: Intentional Plugin Stops Are Not Logged as Crashes
A stop or restart requested by the owner or by `config.apply` SHALL be logged once at info level as stopped, and SHALL NOT produce an error-level "disconnected/crashed" entry.

#### Scenario: Restart from the plugin page
- **WHEN** the owner presses Restart for `whatsapp`
- **THEN** the log has one "stopping" and one "starting" info entry and no error entry for that plugin.

### Requirement: Transient Model Errors Retry With Exponential Backoff and Jitter Across All Dialects
Both the OpenAI-compatible provider (`openai_chat`) and the Gemini native provider (`generate_content_api`) SHALL retry transient failures (`HTTP 408`, `HTTP 429`, `HTTP 500..=599`, and pre-stream transport errors) up to a configurable `max_retries` (default `>= 2` in gateway production runtime) using exponential backoff with jitter, honoring `Retry-After` headers and remaining `model_timeout_ms`. Non-transient client errors (`HTTP 400`, `401`, `403`, `404`, `422`) SHALL NOT be retried.

#### Scenario: One-shot HTTP 503 or 429 recovers on retry
- **WHEN** the upstream model endpoint returns `HTTP 503` or `HTTP 429` once and succeeds on the next request
- **THEN** the provider waits a jittered backoff delay, retries automatically, and returns a successful response without emitting a user-visible failure notice

#### Scenario: HTTP 400 fails immediately without retry
- **WHEN** the upstream model endpoint returns `HTTP 400`
- **THEN** the provider issues exactly 1 HTTP request and returns an `InvalidOutput` / client error immediately

### Requirement: Per-Place Burst Serialization and Multi-Bubble Batching Prevent Parallel Wakes
The runtime SHALL record every percept immediately and batch rapid same-`(place, audience)` messages chronologically in `[TRIGGER]` (`coalesced_triggers` + `trigger`) without parallel wakes. External chat places SHALL apply configurable sliding debounce (`runtime.burst_debounce_ms`, default `2500` ms, capped by `runtime.burst_max_wait_ms`, default `8000` ms), while local CLI/TUI places and `0` fire immediately.

#### Scenario: Rapid 3-bubble chat burst batches into one wake with all 3 bubbles in `[TRIGGER]`
- **WHEN** 3 messages arrive for the same external DM `place` within the sliding `burst_debounce_ms` window while idle
- **THEN** all 3 percepts are recorded immediately in order, a single model call runs once the silence window or `burst_max_wait_ms` cap elapses, and `[TRIGGER]` contains all 3 messages chronologically so all 3 are addressed without stale context

#### Scenario: Messages arriving during an in-flight wake batch into one follow-up wake
- **WHEN** 2 additional messages arrive for the same `(place, audience)` while an earlier wake is still waiting on the model
- **THEN** both percepts are recorded immediately, no parallel wake runs concurrently, and once the first wake settles a single follow-up wake runs with both buffered messages rendered chronologically inside `[TRIGGER]`

#### Scenario: Local CLI places and different places or audiences never debounce or coalesce together
- **WHEN** a percept arrives on a local `cli:` place or concurrent percepts arrive on distinct places or audiences
- **THEN** local places fire with `0 ms` debounce delay and distinct places or audiences run independently without cross-batching

### Requirement: Receipt Delivery Never Fails Silently and Plugin Idempotency Cache Is Bounded
Gateway Waist-2 receipt and body-state submission SHALL NOT discard queue submission errors with `let _ =`. The plugin kit persisted idempotency cache (`waist2_body_state.json`) SHALL enforce bounded size and TTL eviction and log persistence failures.

#### Scenario: Persisted idempotency cache stays bounded over long uptime
- **WHEN** a plugin processes more than `max_entries` unique `idempotency_key` actions
- **THEN** expired and oldest entries are evicted so `waist2_body_state.json` remains bounded in size while recent keys remain idempotent across restarts

### Requirement: Daily Token Budget Persists Across Process Restarts and Meters All Calls
`DailyBudgetTracker` SHALL initialize its current-day consumption from persisted store usage events on startup rather than resetting to zero per process, and usage accounting SHALL include failed schema-repair attempts and auxiliary classification/title calls.

#### Scenario: Restarting `monoharness serve` preserves daily token consumption
- **WHEN** `monoharness serve` consumes `N` tokens, restarts on the same UTC day, and handles another turn
- **THEN** the budget tracker starts at `N` (not `0`) and enforces `daily_token_budget` across the restart

### Requirement: Remote Embedder Endpoint Works Without Local Model Path and Pre-Warms
Configuring `[embed]` with `endpoint_url` (or `MONOHARNESS_EMBED_ENDPOINT`) SHALL NOT require `embed.model_path` to be set. The local `embeddinggemma2_sidecar.py` helper SHALL perform a warmup inference before printing its ready line so the first user turn does not hit the 15 s cold-start timeout.

#### Scenario: `endpoint_url` alone boots cleanly
- **WHEN** `monoharness.toml` configures `embed.backend = "embeddinggemma2_http"` and `embed.endpoint_url = "http://127.0.0.1:35627/embed"` without `embed.model_path`
- **THEN** gateway startup succeeds without failing on missing `model_path`

### Requirement: Gateway Notices Respect Configured Language and Env Secrets Are Trimmed
Gateway-generated user-visible notices (model failure, guest refusal, budget exhausted) SHALL use the configured soul language (`en` or `id`, defaulting to `en`). Secrets loaded from environment variables SHALL be trimmed of leading/trailing ASCII whitespace including `\r` and `\n`.

#### Scenario: Indonesian soul emits Indonesian failure notice
- **WHEN** `[soul]` sets `language = "id"` and a model call fails after retries
- **THEN** the user-visible notice sent on Telegram/WhatsApp is in Bahasa Indonesia

#### Scenario: CRLF environment API key does not cause HTTP 502
- **WHEN** `GEMINI_API_KEY` or `TELEGRAM_BOT_TOKEN` in the process environment ends with `\r`
- **THEN** MonoHarness trims the trailing `\r` before constructing HTTP headers or bot URLs

### Requirement: Line-2 Context Door Verdict Records Opaque `removed_ids`
When the Line-2 context door strips one or more items from a `ContextPlan`, the recorded `DoorVerdict` event SHALL include the sorted opaque `EventId` list (`removed_ids`) without recording any stripped payload content.

#### Scenario: Stripped private memory leaves an opaque audit trail
- **WHEN** the context door strips `EventId(42)` for failing `VisibleScope`
- **THEN** the `DoorVerdict` event records `removed_ids = [42]` and contains no text from event `42`

### Requirement: Reasoning and Consolidation Calls Retry Once on Schema Validation Failure
When a `Reason` or `Consolidate` model call returns `InvalidOutput` with a `FailedWake` diagnostic (such as an unknown `act` kind or missing required field), the Gateway model executor SHALL issue at most one bounded repair retry carrying the diagnostic before emitting `Input::ModelFailure`.

#### Scenario: Wrong act kind recovers on the single repair retry
- **WHEN** a model initially replies with `{"protocol_version":{"major":1,"minor":0},"acts":[{"act":"chat.speak",...}]}` (`unknown act kind 'chat.speak'`) and replies with valid `act: "act"` JSON on the repair prompt
- **THEN** the Gateway executes two model calls, records both in diagnostics and token budget tracking, and submits `Input::ModelResult` with the repaired acts to Core

#### Scenario: Repeated schema violation emits ModelFailure after one retry
- **WHEN** both the initial call and the single repair retry fail schema validation with `FailedWake`
- **THEN** the Gateway stops after two total attempts and submits `Input::ModelFailure` to Core

### Requirement: Model Failure Events Preserve Causing Place and Provenance
When Core records `Input::ModelFailure` for a non-zero `request_id`, it SHALL resolve the causing event and active wake snapshot to stamp the resulting `EventKind::Failure` record with the actual `place`, `audience`, `origin_actor`, `taint`, and `caused_by` rather than `"unknown"`.

#### Scenario: Model failure during a CLI turn carries cli:terminal place
- **WHEN** a model call triggered by a percept at `PlaceId("cli:terminal")` fails and submits `Input::ModelFailure { request_id, .. }`
- **THEN** the stored `EventKind::Failure` record has `place == "cli:terminal"` and includes `request_id` in `caused_by`

### Requirement: ConfigLoaded Reflects Configured Daily Token Budget
`GatewayConfig::load_core_config` SHALL synchronize `CoreConfig::daily_budget_limit` with `[model].daily_token_budget` so `EventKind::ConfigLoaded` records the configured budget limit rather than the static `100_000.0` default.

#### Scenario: Custom daily_token_budget appears in ConfigLoaded event
- **WHEN** `monoharness.toml` sets `[model].daily_token_budget = 2000000` and the Gateway boots
- **THEN** the recorded `EventKind::ConfigLoaded` event detail has `daily_budget_limit == 2_000_000.0`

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
