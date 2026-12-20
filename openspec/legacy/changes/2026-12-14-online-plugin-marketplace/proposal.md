# Proposal: Online Plugin Marketplace (`mono plugin install`)

## Why

Standalone first-party plugin repositories (`AMQStudio/mono-telegram`, `AMQStudio/mono-whatsapp`, `AMQStudio/mono-workspace`, `AMQStudio/mono-web-search`, `AMQStudio/mono-mcp-bridge`) and community third-party Waist-2 plugins live outside `MonoHarness`, yet `mono plugin install` today only writes config entries for locally built binaries (`--command`, `--socket`, or sibling `target/`). Operators need `mono plugin install` to download and verify prebuilt GitHub Releases binaries (or build from source) fail-closed with `SHA256SUMS.txt` integrity verification and explicit provenance tracking.

## What Changes

- **Official Release Metadata (`crates/gateway/src/marketplace.rs`, `crates/gateway/src/official-catalog.json`)**:
  - Add optional `release_repo` metadata (`AMQStudio/mono-telegram`, `AMQStudio/mono-whatsapp`, `AMQStudio/mono-workspace`, `AMQStudio/mono-web-search`, `AMQStudio/mono-mcp-bridge`) strictly for published public plugins (never for private/experimental bodies `a2a-bridge`, `ros2-bridge`, `voice`, `sim-actuator`).
  - Add deterministic release helpers: target-triple mapping (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`), GitHub repo parsing (`owner/repo`, `github:owner/repo`, `https://github.com/owner/repo`), and fail-closed `SHA256SUMS.txt` verification via `sha2`.
- **Online & Third-Party `mono plugin install` (`crates/cli/src/commands/plugin.rs`, `crates/cli/src/lib.rs`)**:
  - Support `mono plugin install <id> [--version <tag>] [--from-source] [--no-download]` for official published plugins, installing verified binaries into `<data_dir>/plugins/<id>/` (or `~/.local/share/monoharness/plugins/<id>/`) with mode `0755` on Unix and wiring `[plugins.<id>]` in `monoharness.toml`.
  - Support third-party / unofficial GitHub plugins via `--repo <owner/repo>` or positional `github:<owner>/<repo>` / `https://github.com/<owner>/<repo>`, with `--id <plugin-id>`, `--bin <binary-name>`, `--version <tag>`, `--from-source`, and explicit `--allow-unverified` (default remains fail-closed requiring `SHA256SUMS.txt`; checksum mismatch still fails closed even with `--allow-unverified`).
  - Report explicit install provenance (`source`: `official` | `github-third-party` | `local`) and integrity state (`sha256-verified` | `unverified-override` | `source-built` | `local`) in human and `--json` output, never describing unsigned `SHA256SUMS.txt` over TLS as signed provenance.

## Capabilities

### New Capabilities
- `online-plugin-marketplace`: Fail-closed GitHub Releases prebuilt download, `SHA256SUMS.txt` integrity verification, source-build fallback/opt-in, third-party GitHub repository installation with provenance reporting, and offline testability for `mono plugin install`.

### Modified Capabilities
<!-- None: read-only `marketplace.catalog`/`marketplace.info` and `official-catalog.json` offline artifact status invariants remain unchanged. -->

## Impact

- `crates/gateway/src/official-catalog.json`
- `crates/gateway/src/marketplace.rs`
- `crates/gateway/src/lib.rs`
- `crates/cli/src/lib.rs` (coordinated with CLI flag additions on `PluginSubcommand::Install`)
- `crates/cli/src/commands/plugin.rs`
- `crates/cli/tests/marketplace_tests.rs` & `crates/cli/tests/plugin_ux_tests.rs`
