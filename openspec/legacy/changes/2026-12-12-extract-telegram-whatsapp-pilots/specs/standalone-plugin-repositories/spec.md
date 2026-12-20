# standalone-plugin-repositories

## Purpose

Independent first-party plugin repositories (pilots: `Mono-Telegram`, `Mono-WhatsApp`) that preserve MonoHarness plugin IDs, binary names, config/state contracts, and Waist-2 v1 wire compatibility while consuming the shared versioned SDK, with MonoHarness cutover gated on local verification.

## ADDED Requirements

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
