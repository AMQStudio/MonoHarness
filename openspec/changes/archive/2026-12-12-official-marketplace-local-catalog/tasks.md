# Tasks

## 1. Versioned official catalog data

- [x] 1.1 Add embedded `official-catalog.json` (`schema_version: 1`) listing `telegram` and
  `whatsapp` with publisher, version `0.1.0`, platform, kind/tier, binary, Waist-2 range,
  requested access (secret names, pairing, network), and unverified local-build artifact
  metadata with null URL/digest/signature — verify by parsing it in the tests of group 2.
- [x] 1.3 Add validated multilingual snapshot copy (`id` default, `en` fallback; unprefixed
  `Telegram`/`WhatsApp` titles; requested → default → `en` → preset resolution) with CLI
  `--locale` and friendly-first text output — verify with gateway locale tests and CLI
  catalog text/JSON locale tests. Extraction-owned source metadata ingestion stays a later
  gate; no copy for unintegrated plugins.
- [x] 1.2 Document later gates (signed metadata, artifact authenticity, per-plugin credential
  confinement, formal upgrade/rollback, future UI, release process) in design.md — verify
  the gates section exists and states online install stays disabled until they land.

## 2. Gateway marketplace module and query surface

- [x] 2.1 Implement `crates/gateway/src/marketplace.rs`: strict-types catalog parse,
  structural validation, preset cross-validation, Waist-2 compatibility, computed
  fail-closed online-install approval, SHA-256 fixture verification, and query-value
  builders — verify with unit tests covering shipped catalog, drift/duplicate/invalid-range
  rejection, verified-without-digest rejection, and fixture match/tamper cases.
- [x] 2.2 Export the marketplace types from `crates/gateway/src/lib.rs` and wire owner
  `marketplace_catalog` / `marketplace_info` plus admin `marketplace.catalog` /
  `marketplace.info` dispatch — verify with `cargo test -p monoagens-gateway marketplace`.
- [x] 2.3 Run `cargo clippy -p monoagens-gateway --all-targets -- -D warnings` — verify clean. — DONE per prior-session final clippy run.

## 3. CLI catalog query and fixture lifecycle proof

- [x] 3.1 Add `plugin catalog [id]` subcommand (text and `--json`, read-only, unknown ID
  fails) in `crates/cli` — verify with CLI integration tests for list, single entry, and
  unknown ID.
- [x] 3.2 Add offline fixture install/upgrade/rollback/remove integration test using local
  fixture files via existing `plugin install --command` (never executed, `.bak` asserted) —
  verify with `cargo test -p monoagens-cli --test marketplace_tests` plus the existing
  `plugin_ux_tests` still passing. — DONE: `crates/cli/tests/marketplace_tests.rs::cli_plugin_fixture_install_upgrade_rollback_remove_offline` exists; CLI suite green in prior-session final run.

## 5. Extraction metadata ingestion

- [x] 5.1 Add `scripts/generate-official-catalog.py` ingesting the extraction
  `plugin-metadata.json` manifests (id/en display names, summaries, descriptions, setup
  guidance, permissions, labels, technical capabilities) into the embedded catalog with
  reproducible offline output and no absolute paths — verify statically by re-running the
  generator and comparing SHA-256, plus `jq` validation; coordinator reruns Rust tests.
- [x] 5.2 Align locale resolution (absent → catalog default `id`; explicit → primary
  subtag → `en` → canonical preset) and expose localized fields (`description`,
  `setup_guidance`, `permissions`, `labels`, entry `capabilities`) through Gateway/CLI —
  verify via updated gateway/CLI tests on coordinator rerun. — DONE: implemented in `crates/gateway/src/marketplace.rs` (`copy_for_locale`, `info_query_value_for_locale`); gateway/CLI tests green in prior-session final run.

## 4. Verification

- [x] 4.1 Run `openspec validate official-marketplace-local-catalog --strict` — verify valid.
- [x] 4.2 Run targeted tests for touched crates (`monoagens-gateway` marketplace tests,
  CLI catalog/plugin tests) after the last edit — verify green; report any pre-existing
  unrelated failure without fixing it. — DONE per prior-session final run (gateway marketplace 13 tests, presets 3, CLI catalog/plugin within 34 green); no unrelated failures reported.
