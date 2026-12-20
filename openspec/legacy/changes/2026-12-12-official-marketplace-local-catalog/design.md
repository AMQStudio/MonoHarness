# Design

## Context

Existing surfaces inspected before designing:

- `crates/gateway/src/plugin_presets.rs`: canonical preset registry (`all_plugin_presets`,
  `find_plugin_preset`, `discover_builtin_binary`) with `telegram` (`body-telegram`,
  `TELEGRAM_BOT_TOKEN` secret hint) and `whatsapp` (`body-whatsapp`, pairing required) as
  Production adapters. Consumed unchanged by CLI (`crates/cli/src/commands/plugin.rs`:
  list/install/enable/disable/remove), Gateway `config.schema` (`plugin_presets` field), and
  TUI. Presets carry no version, publisher, platform, Waist-2 range, or verification state.
- Gateway admin (`crates/gateway/src/admin.rs`, owner-only NDJSON JSON-RPC on
  `gateway.sock`): `plugins.list` returns supervisor runtime state only;
  `config.schema` embeds presets. Neither is a catalog.
- `crates/protocol/src/version.rs`: `CURRENT_PROTOCOL_VERSION = 1.0`, compatibility rule
  `(M_msg == M_gw) && (m_msg ≤ m_gw)` via `ProtocolVersion::is_compatible_with`.
- CLI install writes plugin tables via `update_config_with_backup`, which first writes a
  `.bak` copy and preserves comments — a safely reversible, offline install path.
- Gateway already exposes `sha256_hex` (attachments) and depends on `monoagens-protocol`.

Both plugin crates are workspace version `0.1.0` (telegram via `version.workspace = true`,
whatsapp declares `0.1.0`). There are no releases, download URLs, or signing keys anywhere.

## Goals / Non-Goals

**Goals:**

- Versioned official catalog in this repo listing telegram/whatsapp (IDs unchanged) with
  publisher, version, platform, Waist-2 compatibility, requested access, and artifact
  verification metadata.
- One minimal shared Gateway query surface (`marketplace.catalog`, `marketplace.info`) on the
  existing admin socket, plus CLI `plugin catalog`, consuming the same embedded data.
- Fail-closed verification semantics: missing/invalid metadata is never approval.
- Offline fixture-only install/upgrade/rollback proof through the existing CLI install path.

**Non-Goals:**

- No releases, download URLs, hosted registry, or network downloads/execution.
- No online install path; no signature verification claim.
- No TUI/Web UI, no Telegram/WhatsApp extraction, no installer/release/updater changes.
- No changes to `plugins.list`, `config.schema`, presets, or plugin binaries.

## Decisions

- **Catalog lives in the Gateway crate, embedded.** `crates/gateway/src/official-catalog.json`
  is parsed from `include_str!` by new `crates/gateway/src/marketplace.rs`. Mirrors the
  embedded provider catalog pattern (`crates/reason/src/model/catalog.toml`) and guarantees
  the binary served by Gateway/CLI is the reviewed in-repo catalog. Alternative (top-level
  file read at runtime) rejected: path-dependent, easy to skew, not installable.
- **Strict, deny-unknown-fields parsing + two validation layers.** Structural validation
  (schema version supported, unique non-empty ids, publisher/version/platform present,
  Waist-2 min ≤ max, verified-status requires 64-hex SHA-256) and cross-validation against
  presets (id exists; display name, description, kind, tier, binary, secret names, and
  pairing flag must match the preset). Tests enforce both on the shipped catalog, so the
  catalog cannot drift from the preset registry silently.
- **Requested access is names and flags only.** `secrets` lists env/secret *names* from the
  preset `secret_hints` (never values), `pairing_required` mirrors `needs_pairing`,
  `network_access: true` for telegram/whatsapp because both are network messaging adapters.
- **Verification is fail-closed and computed, not trusted from JSON.** Shipped entries are
  `local_build` with null URL/digest/signature and `verification_status: "unverified"`.
  `is_approved_for_online_install()` is computed from status + digest shape, never from a
  serialized boolean, so a hand-edited fixture cannot self-approve. SHA-256 checking exists
  (`verify_artifact_sha256` against `sha256_hex`) for offline fixture packages; signature
  verification is **not** implemented and not claimed (`signature: null`).
- **Platform is `any` with `kind: "local_build"`.** No prebuilt artifact is offered in this
  slice; binaries are built from workspace source on the operator host (existing preset
  `build_hint`). `any` records that no platform-specific prebuilt is claimed — it is not a
  support promise for unbuilt artifacts.
- **New admin methods, existing methods untouched.** `marketplace.catalog` / `marketplace.info`
  on the owner admin socket are the shared surface for future TUI/Web; `plugins.list`
  (runtime state) and `config.schema` (presets) keep their contracts. Query JSON enriches
  each entry with the computed `approved_for_online_install` flag.
- **CLI `plugin catalog` is read-only** and shares the Gateway types/functions (the CLI
  already reads presets/config directly). Install/upgrade/rollback proof reuses the
  existing install/remove commands with `--command` pointing at local fixture files that
  are never executed.

- **Multilingual public copy is generated from extraction manifests.** The plugin
  extraction change owns per-plugin `plugin-metadata.json` (schema 1: locales `id`/`en`
  with display_name/summary/description/setup_guidance/permissions/labels, technical
  binary/capabilities, fallback `[requested, en, canonical_name]`). `scripts/generate-
  official-catalog.py` ingests those manifests offline into the embedded catalog
  (catalog_version `1.1.0`, fixed field order, sorted locales/labels; re-running is
  byte-identical) — no absolute paths in output, no runtime sibling dependency. Locale
  resolution in the catalog mirrors the manifest fallback with the catalog default for
  absent preference: absent → `id`; explicit → primary subtag → `en` → canonical preset
  copy. Titles are brand names (`Telegram`, `WhatsApp`), never `Mono-*` repo names;
  validation rejects Mono-prefixed titles and empty name/summary/description. Only
  telegram/whatsapp ship now; planned combined entries (for example File dan Dokumen) are
  not advertised before integration.

## Risks / Trade-offs

- [Catalog/preset drift] → cross-validation in unit tests fails CI on mismatch.
- [False sense of security from a catalog] → entries ship unverified; docs and query output
  say so; online install has no code path in this slice.
- [Embedded catalog staleness in installed binaries] → acceptable for a local-first slice;
  signed, updatable metadata is a later gate below.
- [Fixture proof is config-level, not binary-swapping] → honest scope: existing
  infrastructure reverses config safely (`.bak` + remove); binary upgrade/rollback
  mechanics are a later gate, not claimed here.

## Later gates (explicitly deferred, prerequisites for online installation)

1. **Signed catalog metadata**: catalog signature, key custody/rotation, and verification
   before trust — prerequisite for any online catalog fetch. (Extraction metadata
   ingestion is done via the generator; keep regenerating on manifest changes.)
2. **Artifact authenticity**: release artifacts with digests + signatures verified against
   the signed catalog; only then may `verification_status` become verified for shipped
   entries and `download_url` appear.
3. **Per-plugin credential confinement**: today secrets forward from shared `secrets.toml`
   `[env]`; per-plugin credential scoping/isolation must land before enabling online
   installs that request credentials.
4. **Formal upgrade/rollback behavior**: binary replacement, version pinning, failed-upgrade
   recovery, and downgrade policy (this slice proves only config-level fixture flow).
5. **Future UI**: TUI/Web marketplace views consuming `marketplace.catalog` / `marketplace.info`;
   no UI is built in this slice.
6. **Release process**: owner forbids releases for now; nothing here publishes artifacts.