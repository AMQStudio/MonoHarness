# runtime-hotfixes Specification

## Purpose

TBD - created by archiving change adapter-and-provider-hotfixes. Update Purpose after archive.

## Requirements

### Requirement: Model Changes Apply Live in a TUI-Hosted Gateway
When the hosting TUI applies a model, provider or purpose change through `config.apply`, the gateway SHALL rebuild the affected providers before the next model request, exactly as `monoagens serve` does.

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
The runtime SHALL record every percept immediately (record-first) and batch rapid same-`(place, audience)` messages chronologically inside `[TRIGGER]` (`coalesced_triggers` + `trigger`) without launching parallel wakes or burying buffered bubbles in `[RECALLED]`. External chat adapter places SHALL apply a configurable sliding pre-wake debounce (`runtime.burst_debounce_ms`, default `2500` ms, capped by `runtime.burst_max_wait_ms`, default `8000` ms), while local CLI/TUI places and `0` fire immediately.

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

#### Scenario: Restarting `monoagens serve` preserves daily token consumption
- **WHEN** `monoagens serve` consumes `N` tokens, restarts on the same UTC day, and handles another turn
- **THEN** the budget tracker starts at `N` (not `0`) and enforces `daily_token_budget` across the restart

### Requirement: Remote Embedder Endpoint Works Without Local Model Path and Pre-Warms
Configuring `[embed]` with `endpoint_url` (or `MONOAGENS_EMBED_ENDPOINT`) SHALL NOT require `embed.model_path` to be set. The local `embeddinggemma2_sidecar.py` helper SHALL perform a warmup inference before printing its ready line so the first user turn does not hit the 15 s cold-start timeout.

#### Scenario: `endpoint_url` alone boots cleanly
- **WHEN** `monoagens.toml` configures `embed.backend = "embeddinggemma2_http"` and `embed.endpoint_url = "http://127.0.0.1:35627/embed"` without `embed.model_path`
- **THEN** gateway startup succeeds without failing on missing `model_path`

### Requirement: Gateway Notices Respect Configured Language and Env Secrets Are Trimmed
Gateway-generated user-visible notices (model failure, guest refusal, budget exhausted) SHALL use the configured soul language (`en` or `id`, defaulting to `en`). Secrets loaded from environment variables SHALL be trimmed of leading/trailing ASCII whitespace including `\r` and `\n`.

#### Scenario: Indonesian soul emits Indonesian failure notice
- **WHEN** `[soul]` sets `language = "id"` and a model call fails after retries
- **THEN** the user-visible notice sent on Telegram/WhatsApp is in Bahasa Indonesia

#### Scenario: CRLF environment API key does not cause HTTP 502
- **WHEN** `GEMINI_API_KEY` or `TELEGRAM_BOT_TOKEN` in the process environment ends with `\r`
- **THEN** MonoAgens trims the trailing `\r` before constructing HTTP headers or bot URLs

### Requirement: Line-2 Context Door Verdict Records Opaque `removed_ids`
When the Line-2 context door strips one or more items from a `ContextPlan`, the recorded `DoorVerdict` event SHALL include the sorted opaque `EventId` list (`removed_ids`) without recording any stripped payload content.

#### Scenario: Stripped private memory leaves an opaque audit trail
- **WHEN** the context door strips `EventId(42)` for failing `VisibleScope`
- **THEN** the `DoorVerdict` event records `removed_ids = [42]` and contains no text from event `42`
