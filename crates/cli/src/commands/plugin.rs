use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use monoharness_gateway::{
    BodyTransportConfig, ConfigError, GatewayConfig, GitHubRepoSpec, InstallProvenance,
    LocalizedCopy, OfficialCatalogEntry, PluginConfig, PluginKind, all_plugin_presets,
    current_release_target, discover_builtin_binary, find_plugin_preset, known_plugin_preset_ids,
    load_plugin_env_secrets, looks_like_github_target, official_catalog, official_release_repo,
    parse_github_repo_spec, resolve_builtin_command, update_config_with_backup,
    verify_bytes_with_sha256sums, write_default_config,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use toml_edit::{Array, Item, Table, value};

use crate::common::{load_paths, write_json_pretty};
use crate::{PairArgs, PluginArgs, PluginInstallArgs, PluginSubcommand};

#[derive(Debug, Serialize)]
struct ConfiguredPluginSummary {
    id: String,
    kind: &'static str,
    enabled: bool,
    transport: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    socket_path: Option<String>,
    args: Vec<String>,
    dependencies: Vec<String>,
    optional_dependencies: Vec<String>,
}

#[derive(Debug, Serialize)]
struct InstalledPluginSummary {
    #[serde(flatten)]
    config: ConfiguredPluginSummary,
    source: &'static str,
    integrity: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

#[derive(Debug, Serialize)]
struct CatalogPluginSummary {
    id: String,
    display_name: String,
    kind: &'static str,
    tier: &'static str,
    binary: String,
    default_args: Vec<String>,
    discovered_path: Option<String>,
    installed: bool,
}

fn validate_plugin_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("plugin id must not be empty".to_owned());
    }
    if trimmed.contains(char::is_whitespace)
        || trimmed.contains('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return Err(format!(
            "invalid plugin id '{trimmed}' (must not contain whitespace, '.', '/', '\\', or ':')"
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_binary_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(char::is_whitespace)
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(format!("invalid --bin name '{trimmed}'"));
    }
    Ok(trimmed.to_owned())
}

fn validate_version_tag(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_whitespace)
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        return Err(format!("invalid --version tag '{trimmed}'"));
    }
    Ok(trimmed.to_owned())
}

fn plugin_config_to_summary(plugin: &PluginConfig) -> ConfiguredPluginSummary {
    let (transport, command, socket_path, args) = match &plugin.transport {
        BodyTransportConfig::Stdio { command, args } => {
            ("stdio", Some(command.clone()), None, args.clone())
        }
        BodyTransportConfig::UnixSocket { path } => (
            "unix_socket",
            None,
            Some(path.display().to_string()),
            Vec::new(),
        ),
    };
    ConfiguredPluginSummary {
        id: plugin.id.clone(),
        kind: plugin.kind.as_str(),
        enabled: plugin.enabled,
        transport,
        command,
        socket_path,
        args,
        dependencies: plugin.dependencies.clone(),
        optional_dependencies: plugin.optional_dependencies.clone(),
    }
}

fn build_plugin_table(spec: &PluginConfig) -> Table {
    let mut tbl = Table::new();
    if let Some(name) = &spec.display_name {
        tbl["display_name"] = value(name.as_str());
    }
    tbl["enabled"] = value(spec.enabled);
    tbl["kind"] = value(spec.kind.as_str());
    match &spec.transport {
        BodyTransportConfig::Stdio { command, args } => {
            tbl["transport"] = value("stdio");
            tbl["command"] = value(command.as_str());
            if !args.is_empty() {
                let mut arr = Array::new();
                for arg in args {
                    arr.push(arg.as_str());
                }
                tbl["args"] = value(arr);
            }
        }
        BodyTransportConfig::UnixSocket { path } => {
            tbl["transport"] = value("unix_socket");
            tbl["socket_path"] = value(path.display().to_string());
        }
    }
    if !spec.dependencies.is_empty() {
        let mut arr = Array::new();
        for dep in &spec.dependencies {
            arr.push(dep.as_str());
        }
        tbl["dependencies"] = value(arr);
    }
    if !spec.optional_dependencies.is_empty() {
        let mut arr = Array::new();
        for dep in &spec.optional_dependencies {
            arr.push(dep.as_str());
        }
        tbl["optional_dependencies"] = value(arr);
    }
    tbl
}

fn ensure_plugin_table_exists(config_path: &Path, id: &str) -> Result<(), String> {
    if !config_path.exists() {
        return Err(format!(
            "config file '{}' does not exist",
            config_path.display()
        ));
    }
    let raw = std::fs::read_to_string(config_path)
        .map_err(|e| format!("failed to read '{}': {e}", config_path.display()))?;
    let doc = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("invalid TOML in '{}': {e}", config_path.display()))?;
    let exists = doc
        .get("plugins")
        .and_then(Item::as_table_like)
        .and_then(|t| t.get(id))
        .is_some_and(|i| !i.is_none());
    if !exists {
        return Err(format!(
            "plugin '{id}' is not configured in [plugins.{id}] of '{}'",
            config_path.display()
        ));
    }
    Ok(())
}

fn cmd_plugin_list(
    config_path: Option<&Path>,
    json_mode: bool,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let (cfg_opt, paths) = load_paths(config_path)?;
    let configured_raw = cfg_opt
        .as_ref()
        .map(GatewayConfig::effective_plugins)
        .unwrap_or_default();
    let configured: Vec<ConfiguredPluginSummary> = configured_raw
        .iter()
        .map(plugin_config_to_summary)
        .collect();

    let install_root = plugin_install_root();
    let catalog: Vec<CatalogPluginSummary> = all_plugin_presets()
        .into_iter()
        .map(|preset| {
            let local_installed =
                installed_plugin_binary_path(&install_root, &preset.id, &preset.binary);
            let discovered_path = if local_installed.is_file() {
                Some(local_installed.display().to_string())
            } else {
                discover_builtin_binary(&preset).map(|p| p.display().to_string())
            };
            let installed = configured.iter().any(|c| c.id == preset.id);
            CatalogPluginSummary {
                id: preset.id,
                display_name: preset.display_name,
                kind: preset.kind.as_str(),
                tier: preset.tier.as_str(),
                binary: preset.binary,
                default_args: preset.default_args,
                discovered_path,
                installed,
            }
        })
        .collect();

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "config_path": paths.config_path.display().to_string(),
                "configured": configured,
                "catalog": catalog,
            }),
        )?;
        return Ok(0);
    }

    writeln!(out, "config: {}", paths.config_path.display()).map_err(|e| e.to_string())?;
    if configured.is_empty() {
        writeln!(out, "configured plugins: (none)").map_err(|e| e.to_string())?;
    } else {
        writeln!(out, "configured plugins ({}):", configured.len()).map_err(|e| e.to_string())?;
        for p in &configured {
            let target = p
                .command
                .as_deref()
                .or(p.socket_path.as_deref())
                .unwrap_or("");
            writeln!(
                out,
                "  - {} kind={} enabled={} {}={} deps=[{}] opt_deps=[{}]",
                p.id,
                p.kind,
                p.enabled,
                if p.socket_path.is_some() {
                    "socket"
                } else {
                    "command"
                },
                target,
                p.dependencies.join(","),
                p.optional_dependencies.join(","),
            )
            .map_err(|e| e.to_string())?;
        }
    }

    writeln!(out, "built-in catalog ({}):", catalog.len()).map_err(|e| e.to_string())?;
    for item in &catalog {
        let status = if item.installed {
            "installed"
        } else {
            "available"
        };
        let path_note = item.discovered_path.as_deref().unwrap_or("not built");
        writeln!(
            out,
            "  - {} kind={} tier={} bin={} status={} path={}",
            item.id, item.kind, item.tier, item.binary, status, path_note
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

struct StagingDir {
    path: PathBuf,
}

impl StagingDir {
    fn create() -> Result<Self, String> {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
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

fn plugin_install_root() -> PathBuf {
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

fn plugin_source_root() -> PathBuf {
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

fn exe_filename(name: &str) -> String {
    let suffix = std::env::consts::EXE_SUFFIX;
    if suffix.is_empty() || name.ends_with(suffix) {
        name.to_owned()
    } else {
        format!("{name}{suffix}")
    }
}

fn installed_plugin_binary_path(root: &Path, plugin_id: &str, bin_name: &str) -> PathBuf {
    root.join(plugin_id).join(exe_filename(bin_name))
}

fn install_binary_atomically(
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
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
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
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755)).map_err(
            |e| {
                let _ = std::fs::remove_file(&tmp_path);
                format!("failed to chmod 0755 '{}': {e}", tmp_path.display())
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
    assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    browser_download_url: String,
}

fn curl_download_bytes(url: &str, max_time_secs: &str, accept: Option<&str>) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", max_time_secs]);
    if let Some(hdr) = accept {
        cmd.args(["-H", &format!("Accept: {hdr}")]);
    }
    cmd.args(["-H", "User-Agent: MonoHarness-CLI", url]);
    let output = cmd
        .output()
        .map_err(|e| format!("failed to run curl for '{url}': {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("download failed for '{url}': {}", stderr.trim()));
    }
    Ok(output.stdout)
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
    std::fs::create_dir_all(extract_dir)
        .map_err(|e| format!("failed to create extract dir '{}': {e}", extract_dir.display()))?;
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
        return Err(format!("tar failed extracting '{}'", archive_path.display()));
    }
    Ok(())
}

struct OnlineInstallOutcome {
    installed_path: PathBuf,
    provenance: InstallProvenance,
    integrity: &'static str,
    repo_slug: String,
    resolved_version: String,
}

struct GithubInstallRequest<'a> {
    plugin_id: &'a str,
    repo: &'a GitHubRepoSpec,
    version: Option<&'a str>,
    explicit_bin: Option<&'a str>,
    preset_bin: Option<&'a str>,
    allow_unverified: bool,
    is_official: bool,
    json_mode: bool,
}

fn install_from_github_release(
    req: &GithubInstallRequest<'_>,
    err: &mut dyn Write,
) -> Result<OnlineInstallOutcome, String> {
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

    let release_url = match version {
        Some(tag) => format!("{api_base}/repos/{}/releases/tags/{tag}", repo.slug()),
        None => format!("{api_base}/repos/{}/releases/latest", repo.slug()),
    };

    if !json_mode {
        let _ = writeln!(
            err,
            "Fetching release metadata for '{}' ({})...",
            plugin_id,
            repo.slug()
        );
    }
    let release_raw = curl_download_bytes(&release_url, "15", Some("application/vnd.github+json"))?;
    let release: GitHubReleasePayload = serde_json::from_slice(&release_raw)
        .map_err(|e| format!("invalid GitHub release JSON from '{release_url}': {e}"))?;
    let resolved_version = release
        .tag_name
        .clone()
        .or_else(|| version.map(ToOwned::to_owned))
        .unwrap_or_else(|| "latest".to_owned());

    let binary_hint = explicit_bin.or(preset_bin);
    let asset = select_release_asset(&release.assets, target, binary_hint)?;

    let staging = StagingDir::create()?;
    let archive_path = staging.path.join(&asset.name);
    let archive_bytes = curl_download_bytes(&asset.browser_download_url, "60", None)?;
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

    let integrity = match curl_download_bytes(&sums_url, "15", None) {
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
                    if !is_official
                        && allow_unverified
                        && msg.contains("no checksum entry")
                    {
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

fn install_from_github_source(
    req: &GithubInstallRequest<'_>,
    err: &mut dyn Write,
) -> Result<OnlineInstallOutcome, String> {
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
            .args(["-C", &src_dir.display().to_string(), "checkout", "-q", target_ref])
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
    let bin_name = explicit_bin
        .or(preset_bin)
        .unwrap_or_else(|| {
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

struct ResolvedPluginDefaults {
    kind: PluginKind,
    args: Vec<String>,
    deps: Vec<String>,
    opt_deps: Vec<String>,
}

fn resolve_plugin_defaults(
    preset: Option<&monoharness_gateway::PluginPreset>,
    parsed_kind: Option<PluginKind>,
    args: &[String],
    deps: &[String],
    opt_deps: &[String],
) -> ResolvedPluginDefaults {
    ResolvedPluginDefaults {
        kind: parsed_kind
            .or_else(|| preset.map(|p| p.kind))
            .unwrap_or(PluginKind::Adapter),
        args: if !args.is_empty() {
            args.to_vec()
        } else {
            preset.map_or_else(Vec::new, |p| p.default_args.clone())
        },
        deps: if !deps.is_empty() {
            deps.to_vec()
        } else {
            preset.map_or_else(Vec::new, |p| p.dependencies.clone())
        },
        opt_deps: if !opt_deps.is_empty() {
            opt_deps.to_vec()
        } else {
            preset.map_or_else(Vec::new, |p| p.optional_dependencies.clone())
        },
    }
}

fn install_via_github(
    from_source: bool,
    req: &GithubInstallRequest<'_>,
    err: &mut dyn Write,
) -> Result<OnlineInstallOutcome, String> {
    if from_source {
        install_from_github_source(req, err)
    } else {
        install_from_github_release(req, err)
    }
}

fn cmd_plugin_install(
    config_path: Option<&Path>,
    json_mode: bool,
    opts: PluginInstallArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, String> {
    let PluginInstallArgs {
        names,
        command,
        kind,
        args,
        deps,
        opt_deps,
        socket,
        version,
        from_source,
        no_download,
        repo,
        id: id_override,
        bin: bin_override,
        allow_unverified,
    } = opts;
    if command.is_some() && socket.is_some() {
        return Err("cannot specify both --command and --socket".to_owned());
    }
    if no_download && from_source {
        return Err("cannot combine --no-download and --from-source".to_owned());
    }
    if no_download && repo.is_some() {
        return Err("cannot combine --no-download and --repo".to_owned());
    }
    if allow_unverified && no_download {
        return Err("cannot combine --allow-unverified and --no-download".to_owned());
    }
    if allow_unverified && from_source {
        return Err("cannot combine --allow-unverified and --from-source".to_owned());
    }
    if repo.is_some() && !names.is_empty() {
        return Err("pass either positional plugin target(s) or --repo, not both".to_owned());
    }
    if repo.is_none() && names.is_empty() {
        return Err("provide at least one plugin id or --repo <owner/repo>".to_owned());
    }
    if names.len() > 1
        && (command.is_some()
            || socket.is_some()
            || version.is_some()
            || from_source
            || id_override.is_some()
            || bin_override.is_some()
            || allow_unverified)
    {
        return Err(
            "--command, --socket, --version, --from-source, --id, --bin, and --allow-unverified can only be used with a single plugin"
                .to_owned(),
        );
    }

    let validated_version = version
        .as_deref()
        .map(validate_version_tag)
        .transpose()?;
    let validated_bin = bin_override
        .as_deref()
        .map(validate_binary_name)
        .transpose()?;
    let validated_id_override = id_override
        .as_deref()
        .map(validate_plugin_id)
        .transpose()?;

    let parsed_kind = match kind {
        Some(raw) => Some(PluginKind::parse(&raw).ok_or_else(|| {
            format!("invalid --kind '{raw}' (expected 'adapter' or 'capability')")
        })?),
        None => None,
    };

    let (_, paths) = load_paths(config_path)?;
    let install_root = plugin_install_root();

    // Normalize either `--repo <spec>` or single positional GitHub target vs positional IDs.
    let explicit_github_target: Option<GitHubRepoSpec> = if let Some(ref repo_raw) = repo {
        if command.is_some() || socket.is_some() {
            return Err("cannot combine --repo with --command or --socket".to_owned());
        }
        Some(parse_github_repo_spec(repo_raw)?)
    } else if names.len() == 1 && looks_like_github_target(&names[0]) {
        if command.is_some() || socket.is_some() {
            return Err(
                "cannot combine a GitHub repository target with --command or --socket".to_owned(),
            );
        }
        Some(parse_github_repo_spec(&names[0])?)
    } else {
        None
    };

    struct PendingInstall {
        spec: PluginConfig,
        provenance: InstallProvenance,
        integrity: &'static str,
        repo: Option<String>,
        version: Option<String>,
    }

    let mut installs: Vec<PendingInstall> = Vec::new();

    if let Some(repo_spec) = explicit_github_target {
        let derived_id = validated_id_override
            .clone()
            .unwrap_or_else(|| repo_spec.default_plugin_id());
        let id = validate_plugin_id(&derived_id)?;
        let preset = find_plugin_preset(&id);
        let is_official = official_release_repo(&id).is_some_and(|r| r == repo_spec.slug());
        let resolved =
            resolve_plugin_defaults(preset.as_ref(), parsed_kind, &args, &deps, &opt_deps);

        let outcome = install_via_github(
            from_source,
            &GithubInstallRequest {
                plugin_id: &id,
                repo: &repo_spec,
                version: validated_version.as_deref(),
                explicit_bin: validated_bin.as_deref(),
                preset_bin: preset.as_ref().map(|p| p.binary.as_str()),
                allow_unverified,
                is_official,
                json_mode,
            },
            err,
        )?;

        installs.push(PendingInstall {
            spec: PluginConfig {
                id,
                display_name: preset.map(|p| p.display_name),
                enabled: true,
                kind: resolved.kind,
                transport: BodyTransportConfig::Stdio {
                    command: outcome.installed_path.display().to_string(),
                    args: resolved.args,
                },
                dependencies: resolved.deps,
                optional_dependencies: resolved.opt_deps,
                sandbox: false,
            },
            provenance: outcome.provenance,
            integrity: outcome.integrity,
            repo: Some(outcome.repo_slug),
            version: Some(outcome.resolved_version),
        });
    } else {
        for raw_name in names {
            let id = match validated_id_override {
                Some(ref ov) => ov.clone(),
                None => validate_plugin_id(&raw_name)?,
            };
            let preset = find_plugin_preset(&id);

            if preset.is_none() && command.is_none() && socket.is_none() {
                let known = known_plugin_preset_ids();
                return Err(format!(
                    "unknown built-in plugin '{id}' (known presets: {}); pass --repo <owner/repo>, --command <path>, or --socket <path>",
                    known.join(", ")
                ));
            }

            let resolved =
                resolve_plugin_defaults(preset.as_ref(), parsed_kind, &args, &deps, &opt_deps);
            let resolved_kind = resolved.kind;
            let resolved_args = resolved.args;
            let resolved_deps = resolved.deps;
            let resolved_opt_deps = resolved.opt_deps;

            let (transport, provenance, integrity, repo_used, version_used) =
                if let Some(sock) = &socket {
                    (
                        BodyTransportConfig::UnixSocket { path: sock.clone() },
                        InstallProvenance::Local,
                        "local",
                        None,
                        None,
                    )
                } else if let Some(cmd) = &command {
                    let trimmed = cmd.trim();
                    if trimmed.is_empty() {
                        return Err("--command must not be empty".to_owned());
                    }
                    (
                        BodyTransportConfig::Stdio {
                            command: trimmed.to_owned(),
                            args: resolved_args,
                        },
                        InstallProvenance::Local,
                        "local",
                        None,
                        None,
                    )
                } else {
                    let p = preset
                        .as_ref()
                        .expect("checked preset is Some when command and socket are None");
                    let local_installed =
                        installed_plugin_binary_path(&install_root, &id, &p.binary);
                    let existing_local = if local_installed.is_file() {
                        Some(local_installed)
                    } else {
                        discover_builtin_binary(p)
                    };

                    if no_download {
                        let (cmd, found) = match existing_local {
                            Some(path) => (path.display().to_string(), true),
                            None => resolve_builtin_command(p),
                        };
                        if !found && !json_mode {
                            let _ = writeln!(
                                err,
                                "[warn] built-in binary '{}' not found near current_exe or target/; recording command = '{}'",
                                p.binary, p.binary
                            );
                        }
                        (
                            BodyTransportConfig::Stdio {
                                command: cmd,
                                args: resolved_args,
                            },
                            InstallProvenance::Local,
                            "local",
                            None,
                            None,
                        )
                    } else if validated_version.is_none()
                        && !from_source
                        && let Some(local_path) = existing_local
                    {
                        (
                            BodyTransportConfig::Stdio {
                                command: local_path.display().to_string(),
                                args: resolved_args,
                            },
                            InstallProvenance::Local,
                            "local",
                            None,
                            None,
                        )
                    } else {
                        let Some(repo_slug) = official_release_repo(&id) else {
                            return Err(format!(
                                "plugin '{id}' has no public online release; build locally or pass --no-download / --command <path>"
                            ));
                        };
                        let repo_spec = parse_github_repo_spec(repo_slug)?;
                        let outcome = install_via_github(
                            from_source,
                            &GithubInstallRequest {
                                plugin_id: &id,
                                repo: &repo_spec,
                                version: validated_version.as_deref(),
                                explicit_bin: validated_bin.as_deref(),
                                preset_bin: Some(p.binary.as_str()),
                                allow_unverified,
                                is_official: true,
                                json_mode,
                            },
                            err,
                        )?;
                        (
                            BodyTransportConfig::Stdio {
                                command: outcome.installed_path.display().to_string(),
                                args: resolved_args,
                            },
                            outcome.provenance,
                            outcome.integrity,
                            Some(outcome.repo_slug),
                            Some(outcome.resolved_version),
                        )
                    }
                };

            installs.push(PendingInstall {
                spec: PluginConfig {
                    id,
                    display_name: preset.map(|p| p.display_name),
                    enabled: true,
                    kind: resolved_kind,
                    transport,
                    dependencies: resolved_deps,
                    optional_dependencies: resolved_opt_deps,
                    sandbox: false,
                },
                provenance,
                integrity,
                repo: repo_used,
                version: version_used,
            });
        }
    }

    if !paths.config_path.exists() {
        write_default_config(&paths.config_path, &GatewayConfig::default())
            .map_err(|e| e.to_string())?;
    }

    let specs_for_update: Vec<PluginConfig> = installs.iter().map(|i| i.spec.clone()).collect();
    update_config_with_backup(&paths.config_path, &paths.secrets_path, |doc| {
        let plugins_item = doc.entry("plugins").or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        });
        let plugins_tbl = plugins_item
            .as_table_mut()
            .ok_or_else(|| ConfigError::InvalidType {
                key: "plugins".to_owned(),
                expected: "table [plugins]",
            })?;
        for spec in &specs_for_update {
            plugins_tbl.insert(&spec.id, Item::Table(build_plugin_table(spec)));
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?;

    if json_mode {
        let summaries: Vec<InstalledPluginSummary> = installs
            .iter()
            .map(|item| InstalledPluginSummary {
                config: plugin_config_to_summary(&item.spec),
                source: item.provenance.as_str(),
                integrity: item.integrity,
                repo: item.repo.clone(),
                version: item.version.clone(),
            })
            .collect();
        write_json_pretty(
            out,
            &json!({
                "status": "ok",
                "config_path": paths.config_path.display().to_string(),
                "installed": summaries,
            }),
        )?;
    } else {
        for item in &installs {
            writeln!(
                out,
                "installed plugin '{}' (kind={}, source={}, integrity={}) into {}",
                item.spec.id,
                item.spec.kind.as_str(),
                item.provenance.as_str(),
                item.integrity,
                paths.config_path.display()
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(0)
}

fn cmd_plugin_set_enabled(
    config_path: Option<&Path>,
    json_mode: bool,
    raw_id: String,
    enabled: bool,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let id = validate_plugin_id(&raw_id)?;
    let (_, paths) = load_paths(config_path)?;
    ensure_plugin_table_exists(&paths.config_path, &id)?;

    let id_clone = id.clone();
    update_config_with_backup(&paths.config_path, &paths.secrets_path, |doc| {
        let plugins_tbl = doc
            .get_mut("plugins")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| ConfigError::MissingField {
                key: format!("plugins.{id_clone}"),
            })?;
        let plugin_item =
            plugins_tbl
                .get_mut(&id_clone)
                .ok_or_else(|| ConfigError::MissingField {
                    key: format!("plugins.{id_clone}"),
                })?;
        let tbl = plugin_item
            .as_table_like_mut()
            .ok_or_else(|| ConfigError::InvalidType {
                key: format!("plugins.{id_clone}"),
                expected: "table [plugins.<id>]",
            })?;
        tbl.insert("enabled", value(enabled));
        Ok(())
    })
    .map_err(|e| e.to_string())?;

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "status": "ok",
                "id": id,
                "enabled": enabled,
                "config_path": paths.config_path.display().to_string(),
            }),
        )?;
    } else {
        writeln!(
            out,
            "{} plugin '{}' in {}",
            if enabled { "enabled" } else { "disabled" },
            id,
            paths.config_path.display()
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

fn cmd_plugin_remove(
    config_path: Option<&Path>,
    json_mode: bool,
    raw_id: String,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let id = validate_plugin_id(&raw_id)?;
    let (_, paths) = load_paths(config_path)?;
    ensure_plugin_table_exists(&paths.config_path, &id)?;

    let id_clone = id.clone();
    update_config_with_backup(&paths.config_path, &paths.secrets_path, |doc| {
        let plugins_tbl = doc
            .get_mut("plugins")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| ConfigError::MissingField {
                key: format!("plugins.{id_clone}"),
            })?;
        plugins_tbl.remove(&id_clone);
        if plugins_tbl.is_empty() {
            plugins_tbl.set_implicit(true);
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?;

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "status": "ok",
                "id": id,
                "removed": true,
                "config_path": paths.config_path.display().to_string(),
            }),
        )?;
    } else {
        writeln!(
            out,
            "removed plugin '{}' from {}",
            id,
            paths.config_path.display()
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

fn format_catalog_entry(entry: &OfficialCatalogEntry, copy: &LocalizedCopy) -> String {
    let range = entry.waist2_compatibility;
    format!(
        "{}\n    {}\n    Detail teknis: id={} publisher={} version={} platform={} kind={} tier={} bin={} waist2={}.{}.{}-{} secrets=[{}] pairing={} network={} artifact_kind={:?} verification={:?} approved_for_online_install={}",
        copy.display_name,
        copy.summary,
        entry.id,
        entry.publisher,
        entry.version,
        entry.platform,
        entry.kind.as_str(),
        entry.tier.as_str(),
        entry.binary,
        range.min_major,
        range.min_minor,
        range.max_major,
        range.max_minor,
        entry.requested_access.secrets.join(","),
        entry.requested_access.pairing_required,
        entry.requested_access.network_access,
        entry.artifact.kind,
        entry.artifact.verification_status,
        entry.is_approved_for_online_install(),
    )
}

fn cmd_plugin_catalog(
    json_mode: bool,
    locale: Option<String>,
    id: Option<String>,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let catalog = official_catalog().map_err(|e| e.to_string())?;
    let requested_locale = locale.as_deref();

    if let Some(raw_id) = id {
        let entry_id = validate_plugin_id(&raw_id)?;
        let entry = catalog.find_entry(&entry_id).ok_or_else(|| {
            let known: Vec<String> = catalog
                .entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect();
            format!(
                "unknown official catalog entry '{}' (known entries: {})",
                entry_id,
                known.join(", ")
            )
        })?;
        if json_mode {
            let value = catalog
                .info_query_value_for_locale(&entry_id, requested_locale)
                .map_err(|e| e.to_string())?;
            write_json_pretty(out, &value)?;
            return Ok(0);
        }
        writeln!(out, "official catalog entry:").map_err(|e| e.to_string())?;
        writeln!(
            out,
            "  - {}",
            format_catalog_entry(
                entry,
                &entry.copy_for_locale(requested_locale, &catalog.default_locale)
            )
        )
        .map_err(|e| e.to_string())?;
        return Ok(0);
    }

    if json_mode {
        write_json_pretty(out, &catalog.to_query_value())?;
        return Ok(0);
    }

    writeln!(
        out,
        "official catalog schema_version={} catalog_version={} publisher={} entries={}",
        catalog.schema_version,
        catalog.catalog_version,
        catalog.publisher,
        catalog.entries.len()
    )
    .map_err(|e| e.to_string())?;
    for entry in &catalog.entries {
        writeln!(
            out,
            "  - {}",
            format_catalog_entry(
                entry,
                &entry.copy_for_locale(requested_locale, &catalog.default_locale)
            )
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

pub(crate) fn cmd_plugin(
    config_path: Option<&Path>,
    json_mode: bool,
    args: PluginArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, String> {
    match args.action {
        PluginSubcommand::List => cmd_plugin_list(config_path, json_mode, out),
        PluginSubcommand::Catalog { id, locale } => cmd_plugin_catalog(json_mode, locale, id, out),
        PluginSubcommand::Install(opts) => {
            cmd_plugin_install(config_path, json_mode, *opts, out, err)
        }
        PluginSubcommand::Enable { id } => {
            cmd_plugin_set_enabled(config_path, json_mode, id, true, out)
        }
        PluginSubcommand::Disable { id } => {
            cmd_plugin_set_enabled(config_path, json_mode, id, false, out)
        }
        PluginSubcommand::Remove { id } => cmd_plugin_remove(config_path, json_mode, id, out),
    }
}

pub(crate) fn cmd_pair(config_path: Option<&Path>, args: PairArgs) -> Result<u8, String> {
    let plugin_id = validate_plugin_id(&args.plugin)?;
    let (cfg_opt, paths) = load_paths(config_path)?;

    let configured_plugin = cfg_opt.as_ref().and_then(|cfg| {
        cfg.effective_plugins()
            .into_iter()
            .find(|p| p.id == plugin_id)
    });

    let binary = if let Some(plugin) = configured_plugin {
        match plugin.transport {
            BodyTransportConfig::Stdio { command, .. } => command,
            BodyTransportConfig::UnixSocket { path } => {
                return Err(format!(
                    "plugin '{plugin_id}' uses unix_socket ({}) and has no CLI binary for pairing",
                    path.display()
                ));
            }
        }
    } else if let Some(preset) = find_plugin_preset(&plugin_id) {
        discover_builtin_binary(&preset)
            .ok_or_else(|| {
                format!(
                    "built-in binary '{}' for plugin '{plugin_id}' was not found; build it or install with `monoharness plugin install {plugin_id} --command <path>`",
                    preset.binary
                )
            })?
            .display()
            .to_string()
    } else {
        return Err(format!(
            "plugin '{plugin_id}' is not configured in monoharness.toml and is not a built-in preset"
        ));
    };

    let config_dir = paths
        .config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let plugin_config = config_dir.join("plugins").join(format!("{plugin_id}.toml"));
    let state_dir = paths.data_dir.join("plugins").join(&plugin_id);
    std::fs::create_dir_all(&state_dir).map_err(|e| {
        format!(
            "failed to create plugin state directory '{}': {e}",
            state_dir.display()
        )
    })?;

    let db_path = args.db.unwrap_or_else(|| state_dir.join("session.db"));
    let plugin_env = load_plugin_env_secrets(&paths.secrets_path).map_err(|e| e.to_string())?;

    let mut cmd = Command::new(&binary);
    cmd.arg("pair").arg("--db").arg(&db_path);
    if let Some(phone) = &args.phone {
        cmd.arg("--phone").arg(phone);
    }
    if !args.extra_args.is_empty() {
        cmd.args(&args.extra_args);
    }
    cmd.env("MONOHARNESS_PLUGIN_CONFIG", &plugin_config);
    cmd.env("MONOHARNESS_PLUGIN_STATE_DIR", &state_dir);
    cmd.env("MONOHARNESS_BODY_STATE_DIR", &state_dir);
    for (key, secret) in &plugin_env {
        let value = secret.expose();
        if !value.is_empty() && std::env::var_os(key).is_none() {
            cmd.env(key, value);
        }
    }
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .map_err(|e| format!("failed to launch '{binary}' for pairing: {e}"))?;

    Ok(match status.code() {
        Some(code) => u8::try_from(code.clamp(0, 255)).unwrap_or(1),
        None => 1,
    })
}
