# Spec Delta

## ADDED Requirements

### Requirement: Transient Model Errors Retry With Exponential Backoff and Jitter Across All Dialects
Both the OpenAI-compatible provider (`openai_chat`) and the Gemini native provider (`generate_content_api`) SHALL retry transient failures (`HTTP 408`, `HTTP 429`, `HTTP 500..=599`, and pre-stream transport errors) up to a configurable `max_retries` (default `>= 2` in gateway production runtime) using exponential backoff with jitter, honoring `Retry-After` headers and remaining `model_timeout_ms`. Non-transient client errors (`HTTP 400`, `401`, `403`, `404`, `422`) SHALL NOT be retried.

#### Scenario: One-shot HTTP 503 or 429 recovers on retry
- **WHEN** the upstream model endpoint returns `HTTP 503` or `HTTP 429` once and succeeds on the next request
- **THEN** the provider waits a jittered backoff delay, retries automatically, and returns a successful response without emitting a user-visible failure notice

#### Scenario: HTTP 400 fails immediately without retry
- **WHEN** the upstream model endpoint returns `HTTP 400`
- **THEN** the provider issues exactly 1 HTTP request and returns an `InvalidOutput` / client error immediately

### Requirement: Per-Place Burst Serialization Prevents Parallel Wakes
When a new percept arrives for a `place` that already has an active in-flight wake, the runtime SHALL record the percept immediately (record-first) and serialize or coalesce follow-up wakes for that `place` rather than launching parallel model calls for the same conversation.

#### Scenario: Rapid 3-message burst does not spawn 3 concurrent wakes
- **WHEN** 3 messages arrive for the same DM `place` within 2 seconds while the first wake is still waiting on the model
- **THEN** all 3 percepts are recorded in order, no parallel wake runs concurrently for that `place`, and at most one follow-up wake runs after the first finishes with all pending messages visible in context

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
