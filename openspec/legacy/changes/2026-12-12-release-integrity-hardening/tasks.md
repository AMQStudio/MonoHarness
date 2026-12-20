# Tasks

## 1. Fail-closed prebuilt installers

- [x] 1.1 `scripts/install.sh`: tri-state `install_prebuilt` (0 installed /
  1 unavailable / 2 integrity abort); strict 64-hex entry parsing; missing
  manifest, missing entry, malformed entry, missing hash tool, and mismatch
  all return 2 and never reach `install_from_source`. Verify with the isolated
  fixture harness (task 2.1): valid installs; each integrity case exits
  non-zero with no source build; asset-404 still falls back.
- [x] 1.2 `scripts/install.ps1`: mirror the tri-state (`$true`/`$false`/
  `throw` integrity errors); remove the "Skipping SHA256 check" path. Verify
  by inspection against the shell logic and a bracket/syntax sanity check,
  reporting that no local PowerShell runtime exists for execution.

## 2. Installer fixture tests

- [x] 2.1 Add `scripts/install-fixtures.sh`: stubbed `curl` (and stubbed
  `git`/`cargo` for the source path) serving local fixture archives and
  manifests; assert installed/not-installed and fallback/no-fallback per
  case above. Verify: `bash scripts/install-fixtures.sh` passes all cases.

## 3. Update command reporting

- [x] 3.1 `crates/cli/src/commands/update.rs`: shell-quote the version (and
  installer URL) in the non-Windows pipeline; make installer-failure errors
  distinguish explicit source mode from prebuilt/integrity abort; add unit
  tests for quoting and error selection. Verify:
  `cargo test -p monoagens-cli update` passes.

## 4. Release workflow tag pinning

- [x] 4.1 `.github/workflows/release.yml`: add `resolve` job validating tag
  format/existence and resolving the peeled commit SHA; build jobs check out
  the SHA and assert `HEAD` matches; publish uses the validated tag/SHA
  outputs. Verify: YAML parses, and a local `git ls-remote` dry-run of the
  resolution logic against a fixture remote returns the tagged commit.

## 5. Dependency remediation

- [x] 5.1 Bump `serde_json` to >= 1.0.157 in root, `plugins/whatsapp`,
  `sdk/rust`, and `fuzz` lockfiles via `cargo update -p serde_json`; verify
  each lockfile's `serde_json` version with grep.
- [x] 5.2 Rerun `cargo deny check` on the root workspace; verify it exits 0
  (or report pre-existing failures unchanged, with evidence they predate
  this change).

## 6. Verification and honesty checks

- [x] 6.1 `shellcheck`/`bash -n` on both shell scripts; `cargo test` for the
  cli crate; `openspec validate release-integrity-hardening --strict`.
- [x] 6.2 Grep touched user-facing text for "signed"/"provenance" claims;
  confirm checksum language only, and note signed-update trust-root work as
  separate remaining scope in the delivery report.

## Workflow follow-up

- Archive the change after review requirements are satisfied; do not archive
  as part of this implementation diff.
- Signed-update verification (trust roots, signature checking) is a separate
  subsequent change.
