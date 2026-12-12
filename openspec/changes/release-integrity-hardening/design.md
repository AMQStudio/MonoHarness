# Design

## Context

`scripts/install.sh`: `verify_sha256` warns and returns 0 when the checksum
entry is absent or no hashing tool exists; the manifest download is optional
(`if curl ...; then verify; fi`); `main` falls back to `install_from_source`
on any `install_prebuilt` non-zero return. `scripts/install.ps1` mirrors
this: the whole checksum block is wrapped in `catch { Write-Warn "Skipping
SHA256 check" }`, and `Try-InstallPrebuilt` returns `$false` on any error,
which the caller treats as "fall back to source". `.github/workflows/release.yml`
dispatches build the default checkout ref (branch HEAD) but publish under
`github.event.inputs.tag`. `mono update` (`crates/cli/src/commands/update.rs`)
delegates to the installer script and already propagates a non-zero installer
exit as an error, but interpolates the version argument unquoted into a
`bash -c` pipeline.

## Goals / Non-Goals

**Goals:**

- Fail closed on absent/invalid/mismatched checksums in both installers.
- Make the integrity-vs-unavailable distinction structural, so a future edit
  cannot silently reintroduce fallback-on-integrity-failure.
- Pin manual (and tag-push) releases to the exact peeled commit SHA of the
  validated tag.
- Raise `serde_json` lockfiles to >= 1.0.157 with `cargo deny` evidence.

**Non-Goals:**

- Signed artifacts, signature verification, trust roots, or provenance
  attestation. TLS + unsigned `SHA256SUMS.txt` is integrity checking only.
- Changing source-build behavior, asset naming, or release asset contents.
- Any runtime-crate behavior beyond `update` error reporting/quoting.

## Decisions

- **Tri-state prebuilt outcome.** Shell: `install_prebuilt` returns 0
  (installed), 1 (unavailable: unsupported target, unknown latest tag, asset
  download failure, unreadable archive — caller may fall back), 2 (integrity
  failure — caller aborts, never falls back). PowerShell: `$true` / `$false`
  / `throw` (integrity failures throw with an integrity-specific message;
  `$ErrorActionPreference = "Stop"` aborts before the fallback branch).
  Alternatives rejected: encoding integrity failure solely in exit code 1
  (indistinguishable from unavailable, which is how the current bug arose);
  always aborting on any prebuilt failure (breaks the documented
  no-asset fallback and old-release installs).
- **Strict entry parsing.** The digest is accepted only if exactly 64 hex
  digits (case-insensitive compare). Anything else is an integrity failure,
  not "no entry".
- **Release SHA resolution in a dedicated job.** A `resolve` job validates
  the tag against `^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$`, resolves
  `refs/tags/<tag>` and its peeled `^{commit}` via `git ls-remote`, and
  outputs `tag` + `sha`. Build jobs `actions/checkout` with `ref: <sha>` and
  assert `git rev-parse HEAD` equals it. Publish reuses the same outputs for
  `tag_name`. Alternative rejected: `ref: <input tag>` on checkout alone —
  it relies on checkout fetching the tag ref and does not prove annotated-tag
  peeling or give publish/build a single shared SHA value.
- **Lockfile-only dependency bump.** Manifests already require
  `serde_json = "1"`; `cargo update -p serde_json` per lockfile moves the
  pin without manifest edits. `cargo deny check` is the gate.
- **Fixture verification without network.** Installer behavior is verified
  with a stubbed download layer (PATH-shimmed `curl` for `install.sh`) serving
  local fixture assets/manifests covering: valid, missing manifest, missing
  entry, malformed entry, mismatched digest, asset 404 fallback, and explicit
  `--from-source` with a stubbed `git`/`cargo`. No hostile input, no PoC.
  `install.ps1` has no local PowerShell runtime; its logic mirrors the shell
  tri-state and is verified by inspection plus syntax sanity checks.

## Risks / Trade-offs

- [Older releases without `SHA256SUMS.txt` assets will now abort in prebuilt
  mode instead of installing unverified] → Intended fail-closed behavior;
  users can explicitly `--from-source` or pin a source checkout. The error
  message says so.
- [`git ls-remote` tag peeling differs between lightweight and annotated
  tags] → Resolve both refs and prefer the `^{commit}` peeled line; build
  assertion on `HEAD` catches any mismatch before compilation.
- [PowerShell path cannot be executed locally (no `pwsh`)] → Keep the script
  structurally parallel to the tested shell script; report the execution gap
  honestly rather than claiming a Windows run.

## Migration Plan

No data migration. Rollback is a plain revert of the touched scripts,
workflow, `update.rs`, and lockfiles. Existing installs are unaffected until
their next install/update, which then verifies checksums or aborts.
