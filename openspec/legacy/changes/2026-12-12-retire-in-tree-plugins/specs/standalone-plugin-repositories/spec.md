# Spec Delta

## MODIFIED Requirements

### Requirement: Cutover From MonoHarness Is Gated, Reversible, and Local

Cutover from MonoHarness in-tree sources is complete for telegram and whatsapp: the
gate requirements (independent repo tests green, B-MUST 7/7, offline install via
local fixtures, standalone repositories published to the AMQStudio org) were met and
recorded before `plugins/telegram` and `plugins/whatsapp` were removed from
MonoHarness. No real-account pairing, paid provider, or production install-path
change was part of cutover. Reversal is by git revert to the pre-cutover tree.

#### Scenario: Post-cutover harness has no telegram/whatsapp sources

- **WHEN** the MonoHarness tree is inspected after cutover
- **THEN** `plugins/` does not exist and the telegram/whatsapp presets resolve the
  `body-telegram`/`body-whatsapp` binaries from external repositories or PATH

#### Scenario: Staging is deletable without affecting MonoHarness

- **WHEN** the standalone telegram/whatsapp repositories are deleted after cutover
- **THEN** MonoHarness still builds and runs; only the telegram/whatsapp presets
  report their binaries as not found, and the sources remain recoverable from the
  published AMQStudio repositories and MonoHarness git history

### Requirement: Remaining First-Party Plugins Stage Independently

Each remaining plugin repository SHALL build its binary with independent Cargo
metadata/lockfile and its own tests, consuming the SDK from `mono-sdk` via
portable sibling-relative paths while the SDK remains unpublished. `body-cli` is
retired and `plugin-pdf-reader` no longer exists as a separate binary (merged
into `mono-workspace`).

#### Scenario: Staged capability plugin answers discovery offline

- **WHEN** staged `plugin-workspace` (or web-search/mcp-bridge/voice/sim-actuator) starts with no live provider, session, or hardware
- **THEN** stdout carries only NDJSON and `body/discover` returns the same capability ids as the MonoHarness build

#### Scenario: Bridges use explicit mock modes only

- **WHEN** staged `plugin-a2a-bridge` or `plugin-ros2-bridge` is started for offline verification
- **THEN** it runs with `--mock-in-memory` (announced on stderr) and never contacts a live A2A peer or ROS 2 DDS runtime

### Requirement: Cutover Remains Gated and Reversible for This Batch

This batch SHALL be cut over: no plugin source remains in MonoHarness, each plugin
lives in its published AMQStudio repository, and MonoHarness SHALL build and test
without any `plugins/` member. Deletion of a staged repository no longer leaves
MonoHarness builds unchanged for that plugin's *binary*, but the harness itself
(Gateway, CLI, TUI, core crates) builds identically; binary loss degrades only
that preset to not-found discovery, never a build failure.

#### Scenario: Harness builds with all plugin checkouts absent

- **WHEN** only MonoHarness is checked out and built
- **THEN** `cargo test`/`clippy` for harness crates pass and every preset reports
  its binary as not found instead of failing startup

#### Scenario: Staging deletion is a no-op for MonoHarness

- **WHEN** any staged batch-2 repository is deleted after cutover
- **THEN** MonoHarness builds exactly as before and all remaining presets resolve
  their binaries from MonoHarness or external repositories exactly as before

## ADDED Requirements

### Requirement: Harness Workspace Contains No Plugin Sources

The MonoHarness Cargo workspace SHALL NOT list any plugin crate as a member, and
the tree SHALL NOT contain `plugins/` plugin sources. Harness CI SHALL NOT build
plugin binaries; each standalone plugin repository's own CI SHALL cover its crate.

#### Scenario: Workspace membership is harness-only

- **WHEN** `cargo metadata` is run on MonoHarness
- **THEN** no workspace member path is under `plugins/` and no member provides a
  plugin binary (`body-*`/`plugin-*`) other than harness-native examples

### Requirement: Plugin Discovery Resolves External Repository Builds

Preset binary discovery SHALL probe, in order: beside the current executable,
workspace `target/{debug,release}`, sibling repository targets
(`../mono-{preset-id}/target/{debug,release}/` relative to the harness root), then
PATH. A preset whose binary is absent SHALL resolve to its bare binary name with
`found_on_disk=false` (existing fail-soft contract), never an error.

#### Scenario: Sibling-built binary is discovered without PATH edits

- **WHEN** `mono-telegram` has been built in the sibling checkout and the harness
  runs from the parent `Mono/` layout
- **THEN** the telegram preset resolves to `../mono-telegram/target/debug/body-telegram`
  (or the release equivalent)

### Requirement: Local Multi-Repository Layout Uses One Mono Parent

The supported local development layout SHALL place `MonoHarness` and the
`mono-*` sibling checkouts side by side under one parent directory, using the same
lowercase names as their GitHub repositories (`MonoHarness` excepted), so
sibling-relative SDK paths (`../mono-sdk/...`) resolve unchanged. Orca SHALL
register the parent as a folder repo; tooling registrations keyed by absolute path
(Gortex, Orca) SHALL be updated to the new location as part of any move.

#### Scenario: Sibling SDK paths resolve in the parent layout

- **WHEN** a standalone plugin manifest is parsed in the parent layout
- **THEN** its `../mono-sdk/...` path dependencies point at the sibling `mono-sdk`
  checkout and `cargo metadata` succeeds without edits

### Requirement: Harness Contains No SDK Copies

The MonoHarness tree SHALL NOT contain SDK source copies (`sdk/`). The canonical
SDKs (Rust, Python, TypeScript) live in `mono-sdk`; harness crates that need the
Rust body SDK SHALL depend on the sibling `mono-sdk/sdk/rust` checkout, and unused
SDK dependencies SHALL be removed rather than kept as dead weight.

#### Scenario: Harness builds against the sibling SDK

- **WHEN** `cleanroom-body` (or any harness crate needing `monoagens-body-sdk`) is
  built in the parent layout
- **THEN** its body-sdk dependency resolves from `../mono-sdk/sdk/rust` and the
  harness tree contains no `sdk/` directory
