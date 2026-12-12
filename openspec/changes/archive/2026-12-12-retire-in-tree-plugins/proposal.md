# Proposal

## Why

Every first-party plugin now exists twice: the in-tree copies under `plugins/` in
MonoHarness (still workspace members, still built by harness CI) and the independent
repositories published under the AMQStudio org (`mono-sdk`, `mono-workspace`,
`mono-telegram`, `mono-whatsapp`, `mono-web-search`, `mono-mcp-bridge`, `mono-voice`,
`mono-a2a-bridge`, `mono-ros2-bridge`, `mono-sim-actuator`). Two sources of truth
diverge silently — the in-tree `plugins/workspace`/`plugins/pdf-reader` pair is
already stale next to the merged standalone `mono-workspace`, and the local checkouts
are scattered under Orca's worktree area instead of one `Mono/` parent. Owner
directive (2026-12-12): retire the in-tree copies, finish the cutover the extraction
specs gated, and tidy the local directory layout with Orca compatibility preserved.

## What Changes

- Remove `plugins/` from MonoHarness entirely (kit, telegram, whatsapp, workspace,
  web-search, pdf-reader, mcp-bridge, sim-actuator, a2a-bridge, ros2-bridge, voice):
  workspace members, the `plugins/whatsapp` exclusion, and the `monoagens-body-kit`
  workspace dependency go with it. No crate outside `plugins/` depends on body-kit.
- Gateway presets stay the runtime contract (binary discovery by name), minus the
  `pdf-reader` preset: PDF capability is served by the merged `plugin-workspace`
  binary from `mono-workspace`. Discovery additionally probes sibling-repository
  targets (`../mono-{preset-id}/target/{debug,release}/`) so a local multi-repo
  checkout works without PATH or copy steps. Preset count 10 → 9.
- Harness CI/justfile stop building plugin binaries; each standalone repo's own CI
  covers its plugin. The conformance recipe targets binaries built in sibling
  checkouts when present. `cli_tests` conformance step resolves its body binary via
  env override → sibling repo target → workspace target → skip-with-notice.
- Local layout: `/home/muqsith/Projects/Mono/` becomes the single parent containing
  `MonoHarness` (name unchanged) and the lowercase sibling checkouts
  (`mono-sdk`, `mono-workspace`, …) matching their GitHub repo names, so the
  standalone manifests' `../mono-sdk/...` sibling paths resolve. Stale Orca
  worktrees are removed (branch refs preserved), the old Orca repo entry is hidden
  and `Mono/` is registered as an Orca folder repo; Gortex is restarted and
  re-tracked at the new path. Superseded staging dirs `Mono-CLI`/`Mono-PDFReader`
  are deleted (contents remain in MonoHarness git history).
- Retire the `sdk/` tree the same way (owner directive: delete all duplicates):
  `sdk/rust` is already canonical in `mono-sdk`; `sdk/python` and `sdk/typescript`
  migrate into `mono-sdk/sdk/` first. `crates/cli`'s unused body-sdk dependency is
  deleted; `examples/cleanroom-body` repoints to `../mono-sdk/sdk/rust`.
- Prerequisite evidence closure: run the Gortex checks retire-body-cli 4.6 still
  owes and strict clippy for merged `mono-workspace` (merge-pdf-into-workspace 1.3),
  then archive both changes before the preset-count delta lands.

## Impact

- Affected specs: `standalone-plugin-repositories` (cutover requirements are
  fulfilled; discovery and layout requirements added).
- Affected code: root `Cargo.toml`, `crates/gateway/src/plugin_presets.rs`, preset
  consumers/tests referencing `pdf-reader`, `crates/cli/tests/cli_tests.rs`
  conformance helper, `.github/workflows/ci.yml`, `justfile`,
  `docs/messaging-bodies.md`, standalone manifests' sibling path case.
- Out of scope: `sdk/rust` in-tree copy (mono-sdk also publishes it; separate
  follow-up), `examples/cleanroom-body` (harness-native example, stays),
  plugin capability/config semantics (preset removal of pdf-reader only — the
  workspace preset/binary serves the PDF capability under `[pdf]` config).
- Rollback: `plugins/` remains in MonoHarness git history and in the published
  AMQStudio repositories; restoring is a revert, no data loss.
