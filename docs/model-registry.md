# Model registry (`models.toml`)

One TOML file registers every provider and every model alias. Providers declare their wire
behavior as flags; a model alias is an immutable identity that owns an ordered list of routes
(`provider` + upstream model id). Nothing in the core names a concrete provider: differences
between providers are flag values.

Contract fixtures shared with the TypeScript reader live in
`crates/gateway/tests/fixtures/model-registry/` (`*.toml` + `expected.json`). A starting file is
`models.example.toml`. Status of the runtime cutover is tracked in
`openspec/changes/model-alias-provider-registry/tasks.md`.

## Providers (settings are required)

| Key | Meaning |
|---|---|
| `dialect` | `openai_chat`, `messages_api` or `generate_content_api` |
| `base_url` | Endpoint root |
| `api_key_env` | Name of the env var holding the key (never the key); `keyless = true` for local providers |
| `nested_reasoning` | Send `reasoning.effort` nested instead of flat `reasoning_effort` |
| `response_format` | `false` requests the output schema through the prompt instead of `response_format` |
| `named_tool_choice` | `false` limits `tool_choice` to `auto` / `required` |
| `parallel_tool_calls` | Send `parallel_tool_calls: true` with native tools |
| `retry.max_retries`, `retry.backoff_base_ms`, `retry.honor_x_should_retry`, `retry.honor_retry_after` | Retry policy |
| `output_limit_param`, `omit_output_limit_for_reasoning` | Optional output-limit shaping |
| `enabled` | Optional, default `true`. `false` switches the provider off: it is never routed, requires no key, and aliases served only by disabled providers are hidden from the model picker |

`[defaults.provider]` may supply flags and `retry.*` for providers that omit them; it must be
written explicitly, there are no silent code defaults. `api_key` (a literal key) is rejected.
`enabled` is per-provider only (it is not inherited from `[defaults.provider]`).

## Provider presets

The gateway embeds provider presets as data (`provider_presets.toml` in the gateway crate,
loaded with `include_str!`): 27 presets — the cloud providers of the pre-registry catalog
(OpenAI, Anthropic, Google Gemini, OpenRouter, Groq, Mistral, xAI, DeepSeek, Together,
Fireworks, Cerebras, DeepInfra, NVIDIA NIM, Moonshot, Z.AI, MiniMax, DashScope, Hugging Face,
SambaNova, Novita, OpenCode Go, OpenCode Zen), the keyless local providers (Ollama, LM Studio,
llama.cpp, vLLM) and Palepale. Each preset carries an id, a display name, `dialect`, `base_url`,
`api_key_env` (absent for keyless providers, written as `keyless = true`), the behavior flags
and the retry policy a `[providers.<id>]` table needs; there is no provider-specific code.
Discovery metadata from the old catalog (`discovery`, `key_header`, `extra_headers`,
`discovery_url`, `model_id_prefix`) and setup metadata (`recommended_models`, `local`, `key_url`)
stay preset-only and are not written to the registry.

- `GET /api/providers/presets` lists the presets (`id`, `display_name`, `dialect`, `keyless`,
  `key_url`, `added`).
- `GET /api/setup/detect` lists access that already exists: `{detected: [{id, display_name, source}]}`
  with `source` `saved`, `env` or `local`. Local servers are asked for their models only on the
  loopback address of presets with `local = true`, and only while no model can answer.
- `POST /api/setup/connect` with `{provider_id | base_url, api_key?, model_id?}` tests an account with
  one completion of at most 16 output tokens. Models are tried in the order `recommended_models`,
  then the provider's list, up to four. On success it saves the provider, the key and a model alias,
  selects that alias and returns `{provider, model_id, alias}`. A completion without visible text
  counts as success, because a reasoning model may use the limit for reasoning. On failure it returns
  `422` with `{code, error, models}` and writes nothing. Hosted mode refuses both endpoints.
  Other accounts that have no key any more are turned off (`enabled = false`), because the registry
  does not load with an account in use that has no key. Connecting such an account turns it on again.
- `POST /api/providers` with `{preset_id, api_key?}` writes `[providers.<id>]` from the preset
  into the live `models.toml` (existing content and comments are kept), stores `api_key` in
  `secrets.toml` through the usual key path, re-validates the registry and rebuilds the live
  routes. When the provider already exists or the result is invalid, nothing is written.
- `POST /api/providers` with `{custom: {id, display_name?, dialect, base_url, api_key_env?,
  api_key?, nested_reasoning?, response_format?, named_tool_choice?, parallel_tool_calls?,
  output_limit_param?, omit_output_limit_for_reasoning?}}` adds a user-defined provider through
  the same path. The id must be a slug (`[a-z0-9-]+`) and unique, the dialect one of the three
  registry dialects, and `base_url` must be `https://` (`http://` only for loopback
  `127.0.0.1`/`localhost`/`::1`); an `api_key` requires `api_key_env`. Flag defaults are all
  `false`; without `api_key_env` the provider is written keyless.
- `PATCH /api/providers/<id>` with `{enabled}` writes the flag the same way and rebuilds the
  routes. `GET /api/providers` reports `enabled` per provider.
- `GET /api/providers/<id>/models` lists the models of the account together with the aliases routed
  through that provider. Discovery works for every dialect. It reads thinking levels, output limits,
  the context size and the price when the provider lists them.
- `PATCH /api/providers/<id>/models` with `{model_id, enabled}` enables a model by writing a new
  immutable alias to `models.toml` and updating sibling `models.lock` (preserving existing locked
  fingerprints), or un-retires an existing alias. The new alias keeps the discovered `efforts`,
  `max_output`, `context_window` and `price`. Disabling retires the alias (`retired = true`)
  so `models.lock` stays valid.

**Settings → Providers** lists the connected accounts. Each row has a switch and says how the last call
ended; **Manage** opens the account with a switch per model.

## Discovery and output limits

A model list stays in memory for ten minutes. After a failure the last list stays and the provider
is asked again half a minute later. When a route has no explicit `[model] max_output_tokens`
configured, outgoing requests use the discovered `default_max_output_tokens` (clamped to
`max_output_tokens` when both are reported) or `max_output_tokens` before falling back to
`model.output_limits`. Effort lists are normalized per model family (for example DeepSeek
collapses to `off`/`low`/`high`/`max`).

## Models (settings are optional)

`[models."<alias>"]` with `routes = [{ provider, model, ...overrides }]`. Optional keys:
`display_name`, `family`, `efforts`, `max_output`, `context_window`, `price`, `capabilities`, and the flag overrides
`nested_reasoning`, `response_format`, `named_tool_choice`, `parallel_tool_calls`,
`output_limit_param`. Precedence per field: **route > model > provider**. `dialect`, `base_url`
and `api_key_env` can only be set on a provider (`override_not_allowed`).

`price = { input = 0.5, cached_input = 0.05, output = 2.0 }` is in dollars per million tokens;
`cached_input` is optional. A price under `[model.prices]` in `monoharness.toml` comes first. Without
any price the app shows tokens and says that the price is not known.

A conversation is summarised when a prompt passes 80% of `context_window`, and at 160,000 tokens at the
latest. A model without `context_window` counts as one with 128,000.

An own server starts with the cheapest model that a built-in provider also recommends. Without such a
model, its own order counts.

## Immutable aliases

- An alias matches `[a-z0-9][a-z0-9._-]*` and keeps its meaning forever; a changed meaning is a
  new alias. Retire with `retired = true` + `retired_message`; the entry stays in the file.
- `family` declares the identity. Routes are not identity: re-ordering or re-pointing routes
  (switching provider) never changes an alias.
- Aliases ending in `-latest` need `floating = true`.
- `models.lock` (committed next to the registry) stores a fingerprint of each alias identity.
  `monoharness registry check models.toml` fails when an alias disappears or its identity
  changes, and when the lock lacks an alias (`--write-lock` appends new aliases only).

## Errors (`RegistryError::code`)

`unknown_provider`, `missing_key_env` (names the env var, never a value), `duplicate_alias`,
`renamed_or_redefined_alias`, `retired_without_message`, `floating_unmarked`, `empty_routes`,
`bad_alias_charset`, `override_not_allowed`, `missing_required_provider_field`, `literal_key`,
`unsupported_schema`, `parse`; at request time `unknown_alias`, `retired_alias`,
`provider_disabled`.

## Reasoning parameters

The adapter shapes the reasoning request per model family from a small table, matched on the
upstream model id. A DeepSeek model accepts only `none`, `low`, `high` and `max`: `minimal` and
`low` send `low`, `medium`, `high` and `xhigh` send `high`, `max` sends `max`, and `off` sends
`none` together with `thinking: {"type": "disabled"}`. Every other level also sends
`thinking: {"type": "enabled"}`. Models outside the table keep the generic value
(`off|minimal|low|medium|high|xhigh|max`, `none` for off). The wire value actually sent is
recorded on each `model_call` event as `effort`.

## Long calls

A server that ignores `stream: true` and sends one ordinary JSON answer works too: the answer is used
as it is, and later calls to that endpoint do not ask for a stream. Text then appears all at once.

A model call is never cut off for taking long or reasoning a lot while the provider keeps
sending something; the user's Stop ends it too. `runtime.model_timeout_ms` defaults to `0` (no
limit on the whole call); setting a value makes it an explicit per-call limit. Even with no limit,
a provider that sends nothing at all for 3 minutes is cut off with a timeout, so the next route of
the alias can answer and later messages of the chat do not wait behind it. The owner is told once
when this happens in a chat of somebody else. Connections dropped at transport level are retried per the
provider `retry.*` flags.

## Call records

Every model call writes a `model_call` event: finished (`done`), failed (`failed`) and stopped
by the user (`cancelled`). Fields: `outcome`, `latency_ms`, `first_token_ms` (streamed web turns),
`effort`, `input_tokens`, `output_tokens`, `cached_tokens`, `reasoning_tokens`, and
`tokens_estimated` when reasoning tokens of a cancelled call are estimated from streamed text.
`monoharness log --json` shows this record as the event `detail`.

## Provider rejections

An HTTP 400/422 is never answered by rewriting the payload. The call fails as
`invalid_request` naming the provider, the rejected field (when the response names one) and the
registry flag to change. `tools` and `reasoning_effort` are never dropped silently.

## Reload

`RegistryHandle::reload` builds and validates the whole registry, then swaps it atomically; on
any error the previous registry keeps serving. In-flight calls keep the snapshot they resolved.
`ReloadReport` lists added and newly retired aliases.
