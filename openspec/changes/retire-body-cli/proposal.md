# Proposal

## Why

`body-cli` is a second plain-text interactive chat surface (its own boot path in
`monoagens chat` plus a standalone stdio binary) duplicating the TUI, which already
owns interactive terminal chat with its own Waist-2 body. Mono is unreleased, so the
owner directed a clean cutover: remove `body-cli` and the plain-text chat surface
entirely, with no aliases, shims, deprecation redirects, or configuration migration.

## What Changes

- **BREAKING**: Delete the `body-cli` crate (`plugins/cli/`), its workspace member,
  and its binary. No replacement adapter is introduced.
- **BREAKING**: Remove the `monoagens chat` subcommand (`ChatArgs`,
  `crates/cli/src/commands/chat.rs`: interactive REPL, batch `--message`, `--json`
  batch payloads, `--with-plugins`, `logs/chat.log`). Invoking `mono chat` fails as
  an unknown subcommand; there is no alias or redirect to the TUI.
- **BREAKING**: Remove the `cli` built-in preset (`body-cli` binary) from the Gateway
  plugin preset registry, so `mono plugin install/list` and TUI plugin settings no
  longer offer it. Existing `[plugins.cli]` config entries are not migrated
  (pre-release).
- CI workflow and `justfile` conformance matrices drop `body-cli`; coverage continues
  against remaining bodies (`body-mcp-bridge`, `body-sim-actuator`, `body-voice`,
  `cleanroom-body`, plus mock-mode `plugin-a2a-bridge`/`plugin-ros2-bridge`). The CLI
  conformance integration test retargets from `body-cli` to `body-mcp-bridge`.
- Essential operational `mono` commands are unchanged and remain bundled:
  `tui` (default), `serve`, `log`, `replay`, `approvals`, `link`, `conformance`,
  `inspector`, `export-learning`, `plugin`, `pair`, `secret`, `update`.
- Persisted protocol/event naming is preserved: `BodyId` string values (including
  historical `"body-cli"` fixtures), `cli:terminal` / `cli:chat:*` place ids, and all
  event kinds/details are unchanged, so stored logs and archive replay keep working.
- The TUI crate is untouched and keeps functioning until the independent TUI
  repository replaces it. `crates/cli/src/commands/update.rs` and the release
  workflow are out of scope (owned by the release-hardening worker).

## Capabilities

### New Capabilities
<!-- None: this change only removes a surface and adds absence guards to existing capabilities. -->

### Modified Capabilities
- `cli-interactive-chat`: all requirements removed; the plain-text chat capability is retired.
- `proactive-group-embed-s1`: the two `monoagens chat`-specific requirements (chat pre-queue enrichment, interactive-chat OpenWait rendering) are removed; the neural proactive-helping requirement is unchanged.
- `gateway-multi-body-daemon`: added requirements that the preset registry contains no `cli`/`body-cli` preset and that persisted body/place naming survives the retirement.
- `cli-plugin-lifecycle-and-ux`: added requirement that the operational CLI surface provides the essential subcommands and no `chat` subcommand.
- `config-reload`: modified the unified Valve-toggle startup list to drop the retired `monoagens chat` path (serve and TUI-hosted startup unchanged).

## Impact

- Deleted: `plugins/cli/` (crate, binary, tests), `crates/cli/src/commands/chat.rs`.
- Edited: root `Cargo.toml` workspace members, `Cargo.lock`, `crates/cli/Cargo.toml`,
  `crates/cli/src/lib.rs`, `crates/cli/src/commands/mod.rs`,
  `crates/gateway/src/plugin_presets.rs` (+ registry test),
  `crates/cli/tests/cli_tests.rs`, `crates/cli/tests/serve_tests.rs`,
  `.github/workflows/ci.yml`, `justfile`, `docs/messaging-bodies.md`.
- Untouched: `crates/tui`, `crates/{protocol,core,store,valve,reason,gateway}` runtime
  logic (preset list only), `crates/cli/src/commands/update.rs`, release workflow,
  Telegram/WhatsApp and plugin-worker/marketplace-worker surfaces.
