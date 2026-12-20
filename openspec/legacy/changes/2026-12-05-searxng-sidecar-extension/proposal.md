# Proposal

## Why

`plugin-web-search` already prioritizes SearXNG first in its provider fallback chain (`searxng -> tavily -> brave -> duckduckgo`), yet users without an external SearXNG server or paid API key fall back directly to DuckDuckGo HTML scraping — which can fail completely on networks where DuckDuckGo is blocked or throttled. Embedding SearXNG into the Rust binary is impractical due to its Python runtime and AGPL-3.0 license, so users need an opt-in, setting-driven SearXNG sidecar extension managed directly by `plugin-web-search` via Podman or Docker.

## What Changes

- Add an opt-in `[searxng]` sidecar configuration block to `web-search.toml` (`mode = "off" | "external" | "sidecar"`, `runtime = "auto" | "podman" | "docker"`, `image`, `port`, `startup_timeout_secs`, `network_mode`), while staying 100% backward-compatible with existing top-level `searxng_url` and `SEARXNG_URL`.
- Add a managed SearXNG sidecar controller in `plugin-web-search` (`sidecar.rs`) that:
  - Generates a ready-to-use `settings.yml` (enabling `format=json`, disabling loopback rate-limiting, configuring `contact_url`, and enabling reliable general/news engines) under `MONOAGENS_PLUGIN_STATE_DIR/searxng/`.
  - Lazy-starts the container on localhost (`127.0.0.1:<port>`) when `mode = "sidecar"` and `web.search` is invoked (non-blocking daemon startup), waits for HTTP readiness, and reuses the running container across requests.
  - Stops and removes the managed sidecar cleanly on `body/shutdown` and process drop.
  - Exposes an injectable `SidecarController` trait so unit and integration tests run 100% offline without requiring a container runtime.
- Preserve strict fail-closed SSRF guard behavior on `web.fetch` (loopback sidecar access applies exclusively to the configured `web.search` SearXNG provider, never relaxing `web.fetch`).

## Capabilities

### New Capabilities
- None (extends existing `capability-plugins-port` specification for `plugin-web-search`).

### Modified Capabilities
- `capability-plugins-port`: Extend the `plugin-web-search` requirement with opt-in managed SearXNG sidecar configuration (`[searxng]`), automatic `settings.yml` provisioning in `MONOAGENS_PLUGIN_STATE_DIR`, lazy localhost lifecycle management across Podman/Docker, and clean shutdown teardown.

## Impact

- Affected crate: `plugins/web-search` (`config.rs`, `providers.rs`, `sidecar.rs`, `lib.rs`, `main.rs`, `tests/web_search_tests.rs`).
- Zero new Cargo dependencies (uses `std::process::Command` + existing `reqwest`/`serde`/`toml`).
- Core runtime (`crates/{core,valve,gateway,reason,store}`) remains completely untouched.
