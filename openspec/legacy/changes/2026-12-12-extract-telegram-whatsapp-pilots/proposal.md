# Proposal

## Why

Owner approved one independent repository per first-party plugin, piloting `Mono-Telegram` and `Mono-WhatsApp`. The two messaging bodies are the highest-coupling production plugins (Kit + SDK + protocol), so extracting them first proves the reusable SDK/versioning/release pattern for all later plugins without touching the release-hardening worktree or the original checkout.

## What Changes

- Stage `Mono-Telegram` (`body-telegram`, plugin id `telegram`) and `Mono-WhatsApp` (`body-whatsapp`, plugin id `whatsapp`) as independent local Git repositories outside any MonoHarness checkout, each with its own Cargo metadata, lockfile, tests, CI/release workflow drafts, and `EXTRACTION.md` attribution to MonoHarness source commit `292c7435`.
- Stage a shared versioned SDK repository (`Mono-SDK`: `monoagens-protocol` + `monoagens-body-sdk` + `monoagens-body-kit`, all `0.1.0`) consumed via portable sibling-relative path dependencies carrying a `version = "0.1.0"` requirement, so publishing to crates.io later needs no manifest rewrite. No absolute/home paths.
- Preserve Waist-2 v1 (`monoagens.body.v1`, protocol `1.0`), binary names, `plugins/telegram.toml` / `plugins/whatsapp.toml` config names, `MONOAGENS_PLUGIN_CONFIG` / `MONOAGENS_PLUGIN_STATE_DIR` env contract, plugin state and pairing/session storage, and wire compatibility. Gateway plugin presets (`telegram`/`whatsapp`, binary discovery by file name) remain in MonoHarness unchanged.
- Reconcile the pre-existing owner delta in the original checkout (`plugins/telegram/src/lib.rs`, `MONOAGENS_TG_USERNAME_ACTORS` username-to-actor resolution) only inside the staged `Mono-Telegram` repository as a separate commit, with the patch preserved for audit. The original checkout is never edited, committed, moved, or overwritten.
- **Non-breaking for MonoHarness:** `plugins/telegram` and `plugins/whatsapp` stay in place. Removal/cutover is gated on independent tests plus install/upgrade compatibility via local fixtures (offline stdio conformance smoke, config/state fixtures); no folder move, remote creation, push, publication, real platform pairing, or paid provider calls in this change.
- Protocol and conformance authority (`crates/protocol`, `crates/conformance`) stays in MonoHarness; extracted repos consume the SDK and report the conformance-binary dependency as an explicit gate until the SDK/conformance tooling is published.

## Capabilities

### New Capabilities

- `standalone-plugin-repositories`: Independent first-party plugin repositories preserving plugin IDs, binary names, config/state contracts, and Waist-2 v1 wire compatibility, consuming the shared versioned SDK and gated from MonoHarness cutover until independent verification passes.

### Modified Capabilities

- `messaging-bodies-telegram-whatsapp`: Location note only — the canonical bodies gain staged standalone repositories; behavior, capabilities, places, and conformance requirements are unchanged. No requirement text is modified by this change.

## Impact

- New local-only repositories under a staging parent outside the MonoHarness git checkout; no changes to runtime crates, Gateway presets, TUI, installer/updater, or release-hardening work.
- Affected MonoHarness files: only this change's OpenSpec artifacts in the `mono-plugin-extraction` worktree.
- Risks: unpublished SDK forces sibling-path builds (mitigated by `version`+relative `path` and a documented publish gate); Telegram owner delta must not be lost or double-applied at cutover (mitigated by a separate staged commit plus preserved patch).
