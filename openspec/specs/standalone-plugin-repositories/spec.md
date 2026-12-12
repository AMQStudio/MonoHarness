# standalone-plugin-repositories Specification

## Purpose

Independent first-party plugin repositories (pilots: `Mono-Telegram`, `Mono-WhatsApp`) that preserve MonoHarness plugin IDs, binary names, config/state contracts, and Waist-2 v1 wire compatibility while consuming the shared versioned SDK, with MonoHarness cutover gated on local verification.

## Requirements

### Requirement: Standalone Repositories Preserve Plugin Identity and Wire Compatibility

Each extracted messaging-body repository SHALL build a binary with the identical file name (`body-telegram` / `body-whatsapp`), plugin configuration names (`telegram.toml` / `whatsapp.toml` via `MONOAGENS_PLUGIN_CONFIG`), and state-directory contract (`MONOAGENS_PLUGIN_STATE_DIR` / `MONOAGENS_BODY_STATE_DIR`) as its MonoHarness source, speaking Waist-2 `monoagens.body.v1` (protocol `1.0`, compatibility `(M_msg == M_gw) && (m_msg <= m_gw)`).

#### Scenario: Extracted binary answers discovery identically offline
- **WHEN** the staged `body-telegram` is started without `TELEGRAM_BOT_TOKEN` (or the staged `body-whatsapp` without a paired session)
- **THEN** stdout carries only NDJSON and `body/discover` returns the same capability ids as the MonoHarness build

#### Scenario: Existing config and state are reused in place
- **WHEN** the staged binary runs with `MONOAGENS_PLUGIN_CONFIG` and `MONOAGENS_PLUGIN_STATE_DIR` pointing at state created by the MonoHarness build
- **THEN** it reads the same files without migration, rename, or format change

### Requirement: Shared Versioned SDK With Portable Overrides

Extracted repositories SHALL depend on `monoagens-body-sdk` and `monoagens-body-kit` (via `monoagens-protocol`) by sibling-relative paths carrying `version = "0.1.0"` requirements, with no absolute or home-directory paths, so crates.io publication later removes only the `path` component. Protocol and conformance authority SHALL remain in MonoHarness.

#### Scenario: Side-by-side staging builds without the MonoHarness checkout on the path
- **WHEN** `Mono-SDK`, `Mono-Telegram`, and `Mono-WhatsApp` are cloned side by side in a staging directory
- **THEN** `cargo test` in each plugin repository resolves the SDK from the sibling-relative path and passes

#### Scenario: Unpublished SDK is a reported gate, not a silent breakage
- **WHEN** a plugin repository is cloned without its SDK sibling before SDK publication
- **THEN** `EXTRACTION.md` names the missing sibling/crate versions as the dependency gate instead of implying standalone buildability

### Requirement: Ownership Delta Is Preserved Outside the Original Checkout

Pre-existing uncommitted changes in the original MonoHarness checkout SHALL NOT be edited, committed, moved, or overwritten by extraction; the Telegram username-mapping delta (`MONOAGENS_TG_USERNAME_ACTORS`) SHALL be reconciled only as a separate commit (with the verbatim patch preserved) inside staged `Mono-Telegram`, keeping the `tg:user:<id>` fallback when the variable is unset.

#### Scenario: Original checkout untouched, delta present in staging
- **WHEN** extraction completes
- **THEN** the original checkout still shows the same uncommitted `plugins/telegram/src/lib.rs` modification and untracked freeze inventories, and staged `Mono-Telegram` contains the delta as its own commit with `docs/owner-delta-telegram.patch`

### Requirement: Cutover From MonoHarness Is Gated, Reversible, and Local

Extraction SHALL NOT remove or replace `plugins/telegram` or `plugins/whatsapp` in MonoHarness, create remotes, publish, pair real accounts, or call paid providers. Cutover SHALL require independent tests plus install/upgrade compatibility via local fixtures before any source is removed from MonoHarness.

#### Scenario: Staging is deletable without affecting MonoHarness
- **WHEN** the staging repositories are deleted before cutover
- **THEN** MonoHarness builds `body-telegram` and `body-whatsapp` from `plugins/` exactly as before

### Requirement: Remaining First-Party Plugins Stage Independently

Each of the nine repositories SHALL build its identical binary name (`plugin-workspace`, `plugin-web-search`, `plugin-pdf-reader`, `body-mcp-bridge`, `body-voice`, `plugin-a2a-bridge`, `plugin-ros2-bridge`, `body-sim-actuator`, `body-cli`) with independent Cargo metadata/lockfile and tests moved verbatim, consuming `Mono-SDK` via portable sibling-relative paths while the SDK remains unpublished.

#### Scenario: Staged capability plugin answers discovery offline
- **WHEN** staged `plugin-workspace` (or web-search/pdf-reader/mcp-bridge/voice/sim-actuator) starts with no live provider, session, or hardware
- **THEN** stdout carries only NDJSON and `body/discover` returns the same capability ids as the MonoHarness build

#### Scenario: Bridges use explicit mock modes only
- **WHEN** staged `plugin-a2a-bridge` or `plugin-ros2-bridge` is started for offline verification
- **THEN** it runs with `--mock-in-memory` (announced on stderr) and never contacts a live A2A peer or ROS 2 DDS runtime

### Requirement: Bundled Runtime Entry Points Survive CLI Staging

Staging `Mono-CLI` SHALL NOT remove or alter MonoHarness `plugins/cli` or its consumers: `crates/cli` keeps linking the `body_cli` library in-process and the Gateway `cli` preset keeps discovering `body-cli` by file name; the staged repository is an external standalone-binary copy only.

#### Scenario: Runtime still builds its bundled body-cli
- **WHEN** MonoHarness is built after `Mono-CLI` staging
- **THEN** `crates/cli` compiles against the bundled `plugins/cli` library exactly as before, with no manifest or source change

### Requirement: Cutover Remains Gated and Reversible for This Batch

This batch SHALL NOT remove any plugin source from MonoHarness, change the production install path, create remotes, publish, or release; deletion of any staged repository SHALL leave MonoHarness builds unchanged.

#### Scenario: Staging deletion is a no-op for MonoHarness
- **WHEN** any staged batch-2 repository is deleted before an owner-approved cutover
- **THEN** all eleven Gateway presets resolve their binaries from MonoHarness exactly as before

### Requirement: Merged Workspace Serves PDF Capabilities Under One Identity

Staged `Mono-Workspace` SHALL serve `pdf.index`, `pdf.search`, `pdf.read_page`, `pdf.list`, and `pdf.delete` from the same `plugin-workspace` binary and `cap:workspace` place as `workspace.*`, discoverable together in one sorted `body/discover`, with `[pdf]`/`pdf_enabled` in `workspace.toml` as the only PDF configuration and `pdf_rag_index.json` in the workspace state directory.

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
