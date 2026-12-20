# Tasks

## 1. Configuration & Provisioning (`plugins/web-search/src/config.rs`)
- [x] 1.1 Add `SearxngMode`, `ContainerRuntime`, and `SearxngExtensionConfig` to `WebSearchConfig` with defaults (`mode = "off"`, `runtime = "auto"`, `image = "docker.io/searxng/searxng:latest"`, `port = 18888`, `startup_timeout_secs = 25`, `tls_impersonate = "chrome110"`).
- [x] 1.2 Update `WebSearchConfig::from_toml_str` and `to_toml_string` to round-trip `[searxng]` cleanly while keeping existing `web-search.toml` files without `[searxng]` 100% valid.
- [x] 1.3 Add unit tests verifying TOML round-trip, backward compatibility without `[searxng]`, and validation of port/timeout bounds.

## 2. Managed Sidecar Controller (`plugins/web-search/src/sidecar.rs`)
- [x] 2.1 Implement `SearxngSidecarManager` trait, `SidecarError`, `NoopSidecarManager`, and `ContainerSidecarManager` supporting Podman and Docker (`auto` -> `podman`, then `docker`).
- [x] 2.2 Implement `settings.yml` + persistent `.secret_key` + optional `py/sitecustomize.py` provisioning under `MONOAGENS_PLUGIN_STATE_DIR/searxng/` (or temporary directory fallback).
- [x] 2.3 Implement lazy container launch (`127.0.0.1:<port>:8080`, stale-container cleanup, readiness polling via `WebTransport`) and clean teardown on `stop()` and `Drop`.

## 3. Provider & Body Integration (`plugins/web-search/src/{providers.rs,lib.rs,main.rs}`)
- [x] 3.1 Wire `SearxngSidecarManager` into `providers::search_web` / `search_searxng`, resolving sidecar vs external URLs cleanly and adding loopback `X-Forwarded-For`/`X-Real-IP` headers.
- [x] 3.2 Wire `ContainerSidecarManager` into `WebSearchBody::with_live` (passing resolved state dir from `main.rs`) and call `sidecar.stop()` in `WebSearchBody::on_shutdown`.
- [x] 3.3 Add offline integration tests in `plugins/web-search/tests/web_search_tests.rs` covering: default `mode = "off"` never starts sidecar, `mode = "sidecar"` lazy-starts/queries/stops on `body/shutdown`, sidecar failure falls through cleanly, and `web.fetch` SSRF still refuses `http://127.0.0.1:<port>/`.

## 4. Verification & Live QA via Podman
- [x] 4.1 Run `cargo test -p plugin-web-search`, `cargo clippy -p plugin-web-search --all-targets -- -D warnings`, and `cargo deny check`.
- [x] 4.2 Rebuild `--release` `plugin-web-search`, enable `[searxng] mode = "sidecar"` (`runtime = "podman"`) in QA `web-search.toml`, restart QA daemon (`tmux qa:1`), and verify end-to-end `web.search` against live Podman SearXNG + clean container teardown on stop.
