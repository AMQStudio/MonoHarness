//! Unified built-in plugin preset registry and binary discovery helpers shared by
//! Gateway (`config.schema`), CLI (`monoharness plugin`), and TUI (`/settings` -> Plugins).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::PluginKind;

/// Lifecycle maturity tier of a built-in plugin preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTier {
    /// Production-ready runtime plugin.
    Production,
    /// Experimental or hardware-facing plugin.
    Experimental,
}

impl PluginTier {
    /// Canonical snake_case identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Experimental => "experimental",
        }
    }
}

/// Serializable built-in plugin preset descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPreset {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub kind: PluginKind,
    pub tier: PluginTier,
    pub binary: String,
    pub default_args: Vec<String>,
    pub dependencies: Vec<String>,
    pub optional_dependencies: Vec<String>,
    pub secret_hints: Vec<String>,
    pub needs_pairing: bool,
    pub build_hint: String,
}

fn catalog_presets() -> &'static [PluginPreset] {
    static PRESETS: std::sync::OnceLock<Vec<PluginPreset>> = std::sync::OnceLock::new();
    PRESETS.get_or_init(|| {
        let Ok(catalog) =
            crate::marketplace::OfficialCatalog::parse(crate::marketplace::OFFICIAL_CATALOG_JSON)
        else {
            return Vec::new();
        };
        catalog
            .entries
            .into_iter()
            .map(|e| {
                let build_hint = e.release_repo.as_deref().map_or_else(
                    || format!("install plugin '{}' from marketplace", e.id),
                    |repo| format!("install from {repo}"),
                );
                PluginPreset {
                    id: e.id,
                    display_name: e.display_name,
                    description: e.description,
                    kind: e.kind,
                    tier: e.tier,
                    binary: e.binary,
                    default_args: Vec::new(),
                    dependencies: Vec::new(),
                    optional_dependencies: Vec::new(),
                    secret_hints: e.requested_access.secrets,
                    needs_pairing: e.requested_access.pairing_required,
                    build_hint,
                }
            })
            .collect()
    })
}

/// Returns all official plugin presets read from the embedded data catalog.
#[must_use]
pub fn all_plugin_presets() -> Vec<PluginPreset> {
    catalog_presets().to_vec()
}

/// Looks up an official plugin preset by canonical `id`.
#[must_use]
pub fn find_plugin_preset(id: &str) -> Option<PluginPreset> {
    catalog_presets().iter().find(|spec| spec.id == id).cloned()
}

/// Returns all known official plugin preset IDs in catalog order.
#[must_use]
pub fn known_plugin_preset_ids() -> Vec<&'static str> {
    catalog_presets()
        .iter()
        .map(|spec| spec.id.as_str())
        .collect()
}

fn exe_filename(bin_name: &str) -> String {
    format!("{bin_name}{}", std::env::consts::EXE_SUFFIX)
}

fn find_workspace_root() -> Option<PathBuf> {
    if let Ok(cwd) = std::env::current_dir() {
        for dir in cwd.ancestors() {
            let cargo_toml = dir.join("Cargo.toml");
            if cargo_toml.is_file()
                && std::fs::read_to_string(&cargo_toml)
                    .is_ok_and(|contents| contents.contains("[workspace]"))
            {
                return Some(dir.to_path_buf());
            }
        }
    }
    let manifest_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if manifest_root.join("Cargo.toml").is_file() {
        return manifest_root.canonicalize().ok().or(Some(manifest_root));
    }
    None
}

/// Discovers the compiled binary for `preset` near `current_exe`, workspace `target/`, or `PATH`.
#[must_use]
pub fn discover_builtin_binary(preset: &PluginPreset) -> Option<PathBuf> {
    let file_name = exe_filename(&preset.binary);
    let mut candidates = Vec::new();

    let installed_path = crate::marketplace::installed_plugin_binary_path(
        &crate::marketplace::plugin_install_root(),
        &preset.id,
        &preset.binary,
    );
    candidates.push(installed_path);

    if let Ok(current_exe) = std::env::current_exe()
        && let Some(exe_dir) = current_exe.parent()
    {
        candidates.push(exe_dir.join(&file_name));
        if exe_dir.file_name().is_some_and(|n| n == "deps")
            && let Some(parent_dir) = exe_dir.parent()
        {
            candidates.push(parent_dir.join(&file_name));
        }
    }

    if let Some(ws) = find_workspace_root() {
        candidates.push(ws.join("target/release").join(&file_name));
        candidates.push(ws.join("target/debug").join(&file_name));
        if let Some(parent) = ws.parent() {
            let sibling = parent.join(format!("mono-{}", preset.id));
            candidates.push(sibling.join("target/release").join(&file_name));
            candidates.push(sibling.join("target/debug").join(&file_name));
        }
    }

    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            candidates.push(dir.join(&file_name));
        }
    }
    candidates.push(PathBuf::from("/usr/local/bin").join(&file_name));
    candidates.push(PathBuf::from("/usr/bin").join(&file_name));

    candidates.into_iter().find(|p| p.is_file())
}

/// Discovers an executable binary on disk for any plugin `id` (built-in preset, installed
/// marketplace binary, or `plugin-<id>` / `body-<id>` / `mono-<id>` on `PATH` or `/usr/local/bin`),
/// returning `(binary_path, kind, default_args)`.
#[must_use]
pub fn discover_plugin_command_on_disk(id: &str) -> Option<(PathBuf, PluginKind, Vec<String>)> {
    if let Some(preset) = find_plugin_preset(id) {
        if let Some(path) = discover_builtin_binary(&preset) {
            return Some((path, preset.kind, preset.default_args));
        }
        return None;
    }
    let clean = id.trim();
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    let candidate_names = [
        exe_filename(&format!("plugin-{clean}")),
        exe_filename(&format!("body-{clean}")),
        exe_filename(&format!("mono-{clean}")),
    ];
    let mut dirs: Vec<PathBuf> = Vec::new();
    dirs.push(crate::marketplace::plugin_install_root().join(clean));
    if let Ok(current_exe) = std::env::current_exe()
        && let Some(exe_dir) = current_exe.parent()
    {
        dirs.push(exe_dir.to_path_buf());
        if exe_dir.file_name().is_some_and(|n| n == "deps")
            && let Some(parent_dir) = exe_dir.parent()
        {
            dirs.push(parent_dir.to_path_buf());
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_env));
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/usr/bin"));
    for dir in dirs {
        for name in &candidate_names {
            let p = dir.join(name);
            if p.is_file() {
                return Some((p, PluginKind::Capability, Vec::new()));
            }
        }
    }
    None
}

/// Discovers the binary for a built-in preset by `id`.
#[must_use]
pub fn discover_builtin_binary_by_id(id: &str) -> Option<PathBuf> {
    let preset = find_plugin_preset(id)?;
    discover_builtin_binary(&preset)
}

/// Resolves the command string to record for `preset`, returning `(command, found_on_disk)`.
///
/// When a binary is found on disk, returns its path string and `true`; otherwise falls back
/// to the bare binary name and `false`.
#[must_use]
pub fn resolve_builtin_command(preset: &PluginPreset) -> (String, bool) {
    match discover_builtin_binary(preset) {
        Some(path) => (path.display().to_string(), true),
        None => (preset.binary.clone(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_contains_all_expected_production_and_experimental_presets() {
        let presets = all_plugin_presets();
        assert!(!presets.is_empty(), "catalog must contain official presets");

        let ids: BTreeSet<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids.len(), presets.len(), "preset IDs must be unique");
        assert!(
            !ids.contains("mcp-bridge"),
            "removed mcp-bridge plugin preset must not appear (MCP servers use [mcp_servers.*])"
        );
        assert!(
            !ids.contains("soul-tuning"),
            "removed soul-tuning plugin must not appear in presets"
        );
        assert!(
            !ids.contains("cli"),
            "retired body-cli plugin must not appear in presets"
        );
        assert!(
            !ids.contains("pdf-reader"),
            "merged pdf-reader capability must not appear as its own preset"
        );

        for p in &presets {
            assert_eq!(
                p.tier,
                PluginTier::Production,
                "'{}' must be Production",
                p.id
            );
            assert!(!p.display_name.is_empty());
            assert!(!p.description.is_empty());
            assert!(!p.binary.is_empty());
            assert!(!p.build_hint.is_empty());
        }
    }

    #[test]
    fn preset_metadata_and_json_roundtrip() {
        let tg = find_plugin_preset("telegram").expect("telegram");
        assert_eq!(tg.kind, PluginKind::Adapter);
        assert_eq!(tg.binary, "body-telegram");
        assert_eq!(tg.secret_hints, vec!["TELEGRAM_BOT_TOKEN"]);
        assert!(!tg.needs_pairing);

        let wa = find_plugin_preset("whatsapp").expect("whatsapp");
        assert_eq!(wa.kind, PluginKind::Adapter);
        assert!(wa.needs_pairing);

        let presets = all_plugin_presets();
        let json = serde_json::to_string(&presets).expect("serialize presets");
        let parsed: Vec<PluginPreset> = serde_json::from_str(&json).expect("deserialize presets");
        assert_eq!(parsed, presets);
    }

    #[test]
    fn resolve_builtin_command_falls_back_to_binary_name_when_missing() {
        let missing = PluginPreset {
            id: "nonexistent-test-plugin".to_owned(),
            display_name: "Missing".to_owned(),
            description: "Missing test plugin".to_owned(),
            kind: PluginKind::Capability,
            tier: PluginTier::Experimental,
            binary: "definitely-not-a-real-monoharness-binary-xyz".to_owned(),
            default_args: Vec::new(),
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            secret_hints: Vec::new(),
            needs_pairing: false,
            build_hint: "cargo build -p missing".to_owned(),
        };
        let (cmd, found) = resolve_builtin_command(&missing);
        assert!(!found);
        assert_eq!(cmd, missing.binary);
    }
}
