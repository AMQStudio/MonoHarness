# Design: Online Plugin Marketplace (`mono plugin install`)

## Overview

`online-plugin-marketplace` bridges `crates/gateway/src/marketplace.rs` and `crates/cli/src/commands/plugin.rs` to deliver fail-closed GitHub Release prebuilt downloads (reusing the `curl` + `SHA256SUMS.txt` integrity model from `crates/cli/src/commands/update.rs` and `scripts/install.sh`) while supporting third-party GitHub repositories (`--repo`, `github:owner/repo`, `https://github.com/owner/repo`), `--from-source`, and offline `--no-download`.

## Key Decisions

1. **Preserving Read-Only Catalog & Preset Invariants**
   - `crates/gateway/src/official-catalog.json` keeps `entries` = `["telegram", "whatsapp"]` with `artifact.kind = "local_build"` and `verification_status = "unverified"`, preserving `official-plugin-marketplace` spec invariants and existing `marketplace_tests`.
   - `OfficialCatalogEntry` adds optional `#[serde(default, skip_serializing_if = "Option::is_none")] pub release_repo: Option<String>`.
   - `marketplace.rs` exports `OFFICIAL_PLUGIN_RELEASE_REPOS` and `official_release_repo(id)` covering the five published production plugins (`telegram`, `whatsapp`, `workspace`, `web-search`, `mcp-bridge`). Experimental/private presets (`a2a-bridge`, `ros2-bridge`, `voice`, `sim-actuator`) are explicitly excluded and rejected by catalog validation if any `release_repo` is attached.

2. **Pure Verification & Parsing Primitives in `monoharness-gateway`**
   - `release_target_for_platform(os, arch)` and `current_release_target()` cover `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, and `x86_64-pc-windows-msvc`.
   - `parse_github_repo_spec(raw)` accepts `owner/repo`, `github:owner/repo`, and `https://github.com/owner/repo[.git]`, rejecting HTTP, non-GitHub hosts, whitespace, and path traversal.
   - `parse_sha256sums_entry(sums_text, asset_name)` and `verify_bytes_with_sha256sums(bytes, sums_text, asset_name)` reuse `crate::attachments::sha256_hex` (`sha2`) and fail closed on empty manifests, missing entries, malformed 64-hex digests, or digest mismatches.

3. **Plugin Binary Install Directory & Atomic Placement**
   - Installed plugin binaries live under `<plugin_bin_root>/<id>/<binary>` where `<plugin_bin_root>` defaults to `$XDG_DATA_HOME/monoharness/plugins` (falling back to `$HOME/.local/share/monoharness/plugins`, or `MONO_PLUGIN_BIN_DIR` override for deterministic tests).
   - Archives (`.tar.gz` on Unix, `.zip` on Windows via `tar` / PowerShell `Expand-Archive`) are extracted inside a `tempfile::TempDir`, verified before extraction, and installed atomically into `<plugin_bin_root>/<id>/<binary>` with `0o755` permissions on Unix (`std::fs::Permissions::from_mode(0o755)`).
   - Asset naming conventions checked against GitHub Release API `assets` metadata (or fallback template `<binary>-<tag>-<target>.tar.gz` / `<repo>-<tag>-<target>.tar.gz` / `.zip`). When querying release JSON (overridable via `MONO_PLUGIN_GITHUB_API_URL` / `MONO_PLUGIN_GITHUB_DOWNLOAD_BASE_URL` for offline HTTP/file mock testing), the installer selects the asset matching `<target>` (`.tar.gz` on Unix, `.zip` on Windows) and requires `SHA256SUMS.txt` from the same release!

4. **Fail-Closed vs. `--allow-unverified` & Provenance (`source`)**
   - `InstallProvenance`: `"official"` | `"github-third-party"` | `"local"`.
   - `--allow-unverified` is ONLY permitted when installing a third-party GitHub repository when `SHA256SUMS.txt` is missing (HTTP 404) or lacks an entry for the asset. Official plugins never skip checksum verification unless `--no-download` / `--command` / `--socket` is used, and ANY checksum mismatch fails closed even with `--allow-unverified`.
   - Offline `--no-download` or local `--command` / `--socket` or locally discovered preset binaries (when `--version` and `--from-source` are omitted and local binary exists on disk) preserve fast offline behavior with `source: "local"`.
