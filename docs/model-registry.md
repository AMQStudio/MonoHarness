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

`[defaults.provider]` may supply flags and `retry.*` for providers that omit them; it must be
written explicitly, there are no silent code defaults. `api_key` (a literal key) is rejected.

## Models (settings are optional)

`[models."<alias>"]` with `routes = [{ provider, model, ...overrides }]`. Optional keys:
`display_name`, `family`, `efforts`, `max_output`, `context_window`, `capabilities`, and the flag overrides
`nested_reasoning`, `response_format`, `named_tool_choice`, `parallel_tool_calls`,
`output_limit_param`. Precedence per field: **route > model > provider**. `dialect`, `base_url`
and `api_key_env` can only be set on a provider (`override_not_allowed`).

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
`unsupported_schema`, `parse`; at request time `unknown_alias`, `retired_alias`.

## Reasoning parameters

The adapter shapes the reasoning request per model family from a small table, matched on the
upstream model id. A DeepSeek model accepts only `none`, `low`, `high` and `max`: `minimal` and
`low` send `low`, `medium`, `high` and `xhigh` send `high`, `max` sends `max`, and `off` sends
`none` together with `thinking: {"type": "disabled"}`. Every other level also sends
`thinking: {"type": "enabled"}`. Models outside the table keep the generic value
(`off|minimal|low|medium|high|xhigh|max`, `none` for off). The wire value actually sent is
recorded on each `model_call` event as `effort`.

## Long calls

A model call is never cut off for taking long, reasoning a lot or streaming quietly; only the
user's Stop ends it. `runtime.model_timeout_ms` defaults to `0` (no limit); setting a value
makes it an explicit per-call limit. Connections dropped at transport level are retried per the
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
