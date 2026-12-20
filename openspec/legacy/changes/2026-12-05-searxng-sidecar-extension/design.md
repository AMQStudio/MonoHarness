# Design: Opt-In Managed SearXNG Sidecar Extension (`plugin-web-search`)

## Context

`plugin-web-search` is a pure-Rust Waist-2 (`monoagens.body.v1`) capability plugin (`#![forbid(unsafe_code)]`) exposing `web.search` and `web.fetch`. Its search provider chain already tries `searxng` first, followed by `tavily`, `brave`, and `duckduckgo`.

Embedding SearXNG inside the Rust binary is undesirable because SearXNG is a Python/Flask application under AGPL-3.0. Instead, treating SearXNG as an **opt-in managed sidecar extension** configured in `web-search.toml` keeps the Rust binary lightweight and license-clean while giving users a zero-boilerplate self-hosted metasearch engine via Podman or Docker.

## Goals / Non-Goals

**Goals:**
- Opt-in `[searxng]` extension block in `web-search.toml` (`mode = "off" | "external" | "sidecar"`, default `"off"`), preserving 100% backward compatibility with existing top-level `searxng_url` and `SEARXNG_URL`.
- Automatic provisioning of a ready-to-use SearXNG `settings.yml` under `MONOAGENS_PLUGIN_STATE_DIR/searxng/` (enabling `format=json`, disabling loopback rate-limiting, setting `general.contact_url`, generating a persistent local `secret_key`, and enabling reliable general/news engines).
- Configurable TLS impersonation override (`tls_impersonate = "chrome110"` by default, opt-out with `""`) via a read-only `sitecustomize.py` mount to prevent post-quantum TLS ClientHello fragmentation stalls on WSL2/VPN/low-MTU networks.
- Lazy container startup on first `web.search` call (so `monoagens serve` startup remains fast and non-blocking), bound strictly to `127.0.0.1:<port>`, with Podman/Docker auto-detection (`auto` -> `podman` then `docker`).
- Clean teardown (`<runtime> stop -t 2` / `rm -f`) on `body/shutdown` and process `Drop`.
- Fully injectable `SearxngSidecarManager` trait for 100% offline unit/integration tests.

**Non-Goals:**
- No changes to `crates/{core,valve,gateway,reason,store}` or Waist-2 protocol.
- No relaxation of `web.fetch` fail-closed SSRF guard (loopback addresses remain strictly blocked for `web.fetch`).
- No bundling of Python or SearXNG source code inside the workspace.

## Architecture & Decisions

### 1. Configuration Schema (`plugins/web-search/src/config.rs`)

Extend `WebSearchConfig` with an optional `[searxng]` section (`#[serde(default)] pub searxng: SearxngExtensionConfig`):

```toml
[searxng]
mode = "off"                               # "off" | "external" | "sidecar"
url = ""                                   # used when mode = "external" (fallback: top-level searxng_url / SEARXNG_URL)
runtime = "auto"                           # "auto" (podman -> docker) | "podman" | "docker"
image = "docker.io/searxng/searxng:latest"
port = 18888                               # host loopback port (127.0.0.1:<port>)
startup_timeout_secs = 25                  # readiness wait timeout on lazy start
tls_impersonate = "chrome110"              # optional curl_cffi impersonate override ("" uses SearXNG default)
```

Backward compatibility:
- When `mode = "off"` (default): never starts a container; if `[searxng].url`, top-level `searxng_url`, or `SEARXNG_URL` is non-empty, `searxng` still queries that external URL.
- When `mode = "external"`: never starts a container; queries `[searxng].url` -> `searxng_url` -> `SEARXNG_URL`.
- When `mode = "sidecar"`: ignores external URL and routes `searxng` to `http://127.0.0.1:<port>` managed by `SearxngSidecarManager`.

### 2. Sidecar Lifecycle (`plugins/web-search/src/sidecar.rs`)

- **Trait abstraction:** `SearxngSidecarManager: Send + Sync` exposes `ensure_started(&self, cfg, transport) -> Result<String, SidecarError>` and `stop(&self)`.
- **Idempotent lazy start:** `ContainerSidecarManager` guards state in a `Mutex<SidecarState>`. If already running, it verifies liveness (quick container check or cached running state) and returns `http://127.0.0.1:<port>` immediately.
- **Crash recovery:** Before launching container `monoagens-searxng-<port>`, runs `<runtime> rm -f monoagens-searxng-<port>` (ignoring not-found errors) so stale containers from a prior ungraceful exit never block startup.
- **Provisioning:** Writes `settings.yml` (mode `0644` for rootless container read access) and persistent `.secret_key` (mode `0600`) inside `<state_dir>/searxng/`. When `tls_impersonate` is non-empty, also writes `<state_dir>/searxng/py/sitecustomize.py` and mounts it `:ro` with `PYTHONPATH=/etc/searxng/py` and `MONOAGENS_SEARXNG_IMPERSONATE`.
- **Readiness probe:** Polls `GET http://127.0.0.1:<port>/healthz` (falling back to `/`) via `WebTransport` until HTTP 2xx/3xx or `startup_timeout_secs` elapses.
- **Shutdown:** `WebSearchBody::on_shutdown` calls `self.sidecar.stop()`. `ContainerSidecarManager::drop` also invokes `self.stop()` so container teardown occurs even on stdin EOF.

### 3. Provider Integration (`plugins/web-search/src/providers.rs`)

- `search_searxng` accepts `&dyn SearxngSidecarManager` and resolves the base URL according to `config.searxng.mode`.
- Sends `X-Forwarded-For: 127.0.0.1` and `X-Real-IP: 127.0.0.1` headers to avoid SearXNG's bot-detection missing-header log errors on localhost calls.
- Maps sidecar errors cleanly to `ProviderStepError::Failed(code)` (`sidecar_runtime_unavailable`, `sidecar_provision_failed`, `sidecar_start_failed`, `sidecar_timeout`), allowing the provider chain to fall through to `tavily`/`brave`/`duckduckgo` gracefully.
