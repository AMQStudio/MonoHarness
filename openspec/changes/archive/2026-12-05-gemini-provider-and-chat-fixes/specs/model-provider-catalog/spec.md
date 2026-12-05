# Spec Delta

## ADDED Requirements

### Requirement: Native GenerateContent API Dialect
The `generate_content_api` dialect SHALL send `POST {base}/models/{model}:generateContent` (and `:streamGenerateContent?alt=sse` when streaming) with `x-goog-api-key`, `system_instruction`, `contents`, and `generationConfig` including `responseJsonSchema` (`anyOf`), and SHALL decode candidates and `usageMetadata` into the shared model result.

#### Scenario: Built-in Gemini catalog entry uses native dialect
- **WHEN** the catalog entry `gemini` is resolved and a turn is sent against a mock Gemini HTTP server
- **THEN** the request targets `POST /v1beta/models/{model}:generateContent` with `x-goog-api-key`, omits `"store"`, sets `generationConfig.responseMimeType` to `"application/json"` with `anyOf`-normalized `responseJsonSchema`, and decodes the candidate text and `usageMetadata` into the same `ModelOutput` and `TokenUsage` as other dialects

#### Scenario: Gemini streaming matches blocking decode
- **WHEN** `invoke_streaming` is called on the `generate_content_api` provider against a mock `:streamGenerateContent?alt=sse` server
- **THEN** text deltas are delivered incrementally to the callback while folding `candidates` and `usageMetadata` into the same `ModelCallSuccess` as a blocking `generateContent` call

#### Scenario: Gemini errors scrub secrets and classify HTTP status
- **WHEN** the Gemini endpoint returns HTTP 401/403, 429, or 5xx (including array-wrapped JSON error bodies)
- **THEN** the returned failure carries the matching `ProviderFailureClass` (`Authentication`, `RateLimit`, or `Server`) and contains zero unredacted API key bytes
