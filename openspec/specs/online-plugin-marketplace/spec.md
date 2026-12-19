# online-plugin-marketplace Specification

## Purpose

Defines fail-closed GitHub Releases prebuilt binary download, `SHA256SUMS.txt` integrity verification, source-build fallback/opt-in, third-party GitHub repository installation with explicit provenance reporting, and offline testability for `mono plugin install`.

## Requirements

### Requirement: Official Public Plugin Release Mapping Excludes Private Bodies
The Gateway marketplace module SHALL map only published first-party production plugins (`telegram`, `whatsapp`, `workspace`, `web-search`, `mcp-bridge`) to canonical `AMQStudio/mono-*` GitHub repositories. Private and experimental bodies SHALL NOT resolve public release repositories, and `official-catalog.json` offline `approved_for_online_install: false` semantics SHALL remain intact.

#### Scenario: Official published plugins resolve their canonical GitHub release repo
- **WHEN** `official_release_repo` or `official_catalog()` is queried for `telegram`, `whatsapp`, `workspace`, `web-search`, or `mcp-bridge`
- **THEN** each returns its canonical `AMQStudio/mono-<id>` repository slug, and `telegram` and `whatsapp` entries in `official-catalog.json` continue reporting `approved_for_online_install: false` in read-only catalog queries.

#### Scenario: Experimental or private bodies have no public online release repo
- **WHEN** `official_release_repo` or catalog validation checks `a2a-bridge`, `ros2-bridge`, `voice`, or `sim-actuator`
- **THEN** no public release repository is returned, and catalog validation rejects any experimental entry declaring a `release_repo`.

### Requirement: Target Triple Mapping and GitHub Repository Parsing
The marketplace helper module SHALL map supported host `(os, arch)` pairs to the five release target triples and SHALL parse GitHub repository targets in `owner/repo`, `github:owner/repo`, or `https://github.com/owner/repo` forms while rejecting unsafe URLs, HTTP schemes, non-GitHub hosts, traversal segments, and whitespace.

#### Scenario: Supported target triples map cleanly
- **WHEN** `release_target_for_platform` is called for Linux/macOS/Windows x86_64 and Linux/macOS aarch64
- **THEN** it returns `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, or `x86_64-pc-windows-msvc`, and unsupported pairs return `None`.

#### Scenario: Third-party GitHub repo formats are normalized and unsafe URLs rejected
- **WHEN** `parse_github_repo_spec` is called with `acme/mono-custom`, `github:acme/mono-custom`, or `https://github.com/acme/mono-custom.git`
- **THEN** all normalize to owner `"acme"` and repo `"mono-custom"`, while `http://github.com/acme/custom`, `https://gitlab.com/acme/custom`, and `../evil` return validation errors.

### Requirement: Fail-Closed SHA-256 Integrity Verification and Atomic Binary Installation
When installing a prebuilt release binary, `mono plugin install` SHALL verify a well-formed 64-hex `SHA256SUMS.txt` digest matching the asset against downloaded bytes before extraction, install atomically to `<plugin_bin_dir>/<id>/<binary>` (`0755` on Unix), and update `monoharness.toml`. Any missing manifest, missing entry, malformed digest, or mismatch SHALL abort without installing or building from source.

#### Scenario: Valid SHA256SUMS.txt installs official plugin atomically
- **WHEN** `mono plugin install telegram` downloads the target archive and a matching `SHA256SUMS.txt` entry
- **THEN** the extracted `body-telegram` binary is installed to the plugin directory with mode `0755`, `[plugins.telegram]` points to that path, and provenance is reported as `official`.

#### Scenario: Missing manifest, missing asset entry, or tampered bytes fail closed
- **WHEN** `SHA256SUMS.txt` is absent, omits the asset entry, or contains a digest that mismatches the downloaded archive
- **THEN** `mono plugin install` exits non-zero, installs no binary, does not modify `monoharness.toml`, and does not fall back to building from source.

### Requirement: Third-Party GitHub Installs, `--allow-unverified`, `--from-source`, and `--no-download`
`mono plugin install` SHALL support `--no-download`, `--from-source`, and third-party GitHub installs (`--repo`, `github:owner/repo`, `https://github.com/owner/repo`) with `--id`, `--bin`, `--version`, and `--allow-unverified`, always reporting `source` provenance (`official`, `github-third-party`, or `local`) and honest checksum-integrity status.

#### Scenario: Third-party install rejects missing checksums unless `--allow-unverified` is passed
- **WHEN** `mono plugin install --repo acme/mono-custom --id custom` runs against a release without `SHA256SUMS.txt`
- **THEN** it aborts fail-closed by default, succeeds with a warning and `source: "github-third-party"` when `--allow-unverified` is passed, and still aborts even with `--allow-unverified` if a present `SHA256SUMS.txt` mismatches the archive bytes.

#### Scenario: Offline `--no-download` preserves preset config flow
- **WHEN** `mono plugin install telegram --no-download` runs without network access
- **THEN** it performs zero network requests, updates `monoharness.toml` using local binary resolution, and reports `source: "local"`.

### Requirement: Native HTTP client without curl, prerelease metadata fallback, and accurate WebUI error mapping
Marketplace downloads and `mono update` SHALL use native `reqwest::blocking::Client` with zero `curl` binary dependency. `fetch_github_release_metadata` SHALL fall back from `releases/latest` HTTP 404 to `releases?per_page=5` (supporting prereleases) or fail clearly with `"No prebuilt release published yet for {slug}"`, and `monoharness-web` `plugin_install_err` SHALL map upstream 404/download failures to HTTP `404`/`502`.

#### Scenario: Prerelease fallback and missing release HTTP mapping without curl
- **WHEN** a plugin repository has only a prerelease tag or zero releases and `curl` is absent from `PATH`
- **THEN** `fetch_github_release_metadata` downloads via `reqwest::blocking` from `releases?per_page=5` when present, or returns an explicit not-published error mapped by WebUI to `404` (`502` on upstream download errors)
