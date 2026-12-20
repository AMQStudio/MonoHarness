# Spec Delta: `capability-plugins-port`

## ADDED Requirements

### Requirement: Opt-In Managed SearXNG Sidecar Extension in `plugin-web-search`
`plugin-web-search` SHALL support an opt-in `[searxng]` sidecar configuration block in `web-search.toml` (`mode = "off" | "external" | "sidecar"`, default `"off"`) that provisions localhost `settings.yml`, lazily runs a Podman or Docker container on `127.0.0.1:<port>`, and stops it cleanly on `body/shutdown`.

#### Scenario: Sidecar stays inactive by default and preserves external `searxng_url`
- **WHEN** `web-search.toml` uses default settings (`[searxng].mode = "off"`) or configures an explicit external `searxng_url` / `SEARXNG_URL`
- **THEN** `plugin-web-search` MUST NOT invoke any container runtime (`podman` or `docker`)
- **AND** `web.search` MUST route to the configured external SearXNG URL or continue through the configured fallback chain (`tavily`, `brave`, `duckduckgo`).

#### Scenario: Managed sidecar lazily provisions, starts, serves `web.search`, and stops on shutdown
- **WHEN** `[searxng].mode = "sidecar"` is enabled in `web-search.toml` and `web.search` is invoked
- **THEN** `plugin-web-search` MUST write a valid SearXNG `settings.yml` enabling JSON output (`formats: [html, json]`) and disabling loopback rate-limiting under `MONOAGENS_PLUGIN_STATE_DIR/searxng/`
- **AND** start the managed container bound exclusively to `127.0.0.1:<port>`, wait until it responds cleanly, query `http://127.0.0.1:<port>/search?q=...&format=json`, and stop/remove the container when `body/shutdown` is received.

#### Scenario: Missing container runtime or unhealthy sidecar degrades gracefully without relaxing `web.fetch` SSRF
- **WHEN** `[searxng].mode = "sidecar"` is configured on a host without `podman` or `docker` (or the container fails readiness)
- **THEN** the `searxng` provider step MUST record a structured diagnostic reason (e.g. `sidecar_runtime_unavailable` or `sidecar_start_failed`) and fall through to subsequent configured providers
- **AND** `web.fetch` MUST continue refusing loopback and private IP addresses (`http://127.0.0.1:<port>/`) with `ERR_SSRF_BLOCKED`.
