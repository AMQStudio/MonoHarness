# standalone-plugin-repositories Specification

## Purpose

Independent first-party plugin repositories (pilots: `Mono-Telegram`, `Mono-WhatsApp`) that preserve MonoHarness plugin IDs, binary names, config/state contracts, and Waist-2 v1 wire compatibility while consuming the shared versioned SDK, with MonoHarness cutover gated on local verification.

## Requirements

### Requirement: Standalone Repositories Preserve Plugin Identity and Wire Compatibility

Each extracted messaging-body repository SHALL build a binary with the identical file name (`body-telegram` / `body-whatsapp`), plugin configuration names (`telegram.toml` / `whatsapp.toml` via `MONOHARNESS_PLUGIN_CONFIG`), and state-directory contract (`MONOHARNESS_PLUGIN_STATE_DIR` / `MONOHARNESS_BODY_STATE_DIR`) as its MonoHarness source, speaking Waist-2 `monoharness.body.v1` (protocol `1.0`, compatibility `(M_msg == M_gw) && (m_msg <= m_gw)`).

#### Scenario: Extracted binary answers discovery identically offline
- **WHEN** the staged `body-telegram` is started without `TELEGRAM_BOT_TOKEN` (or the staged `body-whatsapp` without a paired session)
- **THEN** stdout carries only NDJSON and `body/discover` returns the same capability ids as the MonoHarness build

#### Scenario: Existing config and state are reused in place
- **WHEN** the staged binary runs with `MONOHARNESS_PLUGIN_CONFIG` and `MONOHARNESS_PLUGIN_STATE_DIR` pointing at state created by the MonoHarness build
- **THEN** it reads the same files without migration, rename, or format change

### Requirement: Shared Versioned SDK With Portable Overrides

Extracted repositories SHALL depend on `monoharness-body-sdk` and `monoharness-body-kit` (via `monoharness-protocol`) by sibling-relative paths carrying `version = "0.1.0"` requirements, with no absolute or home-directory paths, so crates.io publication later removes only the `path` component. Protocol and conformance authority SHALL remain in MonoHarness.

#### Scenario: Side-by-side staging builds without the MonoHarness checkout on the path
- **WHEN** `Mono-SDK`, `Mono-Telegram`, and `Mono-WhatsApp` are cloned side by side in a staging directory
- **THEN** `cargo test` in each plugin repository resolves the SDK from the sibling-relative path and passes

#### Scenario: Unpublished SDK is a reported gate, not a silent breakage
- **WHEN** a plugin repository is cloned without its SDK sibling before SDK publication
- **THEN** `EXTRACTION.md` names the missing sibling/crate versions as the dependency gate instead of implying standalone buildability

### Requirement: Ownership Delta Is Preserved Outside the Original Checkout

Pre-existing uncommitted changes in the original MonoHarness checkout SHALL NOT be edited, committed, moved, or overwritten by extraction; the Telegram username-mapping delta (`MONOHARNESS_TG_USERNAME_ACTORS`) SHALL be reconciled only as a separate commit (with the verbatim patch preserved) inside staged `Mono-Telegram`, keeping the `tg:user:<id>` fallback when the variable is unset.

#### Scenario: Original checkout untouched, delta present in staging
- **WHEN** extraction completes
- **THEN** the original checkout still shows the same uncommitted `plugins/telegram/src/lib.rs` modification and untracked freeze inventories, and staged `Mono-Telegram` contains the delta as its own commit with `docs/owner-delta-telegram.patch`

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

Each external plugin repository (`mono-telegram`, `mono-whatsapp`, `mono-web-search`, and optional
bridges) SHALL build its binary with independent Cargo metadata/lockfile and its own tests,
consuming the SDK from `mono-sdk` via portable sibling-relative paths while the SDK remains
unpublished. `body-cli` and `mcp-bridge` are removed, and the workspace plugin (including PDF
search and artifacts) is built directly into `monoharness` as `crates/workspace` (`__builtin-workspace`).

#### Scenario: Staged capability plugin answers discovery offline

- **WHEN** staged `plugin-web-search` (or optional bridge) starts with no live provider, session, or hardware
- **THEN** stdout carries only NDJSON and `body/discover` returns its declared capability ids

#### Scenario: Bridges use explicit mock modes only

- **WHEN** staged `plugin-a2a-bridge` or `plugin-ros2-bridge` is started for offline verification
- **THEN** it runs with `--mock-in-memory` (announced on stderr) and never contacts a live A2A peer or ROS 2 DDS runtime

### Requirement: Bundled Runtime Entry Points Survive CLI Staging

Staging `Mono-CLI` SHALL NOT remove or alter MonoHarness `plugins/cli` or its consumers: `monoharness-cli` keeps linking the `body_cli` library in-process and the Gateway `cli` preset keeps discovering `body-cli` by file name; the staged repository is an external standalone-binary copy only.

#### Scenario: Runtime still builds its bundled body-cli
- **WHEN** MonoHarness is built after `Mono-CLI` staging
- **THEN** `monoharness-cli` compiles against the bundled `plugins/cli` library exactly as before, with no manifest or source change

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

### Requirement: Built-In Workspace Serves PDF Capabilities Under One Identity

The built-in `crates/workspace` plugin (launched via `monoharness __builtin-workspace`) SHALL serve
`pdf.index`, `pdf.search`, `pdf.read_page`, `pdf.list`, and `pdf.delete` from the same `cap:workspace`
place as `workspace.*` and `artifact.*`, discoverable together in one sorted `body/discover`, with
`[pdf]`/`pdf_enabled` in `workspace.toml` as the only PDF configuration and `pdf_rag_index.json` in
the workspace state directory.

#### Scenario: PDF capability executes through the combined body
- **WHEN** `pdf.index` (bytes or blob_ref) then `pdf.search` are executed against the combined body at `cap:workspace` with a valid audience
- **THEN** indexing stores chunks in the workspace state dir and search returns page-cited hits

#### Scenario: PDF can be disabled without affecting workspace files
- **WHEN** `pdf_enabled = false` in `workspace.toml`
- **THEN** discover omits `pdf.*` capabilities, `pdf.*` execution yields unknown-capability, and `workspace.*` still executes

### Requirement: PDF Access Checks Are Preserved in the Merge

Merged PDF execution SHALL keep the standalone body's audience requirement, place-ownership refusal, held-action approval flow, and `blob/get` SHA-256 verification for attachment inputs.

#### Scenario: Wrong place and empty audience are refused
- **WHEN** a `pdf.search` action targets a place other than `cap:workspace` or carries an empty audience
- **THEN** it is refused (place) or typed-errored (audience) exactly as the standalone PDF body behaved

### Requirement: Harness Workspace Contains No External Plugin Sources

The MonoHarness Cargo workspace SHALL NOT contain `plugins/` sources for external plugins (messaging
adapters, web search, or third-party extensions). The sole built-in plugin crate is
`crates/workspace` (`__builtin-workspace`). Harness CI SHALL NOT build external plugin repositories;
each standalone plugin repository's own CI SHALL cover its crate.

#### Scenario: Workspace membership excludes external plugin directories

- **WHEN** `cargo metadata` is run on MonoHarness
- **THEN** no workspace member path is under `plugins/`, and `crates/workspace` is the built-in workspace extension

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

- **WHEN** `cleanroom-body` (or any harness crate needing `monoharness-body-sdk`) is
  built in the parent layout
- **THEN** its body-sdk dependency resolves from `../mono-sdk/sdk/rust` and the
  harness tree contains no `sdk/` directory
