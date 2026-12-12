# Proposal

## Why

MonoHarness already has a shared built-in plugin preset registry
(`crates/gateway/src/plugin_presets.rs`) consumed by CLI, Gateway `config.schema`, and TUI, but
no versioned official catalog records per-plugin publisher, version, platform, Waist-2
compatibility, requested access, or artifact verification state. The owner approved an official
marketplace as a feature within MonoHarness — a versioned official catalog in this repository
plus one shared Gateway API for future Mono-TUI and Mono-Web — with no separate Mono-Registry
repository or hosted service, and explicitly no releases for now. Without catalog metadata and a
shared query surface, every future UI would invent its own plugin listing, and unverified
artifacts could be mistaken for approved ones.

## What Changes

- Add a versioned official catalog (`schema_version: 1`) embedded in the Gateway crate listing
  Telegram (`telegram`) and WhatsApp (`whatsapp`) with their existing preset IDs unchanged.
  Every entry records publisher, version (workspace `0.1.0`, not a release claim), kind/tier,
  binary, platform, Waist-2 compatibility range, requested access (secret *names* only, pairing
  requirement, network access), and artifact verification metadata.
- Artifact metadata in this slice is honest by construction: `kind: "local_build"`,
  `download_url: null`, `sha256: null`, `signature: null`,
  `verification_status: "unverified"`. No release URLs are invented and no signature
  verification is claimed. Missing or invalid verification metadata is never treated as
  approval: an entry is approved for online installation only when its verification status is
  verified **and** a well-formed SHA-256 digest is present and matches the artifact bytes.
- Add a minimal shared Gateway query surface over the existing owner admin socket:
  `marketplace.catalog` (all entries) and `marketplace.info` (one entry by id), alongside the
  existing `plugins.list` / `config.schema` surfaces, which stay unchanged. CLI, future TUI, and
  future Web all consume the same Gateway types/JSON.
- Add `monoagens plugin catalog [id]` to the CLI: lists or shows official catalog entries (text
  or `--json`), reading the same embedded catalog the Gateway serves. It performs no downloads
  and no installs.
- Catalog entries carry beginner-friendly localized public copy generated reproducibly
  offline from the extraction-owned `plugin-metadata.json` manifests (telegram/whatsapp)
  by `scripts/generate-official-catalog.py`: display names, summaries, descriptions,
  setup guidance, permission text, capability labels, and capability ids are ingested
  verbatim for `id` and `en`; the committed catalog embeds the generated snapshot with
  no absolute paths and no runtime sibling-repo dependency. Brand titles stay
  `Telegram`/`WhatsApp` (never `Mono-Telegram`/`Mono-WhatsApp`, repository names only).
  Locale resolution: absent preference uses catalog default `id`; an explicit locale tries
  its primary subtag, then `en`, then canonical preset copy. Default text output leads
  with the localized summary; Waist-2, IDs,
  digests, and transport terms stay in technical detail or machine-readable JSON.
- Prove install/upgrade/rollback offline with fixture-only packages through the existing
  reversible CLI path (install with an explicit local `--command` path, upgrade by
  reinstalling with a second fixture path, rollback by reinstalling the first, remove to
  undo), backed by the existing `update_config_with_backup` `.bak` mechanism. Fixture
  packages are local files created by tests and are never executed; no network access, no
  real Telegram/WhatsApp accounts, and no installer/release/updater files are touched.
- Explicitly document later gates: signed catalog metadata, per-plugin credential
  confinement, formal binary upgrade/rollback behavior, and future TUI/Web UI. Online
  installation stays disabled until artifact authenticity and credential confinement land.

## Capabilities

### New Capabilities
- `official-plugin-marketplace`: the versioned in-repo official catalog (publisher, version,
  platform, Waist-2 compatibility, requested access, artifact verification metadata), its
  validation/verification rules, and the shared Gateway query surface
  (`marketplace.catalog` / `marketplace.info`) for CLI, future TUI, and future Web.

### Modified Capabilities
- `cli-plugin-lifecycle-and-ux`: the `plugin` command family gains a read-only
  `plugin catalog [id]` query against the official catalog; existing
  list/install/enable/disable/remove behavior is unchanged.

## Impact

- New: `crates/gateway/src/marketplace.rs` + embedded `official-catalog.json`, Gateway admin
  methods `marketplace.catalog` / `marketplace.info`, CLI `plugin catalog` subcommand.
- Unchanged: preset IDs (`telegram`, `whatsapp`), `plugins.list`, `config.schema`,
  Telegram/WhatsApp plugin code, installer/release/updater files.
- No new dependencies (SHA-256 reuses the Gateway's existing `sha256_hex`), no network, no
  releases, no hosted registry.