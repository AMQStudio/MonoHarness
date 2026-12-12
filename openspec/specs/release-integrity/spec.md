# release-integrity Specification

## Purpose

Prebuilt MonoHarness installs and updates must verify integrity fail-closed,
must never silently substitute a source build for a failed integrity check,
and manual releases must build the exact commit a validated tag names.

## Requirements

### Requirement: Prebuilt install requires a valid matching checksum

A prebuilt install SHALL download `SHA256SUMS.txt` for the release, SHALL
require an entry naming the exact asset being installed, SHALL require that
entry to be a well-formed 64-hex-digit SHA-256 digest, and SHALL compare it
against the downloaded asset's digest before extracting or installing
anything. Absence of the manifest, absence of a matching entry, a malformed
entry, an unavailable hashing tool, or a digest mismatch SHALL abort the
install.

#### Scenario: Matching checksum installs
- **WHEN** the manifest contains a well-formed entry equal to the asset digest
- **THEN** the install proceeds and reports the checksum as verified

#### Scenario: Missing manifest aborts
- **WHEN** `SHA256SUMS.txt` cannot be downloaded for the release
- **THEN** the install aborts with an integrity error and installs nothing

#### Scenario: Missing entry aborts
- **WHEN** the manifest has no entry for the asset
- **THEN** the install aborts with an integrity error and installs nothing

#### Scenario: Malformed entry aborts
- **WHEN** the matching entry is not exactly 64 hex digits
- **THEN** the install aborts with an integrity error and installs nothing

#### Scenario: Mismatched digest aborts
- **WHEN** the asset digest differs from the manifest entry
- **THEN** the install aborts with an integrity error and installs nothing

### Requirement: Integrity failures never fall back to a source build implicitly

An integrity failure during prebuilt install or update SHALL terminate the
operation with a non-zero status and a message naming the integrity failure.
It SHALL NOT trigger a source build. A source build SHALL occur only when the
user explicitly requested `--from-source`, or when no prebuilt asset exists
for the platform/release at all (unsupported target, unknown release, or
asset download 404 before any integrity check).

#### Scenario: Integrity failure does not build from source
- **WHEN** checksum verification fails in default (prebuilt) mode
- **THEN** the installer exits non-zero and does not clone or build source

#### Scenario: Explicit source build is unaffected
- **WHEN** the user passes `--from-source`
- **THEN** the installer builds from source exactly as before

#### Scenario: No prebuilt asset falls back as before
- **WHEN** no release asset exists for the platform or release tag
- **THEN** the installer reports no prebuilt release and falls back to source

### Requirement: Manual release builds the exact validated tag SHA

A manually dispatched release SHALL validate the supplied tag's format,
SHALL require that the tag exists, SHALL resolve the commit SHA the tag
points to (peeled for annotated tags), and SHALL build that exact SHA in
every build job, verifying the checked-out `HEAD` equals the resolved SHA.
The release SHALL be published under the same validated tag. A dispatch
whose tag is malformed or nonexistent SHALL fail before any build.

#### Scenario: Manual dispatch builds the tagged commit
- **WHEN** `workflow_dispatch` supplies an existing tag `vX.Y.Z`
- **THEN** every build job checks out the resolved commit SHA for `vX.Y.Z`,
  asserts `HEAD` equals it, and the publish job releases under `vX.Y.Z`

#### Scenario: Nonexistent or malformed tag fails before building
- **WHEN** `workflow_dispatch` supplies a malformed or nonexistent tag
- **THEN** the workflow fails in the resolution step and builds nothing

#### Scenario: Tag push is unchanged
- **WHEN** a `v*` tag is pushed
- **THEN** the same validation and SHA pinning apply and the release builds
  the tagged commit

### Requirement: Checksum verification is not described as signed provenance

Install, update, and release documentation and output SHALL describe SHA-256
checksum verification only as integrity checking. TLS transport plus an
unsigned checksum manifest SHALL NOT be called signed, authenticated-origin,
or provenance-verified. Signed update verification requiring trust roots is
out of scope for this capability and remains separate follow-up work.

#### Scenario: Honest labeling
- **WHEN** an install succeeds after checksum verification
- **THEN** user-facing text refers to checksum/integrity verification, not
  signature or provenance verification

### Requirement: Locked serde_json meets the fixed floor

Every Cargo lockfile in the repository that resolves `serde_json` SHALL pin
a compatible release at least 1.0.157, and `cargo deny` SHALL pass advisory,
license, ban, and source checks on the updated graph.

#### Scenario: Lockfiles at or above the floor
- **WHEN** all lockfiles are inspected after the change
- **THEN** each `serde_json` entry is version 1.0.157 or newer

#### Scenario: cargo deny passes
- **WHEN** `cargo deny check` runs on the root workspace
- **THEN** it exits successfully with no denied advisories, licenses, bans,
  or sources introduced by the update
