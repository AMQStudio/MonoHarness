# Spec Delta

## ADDED Requirements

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
