//! Versioned official plugin catalog: the in-repository marketplace data plus the
//! shared query/verification logic consumed by Gateway admin, CLI, and future TUI/Web.
//!
//! The catalog ships embedded (`official-catalog.json`, `schema_version: 1`) and lists
//! only plugins that also exist as built-in presets. This first slice is local-only:
//! entries describe source-built binaries, every shipped entry is `unverified`, and no
//! download URL or signature exists. Online installation stays disabled until signed
//! catalog metadata, artifact authenticity, and per-plugin credential confinement land
//! (see `openspec/changes/official-marketplace-local-catalog/design.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use monoharness_protocol::ProtocolVersion;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::attachments::sha256_hex;
use crate::config::PluginKind;
use crate::plugin_presets::{PluginTier, find_plugin_preset};

/// Catalog schema version supported by this build.
pub const OFFICIAL_CATALOG_SCHEMA_VERSION: u32 = 1;

/// Embedded official catalog JSON (reviewed together with this module).
pub const OFFICIAL_CATALOG_JSON: &str = include_str!("official-catalog.json");

/// Versioned official catalog document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialCatalog {
    pub schema_version: u32,
    pub catalog_version: String,
    pub default_locale: String,
    pub publisher: String,
    pub entries: Vec<OfficialCatalogEntry>,
}

/// One official catalog entry. IDs match built-in preset IDs unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialCatalogEntry {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub publisher: String,
    pub version: String,
    pub platform: String,
    pub kind: PluginKind,
    pub tier: PluginTier,
    pub binary: String,
    /// Optional relative icon path (`.svg`/`.png`/`.webp`) inside the plugin directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional self-contained inline `<svg>` synced from `plugin-metadata.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    /// Canonical public GitHub repository (`owner/repo`) for published releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_repo: Option<String>,
    /// Capability ids from the source manifest technical metadata.
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub waist2_compatibility: Waist2Compatibility,
    pub requested_access: RequestedAccess,
    pub localized_copy: BTreeMap<String, LocalizedCopy>,
    pub artifact: ArtifactMetadata,
}

/// Inclusive Waist-2 protocol range an entry supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Waist2Compatibility {
    pub min_major: u16,
    pub min_minor: u16,
    pub max_major: u16,
    pub max_minor: u16,
}

impl Waist2Compatibility {
    /// True when `supported` lies inside this inclusive range. Ranges are
    /// single-major by validation, matching the protocol compatibility rule.
    #[must_use]
    pub fn is_compatible_with(&self, supported: ProtocolVersion) -> bool {
        self.is_well_formed()
            && (self.min_major, self.min_minor) <= (supported.major, supported.minor)
            && (supported.major, supported.minor) <= (self.max_major, self.max_minor)
    }

    fn is_well_formed(&self) -> bool {
        (self.min_major, self.min_minor) <= (self.max_major, self.max_minor)
            && self.min_major == self.max_major
    }
}

/// Access an entry asks the operator/Gateway for. Secret *names* only, never values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestedAccess {
    pub secrets: Vec<String>,
    pub pairing_required: bool,
    pub network_access: bool,
}

/// Beginner-friendly public copy for one locale, ingested from the extraction
/// manifests by `scripts/generate-official-catalog.py`: the catalog embeds the
/// generated snapshot, so runtime needs no sibling repositories. Titles are
/// brand names only (for example `Telegram`, `WhatsApp`), never repository
/// names such as `Mono-Telegram`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalizedCopy {
    pub display_name: String,
    pub summary: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_guidance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<String>,
    /// Capability id to beginner-friendly label for this locale.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

fn normalize_locale(tag: &str) -> String {
    let lowered = tag.trim().to_ascii_lowercase().replace('_', "-");
    lowered.split('-').next().unwrap_or_default().to_owned()
}

fn has_forbidden_title_prefix(name: &str) -> bool {
    name.starts_with("Mono-") || name.starts_with("Mono ")
}

/// Artifact availability for an entry. This slice ships `local_build` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    LocalBuild,
    Downloadable,
}

/// Verification state of an entry artifact. `Unverified` is the shipped state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Unverified,
    Sha256Verified,
}

/// Artifact verification metadata. Nulls mean "no such artifact claim exists".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactMetadata {
    pub kind: ArtifactKind,
    pub download_url: Option<String>,
    pub sha256: Option<String>,
    pub signature: Option<String>,
    pub verification_status: VerificationStatus,
}

/// Errors from catalog parsing, validation, and lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketplaceError {
    Parse(String),
    UnsupportedSchemaVersion(u32),
    Validation(String),
    UnknownPlugin(String),
}

impl fmt::Display for MarketplaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(detail) => write!(f, "invalid official catalog JSON: {detail}"),
            Self::UnsupportedSchemaVersion(v) => {
                write!(f, "unsupported official catalog schema_version {v}")
            }
            Self::Validation(detail) => write!(f, "invalid official catalog: {detail}"),
            Self::UnknownPlugin(id) => write!(f, "unknown official catalog entry '{id}'"),
        }
    }
}

impl std::error::Error for MarketplaceError {}

/// Canonical GitHub `owner/repo` release repositories for published first-party plugins ONLY.
/// Private and experimental bodies (`a2a-bridge`, `ros2-bridge`, `voice`, `sim-actuator`)
/// are deliberately excluded and never published here.
pub const OFFICIAL_PLUGIN_RELEASE_REPOS: &[(&str, &str)] = &[
    ("telegram", "AMQStudio/mono-telegram"),
    ("whatsapp", "AMQStudio/mono-whatsapp"),
    ("workspace", "AMQStudio/mono-workspace"),
    ("web-search", "AMQStudio/mono-web-search"),
    ("mcp-bridge", "AMQStudio/mono-mcp-bridge"),
];

/// Returns the canonical GitHub `owner/repo` for a published official plugin `id`,
/// or `None` for experimental/private or unknown plugins.
#[must_use]
pub fn official_release_repo(id: &str) -> Option<&'static str> {
    OFFICIAL_PLUGIN_RELEASE_REPOS
        .iter()
        .find(|(plugin_id, _)| *plugin_id == id)
        .map(|(_, repo)| *repo)
}

/// Supported Rust release target triples for prebuilt plugin archives.
pub const SUPPORTED_RELEASE_TARGETS: [&str; 5] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

/// Maps `(std::env::consts::OS, std::env::consts::ARCH)` to a supported release target triple.
#[must_use]
pub fn release_target_for_platform(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

/// Returns the release target triple for the current host platform, if supported.
#[must_use]
pub fn current_release_target() -> Option<&'static str> {
    release_target_for_platform(std::env::consts::OS, std::env::consts::ARCH)
}

/// Normalized GitHub repository identifier (`owner/repo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepoSpec {
    pub owner: String,
    pub repo: String,
}

impl GitHubRepoSpec {
    /// Canonical `owner/repo` slug.
    #[must_use]
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Canonical HTTPS clone URL.
    #[must_use]
    pub fn https_clone_url(&self) -> String {
        format!("https://github.com/{}/{}.git", self.owner, self.repo)
    }

    /// Default plugin ID derived from repository name (stripping leading `mono-` when non-empty).
    #[must_use]
    pub fn default_plugin_id(&self) -> String {
        let lower = self.repo.to_ascii_lowercase();
        let stripped = lower.strip_prefix("mono-").unwrap_or(&lower);
        if stripped.is_empty() {
            lower
        } else {
            stripped.to_owned()
        }
    }
}

/// Returns `true` when `raw` looks like a GitHub target (`github:...`, `https://github.com/...`, or `owner/repo`).
#[must_use]
pub fn looks_like_github_target(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("github:")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.contains('/')
}

fn is_valid_github_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Parses `owner/repo`, `github:owner/repo`, or `https://github.com/owner/repo[.git]`.
/// Rejects insecure `http://`, non-GitHub hosts, whitespace, extra segments, and path traversal.
pub fn parse_github_repo_spec(raw: &str) -> Result<GitHubRepoSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("GitHub repository specifier must not be empty".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid GitHub repository '{trimmed}': must not contain whitespace"
        ));
    }

    let path_part = if let Some(rest) = trimmed.strip_prefix("github:") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("https://github.com/") {
        rest
    } else if trimmed.contains("://") {
        return Err(format!(
            "invalid GitHub repository '{trimmed}': only HTTPS GitHub URLs (`https://github.com/<owner>/<repo>`), `github:<owner>/<repo>`, or `<owner>/<repo>` are accepted"
        ));
    } else {
        trimmed
    };

    let clean = path_part.trim_end_matches('/');
    let mut parts = clean.split('/');
    let (Some(owner), Some(raw_repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!(
            "invalid GitHub repository '{trimmed}': expected '<owner>/<repo>'"
        ));
    };
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);

    if !is_valid_github_segment(owner) || !is_valid_github_segment(repo) {
        return Err(format!(
            "invalid GitHub repository '{trimmed}': unsafe or malformed owner/repo segment"
        ));
    }

    Ok(GitHubRepoSpec {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

/// Parses `SHA256SUMS.txt` and returns the validated 64-hex SHA-256 digest for `asset_name`.
pub fn parse_sha256sums_entry(sums_text: &str, asset_name: &str) -> Result<String, String> {
    if sums_text.trim().is_empty() {
        return Err("SHA256SUMS.txt manifest is empty".to_owned());
    }
    let expected_name = asset_name.trim();
    if expected_name.is_empty() {
        return Err("asset name must not be empty for SHA-256 verification".to_owned());
    }

    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((digest_raw, rest_raw)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let file_raw = rest_raw.trim_start();
        let file_name = file_raw
            .strip_prefix('*')
            .unwrap_or(file_raw)
            .strip_prefix("./")
            .unwrap_or(file_raw.strip_prefix('*').unwrap_or(file_raw));
        if file_name == expected_name {
            if !is_valid_sha256_hex(digest_raw) {
                return Err(format!(
                    "integrity check failed: malformed SHA-256 digest for '{expected_name}' in SHA256SUMS.txt"
                ));
            }
            return Ok(digest_raw.to_ascii_lowercase());
        }
    }

    Err(format!(
        "integrity check failed: no checksum entry for '{expected_name}' in SHA256SUMS.txt"
    ))
}

/// Verifies `bytes` against `SHA256SUMS.txt` for `asset_name`. Fails closed on any error.
pub fn verify_bytes_with_sha256sums(
    bytes: &[u8],
    sums_text: &str,
    asset_name: &str,
) -> Result<String, String> {
    let expected = parse_sha256sums_entry(sums_text, asset_name)?;
    let actual = sha256_hex(bytes);
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(format!(
            "integrity check failed: SHA-256 mismatch for '{asset_name}' (expected {expected}, got {actual})"
        ));
    }
    Ok(actual)
}

/// Recorded source provenance of an installed plugin entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallProvenance {
    Official,
    GithubThirdParty,
    Local,
}

impl InstallProvenance {
    /// Canonical provenance tag for CLI and JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::GithubThirdParty => "github-third-party",
            Self::Local => "local",
        }
    }
}

static MARKETPLACE_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

struct StagingDir {
    path: PathBuf,
}

impl StagingDir {
    fn create() -> Result<Self, String> {
        let seq = MARKETPLACE_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "monoharness-plugin-stage-{}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create staging dir '{}': {e}", dir.display()))?;
        Ok(Self { path: dir })
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Root directory where downloaded/built plugin binaries are installed.
#[must_use]
pub fn plugin_install_root() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("MONO_PLUGIN_BIN_DIR")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("monoharness").join("plugins");
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("monoharness")
            .join("plugins");
    }
    PathBuf::from(".monoharness").join("plugins")
}

/// Root directory where source checkouts for `--from-source` plugin builds live.
#[must_use]
pub fn plugin_source_root() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("MONO_PLUGIN_SRC_DIR")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("monoharness").join("plugin-src");
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("monoharness")
            .join("plugin-src");
    }
    PathBuf::from(".monoharness").join("plugin-src")
}

/// Appends the host executable suffix when absent.
#[must_use]
pub fn exe_filename(name: &str) -> String {
    let suffix = std::env::consts::EXE_SUFFIX;
    if suffix.is_empty() || name.ends_with(suffix) {
        name.to_owned()
    } else {
        format!("{name}{suffix}")
    }
}

/// Expected installed path for `plugin_id`/`bin_name` under `root`.
#[must_use]
pub fn installed_plugin_binary_path(root: &Path, plugin_id: &str, bin_name: &str) -> PathBuf {
    root.join(plugin_id).join(exe_filename(bin_name))
}

/// Atomically installs a staged executable into `<dest_root>/<plugin_id>/<bin_name>` (mode `0700` on Unix).
pub fn install_binary_atomically(
    src_bin: &Path,
    dest_root: &Path,
    plugin_id: &str,
    bin_name: &str,
) -> Result<PathBuf, String> {
    let plugin_dir = dest_root.join(plugin_id);
    std::fs::create_dir_all(&plugin_dir).map_err(|e| {
        format!(
            "failed to create plugin binary directory '{}': {e}",
            plugin_dir.display()
        )
    })?;
    let final_path = plugin_dir.join(exe_filename(bin_name));
    let seq = MARKETPLACE_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = plugin_dir.join(format!(".install-tmp-{}-{seq}", std::process::id()));
    std::fs::copy(src_bin, &tmp_path).map_err(|e| {
        format!(
            "failed to stage plugin binary '{}' -> '{}': {e}",
            src_bin.display(),
            tmp_path.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o700)).map_err(
            |e| {
                let _ = std::fs::remove_file(&tmp_path);
                format!("failed to chmod 0700 '{}': {e}", tmp_path.display())
            },
        )?;
    }
    std::fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!(
            "failed to finalize plugin binary '{}': {e}",
            final_path.display()
        )
    })?;
    Ok(final_path)
}

#[derive(Debug, Deserialize)]
struct GitHubReleasePayload {
    tag_name: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    browser_download_url: String,
}

fn http_download_bytes(
    url: &str,
    timeout_secs: u64,
    accept: Option<&str>,
) -> Result<Vec<u8>, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(timeout_secs.max(1)))
        .build()
        .map_err(|e| format!("failed to build HTTP client for '{url}': {e}"))?;
    let mut req = client.get(url).header("User-Agent", "MonoHarness-CLI");
    if let Some(hdr) = accept {
        req = req.header("Accept", hdr);
    }
    let resp = req
        .send()
        .map_err(|e| format!("download failed for '{url}': {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "download failed for '{url}': HTTP {}",
            resp.status()
        ));
    }
    resp.bytes()
        .map(|b| b.to_vec())
        .map_err(|e| format!("failed to read response body for '{url}': {e}"))
}

fn select_release_asset<'a>(
    assets: &'a [GitHubReleaseAsset],
    target: &str,
    binary_hint: Option<&str>,
) -> Result<&'a GitHubReleaseAsset, String> {
    let is_target_archive = |name: &str| -> bool {
        if !name.contains(target) {
            return false;
        }
        if cfg!(windows) {
            name.ends_with(".zip") || name.ends_with(".exe")
        } else {
            name.ends_with(".tar.gz") || name.ends_with(".tgz")
        }
    };
    let matches: Vec<&GitHubReleaseAsset> = assets
        .iter()
        .filter(|asset| is_target_archive(&asset.name))
        .collect();
    if let Some(hint) = binary_hint
        && let Some(preferred) = matches.iter().find(|asset| asset.name.starts_with(hint))
    {
        return Ok(*preferred);
    }
    if matches.len() == 1 {
        return Ok(matches[0]);
    }
    if matches.is_empty() {
        return Err(format!(
            "no prebuilt release archive found for target '{target}'"
        ));
    }
    let names: Vec<&str> = matches.iter().map(|a| a.name.as_str()).collect();
    Err(format!(
        "multiple release archives match target '{target}' ({}); pass --bin <name> to disambiguate",
        names.join(", ")
    ))
}

fn collect_extracted_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if depth > 3 {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to inspect extracted dir '{}': {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_extracted_files(&path, depth + 1, out)?;
        } else if meta.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn is_non_binary_doc(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.starts_with("readme")
        || lower.starts_with("license")
        || lower.starts_with("copying")
        || lower.starts_with("sha256sums")
        || lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.ends_with(".json")
        || lower.ends_with(".toml")
}

fn select_extracted_binary(
    extract_dir: &Path,
    preferred_names: &[String],
    explicit_bin: bool,
) -> Result<(PathBuf, String), String> {
    let mut files = Vec::new();
    collect_extracted_files(extract_dir, 0, &mut files)?;
    files.sort();

    for candidate in preferred_names {
        let expected_exe = exe_filename(candidate);
        if let Some(found) = files.iter().find(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == expected_exe || n == candidate)
        }) {
            let name = found
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| "invalid UTF-8 binary filename".to_owned())?
                .to_owned();
            return Ok((found.clone(), name));
        }
    }

    if explicit_bin {
        return Err(format!(
            "requested binary '{}' was not found inside release archive",
            preferred_names.first().map(String::as_str).unwrap_or("")
        ));
    }

    let candidates: Vec<&PathBuf> = files
        .iter()
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !is_non_binary_doc(n))
        })
        .collect();
    if candidates.len() == 1 {
        let found = candidates[0];
        let name = found
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "invalid UTF-8 binary filename".to_owned())?
            .to_owned();
        return Ok((found.clone(), name));
    }

    Err(
        "could not uniquely identify plugin binary inside release archive; pass --bin <binary-name>"
            .to_owned(),
    )
}

fn extract_archive(archive_path: &Path, extract_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(extract_dir).map_err(|e| {
        format!(
            "failed to create extract dir '{}': {e}",
            extract_dir.display()
        )
    })?;
    let name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if name.ends_with(".exe") {
        let dest = extract_dir.join(name);
        std::fs::copy(archive_path, &dest).map_err(|e| e.to_string())?;
        return Ok(());
    }
    if cfg!(windows) && name.ends_with(".zip") {
        let script = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            archive_path.display().to_string().replace('\'', "''"),
            extract_dir.display().to_string().replace('\'', "''")
        );
        let status = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()
            .map_err(|e| format!("failed to extract zip archive: {e}"))?;
        if !status.success() {
            return Err("Expand-Archive failed extracting release zip".to_owned());
        }
        return Ok(());
    }
    let status = Command::new("tar")
        .args([
            "-xzf",
            &archive_path.display().to_string(),
            "-C",
            &extract_dir.display().to_string(),
        ])
        .status()
        .map_err(|e| format!("failed to run tar to extract release archive: {e}"))?;
    if !status.success() {
        return Err(format!(
            "tar failed extracting '{}'",
            archive_path.display()
        ));
    }
    Ok(())
}

/// Outcome returned by [`install_via_github`].
#[derive(Debug, Clone)]
pub struct OnlineInstallOutcome {
    pub installed_path: PathBuf,
    pub provenance: InstallProvenance,
    pub integrity: &'static str,
    pub repo_slug: String,
    pub resolved_version: String,
}

/// Parameters for online GitHub release or source installation.
pub struct GithubInstallRequest<'a> {
    pub plugin_id: &'a str,
    pub repo: &'a GitHubRepoSpec,
    pub version: Option<&'a str>,
    pub explicit_bin: Option<&'a str>,
    pub preset_bin: Option<&'a str>,
    pub allow_unverified: bool,
    pub is_official: bool,
    pub json_mode: bool,
}

fn fetch_github_release_metadata(
    api_base: &str,
    slug: &str,
    version: Option<&str>,
) -> Result<GitHubReleasePayload, String> {
    match version {
        Some(tag) => {
            let release_url = format!("{api_base}/repos/{slug}/releases/tags/{tag}");
            let release_raw =
                http_download_bytes(&release_url, 15, Some("application/vnd.github+json"))?;
            serde_json::from_slice(&release_raw)
                .map_err(|e| format!("invalid GitHub release JSON from '{release_url}': {e}"))
        }
        None => {
            let release_url = format!("{api_base}/repos/{slug}/releases/latest");
            match http_download_bytes(&release_url, 15, Some("application/vnd.github+json")) {
                Ok(release_raw) => serde_json::from_slice(&release_raw)
                    .map_err(|e| format!("invalid GitHub release JSON from '{release_url}': {e}")),
                Err(latest_err) if latest_err.contains("HTTP 404") => {
                    let list_url = format!("{api_base}/repos/{slug}/releases?per_page=5");
                    let list_raw = match http_download_bytes(
                        &list_url,
                        15,
                        Some("application/vnd.github+json"),
                    ) {
                        Ok(bytes) => bytes,
                        Err(e) if e.contains("HTTP 404") => {
                            return Err(format!("No prebuilt release published yet for {slug}"));
                        }
                        Err(e) => return Err(e),
                    };
                    let releases: Vec<GitHubReleasePayload> = serde_json::from_slice(&list_raw)
                        .map_err(|e| {
                            format!("invalid GitHub releases JSON from '{list_url}': {e}")
                        })?;
                    let mut candidates = releases
                        .into_iter()
                        .filter(|r| !r.draft)
                        .collect::<Vec<_>>();
                    if let Some(pos) = candidates
                        .iter()
                        .position(|r| !r.prerelease && !r.assets.is_empty())
                        .or_else(|| candidates.iter().position(|r| !r.assets.is_empty()))
                        .or_else(|| (!candidates.is_empty()).then_some(0))
                    {
                        Ok(candidates.swap_remove(pos))
                    } else {
                        Err(format!("No prebuilt release published yet for {slug}"))
                    }
                }
                Err(e) => Err(e),
            }
        }
    }
}

/// Installs a prebuilt GitHub release asset verified against `SHA256SUMS.txt`.
pub fn install_from_github_release(
    req: &GithubInstallRequest<'_>,
    err: Option<&mut dyn Write>,
) -> Result<OnlineInstallOutcome, String> {
    let mut sink = std::io::sink();
    let err: &mut dyn Write = err.unwrap_or(&mut sink);
    let plugin_id = req.plugin_id;
    let repo = req.repo;
    let version = req.version;
    let explicit_bin = req.explicit_bin;
    let preset_bin = req.preset_bin;
    let allow_unverified = req.allow_unverified;
    let is_official = req.is_official;
    let json_mode = req.json_mode;
    if is_official && allow_unverified {
        return Err(
            "--allow-unverified is only permitted for third-party --repo installs, never official plugins"
                .to_owned(),
        );
    }
    let target = current_release_target().ok_or_else(|| {
        format!(
            "unsupported platform {}-{} for prebuilt plugin releases; pass --from-source",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;

    let api_base = std::env::var("MONO_PLUGIN_GITHUB_API_BASE")
        .unwrap_or_else(|_| "https://api.github.com".to_owned());
    let api_base = api_base.trim_end_matches('/');
    let download_base = std::env::var("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE")
        .unwrap_or_else(|_| "https://github.com".to_owned());
    let download_base = download_base.trim_end_matches('/');

    if !json_mode {
        let _ = writeln!(
            err,
            "Fetching release metadata for '{}' ({})...",
            plugin_id,
            repo.slug()
        );
    }
    let release = fetch_github_release_metadata(api_base, &repo.slug(), version)?;
    let resolved_version = release
        .tag_name
        .clone()
        .or_else(|| version.map(ToOwned::to_owned))
        .unwrap_or_else(|| "latest".to_owned());

    let binary_hint = explicit_bin.or(preset_bin);
    let asset = select_release_asset(&release.assets, target, binary_hint)?;

    let staging = StagingDir::create()?;
    let archive_path = staging.path.join(&asset.name);
    let archive_bytes = http_download_bytes(&asset.browser_download_url, 60, None)?;
    std::fs::write(&archive_path, &archive_bytes)
        .map_err(|e| format!("failed to write staged archive: {e}"))?;

    let sums_url = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_else(|| {
            format!(
                "{download_base}/{}/releases/download/{resolved_version}/SHA256SUMS.txt",
                repo.slug()
            )
        });

    let integrity = match http_download_bytes(&sums_url, 15, None) {
        Ok(sums_bytes) => {
            let sums_text = String::from_utf8(sums_bytes).map_err(|_| {
                "integrity check failed: SHA256SUMS.txt is not valid UTF-8".to_owned()
            })?;
            match verify_bytes_with_sha256sums(&archive_bytes, &sums_text, &asset.name) {
                Ok(_digest) => {
                    if !json_mode {
                        let _ = writeln!(err, "SHA-256 checksum verified ({}).", asset.name);
                    }
                    "sha256-verified"
                }
                Err(msg) => {
                    if !is_official && allow_unverified && msg.contains("no checksum entry") {
                        if !json_mode {
                            let _ = writeln!(
                                err,
                                "[warn] {msg}; proceeding only because --allow-unverified was explicitly passed."
                            );
                        }
                        "unverified-override"
                    } else {
                        return Err(msg);
                    }
                }
            }
        }
        Err(_) => {
            if !is_official && allow_unverified {
                if !json_mode {
                    let _ = writeln!(
                        err,
                        "[warn] SHA256SUMS.txt unavailable for {} {}; proceeding only because --allow-unverified was explicitly passed.",
                        repo.slug(),
                        resolved_version
                    );
                }
                "unverified-override"
            } else {
                return Err(format!(
                    "integrity check failed: could not download SHA256SUMS.txt for {} {}; refusing to install an unverified artifact",
                    repo.slug(),
                    resolved_version
                ));
            }
        }
    };

    let extract_dir = staging.path.join("extract");
    extract_archive(&archive_path, &extract_dir)?;

    let mut preferred_names = Vec::new();
    if let Some(b) = explicit_bin {
        preferred_names.push(b.to_owned());
    } else {
        if let Some(p) = preset_bin {
            preferred_names.push(p.to_owned());
        }
        preferred_names.push(plugin_id.to_owned());
        preferred_names.push(repo.default_plugin_id());
        preferred_names.push(repo.repo.clone());
    }
    let (extracted_bin, resolved_bin_name) =
        select_extracted_binary(&extract_dir, &preferred_names, explicit_bin.is_some())?;

    let install_root = plugin_install_root();
    let final_bin_name = explicit_bin
        .or(preset_bin)
        .unwrap_or_else(|| resolved_bin_name.trim_end_matches(std::env::consts::EXE_SUFFIX));
    let installed_path =
        install_binary_atomically(&extracted_bin, &install_root, plugin_id, final_bin_name)?;

    Ok(OnlineInstallOutcome {
        installed_path,
        provenance: if is_official {
            InstallProvenance::Official
        } else {
            InstallProvenance::GithubThirdParty
        },
        integrity,
        repo_slug: repo.slug(),
        resolved_version,
    })
}

/// Clones and compiles a GitHub Rust plugin repository from source.
pub fn install_from_github_source(
    req: &GithubInstallRequest<'_>,
    err: Option<&mut dyn Write>,
) -> Result<OnlineInstallOutcome, String> {
    let mut sink = std::io::sink();
    let err: &mut dyn Write = err.unwrap_or(&mut sink);
    let plugin_id = req.plugin_id;
    let repo = req.repo;
    let version = req.version;
    let explicit_bin = req.explicit_bin;
    let preset_bin = req.preset_bin;
    let is_official = req.is_official;
    let json_mode = req.json_mode;
    let git_base = std::env::var("MONO_PLUGIN_GIT_BASE_URL")
        .unwrap_or_else(|_| "https://github.com".to_owned());
    let git_base = git_base.trim_end_matches('/');
    let clone_url = format!("{git_base}/{}.git", repo.slug());

    let src_dir = plugin_source_root().join(format!("{}__{}", repo.owner, repo.repo));
    if let Some(parent) = src_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    if !json_mode {
        let _ = writeln!(
            err,
            "Building plugin '{}' from source ({})...",
            plugin_id,
            repo.slug()
        );
    }

    if src_dir.join(".git").exists() {
        let fetch = Command::new("git")
            .args([
                "-C",
                &src_dir.display().to_string(),
                "fetch",
                "--depth",
                "1",
                "origin",
            ])
            .status()
            .map_err(|e| format!("failed to run git fetch: {e}"))?;
        if !fetch.success() {
            return Err(format!("git fetch failed for {}", repo.slug()));
        }
        let target_ref = version.unwrap_or("FETCH_HEAD");
        let checkout = Command::new("git")
            .args([
                "-C",
                &src_dir.display().to_string(),
                "checkout",
                "-q",
                target_ref,
            ])
            .status()
            .map_err(|e| format!("failed to run git checkout: {e}"))?;
        if !checkout.success() {
            return Err(format!(
                "git checkout '{target_ref}' failed for {}",
                repo.slug()
            ));
        }
    } else {
        let mut cmd = Command::new("git");
        cmd.args(["clone", "--depth", "1"]);
        if let Some(tag) = version {
            cmd.args(["--branch", tag]);
        }
        cmd.arg(&clone_url).arg(&src_dir);
        let status = cmd
            .status()
            .map_err(|e| format!("failed to run git clone: {e}"))?;
        if !status.success() {
            return Err(format!("git clone failed for '{clone_url}'"));
        }
    }

    let manifest_path = src_dir.join("Cargo.toml");
    let mut build_cmd = Command::new("cargo");
    build_cmd
        .arg("build")
        .arg("--release")
        .arg("--manifest-path")
        .arg(&manifest_path);
    if let Some(bin) = explicit_bin.or(preset_bin) {
        build_cmd.arg("--bin").arg(bin);
    }
    let build_status = build_cmd
        .status()
        .map_err(|e| format!("failed to run cargo build: {e}"))?;
    if !build_status.success() {
        return Err(format!(
            "cargo build --release failed for '{}'",
            repo.slug()
        ));
    }

    let release_dir = src_dir.join("target/release");
    let mut preferred = Vec::new();
    if let Some(b) = explicit_bin {
        preferred.push(b.to_owned());
    } else {
        if let Some(p) = preset_bin {
            preferred.push(p.to_owned());
        }
        preferred.push(plugin_id.to_owned());
        preferred.push(repo.default_plugin_id());
        preferred.push(repo.repo.clone());
    }
    let built_path = preferred
        .iter()
        .map(|name| release_dir.join(exe_filename(name)))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            format!(
                "cargo build succeeded for '{}' but expected binary was not found in '{}'; pass --bin <name>",
                repo.slug(),
                release_dir.display()
            )
        })?;
    let bin_name = explicit_bin.or(preset_bin).unwrap_or_else(|| {
        built_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(plugin_id)
            .trim_end_matches(std::env::consts::EXE_SUFFIX)
    });
    let installed_path =
        install_binary_atomically(&built_path, &plugin_install_root(), plugin_id, bin_name)?;

    Ok(OnlineInstallOutcome {
        installed_path,
        provenance: if is_official {
            InstallProvenance::Official
        } else {
            InstallProvenance::GithubThirdParty
        },
        integrity: "source-built",
        repo_slug: repo.slug(),
        resolved_version: version.unwrap_or("main").to_owned(),
    })
}

/// Dispatches a release or source GitHub install.
pub fn install_via_github(
    from_source: bool,
    req: &GithubInstallRequest<'_>,
    err: Option<&mut dyn Write>,
) -> Result<OnlineInstallOutcome, String> {
    if from_source {
        install_from_github_source(req, err)
    } else {
        install_from_github_release(req, err)
    }
}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || (b'A'..=b'F').contains(&b))
}

impl OfficialCatalogEntry {
    /// Computed, fail-closed online-install approval. Never trusts a serialized
    /// flag: requires verified status and a well-formed SHA-256 digest.
    #[must_use]
    pub fn is_approved_for_online_install(&self) -> bool {
        self.artifact.verification_status == VerificationStatus::Sha256Verified
            && self
                .artifact
                .sha256
                .as_deref()
                .is_some_and(is_valid_sha256_hex)
    }

    /// Verifies fixture/artifact bytes against this entry digest. Unverified
    /// entries and malformed digests always fail; no signature check is claimed.
    #[must_use]
    pub fn verify_artifact_sha256(&self, bytes: &[u8]) -> bool {
        if !self.is_approved_for_online_install() {
            return false;
        }
        let expected = self.artifact.sha256.as_deref().unwrap_or_default();
        sha256_hex(bytes).eq_ignore_ascii_case(expected)
    }

    /// Resolves beginner-friendly copy. Absent preference uses the catalog
    /// default locale. An explicit locale tries its primary subtag, then `en`,
    /// then canonical preset copy. Technical metadata stays separate.
    #[must_use]
    pub fn copy_for_locale(&self, locale: Option<&str>, default_locale: &str) -> LocalizedCopy {
        let mut candidates: Vec<String> = Vec::new();
        match locale {
            Some(tag) => candidates.push(normalize_locale(tag)),
            None => candidates.push(normalize_locale(default_locale)),
        }
        candidates.push("en".to_owned());
        for candidate in &candidates {
            if let Some(copy) = self.localized_copy.get(candidate) {
                return copy.clone();
            }
        }
        LocalizedCopy {
            display_name: self.display_name.clone(),
            summary: self.description.clone(),
            description: self.description.clone(),
            setup_guidance: None,
            permissions: None,
            labels: BTreeMap::new(),
        }
    }

    /// Serializes the entry enriched with the computed approval flag for query
    /// surfaces (Gateway admin JSON, CLI `--json`).
    #[must_use]
    pub fn to_query_value(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut value {
            map.insert(
                "approved_for_online_install".to_owned(),
                Value::Bool(self.is_approved_for_online_install()),
            );
        }
        value
    }
}

impl OfficialCatalog {
    /// Parses catalog JSON with strict (deny-unknown-fields) typing.
    pub fn parse(json_text: &str) -> Result<Self, MarketplaceError> {
        serde_json::from_str(json_text).map_err(|e| MarketplaceError::Parse(e.to_string()))
    }

    /// Structural validation: supported schema, unique non-empty ids, required
    /// metadata present, well-formed Waist-2 ranges, and no verified claim
    /// without a well-formed digest.
    pub fn validate(&self) -> Result<(), MarketplaceError> {
        if self.schema_version != OFFICIAL_CATALOG_SCHEMA_VERSION {
            return Err(MarketplaceError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        if self.catalog_version.trim().is_empty()
            || self.default_locale.trim().is_empty()
            || self.publisher.trim().is_empty()
        {
            return Err(MarketplaceError::Validation(
                "catalog_version and publisher must not be empty".to_owned(),
            ));
        }
        if self.entries.is_empty() {
            return Err(MarketplaceError::Validation(
                "catalog must contain at least one entry".to_owned(),
            ));
        }
        let mut seen = BTreeSet::new();
        for entry in &self.entries {
            if entry.id.trim().is_empty()
                || entry.publisher.trim().is_empty()
                || entry.version.trim().is_empty()
                || entry.platform.trim().is_empty()
                || entry.binary.trim().is_empty()
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has empty required metadata",
                    entry.id
                )));
            }
            if has_forbidden_title_prefix(&entry.display_name) {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' title must be a brand name without the Mono prefix",
                    entry.id
                )));
            }
            let mut seen_capabilities = BTreeSet::new();
            for capability in &entry.capabilities {
                if capability.trim().is_empty() || !seen_capabilities.insert(capability.clone()) {
                    return Err(MarketplaceError::Validation(format!(
                        "entry '{}' has an empty or duplicate capability id",
                        entry.id
                    )));
                }
            }
            for (locale, copy) in &entry.localized_copy {
                if locale.trim().is_empty()
                    || copy.display_name.trim().is_empty()
                    || copy.summary.trim().is_empty()
                    || copy.description.trim().is_empty()
                    || has_forbidden_title_prefix(&copy.display_name)
                {
                    return Err(MarketplaceError::Validation(format!(
                        "entry '{}' locale '{}' has invalid public copy",
                        entry.id, locale
                    )));
                }
            }
            if !seen.insert(entry.id.clone()) {
                return Err(MarketplaceError::Validation(format!(
                    "duplicate catalog entry id '{}'",
                    entry.id
                )));
            }
            if let Some(svg) = entry.icon_svg.as_deref()
                && let Err(reason) = crate::plugins::validate_icon_svg(svg)
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has invalid icon_svg: {reason}",
                    entry.id
                )));
            }
            if !entry.waist2_compatibility.is_well_formed() {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has an invalid waist2_compatibility range",
                    entry.id
                )));
            }
            if entry.artifact.verification_status == VerificationStatus::Sha256Verified
                && !entry
                    .artifact
                    .sha256
                    .as_deref()
                    .is_some_and(is_valid_sha256_hex)
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' claims sha256 verification without a valid sha256 digest",
                    entry.id
                )));
            }
            if entry
                .artifact
                .sha256
                .as_deref()
                .is_some_and(|digest| !digest.is_empty() && !is_valid_sha256_hex(digest))
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' carries a malformed sha256 digest",
                    entry.id
                )));
            }
            if let Some(icon) = &entry.icon {
                crate::plugins::validate_plugin_icon_path(icon).map_err(|detail| {
                    MarketplaceError::Validation(format!(
                        "entry '{}' has invalid icon path: {detail}",
                        entry.id
                    ))
                })?;
            }
            if let Some(repo) = &entry.release_repo {
                if entry.tier == PluginTier::Experimental {
                    return Err(MarketplaceError::Validation(format!(
                        "experimental entry '{}' must not declare a public release_repo",
                        entry.id
                    )));
                }
                parse_github_repo_spec(repo).map_err(|detail| {
                    MarketplaceError::Validation(format!(
                        "entry '{}' has invalid release_repo: {detail}",
                        entry.id
                    ))
                })?;
            }
        }
        Ok(())
    }

    /// Cross-validation against the built-in preset registry: ids must exist
    /// and descriptive/access fields must match the preset exactly.
    pub fn validate_against_presets(&self) -> Result<(), MarketplaceError> {
        for entry in &self.entries {
            let preset = find_plugin_preset(&entry.id).ok_or_else(|| {
                MarketplaceError::Validation(format!(
                    "catalog entry '{}' has no matching built-in plugin preset",
                    entry.id
                ))
            })?;
            let expected_repo = official_release_repo(&entry.id);
            let mismatch = entry.display_name != preset.display_name
                || entry.description != preset.description
                || entry.kind != preset.kind
                || entry.tier != preset.tier
                || entry.binary != preset.binary
                || entry.requested_access.secrets != preset.secret_hints
                || entry.requested_access.pairing_required != preset.needs_pairing
                || (expected_repo.is_some() && entry.release_repo.as_deref() != expected_repo);
            if mismatch {
                return Err(MarketplaceError::Validation(format!(
                    "catalog entry '{}' metadata does not match plugin preset '{}'",
                    entry.id, preset.id
                )));
            }
        }
        Ok(())
    }

    /// Full validation applied to the shipped catalog.
    pub fn validate_shipped(&self) -> Result<(), MarketplaceError> {
        self.validate()?;
        self.validate_against_presets()
    }

    /// Looks up one entry by canonical id.
    #[must_use]
    pub fn find_entry(&self, id: &str) -> Option<&OfficialCatalogEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Query JSON for `marketplace.catalog`: catalog fields plus enriched entries.
    #[must_use]
    pub fn to_query_value(&self) -> Value {
        json!({
            "schema_version": self.schema_version,
            "catalog_version": self.catalog_version,
            "publisher": self.publisher,
            "entries": self.entries.iter().map(OfficialCatalogEntry::to_query_value).collect::<Vec<_>>(),
        })
    }

    /// Query JSON for `marketplace.info`.
    pub fn info_query_value(&self, id: &str) -> Result<Value, MarketplaceError> {
        let entry = self
            .find_entry(id)
            .ok_or_else(|| MarketplaceError::UnknownPlugin(id.to_owned()))?;
        Ok(json!({
            "schema_version": self.schema_version,
            "catalog_version": self.catalog_version,
            "publisher": self.publisher,
            "entry": entry.to_query_value(),
        }))
    }
}

impl OfficialCatalog {
    /// `marketplace.info` with an optional locale: always adds `resolved_copy`.
    /// Absent locale uses the catalog default; an explicit locale tries its
    /// primary subtag, then `en`, then canonical preset copy.
    pub fn info_query_value_for_locale(
        &self,
        id: &str,
        locale: Option<&str>,
    ) -> Result<Value, MarketplaceError> {
        let mut value = self.info_query_value(id)?;
        let entry = self
            .find_entry(id)
            .ok_or_else(|| MarketplaceError::UnknownPlugin(id.to_owned()))?;
        let copy = entry.copy_for_locale(locale, &self.default_locale);
        if let Value::Object(map) = &mut value {
            map.insert(
                "resolved_copy".to_owned(),
                serde_json::to_value(copy).unwrap_or(Value::Null),
            );
        }
        Ok(value)
    }
}

/// Parses and fully validates the embedded shipped catalog.
pub fn official_catalog() -> Result<OfficialCatalog, MarketplaceError> {
    let catalog = OfficialCatalog::parse(OFFICIAL_CATALOG_JSON)?;
    catalog.validate_shipped()?;
    Ok(catalog)
}

/// Returns the shipped inline `icon_svg` synced from official `mono-*/plugin-metadata.json`
/// files so uninstalled marketplace entries still render icons cleanly.
#[must_use]
pub fn official_plugin_icon_svg(id: &str) -> Option<&'static str> {
    match id {
        "telegram" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M21.5 3.5 2.5 11l6.5 2.5L18 7l-6.5 8.5 5 4.5 5-16.5z\"/><path d=\"M9 13.5v4.5l2.5-2.5\"/></svg>",
        ),
        "whatsapp" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M21 11.5a8.5 8.5 0 0 1-12.6 7.4L3 20.5l1.6-5.1A8.5 8.5 0 1 1 21 11.5z\"/><path d=\"M9.2 8.8c.2-.4.5-.4.8-.4h.6c.2 0 .4.1.5.4l.7 1.7c.1.2 0 .5-.1.6l-.5.6c-.1.1-.1.3 0 .5.5.9 1.2 1.6 2.1 2.1.2.1.4.1.5 0l.6-.5c.2-.1.4-.2.6-.1l1.7.7c.3.1.4.3.4.5v.6c0 .3 0 .6-.4.8-.6.3-1.6.5-3.1-.1-1.9-.8-3.6-2.5-4.4-4.4-.6-1.5-.4-2.5-.1-3.1z\"/></svg>",
        ),
        "web-search" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"11\" cy=\"11\" r=\"7\"/><path d=\"M4.6 11h12.8\"/><path d=\"M11 4a10.5 10.5 0 0 1 2.7 7 10.5 10.5 0 0 1-2.7 7 10.5 10.5 0 0 1-2.7-7A10.5 10.5 0 0 1 11 4z\"/><path d=\"m20 20-3.8-3.8\"/></svg>",
        ),
        "workspace" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6z\"/><path d=\"M8 12h8\"/><path d=\"M8 16h5\"/></svg>",
        ),
        "mcp-bridge" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M10 3v4\"/><path d=\"M14 3v4\"/><path d=\"M7 7h10v4a5 5 0 0 1-10 0V7z\"/><path d=\"M12 16v5\"/><path d=\"M8 21h8\"/></svg>",
        ),
        "a2a-bridge" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"6\" cy=\"7\" r=\"3\"/><circle cx=\"18\" cy=\"17\" r=\"3\"/><path d=\"M9 7h7a2 2 0 0 1 2 2v3\"/><path d=\"m15 9 3 3 3-3\"/><path d=\"M15 17H8a2 2 0 0 1-2-2v-3\"/><path d=\"m9 15-3-3-3 3\"/></svg>",
        ),
        "ros2-bridge" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"6\" cy=\"6\" r=\"2.5\"/><circle cx=\"18\" cy=\"6\" r=\"2.5\"/><circle cx=\"6\" cy=\"18\" r=\"2.5\"/><circle cx=\"18\" cy=\"18\" r=\"2.5\"/><path d=\"M8.5 6h7\"/><path d=\"M6 8.5v7\"/><path d=\"M18 8.5v7\"/><path d=\"M8.5 18h7\"/></svg>",
        ),
        "voice" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect x=\"9\" y=\"3\" width=\"6\" height=\"10\" rx=\"3\"/><path d=\"M5 10a7 7 0 0 0 14 0\"/><path d=\"M12 17v4\"/><path d=\"M8 21h8\"/></svg>",
        ),
        "sim-actuator" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"3\"/><path d=\"M12 2v3\"/><path d=\"M12 19v3\"/><path d=\"m4.93 4.93 2.12 2.12\"/><path d=\"m16.95 16.95 2.12 2.12\"/><path d=\"M2 12h3\"/><path d=\"M19 12h3\"/><path d=\"m4.93 19.07 2.12-2.12\"/><path d=\"m16.95 7.05 2.12-2.12\"/></svg>",
        ),
        "home-guard-prototype" => Some(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M12 2 4 5.5v6c0 5.2 3.4 9.7 8 10.5 4.6-.8 8-5.3 8-10.5v-6L12 2z\"/><circle cx=\"12\" cy=\"11\" r=\"2\"/><path d=\"M12 13v3\"/></svg>",
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::CURRENT_PROTOCOL_VERSION;

    fn shipped() -> OfficialCatalog {
        official_catalog().expect("shipped catalog parses and validates")
    }

    #[test]
    fn shipped_catalog_lists_telegram_and_whatsapp_with_unchanged_ids() {
        let catalog = shipped();
        assert_eq!(catalog.schema_version, OFFICIAL_CATALOG_SCHEMA_VERSION);
        assert!(!catalog.catalog_version.is_empty());
        assert_eq!(catalog.publisher, "MonoHarness");
        let ids: Vec<&str> = catalog.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["telegram", "whatsapp"]);

        let telegram = catalog.find_entry("telegram").expect("telegram entry");
        assert_eq!(telegram.publisher, "MonoHarness");
        assert!(
            telegram
                .icon_svg
                .as_deref()
                .is_some_and(|s| s.contains("<svg"))
        );
        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        assert!(
            whatsapp
                .icon_svg
                .as_deref()
                .is_some_and(|s| s.contains("<svg"))
        );
        for id in [
            "telegram",
            "whatsapp",
            "web-search",
            "workspace",
            "mcp-bridge",
        ] {
            let svg = official_plugin_icon_svg(id).expect("synced official icon_svg");
            assert!(crate::plugins::validate_icon_svg(svg).is_ok());
        }
        assert_eq!(telegram.version, "0.1.0");
        assert_eq!(telegram.binary, "body-telegram");
        assert_eq!(telegram.kind, PluginKind::Adapter);
        assert_eq!(telegram.tier, PluginTier::Production);
        assert_eq!(
            telegram.requested_access.secrets,
            vec!["TELEGRAM_BOT_TOKEN".to_owned()]
        );
        assert!(!telegram.requested_access.pairing_required);
        assert!(telegram.requested_access.network_access);

        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        assert_eq!(whatsapp.binary, "body-whatsapp");
        assert!(whatsapp.requested_access.secrets.is_empty());
        assert!(whatsapp.requested_access.pairing_required);
        assert!(whatsapp.requested_access.network_access);
    }

    #[test]
    fn shipped_entries_are_unverified_and_never_approved_online() {
        let catalog = shipped();
        for entry in &catalog.entries {
            assert_eq!(entry.artifact.kind, ArtifactKind::LocalBuild);
            assert_eq!(entry.artifact.download_url, None);
            assert_eq!(entry.artifact.sha256, None);
            assert_eq!(entry.artifact.signature, None);
            assert_eq!(
                entry.artifact.verification_status,
                VerificationStatus::Unverified
            );
            assert!(!entry.is_approved_for_online_install());
            assert!(!entry.verify_artifact_sha256(b"fixture-bytes"));
            assert_eq!(entry.to_query_value()["approved_for_online_install"], false);
        }
    }

    #[test]
    fn shipped_ranges_cover_current_protocol_version() {
        let catalog = shipped();
        for entry in &catalog.entries {
            assert!(
                entry
                    .waist2_compatibility
                    .is_compatible_with(CURRENT_PROTOCOL_VERSION),
                "'{}' must declare compatibility with current protocol {}",
                entry.id,
                CURRENT_PROTOCOL_VERSION
            );
        }
        let range = Waist2Compatibility {
            min_major: 1,
            min_minor: 0,
            max_major: 1,
            max_minor: 0,
        };
        assert!(range.is_compatible_with(ProtocolVersion::new(1, 0)));
        assert!(!range.is_compatible_with(ProtocolVersion::new(2, 0)));
        assert!(!range.is_compatible_with(ProtocolVersion::new(1, 1)));
    }

    #[test]
    fn fixture_entry_verifies_only_matching_bytes() {
        let bytes = b"offline-fixture-package-bytes";
        let digest = sha256_hex(bytes);
        let mut entry = shipped().find_entry("telegram").unwrap().clone();
        entry.artifact.kind = ArtifactKind::Downloadable;
        entry.artifact.verification_status = VerificationStatus::Sha256Verified;
        entry.artifact.sha256 = Some(digest);
        assert!(entry.is_approved_for_online_install());
        assert!(entry.verify_artifact_sha256(bytes));
        assert!(!entry.verify_artifact_sha256(b"tampered-bytes"));
    }

    #[test]
    fn validation_rejects_unsupported_schema_duplicates_and_bad_ranges() {
        let mut catalog = shipped();
        catalog.schema_version = 99;
        assert_eq!(
            catalog.validate(),
            Err(MarketplaceError::UnsupportedSchemaVersion(99))
        );

        let mut catalog = shipped();
        let duplicate = catalog.entries[0].clone();
        catalog.entries.push(duplicate);
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        catalog.entries[0].waist2_compatibility.min_minor = 7;
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn validation_rejects_verified_claims_without_valid_digest() {
        let mut catalog = shipped();
        catalog.entries[0].artifact.verification_status = VerificationStatus::Sha256Verified;
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
        assert!(!catalog.entries[0].is_approved_for_online_install());

        let mut catalog = shipped();
        catalog.entries[0].artifact.sha256 = Some("not-hex".to_owned());
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
        assert!(!catalog.entries[0].is_approved_for_online_install());
    }

    #[test]
    fn preset_cross_validation_rejects_drift_and_unknown_ids() {
        let mut catalog = shipped();
        catalog.entries[0].binary = "body-other".to_owned();
        assert!(matches!(
            catalog.validate_against_presets(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        catalog.entries[0].id = "does-not-exist".to_owned();
        assert!(matches!(
            catalog.validate_against_presets(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn query_values_enrich_entries_and_reject_unknown_info() {
        let catalog = shipped();
        let value = catalog.to_query_value();
        assert_eq!(value["schema_version"], OFFICIAL_CATALOG_SCHEMA_VERSION);
        assert_eq!(value["entries"][0]["id"], "telegram");
        assert_eq!(value["entries"][0]["approved_for_online_install"], false);

        let info = catalog.info_query_value("whatsapp").expect("whatsapp info");
        assert_eq!(info["entry"]["id"], "whatsapp");
        assert_eq!(info["entry"]["requested_access"]["pairing_required"], true);
        assert_eq!(
            catalog.info_query_value("does-not-exist"),
            Err(MarketplaceError::UnknownPlugin("does-not-exist".to_owned()))
        );
    }

    #[test]
    fn shipped_localized_copy_matches_extraction_manifests() {
        let catalog = shipped();
        assert_eq!(catalog.default_locale, "id");
        assert_eq!(catalog.catalog_version, "1.1.0");

        let telegram = catalog.find_entry("telegram").expect("telegram entry");
        let id_copy = &telegram.localized_copy["id"];
        assert_eq!(id_copy.display_name, "Telegram");
        assert_eq!(
            id_copy.summary,
            "Ngobrol dengan agen Anda di chat pribadi dan grup Telegram."
        );
        assert_eq!(id_copy.labels["chat.speak"], "Kirim Pesan");
        let en_copy = &telegram.localized_copy["en"];
        assert_eq!(en_copy.display_name, "Telegram");
        assert_eq!(
            en_copy.summary,
            "Talk with your agent in Telegram private chats and groups."
        );
        assert_eq!(en_copy.labels["chat.speak"], "Send Messages");
        assert!(
            telegram
                .capabilities
                .iter()
                .any(|capability| capability == "chat.send_buttons"),
            "telegram capabilities must come from its manifest technical metadata"
        );

        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        assert_eq!(whatsapp.localized_copy["id"].display_name, "WhatsApp");
        assert_eq!(
            whatsapp.localized_copy["id"].summary,
            "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."
        );
        assert_eq!(
            whatsapp.localized_copy["en"].summary,
            "Talk with your agent from WhatsApp on the phone you already carry."
        );
    }

    #[test]
    fn copy_resolution_absent_uses_default_explicit_unsupported_uses_en() {
        let catalog = shipped();
        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        let id_summary = "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa.";
        let en_summary = "Talk with your agent from WhatsApp on the phone you already carry.";

        assert_eq!(whatsapp.copy_for_locale(None, "id").summary, id_summary);
        assert_eq!(
            whatsapp.copy_for_locale(Some("id"), "id").summary,
            id_summary
        );

        let en = whatsapp.copy_for_locale(Some("en-US"), "id");
        assert_eq!(en.display_name, "WhatsApp");
        assert_eq!(en.summary, en_summary);

        // Explicit but unsupported locale falls back to en, not the default.
        assert_eq!(
            whatsapp.copy_for_locale(Some("fr"), "id").summary,
            en_summary
        );

        let mut bare = whatsapp.clone();
        bare.localized_copy.clear();
        let preset = bare.copy_for_locale(Some("de"), "id");
        assert_eq!(preset.display_name, bare.display_name);
        assert_eq!(preset.summary, bare.description);
    }

    #[test]
    fn validation_rejects_mono_prefixed_titles_and_empty_public_copy() {
        let mut catalog = shipped();
        catalog.entries[0]
            .localized_copy
            .get_mut("id")
            .expect("id copy")
            .display_name = "Mono-Telegram".to_owned();
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        catalog.entries[1]
            .localized_copy
            .get_mut("en")
            .expect("en copy")
            .summary = String::new();
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        let duplicate = catalog.entries[0].capabilities[0].clone();
        catalog.entries[0].capabilities.push(duplicate);
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn info_query_with_locale_adds_resolved_copy() {
        let catalog = shipped();
        let info = catalog
            .info_query_value_for_locale("whatsapp", Some("en"))
            .expect("whatsapp en info");
        assert_eq!(info["resolved_copy"]["display_name"], "WhatsApp");
        assert_eq!(
            info["resolved_copy"]["summary"],
            "Talk with your agent from WhatsApp on the phone you already carry."
        );
        assert_eq!(
            info["resolved_copy"]["labels"]["chat.speak"],
            "Send Messages"
        );

        // Absent locale resolves through the catalog default (id).
        let without = catalog
            .info_query_value_for_locale("whatsapp", None)
            .expect("whatsapp info");
        assert_eq!(
            without["resolved_copy"]["summary"],
            "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."
        );
    }

    #[test]
    fn parse_rejects_unknown_fields() {
        let mut value: Value = serde_json::from_str(OFFICIAL_CATALOG_JSON).unwrap();
        value["entries"][0]["invented_field"] = json!(true);
        let text = value.to_string();
        assert!(matches!(
            OfficialCatalog::parse(&text),
            Err(MarketplaceError::Parse(_))
        ));
    }

    #[test]
    fn official_release_repos_cover_only_public_production_plugins() {
        assert_eq!(
            official_release_repo("telegram"),
            Some("AMQStudio/mono-telegram")
        );
        assert_eq!(
            official_release_repo("whatsapp"),
            Some("AMQStudio/mono-whatsapp")
        );
        assert_eq!(
            official_release_repo("workspace"),
            Some("AMQStudio/mono-workspace")
        );
        assert_eq!(
            official_release_repo("web-search"),
            Some("AMQStudio/mono-web-search")
        );
        assert_eq!(
            official_release_repo("mcp-bridge"),
            Some("AMQStudio/mono-mcp-bridge")
        );
        for private_or_experimental in ["a2a-bridge", "ros2-bridge", "voice", "sim-actuator"] {
            assert_eq!(
                official_release_repo(private_or_experimental),
                None,
                "experimental body '{private_or_experimental}' must never map to a public release repo"
            );
        }

        let catalog = shipped();
        assert_eq!(
            catalog
                .find_entry("telegram")
                .unwrap()
                .release_repo
                .as_deref(),
            Some("AMQStudio/mono-telegram")
        );
        assert_eq!(
            catalog
                .find_entry("whatsapp")
                .unwrap()
                .release_repo
                .as_deref(),
            Some("AMQStudio/mono-whatsapp")
        );

        let mut bad = catalog.clone();
        bad.entries[0].tier = PluginTier::Experimental;
        assert!(matches!(
            bad.validate(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn release_target_mapping_covers_five_supported_platforms() {
        assert_eq!(
            release_target_for_platform("linux", "x86_64"),
            Some("x86_64-unknown-linux-gnu")
        );
        assert_eq!(
            release_target_for_platform("linux", "aarch64"),
            Some("aarch64-unknown-linux-gnu")
        );
        assert_eq!(
            release_target_for_platform("macos", "x86_64"),
            Some("x86_64-apple-darwin")
        );
        assert_eq!(
            release_target_for_platform("macos", "aarch64"),
            Some("aarch64-apple-darwin")
        );
        assert_eq!(
            release_target_for_platform("windows", "x86_64"),
            Some("x86_64-pc-windows-msvc")
        );
        assert_eq!(release_target_for_platform("freebsd", "x86_64"), None);
    }

    #[test]
    fn github_repo_spec_parses_supported_forms_and_rejects_unsafe_inputs() {
        for raw in [
            "acme/mono-custom",
            "github:acme/mono-custom",
            "https://github.com/acme/mono-custom",
            "https://github.com/acme/mono-custom.git",
            "https://github.com/acme/mono-custom/",
        ] {
            let parsed = parse_github_repo_spec(raw).expect(raw);
            assert_eq!(parsed.owner, "acme");
            assert_eq!(parsed.repo, "mono-custom");
            assert_eq!(parsed.slug(), "acme/mono-custom");
            assert_eq!(parsed.default_plugin_id(), "custom");
        }

        for bad in [
            "",
            "just-owner",
            "acme/repo/extra",
            "../evil",
            "acme/..",
            "http://github.com/acme/mono-custom",
            "https://gitlab.com/acme/mono-custom",
            "acme/mono custom",
        ] {
            assert!(
                parse_github_repo_spec(bad).is_err(),
                "must reject unsafe repo spec '{bad}'"
            );
        }
    }

    #[test]
    fn sha256sums_verification_fails_closed_on_missing_malformed_or_tampered() {
        let bytes = b"binary-payload-v1";
        let digest = sha256_hex(bytes);
        let asset = "body-telegram-v0.1.0-x86_64-unknown-linux-gnu.tar.gz";
        let sums = format!("{digest}  {asset}\n");

        assert_eq!(
            verify_bytes_with_sha256sums(bytes, &sums, asset).unwrap(),
            digest
        );

        // Starred / ./ prefix format also works.
        let starred = format!("{digest} *./{asset}\n");
        assert!(verify_bytes_with_sha256sums(bytes, &starred, asset).is_ok());

        // Missing manifest, missing asset entry, malformed hex, and tampered bytes all fail closed.
        assert!(verify_bytes_with_sha256sums(bytes, "", asset).is_err());
        assert!(verify_bytes_with_sha256sums(bytes, "deadbeef  other.tar.gz\n", asset).is_err());
        assert!(
            verify_bytes_with_sha256sums(bytes, &format!("not-hex  {asset}\n"), asset).is_err()
        );
        assert!(verify_bytes_with_sha256sums(b"tampered", &sums, asset).is_err());
    }

    #[test]
    fn catalog_validates_optional_entry_icon_paths() {
        let mut catalog = shipped();
        catalog.entries[0].icon = Some("assets/telegram.svg".to_owned());
        assert!(catalog.validate().is_ok());

        catalog.entries[0].icon = Some("../escape.svg".to_owned());
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        catalog.entries[0].icon = Some("/abs/logo.png".to_owned());
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn http_download_bytes_works_without_curl_binary() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = std::thread::spawn(move || {
            for idx in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    if idx == 0 {
                        let body = br#"{"tag_name":"v0.1.0","assets":[]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(body);
                    } else {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    let _ = stream.flush();
                }
            }
        });

        let ok_url = format!("http://{addr}/release.json");
        let bytes = http_download_bytes(&ok_url, 5, Some("application/vnd.github+json"))
            .expect("native reqwest download without curl");
        assert!(String::from_utf8_lossy(&bytes).contains("v0.1.0"));

        let err_url = format!("http://{addr}/missing");
        let err = http_download_bytes(&err_url, 5, None).expect_err("404 must error");
        assert!(err.contains("404"), "{err}");

        let _ = srv.join();
    }

    #[test]
    fn release_latest_404_falls_back_to_prerelease_or_friendly_error() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = std::thread::spawn(move || {
            for idx in 0..4 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    match idx {
                        // Call 1: latest -> 404, releases?per_page=5 -> prerelease with asset
                        0 | 2 => {
                            let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes());
                        }
                        1 => {
                            let body = br#"[{"tag_name":"v0.1.0-rc.1","prerelease":true,"draft":false,"assets":[{"name":"mono-whatsapp-x86_64-unknown-linux-gnu.tar.gz","browser_download_url":"https://example.com/a.tar.gz"}]}]"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.write_all(body);
                        }
                        // Call 2: latest -> 404, releases?per_page=5 -> empty array []
                        _ => {
                            let body = b"[]";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.write_all(body);
                        }
                    }
                    let _ = stream.flush();
                }
            }
        });

        let api_base = format!("http://{addr}");
        let rel = fetch_github_release_metadata(&api_base, "AMQStudio/mono-whatsapp", None)
            .expect("prerelease fallback succeeds");
        assert_eq!(rel.tag_name.as_deref(), Some("v0.1.0-rc.1"));

        let empty_err = fetch_github_release_metadata(&api_base, "AMQStudio/mono-whatsapp", None)
            .expect_err("empty releases must report friendly message");
        assert!(
            empty_err.contains("No prebuilt release published yet for AMQStudio/mono-whatsapp"),
            "{empty_err}"
        );

        let _ = srv.join();
    }
}
