# model-provider-catalog Specification

## Purpose

Defines the embedded 27-provider model catalog, per-provider key resolution, OpenAI/Anthropic/Gemini wire dialects, bounded model discovery caching, full reasoning effort metadata, and per-model UI preferences.

## Requirements

### Requirement: Data-Driven Provider Catalog
MonoHarness SHALL ship its model providers as an embedded data catalog where each entry gives id, label, wire dialect, base URL, API-key environment names, keyless flag and discovery mode, covering the 27 providers in `design.md` D6 plus a `custom` entry.

#### Scenario: Catalog lists the D6 providers
- **WHEN** the catalog is loaded in a test
- **THEN** it contains every provider id in the D6 table, each with a dialect and a base URL (except `custom`).

### Requirement: Per-Provider Keys with Fixed Lookup Order
MonoHarness SHALL resolve a provider's key from `secrets.toml [providers.<id>]`, then the catalog's environment names, then the legacy `model_api_key`, and SHALL never write a key to the log.

#### Scenario: Lookup order
- **WHEN** `secrets.toml` has a key for `groq` and `GROQ_API_KEY` is also set to a different value
- **THEN** the `secrets.toml` key is used.

### Requirement: Legacy Configuration Keeps Working
A configuration with `provider = "openai_compatible"` and `secrets.toml` entries `model_endpoint` and `model_api_key` SHALL boot with the same endpoint and key as before this change.

#### Scenario: Legacy config boots
- **WHEN** the gateway boots from a legacy configuration in a test
- **THEN** the provider's chat URL and Authorization header equal the pre-change values.

### Requirement: Keyless Local Providers
A catalog entry marked keyless SHALL send chat requests without an Authorization header.

#### Scenario: Ollama without a key
- **WHEN** the user selects `ollama` with no key and a turn is sent to the fake provider server on its port override
- **THEN** the request path is `/v1/chat/completions` and the request has no Authorization header.

### Requirement: Parameterised OpenAI Chat Dialect
The `openai_chat` dialect SHALL take its base URL, headers and output-limit parameter name (`max_tokens` or `max_completion_tokens`) from the catalog entry and the user's overrides.

#### Scenario: Base URL override
- **WHEN** `[model.provider_options] base_url` is set for `openrouter`
- **THEN** chat requests go to `{base_url}/chat/completions`.

### Requirement: Native Anthropic Messages Dialect
The `anthropic_messages` dialect SHALL send `POST {base}/messages` with `x-api-key` and `anthropic-version: 2023-06-01`, a top-level system prompt and a required `max_tokens`, and SHALL map response text and `input_tokens`/`output_tokens` into the same model result as the OpenAI dialect.

#### Scenario: Same decoded output across dialects
- **WHEN** equivalent scripted response bodies are decoded through each dialect's response mapping
- **THEN** both yield the same model output and the same token usage.

### Requirement: Model Discovery with Cache
For providers with discovery MonoHarness SHALL list models (`GET {base}/models`, Anthropic's models endpoint, or Gemini's native list with the `models/` prefix removed) within a 10 s timeout, cache the result per provider with its fetch time, return the cache immediately and refresh in the background.

#### Scenario: Gemini prefix stripped
- **WHEN** the fake server returns Gemini-style ids `models/gemini-x`
- **THEN** discovery returns `gemini-x`.

#### Scenario: Discovery fails offline
- **WHEN** a refresh fails and a cached list exists
- **THEN** the cached list is returned with its age, the log has a `discovery` error for that provider, and an error toast points to `/log`.

### Requirement: Live Provider Rebuild
Changing provider, model, key or base URL through `config.apply` SHALL rebuild the main and titler providers in the running gateway without a restart.

#### Scenario: Switch model without restart
- **WHEN** `config.apply` changes `[model].model` while the TUI is running against the fake provider
- **THEN** the next turn's request body carries the new model id.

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

### Requirement: Provider enable/managed state and empty-cache auto-discovery
Providers SHALL expose `enabled`, `managed`, and `display_name` plus `POST /api/providers/{id}/toggle`; mutations (`PUT`, `DELETE`, `secret`, `toggle`) on `managed = true` providers SHALL fail with `403 { code: "provider_managed" }`. When `GET /api/providers` or `GET /api/models` sees an enabled/configured/current provider with `fetched_at_ms == 0` and empty models, Gateway SHALL run a `2000 ms` bounded `models_discover(id, true)` refresh (continuing in background on timeout).

#### Scenario: Managed provider is locked and empty cache auto-discovers
- **WHEN** a client toggles or deletes a `managed = true` provider, and lists an enabled provider with `fetched_at_ms == 0`
- **THEN** the managed mutation returns `403 provider_managed` and `GET /api/providers` performs bounded auto-discovery instead of returning stale `0` models

### Requirement: Per-model selector visibility and default reasoning effort preferences
`[models.preferences."<provider>/<model_id>"]` SHALL persist `enabled_in_selector` and `default_effort` via `GET` and `PUT /api/models/preferences`, and Gateway SHALL merge those preferences onto entries returned by `GET /api/models`. `enrich_models_efforts` (`owner` in `monoharness-gateway`) SHALL preserve full `off`..`max` (`off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`) efforts when reasoning is supported without clamping unadvertised reasoning models.

#### Scenario: Model preferences persist and effort dropdown exposes full reasoning depths
- **WHEN** a client updates `PUT /api/models/preferences` for `"ollama/alpha"` (`enabled_in_selector: false`, `default_effort: "xhigh"`) or queries a reasoning model whose upstream catalog omitted explicit effort levels
- **THEN** `GET /api/models/preferences` and `GET /api/models` return the persisted visibility/effort fields and expose full `off`..`max` reasoning options without clamping `xhigh`/`max`

### Requirement: Provider dapat ditambah dari preset dan model ditemukan otomatis
Gateway SHALL menyediakan preset provider sebagai data, SHALL dapat menemukan model provider lewat endpoint daftar model, dan SHALL menulis provider dan alias yang dipilih ke `models.toml` tanpa mengubah alias yang sudah ada.

#### Scenario: Owner menambah OpenRouter dari preset
- **WHEN** owner memilih preset OpenRouter, memasukkan key, lalu menyalakan satu model hasil discovery
- **THEN** `models.toml` memuat `[providers.openrouter]` dan alias baru, `models.lock` diperbarui, dan picker menampilkan model itu dengan level effort hasil discovery
