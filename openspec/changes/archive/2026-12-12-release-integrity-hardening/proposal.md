# Proposal

## Why

Prebuilt installs currently fail open: a missing `SHA256SUMS.txt`, a missing
checksum entry, a missing hashing tool, or (on Windows) any checksum error is
logged and installation proceeds unverified, and most prebuilt failures fall
back implicitly to building from `main`. Separately, a manually dispatched
release builds whatever `main` HEAD is checked out while publishing under the
operator-supplied tag, so published assets may not correspond to the tagged
commit. `serde_json` is pinned at 1.0.154 in every lockfile, below the fixed
1.0.157 floor.

## What Changes

- **BREAKING**: Prebuilt install (`scripts/install.sh`, `scripts/install.ps1`)
  and `mono update` fail closed when the checksum manifest is absent, has no
  entry for the asset, contains an invalid entry, or the digest mismatches.
  Integrity failures abort with a clear error and MUST NOT trigger an implicit
  source-build fallback. Only explicitly requested source builds
  (`--from-source` / `MONO_FROM_SOURCE=1`) build from source.
- Manual release dispatch validates the tag (format and existence), resolves
  the exact commit SHA the tag points to, checks out that SHA in every build
  job, and asserts `HEAD` equals the resolved SHA before building. The SHA
  that is built is the SHA published under the tag.
- Update affected `serde_json` lockfiles to a compatible fixed release at
  least 1.0.157 and rerun `cargo deny`.
- Checksum verification is integrity checking over TLS transport only. It is
  not signed-artifact provenance and MUST NOT be described as such. Signed
  updates requiring trust roots are follow-up work outside this change.

## Capabilities

### New Capabilities
- `release-integrity`: Fail-closed prebuilt-install/update checksum behavior,
  no implicit source fallback on integrity failure, and manual-release
  tag-to-SHA pinning.

### Modified Capabilities

## Impact

- `scripts/install.sh`, `scripts/install.ps1`: tri-state prebuilt outcome
  (installed / unavailable-fallback / integrity-abort).
- `crates/cli/src/commands/update.rs`: installer-failure error reporting and
  shell-quoting of the version argument; no behavior change on success.
- `.github/workflows/release.yml`: tag validation + SHA resolution job;
  build jobs check out and assert the resolved SHA.
- Lockfiles: root `Cargo.lock`, `plugins/whatsapp/Cargo.lock`,
  `sdk/rust/Cargo.lock`, `fuzz/Cargo.lock` (`serde_json` >= 1.0.157).
- Tests: isolated installer fixtures (stubbed download layer, benign failure
  cases only) plus `update` unit tests.
