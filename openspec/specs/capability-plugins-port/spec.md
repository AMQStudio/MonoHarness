# capability-plugins-port Specification

## Purpose

Defines the built-in workspace plugin (`crates/workspace`, started via hidden `__builtin-workspace`
over Waist-2 stdio for files, commands, reversible change sets, artifacts, and PDF search) and
external pure-Rust Waist-2 capability plugins (such as `plugin-web-search` with opt-in managed
SearXNG sidecar), their self-managed configuration and state contracts, and security boundaries.

## Requirements

### Requirement: Web Search and SSRF-Guarded Fetch Capability Plugin (`plugin-web-search`)
The system SHALL provide a pure-Rust Waist-2 capability plugin `plugin-web-search` declaring `web.search` and `web.fetch`, enforcing fail-closed SSRF protection against private, loopback, link-local, and reserved IP ranges and disallowed ports, managing its own `web-search.toml` via `MONOHARNESS_PLUGIN_CONFIG`, and passing `monoharness-conformance body --level should`.

#### Scenario: SSRF-blocked URLs are refused while public pages and search results succeed
- **WHEN** `web.fetch` is called with a loopback or link-local metadata address (e.g., `http://127.0.0.1/` or `http://169.254.169.254/`)
- **THEN** `plugin-web-search` refuses the request with a typed error without issuing an outbound request
- **AND** valid `web.search` and public `web.fetch` requests return normalized text and structured results within `max_chars` / `max_results` bounds.

### Requirement: Built-In Sandboxed Workspace (`crates/workspace`)
The system SHALL ship the workspace plugin inside `monoharness` as `crates/workspace`, started over Waist-2 stdio via the hidden `__builtin-workspace` subcommand. It SHALL declare `workspace.*`, `artifact.*`, and `pdf.*` capabilities, contain file operations within the actor's folder, record reversible per-task change sets (`[contributes.changes]`, default 500 MiB per assistant), manage `workspace.toml`, and pass `monoharness-conformance body --level should`.

#### Scenario: Path traversal is rejected and workspace operations stay isolated per actor
- **WHEN** an actor attempts `workspace.read` or `workspace.write` with `../` traversal outside their root or exceeds their configured quota
- **THEN** the built-in workspace refuses the action cleanly while valid operations execute deterministically inside the actor's folder.

#### Scenario: Indexing a multi-page PDF enables page-cited RAG search without dumping raw document text
- **WHEN** `pdf.index` ingests a multi-page PDF and `pdf.search` queries a topic appearing on a specific page
- **THEN** `pdf.index` returns compact document metadata without raw full text and `pdf.search` returns the matching top-K chunks with accurate page citations.

#### Scenario: Built-in workspace declares its full capability surface
- **WHEN** `monoharness __builtin-workspace` answers `body/discover`
- **THEN** it declares `workspace.*` (including `workspace.read`, `workspace.write`, `workspace.edit`, `workspace.grep`, `workspace.glob`, confined `workspace.run`, and networked `workspace.run_online`), `artifact.*`, and `pdf.*` (`pdf.index`, `pdf.search`, `pdf.read_page`, `pdf.list`, and `pdf.delete`).

### Requirement: Built-In Plugin IDs Cannot Be Replaced or Disabled
Old installed copies matching a built-in id SHALL be ignored. Installing, disabling, or removing a built-in id SHALL be refused.

#### Scenario: Built-in id ignores old copies and refuses install, disable, or remove
- **WHEN** an old installed copy matches the built-in id, or a caller attempts to install, disable, or remove a built-in id
- **THEN** the old installed copy is ignored and the install, disable, or remove request is refused.

### Requirement: Opt-In Managed SearXNG Sidecar Extension in `plugin-web-search`
`plugin-web-search` SHALL support an opt-in `[searxng]` sidecar configuration block in `web-search.toml` (`mode = "off" | "external" | "sidecar"`, default `"off"`) that provisions localhost `settings.yml`, lazily runs a Podman or Docker container on `127.0.0.1:<port>`, and stops it cleanly on `body/shutdown`.

#### Scenario: Sidecar stays inactive by default and preserves external `searxng_url`
- **WHEN** `web-search.toml` uses default settings (`[searxng].mode = "off"`) or configures an explicit external `searxng_url` / `SEARXNG_URL`
- **THEN** `plugin-web-search` MUST NOT invoke any container runtime (`podman` or `docker`)
- **AND** `web.search` MUST route to the configured external SearXNG URL or continue through the configured fallback chain (`tavily`, `brave`, `duckduckgo`).

#### Scenario: Managed sidecar lazily provisions, starts, serves `web.search`, and stops on shutdown
- **WHEN** `[searxng].mode = "sidecar"` is enabled in `web-search.toml` and `web.search` is invoked
- **THEN** `plugin-web-search` MUST write a valid SearXNG `settings.yml` enabling JSON output (`formats: [html, json]`) and disabling loopback rate-limiting under `MONOHARNESS_PLUGIN_STATE_DIR/searxng/`
- **AND** start the managed container bound exclusively to `127.0.0.1:<port>`, wait until it responds cleanly, query `http://127.0.0.1:<port>/search?q=...&format=json`, and stop/remove the container when `body/shutdown` is received.

#### Scenario: Missing container runtime or unhealthy sidecar degrades gracefully without relaxing `web.fetch` SSRF
- **WHEN** `[searxng].mode = "sidecar"` is configured on a host without `podman` or `docker` (or the container fails readiness)
- **THEN** the `searxng` provider step MUST record a structured diagnostic reason (e.g. `sidecar_runtime_unavailable` or `sidecar_start_failed`) and fall through to subsequent configured providers
- **AND** `web.fetch` MUST continue refusing loopback and private IP addresses (`http://127.0.0.1:<port>/`) with `ERR_SSRF_BLOCKED`.
