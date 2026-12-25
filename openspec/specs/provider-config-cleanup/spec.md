# provider-config-cleanup Specification

## Purpose

Defines rejection of removed pre-registry provider configuration keys and adding custom providers through `models.toml` (`POST /api/providers`).

## Requirements

### Requirement: Removed Legacy Provider Keys Are Rejected
`[providers.custom.*]`, `[model] provider`, `[model] model`, `[model.provider_options]`, `[model.fallback]`, `[models.preferences]`, and the `openai_compatible` endpoint/key migration SHALL NOT be accepted. Loading a config containing removed keys SHALL fail with an explicit error naming the removed key.

#### Scenario: Legacy config key is rejected on load
- **WHEN** `monoharness.toml` contains `[model] provider` or `[providers.custom.foo]`
- **THEN** config loading fails naming the removed key instead of migrating it silently

### Requirement: Custom Endpoints Are Added to `models.toml`
A provider not covered by the 27 presets SHALL be added via `POST /api/providers` `{custom: {id, display_name?, dialect, base_url, ...}}` with a unique slug id, one of the three dialects (`openai_chat`, `messages_api`, `generate_content_api`), and `https://` base URL (`http://` only on loopback). It then participates in discovery, alias selection, and per-provider secrets like any preset provider.

#### Scenario: Adding a custom provider
- **WHEN** the owner adds custom provider `my-gateway` with base URL `https://gw.example/v1` and a key
- **THEN** `[providers.my-gateway]` is written to `models.toml`, its key is saved in `secrets.toml`, and model discovery queries `https://gw.example/v1/models`.

### Requirement: Model Picker Shows Only Enabled Registry Aliases
`GET /api/models` and the WebUI model picker SHALL list only non-retired aliases served by enabled registry providers in `models.toml`, grouped by account when multiple accounts are connected.

#### Scenario: Disabled provider hides its exclusive aliases
- **WHEN** a provider is switched off (`enabled = false`)
- **THEN** aliases served only by that provider are omitted from `GET /api/models` and the model picker.
