//! External plugin catalog reader (`schema_version: 2`) and generic plugin installer.
//!
//! Ships the official data-driven catalog (`docs/catalog.example.json`) via
//! `include_str!` so fresh installs can browse and install apps without any
//! unasked network request. Operators may override it by setting
//! `plugin_catalog_url` to a hosted JSON catalog; installation works from a
//! catalog id, `owner/repo` (GitHub Release verified via `SHA256SUMS.txt`),
//! or a local binary path.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::attachments::sha256_hex;
use crate::config::PluginKind;

/// Catalog schema version supported by this build.
pub const PLUGIN_CATALOG_SCHEMA_VERSION: u32 = 2;

/// Maximum accepted response body size when fetching a remote catalog (1 MiB).
pub const MAX_CATALOG_BYTES: usize = 1024 * 1024;

/// HTTP timeout for fetching a remote catalog.
pub const CATALOG_FETCH_TIMEOUT_SECS: u64 = 10;

/// Cache filename stored under the gateway `data_dir`.
pub const CATALOG_CACHE_FILENAME: &str = "plugin-catalog-cache.json";

/// External plugin catalog document (`schema_version: 2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCatalog {
    pub schema_version: u32,
    #[serde(default)]
    pub entries: Vec<PluginCatalogEntry>,
}

/// One entry in an external plugin catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCatalogEntry {
    pub id: String,
    pub repo: String,
    pub display_name: BTreeMap<String, String>,
    pub summary: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    pub kind: PluginKind,
}

/// Bundled default catalog (`schema_version: 2`), loaded when `plugin_catalog_url` is empty
/// with zero outbound network requests.
const BUNDLED_CATALOG_JSON: &str = include_str!("../../../docs/catalog.example.json");

/// Outcome of loading the catalog from `plugin_catalog_url` (with bundled default and cache fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogLoadResult {
    pub catalog: PluginCatalog,
    pub url: String,
    /// One of `"remote"`, `"cache"`, `"bundled"`, or `"empty"`.
    pub source: &'static str,
    pub stale: bool,
    pub message: Option<String>,
    pub error: Option<String>,
}

/// Errors from catalog URL validation, fetching, parsing, and lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketplaceError {
    InvalidUrl(String),
    Fetch(String),
    Parse(String),
    UnsupportedSchemaVersion(u32),
    Validation(String),
    UnknownPlugin(String),
}

impl fmt::Display for MarketplaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(detail) => write!(f, "invalid plugin_catalog_url: {detail}"),
            Self::Fetch(detail) => write!(f, "failed to fetch plugin catalog: {detail}"),
            Self::Parse(detail) => write!(f, "invalid plugin catalog JSON: {detail}"),
            Self::UnsupportedSchemaVersion(v) => {
                write!(
                    f,
                    "unsupported plugin catalog schema_version {v} (expected {PLUGIN_CATALOG_SCHEMA_VERSION})"
                )
            }
            Self::Validation(detail) => write!(f, "invalid plugin catalog: {detail}"),
            Self::UnknownPlugin(id) => write!(f, "unknown plugin catalog entry '{id}'"),
        }
    }
}

impl std::error::Error for MarketplaceError {}

fn normalize_locale(tag: &str) -> String {
    let lowered = tag.trim().to_ascii_lowercase().replace('_', "-");
    lowered.split('-').next().unwrap_or_default().to_owned()
}

fn is_valid_catalog_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_strict_owner_repo(raw: &str) -> bool {
    if raw != raw.trim() || raw.contains("://") || raw.starts_with("github:") {
        return false;
    }
    let mut parts = raw.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !repo.ends_with(".git") && is_valid_github_segment(owner) && is_valid_github_segment(repo)
}

fn validate_localized_map(
    entry_id: &str,
    field: &str,
    map: &BTreeMap<String, String>,
) -> Result<(), MarketplaceError> {
    if map.is_empty() {
        return Err(MarketplaceError::Validation(format!(
            "entry '{entry_id}' must provide at least one locale in '{field}'"
        )));
    }
    for (locale, text) in map {
        if locale.trim().is_empty() || text.trim().is_empty() {
            return Err(MarketplaceError::Validation(format!(
                "entry '{entry_id}' has empty locale key or text in '{field}'"
            )));
        }
    }
    Ok(())
}

/// Resolves localized text trying `locale` (primary subtag), then `"en"`, then first entry.
#[must_use]
pub fn resolve_localized_text(map: &BTreeMap<String, String>, locale: Option<&str>) -> String {
    if let Some(tag) = locale {
        let primary = normalize_locale(tag);
        if let Some(val) = map.get(&primary) {
            return val.clone();
        }
    }
    if let Some(en) = map.get("en") {
        return en.clone();
    }
    map.values().next().cloned().unwrap_or_default()
}

impl PluginCatalogEntry {
    /// Serializes this entry for query surfaces with resolved localized fields.
    #[must_use]
    pub fn to_query_value(&self, locale: Option<&str>) -> Value {
        let resolved_name = resolve_localized_text(&self.display_name, locale);
        let resolved_summary = resolve_localized_text(&self.summary, locale);
        json!({
            "id": self.id,
            "repo": self.repo,
            "display_name": self.display_name,
            "summary": self.summary,
            "resolved_display_name": resolved_name,
            "resolved_summary": resolved_summary,
            "icon_svg": self.icon_svg,
            "kind": self.kind.as_str(),
        })
    }
}

impl PluginCatalog {
    /// Parses catalog JSON strictly (`deny_unknown_fields`) and validates it.
    pub fn parse_and_validate(json_text: &str) -> Result<Self, MarketplaceError> {
        let catalog: Self =
            serde_json::from_str(json_text).map_err(|e| MarketplaceError::Parse(e.to_string()))?;
        catalog.validate()?;
        Ok(catalog)
    }

    /// Strict structural validation for `schema_version: 2`.
    pub fn validate(&self) -> Result<(), MarketplaceError> {
        if self.schema_version != PLUGIN_CATALOG_SCHEMA_VERSION {
            return Err(MarketplaceError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        let mut seen = BTreeSet::new();
        for entry in &self.entries {
            if !is_valid_catalog_id(&entry.id) {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has invalid plugin id",
                    entry.id
                )));
            }
            if !seen.insert(entry.id.clone()) {
                return Err(MarketplaceError::Validation(format!(
                    "duplicate catalog entry id '{}'",
                    entry.id
                )));
            }
            if !is_strict_owner_repo(&entry.repo) {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has invalid repo '{}': expected 'owner/repo'",
                    entry.id, entry.repo
                )));
            }
            validate_localized_map(&entry.id, "display_name", &entry.display_name)?;
            validate_localized_map(&entry.id, "summary", &entry.summary)?;
            if let Some(svg) = entry.icon_svg.as_deref()
                && let Err(reason) = crate::plugins::validate_icon_svg(svg)
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has invalid icon_svg: {reason}",
                    entry.id
                )));
            }
        }
        Ok(())
    }

    /// Looks up one entry by id.
    #[must_use]
    pub fn find_entry(&self, id: &str) -> Option<&PluginCatalogEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Serializes the catalog for query surfaces.
    #[must_use]
    pub fn to_query_value(&self, locale: Option<&str>) -> Value {
        json!({
            "schema_version": self.schema_version,
            "entries": self.entries.iter().map(|e| e.to_query_value(locale)).collect::<Vec<_>>(),
        })
    }
}

/// Validates that `raw_url` uses `https://`, or `http://` only for loopback hosts.
pub fn validate_catalog_url(raw_url: &str) -> Result<String, MarketplaceError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(MarketplaceError::InvalidUrl("URL is empty".to_owned()));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(MarketplaceError::InvalidUrl(
            "URL must not contain whitespace".to_owned(),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| MarketplaceError::InvalidUrl(format!("'{trimmed}': {e}")))?;
    match parsed.scheme() {
        "https" => Ok(parsed.to_string()),
        "http" => {
            let host = parsed.host_str().unwrap_or_default();
            if is_loopback_host(host) {
                Ok(parsed.to_string())
            } else {
                Err(MarketplaceError::InvalidUrl(format!(
                    "only https:// is allowed for non-loopback host '{host}'"
                )))
            }
        }
        other => Err(MarketplaceError::InvalidUrl(format!(
            "unsupported scheme '{other}': expected https://"
        ))),
    }
}

fn is_loopback_host(host: &str) -> bool {
    let clean = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if clean == "localhost" {
        return true;
    }
    clean.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Returns `<data_dir>/plugin-catalog-cache.json`.
#[must_use]
pub fn catalog_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CATALOG_CACHE_FILENAME)
}

fn read_cached_catalog(cache_path: &Path) -> Option<PluginCatalog> {
    let text = std::fs::read_to_string(cache_path).ok()?;
    PluginCatalog::parse_and_validate(&text).ok()
}

fn write_cached_catalog(cache_path: &Path, json_text: &str) {
    if let Some(parent) = cache_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let seq = MARKETPLACE_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cache_path.with_extension(format!("tmp-{}-{seq}", std::process::id()));
    if std::fs::write(&tmp, json_text).is_ok() {
        let _ = std::fs::rename(&tmp, cache_path);
    }
}

fn fetch_catalog_text(
    url: &str,
    timeout_secs: u64,
    max_bytes: usize,
) -> Result<String, MarketplaceError> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(timeout_secs.clamp(1, 5)))
        .timeout(std::time::Duration::from_secs(timeout_secs.max(1)))
        .build()
        .map_err(|e| MarketplaceError::Fetch(format!("failed to build HTTP client: {e}")))?;
    let resp = client
        .get(url)
        .header("User-Agent", "MonoHarness")
        .header("Accept", "application/json")
        .send()
        .map_err(|e| MarketplaceError::Fetch(format!("request to '{url}' failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(MarketplaceError::Fetch(format!(
            "'{url}' returned HTTP {}",
            resp.status()
        )));
    }
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(MarketplaceError::Fetch(format!(
            "catalog response exceeds maximum size of {max_bytes} bytes"
        )));
    }
    let mut buf = Vec::new();
    resp.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| MarketplaceError::Fetch(format!("failed reading body from '{url}': {e}")))?;
    if buf.len() > max_bytes {
        return Err(MarketplaceError::Fetch(format!(
            "catalog response exceeds maximum size of {max_bytes} bytes"
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| MarketplaceError::Parse("response body is not valid UTF-8".to_owned()))
}

/// Loads the plugin catalog from `catalog_url` with validation and disk cache fallback.
///
/// Empty URLs return the bundled official catalog without hitting the network.
/// Non-HTTPS URLs (outside loopback) are rejected immediately without making a network request.
pub fn load_catalog_from_url(
    catalog_url: &str,
    data_dir: &Path,
) -> Result<CatalogLoadResult, MarketplaceError> {
    load_catalog_with_limits(
        catalog_url,
        data_dir,
        CATALOG_FETCH_TIMEOUT_SECS,
        MAX_CATALOG_BYTES,
    )
}

/// Parses and validates the bundled default plugin catalog shipped inside the binary.
pub fn load_bundled_catalog() -> Result<CatalogLoadResult, MarketplaceError> {
    let catalog = PluginCatalog::parse_and_validate(BUNDLED_CATALOG_JSON)?;
    Ok(CatalogLoadResult {
        catalog,
        url: String::new(),
        source: "bundled",
        stale: false,
        message: Some(
            "Showing bundled official plugin catalog. Set `plugin_catalog_url` in monoharness.toml to override."
                .to_owned(),
        ),
        error: None,
    })
}

/// Same as [`load_catalog_from_url`] with configurable timeout and byte limit (used in tests).
pub fn load_catalog_with_limits(
    catalog_url: &str,
    data_dir: &Path,
    timeout_secs: u64,
    max_bytes: usize,
) -> Result<CatalogLoadResult, MarketplaceError> {
    let trimmed = catalog_url.trim();
    if trimmed.is_empty() {
        return load_bundled_catalog();
    }

    let validated_url = validate_catalog_url(trimmed)?;
    let cache_path = catalog_cache_path(data_dir);

    let fetch_result = fetch_catalog_text(&validated_url, timeout_secs, max_bytes)
        .and_then(|text| PluginCatalog::parse_and_validate(&text).map(|cat| (text, cat)));

    match fetch_result {
        Ok((text, catalog)) => {
            write_cached_catalog(&cache_path, &text);
            Ok(CatalogLoadResult {
                catalog,
                url: validated_url,
                source: "remote",
                stale: false,
                message: None,
                error: None,
            })
        }
        Err(err) => {
            if let Some(cached) = read_cached_catalog(&cache_path) {
                Ok(CatalogLoadResult {
                    catalog: cached,
                    url: validated_url,
                    source: "cache",
                    stale: true,
                    message: Some(format!(
                        "Showing cached catalog because refreshing failed (data may be stale): {err}"
                    )),
                    error: Some(err.to_string()),
                })
            } else {
                Err(err)
            }
        }
    }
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

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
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
        let stripped = file_raw.strip_prefix('*').unwrap_or(file_raw);
        let file_name = stripped.strip_prefix("./").unwrap_or(stripped);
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
    Github,
    Local,
}

impl InstallProvenance {
    /// Canonical provenance tag for CLI and JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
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

/// Root directory where downloaded plugin binaries are installed.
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

/// What a release carries beside its program: the manifest and what the manifest points to.
pub(crate) const INSTALLED_BESIDE_PROGRAM: [&str; 5] = [
    "mono.plugin.toml",
    "plugin-metadata.json",
    "skills",
    "ui",
    "assets",
];

/// Puts what the release carries beside `program` into the folder of the plugin. What an older
/// release left there goes.
fn install_beside_program(
    program: &Path,
    extract_dir: &Path,
    plugin_dir: &Path,
) -> Result<(), String> {
    let has_manifest = |dir: &&Path| dir.join(INSTALLED_BESIDE_PROGRAM[0]).is_file();
    let Some(release) = (program.ancestors().skip(1))
        .take_while(|dir| dir.starts_with(extract_dir))
        .find(has_manifest)
    else {
        return Ok(());
    };
    for name in INSTALLED_BESIDE_PROGRAM {
        let (from, to) = (release.join(name), plugin_dir.join(name));
        let failed = |e: std::io::Error| format!("failed to install '{}': {e}", to.display());
        if to.is_dir() {
            std::fs::remove_dir_all(&to).map_err(failed)?;
        } else if to.exists() {
            std::fs::remove_file(&to).map_err(failed)?;
        }
        copy_without_links(&from, &to).map_err(failed)?;
    }
    Ok(())
}

fn copy_without_links(from: &Path, to: &Path) -> std::io::Result<()> {
    let Ok(kind) = std::fs::symlink_metadata(from).map(|meta| meta.file_type()) else {
        return Ok(());
    };
    if kind.is_file() {
        std::fs::copy(from, to)?;
    } else if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_without_links(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    Ok(())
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

pub(crate) fn extract_archive(archive_path: &Path, extract_dir: &Path) -> Result<(), String> {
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
            // As root, tar would hand the files to the owner named in the archive, which a
            // container without that right refuses.
            "--no-same-owner",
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

/// Outcome returned by [`install_from_github_release`].
#[derive(Debug, Clone)]
pub struct OnlineInstallOutcome {
    pub installed_path: PathBuf,
    pub provenance: InstallProvenance,
    pub integrity: &'static str,
    pub repo_slug: String,
    pub resolved_version: String,
    /// The kind that the manifest of the release declares.
    pub kind: Option<PluginKind>,
}

/// Returns whether `slug` (`owner/repo`) belongs to the bundled official catalog.
fn is_bundled_official_repo(slug: &str) -> bool {
    load_bundled_catalog().is_ok_and(|loaded| {
        loaded
            .catalog
            .entries
            .iter()
            .any(|e| e.repo.eq_ignore_ascii_case(slug))
    })
}

/// Parameters for online GitHub release installation.
pub struct GithubInstallRequest<'a> {
    pub plugin_id: &'a str,
    pub repo: &'a GitHubRepoSpec,
    pub version: Option<&'a str>,
    pub explicit_bin: Option<&'a str>,
    pub allow_unverified: bool,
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
    let target = current_release_target().ok_or_else(|| {
        format!(
            "unsupported platform {}-{} for prebuilt plugin releases",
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

    if !req.json_mode {
        let _ = writeln!(
            err,
            "Fetching release metadata for '{}' ({})...",
            req.plugin_id,
            req.repo.slug()
        );
    }
    let release = fetch_github_release_metadata(api_base, &req.repo.slug(), req.version)?;
    let resolved_version = release
        .tag_name
        .clone()
        .or_else(|| req.version.map(ToOwned::to_owned))
        .unwrap_or_else(|| "latest".to_owned());

    let asset = select_release_asset(&release.assets, target, req.explicit_bin)?;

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
                req.repo.slug()
            )
        });

    let integrity = match http_download_bytes(&sums_url, 15, None) {
        Ok(sums_bytes) => {
            let sums_text = String::from_utf8(sums_bytes).map_err(|_| {
                "integrity check failed: SHA256SUMS.txt is not valid UTF-8".to_owned()
            })?;
            match verify_bytes_with_sha256sums(&archive_bytes, &sums_text, &asset.name) {
                Ok(_digest) => {
                    if !req.json_mode {
                        let _ = writeln!(err, "SHA-256 checksum verified ({}).", asset.name);
                    }
                    "sha256-verified"
                }
                Err(msg) => {
                    if req.allow_unverified
                        && msg.contains("no checksum entry")
                        && !is_bundled_official_repo(&req.repo.slug())
                    {
                        if !req.json_mode {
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
            if req.allow_unverified && !is_bundled_official_repo(&req.repo.slug()) {
                if !req.json_mode {
                    let _ = writeln!(
                        err,
                        "[warn] SHA256SUMS.txt unavailable for {} {}; proceeding only because --allow-unverified was explicitly passed.",
                        req.repo.slug(),
                        resolved_version
                    );
                }
                "unverified-override"
            } else {
                return Err(format!(
                    "integrity check failed: could not download SHA256SUMS.txt for {} {}; refusing to install an unverified artifact",
                    req.repo.slug(),
                    resolved_version
                ));
            }
        }
    };

    let extract_dir = staging.path.join("extract");
    extract_archive(&archive_path, &extract_dir)?;

    let mut preferred_names = Vec::new();
    if let Some(b) = req.explicit_bin {
        preferred_names.push(b.to_owned());
    } else {
        preferred_names.push(req.plugin_id.to_owned());
        preferred_names.push(req.repo.default_plugin_id());
        preferred_names.push(req.repo.repo.clone());
    }
    let (extracted_bin, resolved_bin_name) =
        select_extracted_binary(&extract_dir, &preferred_names, req.explicit_bin.is_some())?;

    let final_bin_name = req
        .explicit_bin
        .unwrap_or_else(|| resolved_bin_name.trim_end_matches(std::env::consts::EXE_SUFFIX));
    let installed_path = install_binary_atomically(
        &extracted_bin,
        &plugin_install_root(),
        req.plugin_id,
        final_bin_name,
    )?;
    let mut kind = None;
    if let Some(plugin_dir) = installed_path.parent() {
        install_beside_program(&extracted_bin, &extract_dir, plugin_dir)?;
        kind = crate::plugins::load_plugin_manifest(plugin_dir).and_then(|m| m.kind);
    }

    Ok(OnlineInstallOutcome {
        installed_path,
        provenance: InstallProvenance::Github,
        integrity,
        repo_slug: req.repo.slug(),
        resolved_version,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn a_release_brings_its_manifest_and_skills_along() {
        let dir = tempfile::tempdir().expect("dir");
        let (extracted, plugin) = (dir.path().join("extract"), dir.path().join("plugin"));
        let release = extracted.join("mono-demo-v1");
        std::fs::create_dir_all(release.join("skills/greet")).expect("release");
        std::fs::create_dir_all(plugin.join("skills/old")).expect("plugin");
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).expect("write");
        write(release.join("body-demo"), "program");
        write(release.join("mono.plugin.toml"), "new");
        write(release.join("skills/greet/SKILL.md"), "hello");
        write(release.join("account.db"), "not from a release");
        write(plugin.join("mono.plugin.toml"), "old");
        write(plugin.join("account.db"), "mine");
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", release.join("skills/link")).expect("link");

        install_beside_program(&release.join("body-demo"), &extracted, &plugin).expect("installed");

        let read = |path: &str| std::fs::read_to_string(plugin.join(path)).unwrap_or_default();
        assert_eq!(read("mono.plugin.toml"), "new");
        assert_eq!(read("skills/greet/SKILL.md"), "hello");
        assert_eq!(read("account.db"), "mine");
        assert!(!plugin.join("skills/old").exists());
        assert!(!plugin.join("skills/link").exists());
    }

    fn sample_catalog_json() -> String {
        json!({
            "schema_version": 2,
            "entries": [
                {
                    "id": "alpha",
                    "repo": "acme/plugin-alpha",
                    "display_name": { "en": "Alpha", "id": "Alfa" },
                    "summary": { "en": "Example alpha plugin.", "id": "Contoh plugin alfa." },
                    "icon_svg": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><circle cx=\"12\" cy=\"12\" r=\"8\"/></svg>",
                    "kind": "capability"
                }
            ]
        })
        .to_string()
    }

    fn spawn_one_shot_server(status: &str, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let status = status.to_owned();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/catalog.json")
    }

    #[test]
    fn catalog_load_empty_url_returns_bundled_with_guidance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let res = load_catalog_from_url("  ", dir.path()).expect("bundled ok");
        assert_eq!(res.source, "bundled");
        assert!(!res.stale);
        assert_eq!(res.catalog.schema_version, PLUGIN_CATALOG_SCHEMA_VERSION);
        assert!(res.catalog.entries.len() >= 3);
        assert!(res.catalog.find_entry("telegram").is_some());
        assert!(res.catalog.find_entry("whatsapp").is_some());
        assert!(res.catalog.find_entry("web-search").is_some());
        assert!(
            res.message
                .as_deref()
                .is_some_and(|m| m.contains("plugin_catalog_url"))
        );
    }

    #[test]
    fn catalog_load_rejects_non_https_non_loopback_without_network() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = load_catalog_from_url("http://example.com/catalog.json", dir.path())
            .expect_err("must reject http non-loopback");
        assert!(matches!(err, MarketplaceError::InvalidUrl(_)), "{err}");
    }

    #[test]
    fn catalog_load_success_then_failure_uses_cache_and_invalid_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let url = spawn_one_shot_server("200 OK", sample_catalog_json());
        let ok = load_catalog_from_url(&url, dir.path()).expect("fetch succeeds");
        assert_eq!(ok.source, "remote");
        assert!(!ok.stale);
        assert_eq!(ok.catalog.entries.len(), 1);
        assert_eq!(
            resolve_localized_text(&ok.catalog.entries[0].display_name, Some("id")),
            "Alfa"
        );
        assert_eq!(
            resolve_localized_text(&ok.catalog.entries[0].display_name, Some("fr")),
            "Alpha"
        );

        // Server is now closed -> falls back to cache marked stale.
        let cached = load_catalog_from_url(&url, dir.path()).expect("cache fallback");
        assert_eq!(cached.source, "cache");
        assert!(cached.stale);
        assert_eq!(cached.catalog.entries.len(), 1);

        // Invalid document (duplicate id) is rejected; cache stays intact.
        let bad_json = json!({
            "schema_version": 2,
            "entries": [
                {
                    "id": "dup",
                    "repo": "acme/one",
                    "display_name": { "en": "One" },
                    "summary": { "en": "First" },
                    "kind": "capability"
                },
                {
                    "id": "dup",
                    "repo": "acme/two",
                    "display_name": { "en": "Two" },
                    "summary": { "en": "Second" },
                    "kind": "capability"
                }
            ]
        })
        .to_string();
        let bad_url = spawn_one_shot_server("200 OK", bad_json);
        let fallback = load_catalog_from_url(&bad_url, dir.path()).expect("falls back to cache");
        assert_eq!(fallback.source, "cache");
        assert!(fallback.stale);
        assert!(fallback.error.as_deref().is_some_and(|e| e.contains("dup")));
        assert_eq!(fallback.catalog.entries[0].id, "alpha");

        // Fresh dir with no cache returns error on invalid document.
        let fresh = tempfile::tempdir().expect("tempdir");
        let bad_url2 = spawn_one_shot_server("200 OK", r#"{"schema_version":2,"entries":[{"id":"x","repo":"not-a-repo","display_name":{"en":"X"},"summary":{"en":"S"},"kind":"capability"}]}"#.to_owned());
        let err =
            load_catalog_from_url(&bad_url2, fresh.path()).expect_err("must fail without cache");
        assert!(err.to_string().contains("not-a-repo"), "{err}");
    }

    #[test]
    fn catalog_load_enforces_max_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        let url = spawn_one_shot_server("200 OK", sample_catalog_json());
        let err = load_catalog_with_limits(&url, dir.path(), 5, 16)
            .expect_err("oversized catalog must fail");
        assert!(matches!(err, MarketplaceError::Fetch(_)), "{err}");
    }

    #[test]
    fn catalog_validation_rejects_wrong_schema_and_unknown_fields() {
        let err = PluginCatalog::parse_and_validate(r#"{"schema_version":1,"entries":[]}"#)
            .expect_err("schema 1 rejected");
        assert_eq!(err, MarketplaceError::UnsupportedSchemaVersion(1));

        let err =
            PluginCatalog::parse_and_validate(r#"{"schema_version":2,"entries":[],"extra":true}"#)
                .expect_err("unknown field rejected");
        assert!(matches!(err, MarketplaceError::Parse(_)), "{err}");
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
        let asset = "plugin-alpha-v0.1.0-x86_64-unknown-linux-gnu.tar.gz";
        let sums = format!("{digest}  {asset}\n");

        assert_eq!(
            verify_bytes_with_sha256sums(bytes, &sums, asset).unwrap(),
            digest
        );

        let starred = format!("{digest} *./{asset}\n");
        assert!(verify_bytes_with_sha256sums(bytes, &starred, asset).is_ok());

        assert!(verify_bytes_with_sha256sums(bytes, "", asset).is_err());
        assert!(verify_bytes_with_sha256sums(bytes, "deadbeef  other.tar.gz\n", asset).is_err());
        assert!(
            verify_bytes_with_sha256sums(bytes, &format!("not-hex  {asset}\n"), asset).is_err()
        );
        assert!(verify_bytes_with_sha256sums(b"tampered", &sums, asset).is_err());
    }

    #[test]
    fn http_download_bytes_works_without_curl_binary() {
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
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = std::thread::spawn(move || {
            for idx in 0..4 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    match idx {
                        0 | 2 => {
                            let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes());
                        }
                        1 => {
                            let body = br#"[{"tag_name":"v0.1.0-rc.1","prerelease":true,"draft":false,"assets":[{"name":"plugin-alpha-x86_64-unknown-linux-gnu.tar.gz","browser_download_url":"https://example.com/a.tar.gz"}]}]"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.write_all(body);
                        }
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
        let rel = fetch_github_release_metadata(&api_base, "acme/plugin-alpha", None)
            .expect("prerelease fallback succeeds");
        assert_eq!(rel.tag_name.as_deref(), Some("v0.1.0-rc.1"));

        let empty_err = fetch_github_release_metadata(&api_base, "acme/plugin-alpha", None)
            .expect_err("empty releases must report friendly message");
        assert!(
            empty_err.contains("No prebuilt release published yet for acme/plugin-alpha"),
            "{empty_err}"
        );

        let _ = srv.join();
    }
}
