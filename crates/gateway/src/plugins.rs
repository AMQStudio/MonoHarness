//! Plugin dependency resolution and spawn environment injection (`[plugins.<id>]`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use monoharness_reason::SecretString;

use crate::config::PluginConfig;
use crate::runtime::BodyConnectOutcome;

/// Environment variable pointing a spawned plugin to its own self-managed TOML config file.
pub const ENV_PLUGIN_CONFIG: &str = "MONOHARNESS_PLUGIN_CONFIG";

/// Environment variable pointing a spawned plugin to its persistent state directory.
pub const ENV_PLUGIN_STATE_DIR: &str = "MONOHARNESS_PLUGIN_STATE_DIR";

/// Backward-compatible environment variable for `body-kit` pointing to the plugin state directory.
pub const ENV_BODY_STATE_DIR: &str = "MONOHARNESS_BODY_STATE_DIR";

/// Environment variable indicating whether Valve RBAC is enabled (`"1"` or `"0"`).
pub const ENV_RBAC_ENABLED: &str = "MONOHARNESS_RBAC_ENABLED";

/// A plugin excluded from booting due to missing/disabled required dependencies or a cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedPlugin {
    pub id: String,
    pub reason: String,
}

/// Deterministic topological boot plan produced by [`resolve_plugin_boot_order`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginBootPlan {
    pub ordered: Vec<PluginConfig>,
    pub skipped: Vec<SkippedPlugin>,
}

/// Environment paths, RBAC flags, and plugin secrets injected into spawned stdio plugins.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginEnvContext {
    pub config_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub rbac_enabled: bool,
    pub plugin_env: BTreeMap<String, SecretString>,
}

impl PluginEnvContext {
    /// Attaches `[env]` plugin secrets to this environment context.
    #[must_use]
    pub fn with_plugin_env(mut self, plugin_env: BTreeMap<String, SecretString>) -> Self {
        self.plugin_env = plugin_env;
        self
    }
}

/// Summary of connecting all configured plugins in topological dependency order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginStartupReport {
    pub connected: Vec<BodyConnectOutcome>,
    pub failed: Vec<BodyConnectOutcome>,
    pub skipped: Vec<SkippedPlugin>,
}

/// Builds the environment variable pairs injected into a spawned stdio plugin `<id>`.
#[must_use]
pub fn build_plugin_env(plugin_id: &str, ctx: &PluginEnvContext) -> Vec<(String, String)> {
    let mut envs = Vec::new();
    if let Some(config_dir) = &ctx.config_dir {
        let cfg_path = config_dir.join("plugins").join(format!("{plugin_id}.toml"));
        envs.push((ENV_PLUGIN_CONFIG.to_owned(), cfg_path.display().to_string()));
    }
    if let Some(data_dir) = &ctx.data_dir {
        let state_dir = data_dir.join("plugins").join(plugin_id);
        let state_str = state_dir.display().to_string();
        envs.push((ENV_PLUGIN_STATE_DIR.to_owned(), state_str.clone()));
        envs.push((ENV_BODY_STATE_DIR.to_owned(), state_str));
    }
    envs.push((
        ENV_RBAC_ENABLED.to_owned(),
        if ctx.rbac_enabled { "1" } else { "0" }.to_owned(),
    ));
    for (key, secret) in &ctx.plugin_env {
        match std::env::var(key) {
            Ok(parent_val) => {
                let trimmed = parent_val.trim();
                if trimmed != parent_val {
                    envs.push((key.clone(), trimmed.to_owned()));
                }
            }
            Err(_) => {
                let value = secret.expose().trim();
                if !value.is_empty() {
                    envs.push((key.clone(), value.to_owned()));
                }
            }
        }
    }
    envs
}

/// Resolves enabled plugins into a deterministic topological boot order across `dependencies`
/// and satisfied `optional_dependencies`, recognizing `builtin_features` (e.g. `"rbac"`).
///
/// Plugins with `enabled == false` are filtered out cleanly. Any plugin with a missing or
/// disabled required dependency, or participating in a required dependency cycle, is placed
/// into `skipped` (along with dependents that require it) without failing sibling plugins.
#[must_use]
pub fn resolve_plugin_boot_order(
    plugins: &[PluginConfig],
    builtin_features: &[&str],
) -> PluginBootPlan {
    let builtins: BTreeSet<&str> = builtin_features.iter().copied().collect();

    // Filter out disabled plugins and deduplicate by id (preserving first occurrence).
    let mut seen_ids = BTreeSet::new();
    let mut active: Vec<PluginConfig> = Vec::new();
    for plugin in plugins {
        if plugin.enabled && seen_ids.insert(plugin.id.clone()) {
            active.push(plugin.clone());
        }
    }

    let mut active_by_id: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, p) in active.iter().enumerate() {
        active_by_id.insert(p.id.clone(), idx);
    }

    let mut alive = vec![true; active.len()];
    let mut skipped_reasons: BTreeMap<usize, String> = BTreeMap::new();

    // 1. Iteratively prune plugins with missing, disabled, or failed required dependencies.
    loop {
        let mut changed = false;
        for (idx, plugin) in active.iter().enumerate() {
            if !alive[idx] {
                continue;
            }
            let mut missing_dep: Option<String> = None;
            for dep in &plugin.dependencies {
                if builtins.contains(dep.as_str()) {
                    continue;
                }
                match active_by_id.get(dep) {
                    Some(&dep_idx) if alive[dep_idx] => {}
                    _ => {
                        missing_dep = Some(dep.clone());
                        break;
                    }
                }
            }
            if let Some(dep) = missing_dep {
                alive[idx] = false;
                skipped_reasons.insert(
                    idx,
                    format!("missing or disabled required dependency '{dep}'"),
                );
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 2. Detect cycles (and dependents of cycles) over required dependencies using Kahn's algorithm.
    let mut req_indegree = vec![0usize; active.len()];
    let mut req_dependents: Vec<Vec<usize>> = vec![Vec::new(); active.len()];
    for (idx, plugin) in active.iter().enumerate() {
        if !alive[idx] {
            continue;
        }
        let mut unique_deps = BTreeSet::new();
        for dep in &plugin.dependencies {
            if builtins.contains(dep.as_str()) {
                continue;
            }
            if let Some(&dep_idx) = active_by_id.get(dep)
                && alive[dep_idx]
                && unique_deps.insert(dep_idx)
            {
                req_dependents[dep_idx].push(idx);
                req_indegree[idx] += 1;
            }
        }
    }

    let mut ready_req = BTreeSet::new();
    for (idx, &deg) in req_indegree.iter().enumerate() {
        if alive[idx] && deg == 0 {
            ready_req.insert(idx);
        }
    }

    let mut acyclic_alive = vec![false; active.len()];
    while let Some(u) = ready_req.pop_first() {
        acyclic_alive[u] = true;
        for &v in &req_dependents[u] {
            req_indegree[v] -= 1;
            if req_indegree[v] == 0 {
                ready_req.insert(v);
            }
        }
    }

    for idx in 0..active.len() {
        if alive[idx] && !acyclic_alive[idx] {
            alive[idx] = false;
            skipped_reasons.insert(
                idx,
                "participates in or requires a dependency cycle".to_owned(),
            );
        }
    }

    // 3. Topologically sort surviving plugins over both required `dependencies` and satisfied
    //    `optional_dependencies`. Optional edges never cause valid plugins to be skipped if an
    //    optional dependency creates a mutual ordering tie.
    let mut req_in = vec![0usize; active.len()];
    let mut opt_in = vec![0usize; active.len()];
    let mut req_edges: Vec<Vec<usize>> = vec![Vec::new(); active.len()];
    let mut opt_edges: Vec<Vec<usize>> = vec![Vec::new(); active.len()];

    for (idx, plugin) in active.iter().enumerate() {
        if !alive[idx] {
            continue;
        }
        let mut req_set = BTreeSet::new();
        for dep in &plugin.dependencies {
            if builtins.contains(dep.as_str()) {
                continue;
            }
            if let Some(&dep_idx) = active_by_id.get(dep)
                && alive[dep_idx]
                && req_set.insert(dep_idx)
            {
                req_edges[dep_idx].push(idx);
                req_in[idx] += 1;
            }
        }
        let mut opt_set = BTreeSet::new();
        for dep in &plugin.optional_dependencies {
            if builtins.contains(dep.as_str()) {
                continue;
            }
            if let Some(&dep_idx) = active_by_id.get(dep)
                && alive[dep_idx]
                && dep_idx != idx
                && !req_set.contains(&dep_idx)
                && opt_set.insert(dep_idx)
            {
                opt_edges[dep_idx].push(idx);
                opt_in[idx] += 1;
            }
        }
    }

    let mut placed = vec![false; active.len()];
    let mut ordered = Vec::new();
    let remaining_total: usize = alive.iter().filter(|&&a| a).count();

    while ordered.len() < remaining_total {
        // Prefer nodes with req_in == 0 and opt_in == 0.
        let next_idx = (0..active.len())
            .find(|&i| alive[i] && !placed[i] && req_in[i] == 0 && opt_in[i] == 0)
            // If an optional-dependency cycle stalls progress, break the optional tie cleanly
            // by picking the earliest node whose required dependencies are all satisfied.
            .or_else(|| (0..active.len()).find(|&i| alive[i] && !placed[i] && req_in[i] == 0));

        let Some(u) = next_idx else {
            break;
        };
        placed[u] = true;
        ordered.push(active[u].clone());
        for &v in &req_edges[u] {
            req_in[v] = req_in[v].saturating_sub(1);
        }
        for &v in &opt_edges[u] {
            opt_in[v] = opt_in[v].saturating_sub(1);
        }
    }

    let skipped = skipped_reasons
        .into_iter()
        .map(|(idx, reason)| SkippedPlugin {
            id: active[idx].id.clone(),
            reason,
        })
        .collect();

    PluginBootPlan { ordered, skipped }
}

// ---------------------------------------------------------------------------
// VS Code-style plugin UI contribution points (`[ui]` manifest section)
//
// A plugin declares web UI surface in its manifest TOML, either a top-level
// `[ui]` table or `[package.metadata.mono.ui]` in its `Cargo.toml`:
//
// ```toml
// [[ui.sidebar_views]]
// id = "chat"
// title = "Chat"
// entry = "ui/chat.html"
//
// [[ui.commands]]
// id = "workspace.open"
// title = "Open workspace"
// ```
//
// `entry` paths are relative to the plugin's `ui/` asset root and are
// validated here so the web layer can confine serving to that root.

/// One declared UI contribution point (a view, panel, status item, settings
/// section, or command) in a plugin's `[ui]` manifest section.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginUiContribution {
    /// Stable machine id (e.g. `"chat"`, `"workspace.open"`), unique within its list.
    pub id: String,
    /// Human-readable label; filled with `id` when the manifest omits it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Asset path relative to the plugin `ui/` root (required for views,
    /// panels, and settings sections; optional for status items/commands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Optional icon name (`[a-zA-Z0-9._-]` plus `:` for namespaced icons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// All VS Code-style UI contribution points declared by one plugin.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginUiContributions {
    #[serde(default)]
    pub sidebar_views: Vec<PluginUiContribution>,
    #[serde(default)]
    pub right_panels: Vec<PluginUiContribution>,
    #[serde(default)]
    pub status_bar: Vec<PluginUiContribution>,
    #[serde(default)]
    pub settings_sections: Vec<PluginUiContribution>,
    #[serde(default)]
    pub commands: Vec<PluginUiContribution>,
}

impl PluginUiContributions {
    /// True when the plugin declared no UI surface at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sidebar_views.is_empty()
            && self.right_panels.is_empty()
            && self.status_bar.is_empty()
            && self.settings_sections.is_empty()
            && self.commands.is_empty()
    }

    /// Declared command ids (the capability surface `ui/invoke` may target).
    #[must_use]
    pub fn command_ids(&self) -> Vec<&str> {
        self.commands.iter().map(|c| c.id.as_str()).collect()
    }

    /// Validates ids/titles/icons/entries and fills missing titles from ids.
    ///
    /// # Errors
    /// Returns a human-readable reason for the first violated rule.
    pub fn validate(&mut self) -> Result<(), String> {
        fn check_list(
            label: &str,
            list: &mut [PluginUiContribution],
            entry_required: bool,
        ) -> Result<(), String> {
            let mut seen = BTreeSet::new();
            for item in list.iter_mut() {
                let id = item.id.trim();
                if id.is_empty() || id.len() > 64 {
                    return Err(format!("{label}: id must be 1..=64 chars"));
                }
                if !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                {
                    return Err(format!("{label}: id '{id}' has unsupported characters"));
                }
                item.id = id.to_owned();
                if !seen.insert(item.id.clone()) {
                    return Err(format!("{label}: duplicate id '{}'", item.id));
                }
                if item.title.is_empty() {
                    item.title = item.id.clone();
                }
                if item.title.len() > 128 || item.title.chars().any(char::is_control) {
                    return Err(format!("{label}: title for '{}' is invalid", item.id));
                }
                if let Some(entry) = &item.entry {
                    validate_ui_entry_path(entry)
                        .map_err(|e| format!("{label} '{}': {e}", item.id))?;
                } else if entry_required {
                    return Err(format!("{label} '{}': entry is required", item.id));
                }
                if let Some(icon) = &item.icon
                    && (icon.is_empty()
                        || icon.len() > 64
                        || !icon.chars().all(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':')
                        }))
                {
                    return Err(format!("{label} '{}': invalid icon", item.id));
                }
            }
            Ok(())
        }
        check_list("sidebar_views", &mut self.sidebar_views, true)?;
        check_list("right_panels", &mut self.right_panels, true)?;
        check_list("status_bar", &mut self.status_bar, false)?;
        check_list("settings_sections", &mut self.settings_sections, true)?;
        check_list("commands", &mut self.commands, false)?;
        Ok(())
    }
}

/// Validates one relative UI asset `entry` path: non-empty, no leading `/`,
/// no backslash, no `..` segment, no control characters, no empty segments.
pub fn validate_ui_entry_path(entry: &str) -> Result<(), String> {
    if entry.is_empty() || entry.len() > 512 {
        return Err("entry must be 1..=512 chars".to_owned());
    }
    if entry.starts_with('/') || entry.contains('\\') {
        return Err("entry must be a relative path without backslashes".to_owned());
    }
    if entry.chars().any(char::is_control) {
        return Err("entry contains control characters".to_owned());
    }
    for seg in entry.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("entry contains an empty, '.', or '..' segment".to_owned());
        }
    }
    Ok(())
}

fn ui_item_to_json(item: &toml_edit::Item) -> serde_json::Value {
    match item {
        toml_edit::Item::Value(v) => ui_toml_value_to_json(v),
        toml_edit::Item::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                map.insert(k.to_owned(), ui_item_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        toml_edit::Item::ArrayOfTables(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|t| ui_item_to_json(&toml_edit::Item::Table(t.clone())))
                .collect(),
        ),
        toml_edit::Item::None => serde_json::Value::Null,
    }
}

fn ui_toml_value_to_json(v: &toml_edit::Value) -> serde_json::Value {
    use serde_json::json;
    match v {
        toml_edit::Value::String(s) => json!(s.value()),
        toml_edit::Value::Integer(i) => json!(i.value()),
        toml_edit::Value::Float(f) => json!(f.value()),
        toml_edit::Value::Boolean(b) => json!(b.value()),
        toml_edit::Value::Datetime(d) => json!(d.value().to_string()),
        toml_edit::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(ui_toml_value_to_json).collect())
        }
        toml_edit::Value::InlineTable(t) => {
            let mut map = serde_json::Map::new();
            for (k, val) in t.iter() {
                map.insert(k.to_owned(), ui_toml_value_to_json(val));
            }
            serde_json::Value::Object(map)
        }
    }
}

/// Parses and validates the `[ui]` contribution section of a plugin manifest.
///
/// Accepts a top-level `[ui]` table or `[package.metadata.mono.ui]`. A
/// manifest without either yields empty contributions (not an error), so
/// plugins without UI surface stay valid.
///
/// # Errors
/// Malformed TOML, a non-table `[ui]`, wrong field types, or a validation
/// rule violation (see [`PluginUiContributions::validate`]).
pub fn parse_plugin_ui_contributions(manifest_toml: &str) -> Result<PluginUiContributions, String> {
    let doc: toml_edit::DocumentMut = manifest_toml
        .parse()
        .map_err(|e| format!("invalid plugin manifest TOML: {e}"))?;
    let ui_item = doc
        .get("ui")
        .filter(|item| !matches!(item, toml_edit::Item::None))
        .or_else(|| {
            doc.get("package")
                .and_then(|p| p.get("metadata"))
                .and_then(|m| m.get("mono"))
                .and_then(|m| m.get("ui"))
        });
    let Some(item) = ui_item else {
        return Ok(PluginUiContributions::default());
    };
    let value = ui_item_to_json(item);
    if !value.is_object() {
        return Err("plugin manifest [ui] must be a table".to_owned());
    }
    let mut contributions: PluginUiContributions = serde_json::from_value(value)
        .map_err(|e| format!("invalid plugin [ui] contributions: {e}"))?;
    contributions.validate()?;
    Ok(contributions)
}

/// Manifest filenames tried, in order, inside a plugin directory.
pub const PLUGIN_UI_MANIFEST_FILES: [&str; 4] = [
    "mono.plugin.toml",
    "plugin.toml",
    "manifest.toml",
    "Cargo.toml",
];

/// Top-level metadata declared in a plugin manifest (`mono.plugin.toml`,
/// `plugin.toml`, `manifest.toml`, or `[package.metadata.mono]` in `Cargo.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Resolution outcome when locating a plugin's declared icon file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginIconResolution {
    /// Validated, canonicalized icon file strictly inside the plugin directory.
    Valid(PathBuf),
    /// Manifest declared an icon path that violates traversal/format rules or
    /// escapes the plugin directory via symlink.
    TraversalRejected,
    /// No icon declared, or the declared icon file does not exist.
    NotFound,
}

/// Validates a plugin-declared relative `icon` path: non-empty, relative,
/// no leading `/`, no backslash, no `.` or `..` or empty segments, no control
/// characters, and extension must be `.svg`, `.png`, or `.webp`.
pub fn validate_plugin_icon_path(icon: &str) -> Result<(), String> {
    if icon.is_empty() || icon.len() > 512 {
        return Err("icon must be 1..=512 chars".to_owned());
    }
    if icon.starts_with('/') || icon.contains('\\') {
        return Err("icon must be a relative path without backslashes".to_owned());
    }
    if icon.chars().any(char::is_control) {
        return Err("icon contains control characters".to_owned());
    }
    for seg in icon.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("icon contains an empty, '.', or '..' segment".to_owned());
        }
    }
    let lower = icon.to_ascii_lowercase();
    if !(lower.ends_with(".svg") || lower.ends_with(".png") || lower.ends_with(".webp")) {
        return Err("icon must end with .svg, .png, or .webp".to_owned());
    }
    Ok(())
}

fn validate_plugin_display_name(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return Err("display_name must be <= 128 chars without control characters".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

fn manifest_field<'a>(doc: &'a toml_edit::DocumentMut, key: &str) -> Option<&'a toml_edit::Item> {
    doc.get(key)
        .filter(|item| !matches!(item, toml_edit::Item::None))
        .or_else(|| {
            doc.get("plugin")
                .and_then(|p| p.get(key))
                .filter(|item| !matches!(item, toml_edit::Item::None))
        })
        .or_else(|| {
            doc.get("package")
                .and_then(|p| p.get("metadata"))
                .and_then(|m| m.get("mono"))
                .and_then(|m| m.get(key))
                .filter(|item| !matches!(item, toml_edit::Item::None))
        })
}

/// Parses and validates optional `display_name` and `icon` metadata from a
/// plugin manifest TOML document (`mono.plugin.toml`, `plugin.toml`,
/// `manifest.toml`, or `[package.metadata.mono]` in `Cargo.toml`).
///
/// # Errors
/// Returns an error on malformed TOML, wrong field types, invalid
/// `display_name`, or invalid/escaping `icon` paths.
pub fn parse_plugin_manifest(manifest_toml: &str) -> Result<PluginManifest, String> {
    let doc: toml_edit::DocumentMut = manifest_toml
        .parse()
        .map_err(|e| format!("invalid plugin manifest TOML: {e}"))?;

    let display_name = match manifest_field(&doc, "display_name") {
        Some(item) => {
            let s = item
                .as_str()
                .ok_or_else(|| "plugin manifest display_name must be a string".to_owned())?;
            validate_plugin_display_name(s)?
        }
        None => None,
    };

    let icon = match manifest_field(&doc, "icon") {
        Some(item) => {
            let s = item
                .as_str()
                .ok_or_else(|| "plugin manifest icon must be a string".to_owned())?;
            validate_plugin_icon_path(s)?;
            Some(s.to_owned())
        }
        None => None,
    };

    Ok(PluginManifest { display_name, icon })
}

/// Loads validated [`PluginManifest`] metadata (`display_name`, `icon`) from
/// the first manifest file found in `plugin_dir`.
#[must_use]
pub fn load_plugin_manifest(plugin_dir: &std::path::Path) -> Option<PluginManifest> {
    for name in PLUGIN_UI_MANIFEST_FILES {
        let path = plugin_dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_plugin_manifest(&text) {
            Ok(m) if m.display_name.is_some() || m.icon.is_some() => return Some(m),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Resolves a relative `icon` path strictly inside `plugin_dir`.
#[must_use]
pub fn resolve_plugin_icon_path(
    plugin_dir: &std::path::Path,
    icon_rel: &str,
) -> PluginIconResolution {
    if validate_plugin_icon_path(icon_rel).is_err() {
        return PluginIconResolution::TraversalRejected;
    }
    let Ok(canonical_root) = plugin_dir.canonicalize() else {
        return PluginIconResolution::NotFound;
    };
    let target = plugin_dir.join(icon_rel);
    let Ok(canonical) = target.canonicalize() else {
        return PluginIconResolution::NotFound;
    };
    if !canonical.starts_with(&canonical_root) {
        return PluginIconResolution::TraversalRejected;
    }
    if !canonical.is_file() {
        return PluginIconResolution::NotFound;
    }
    PluginIconResolution::Valid(canonical)
}

/// Loads the first manifest in `plugin_dir` and resolves its declared `icon`
/// strictly inside `plugin_dir`, flagging traversal attempts.
#[must_use]
pub fn resolve_plugin_icon_in_dir(plugin_dir: &std::path::Path) -> PluginIconResolution {
    for name in PLUGIN_UI_MANIFEST_FILES {
        let path = plugin_dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
            continue;
        };
        let Some(item) = manifest_field(&doc, "icon") else {
            continue;
        };
        let Some(raw_icon) = item.as_str() else {
            return PluginIconResolution::TraversalRejected;
        };
        return resolve_plugin_icon_path(plugin_dir, raw_icon);
    }
    PluginIconResolution::NotFound
}

/// Default candidate directories for `plugin_id` under `plugin_install_root()`
/// and `plugin_source_root()`.
#[must_use]
pub fn default_plugin_candidate_dirs(plugin_id: &str) -> Vec<PathBuf> {
    if plugin_id.is_empty()
        || plugin_id == ".."
        || !plugin_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Vec::new();
    }
    let install_root = crate::marketplace::plugin_install_root();
    let source_root = crate::marketplace::plugin_source_root();
    let mut dirs = vec![install_root.join(plugin_id), source_root.join(plugin_id)];
    if let Some(repo_slug) = crate::marketplace::official_release_repo(plugin_id)
        && let Ok(spec) = crate::marketplace::parse_github_repo_spec(repo_slug)
    {
        dirs.push(source_root.join(format!("{}__{}", spec.owner, spec.repo)));
    }
    dirs
}

/// Resolves the first manifest found across `candidate_dirs`.
#[must_use]
pub fn load_plugin_manifest_from_dirs(candidate_dirs: &[PathBuf]) -> Option<PluginManifest> {
    candidate_dirs
        .iter()
        .find_map(|dir| load_plugin_manifest(dir))
}

/// Resolves the icon file across `candidate_dirs`. Any traversal violation
/// immediately returns [`PluginIconResolution::TraversalRejected`].
#[must_use]
pub fn resolve_plugin_icon_from_dirs(candidate_dirs: &[PathBuf]) -> PluginIconResolution {
    for dir in candidate_dirs {
        match resolve_plugin_icon_in_dir(dir) {
            PluginIconResolution::Valid(p) => return PluginIconResolution::Valid(p),
            PluginIconResolution::TraversalRejected => {
                return PluginIconResolution::TraversalRejected;
            }
            PluginIconResolution::NotFound => {}
        }
    }
    PluginIconResolution::NotFound
}

/// Resolves a plugin's human-friendly `display_name` with precedence:
/// live body `_meta.display_name` -> `[plugins.<id>].display_name` ->
/// manifest `display_name` -> built-in preset `display_name` ->
/// Title-Case humanized `plugin_id` (e.g. `home-guard-prototype` ->
/// `Home Guard Prototype`).
#[must_use]
pub fn resolve_plugin_display_name(
    plugin_id: &str,
    declared_body_name: Option<&str>,
    configured_name: Option<&str>,
    candidate_dirs: &[PathBuf],
) -> String {
    if let Some(name) = declared_body_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    if let Some(name) = configured_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    if let Some(manifest) = load_plugin_manifest_from_dirs(candidate_dirs)
        && let Some(name) = manifest.display_name
    {
        return name;
    }
    if let Some(preset) = crate::plugin_presets::find_plugin_preset(plugin_id) {
        return preset.display_name;
    }
    crate::capabilities::friendly_plugin_label(plugin_id, None)
}

/// Loads validated `[ui]` contributions from the first manifest file found in
/// `plugin_dir`. Returns `None` when no manifest exists, none declares `[ui]`,
/// or the `[ui]` section is invalid (callers surface the plugin as UI-less
/// rather than failing the whole contributions list).
#[must_use]
pub fn load_plugin_ui_contributions(plugin_dir: &std::path::Path) -> Option<PluginUiContributions> {
    for name in PLUGIN_UI_MANIFEST_FILES {
        let path = plugin_dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_plugin_ui_contributions(&text) {
            Ok(c) if !c.is_empty() => return Some(c),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod ui_contribution_tests {
    use super::*;

    #[test]
    fn parses_top_level_ui_table() {
        let manifest = r#"
[[ui.sidebar_views]]
id = "chat"
entry = "ui/chat.html"

[[ui.commands]]
id = "workspace.open"
title = "Open workspace"
"#;
        let c = parse_plugin_ui_contributions(manifest).expect("parse");
        assert_eq!(c.sidebar_views.len(), 1);
        assert_eq!(c.sidebar_views[0].title, "chat");
        assert_eq!(c.sidebar_views[0].entry.as_deref(), Some("ui/chat.html"));
        assert_eq!(c.command_ids(), ["workspace.open"]);
    }

    #[test]
    fn parses_package_metadata_ui() {
        let manifest = r#"
[package]
name = "demo"
[package.metadata.mono.ui]
[[package.metadata.mono.ui.right_panels]]
id = "inspector"
entry = "panels/inspector.html"
icon = "lucide:bot"
"#;
        let c = parse_plugin_ui_contributions(manifest).expect("parse");
        assert_eq!(c.right_panels.len(), 1);
        assert_eq!(c.right_panels[0].icon.as_deref(), Some("lucide:bot"));
    }

    #[test]
    fn missing_ui_section_is_empty_not_error() {
        let c = parse_plugin_ui_contributions("[package]\nname = \"x\"\n").expect("parse");
        assert!(c.is_empty());
    }

    #[test]
    fn rejects_traversal_and_absolute_entries() {
        for entry in [
            "../secret.html",
            "/etc/passwd",
            "ui/../../x",
            "a\\b",
            "ui//x.html",
        ] {
            assert!(
                validate_ui_entry_path(entry).is_err(),
                "entry {entry:?} must reject"
            );
        }
        assert!(validate_ui_entry_path("ui/chat.html").is_ok());
        let bad = "[[ui.sidebar_views]]\nid = \"x\"\nentry = \"../x.html\"\n";
        assert!(parse_plugin_ui_contributions(bad).is_err());
    }

    #[test]
    fn rejects_bad_ids_duplicates_and_missing_required_entry() {
        let bad_id = "[[ui.commands]]\nid = \"bad id!\"\n";
        assert!(parse_plugin_ui_contributions(bad_id).is_err());
        let dup = "[[ui.commands]]\nid = \"a\"\n[[ui.commands]]\nid = \"a\"\n";
        assert!(parse_plugin_ui_contributions(dup).is_err());
        let no_entry = "[[ui.sidebar_views]]\nid = \"v\"\n";
        assert!(parse_plugin_ui_contributions(no_entry).is_err());
        // Status-bar items and commands may omit `entry`.
        let ok = "[[ui.status_bar]]\nid = \"s\"\n[[ui.commands]]\nid = \"c\"\n";
        assert!(parse_plugin_ui_contributions(ok).is_ok());
    }

    #[test]
    fn loads_from_plugin_dir_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("mono.plugin.toml"),
            "[[ui.commands]]\nid = \"demo.ping\"\n",
        )
        .expect("write manifest");
        let c = load_plugin_ui_contributions(dir.path()).expect("load");
        assert_eq!(c.command_ids(), ["demo.ping"]);
        assert!(load_plugin_ui_contributions(&dir.path().join("missing")).is_none());
    }

    #[test]
    fn manifest_display_name_and_icon_validation() {
        let m = parse_plugin_manifest(
            "display_name = \"Home Guard Pro\"\nicon = \"assets/logo.svg\"\n",
        )
        .expect("parse");
        assert_eq!(m.display_name.as_deref(), Some("Home Guard Pro"));
        assert_eq!(m.icon.as_deref(), Some("assets/logo.svg"));

        let cargo_m = parse_plugin_manifest(
            "[package]\nname = \"x\"\n[package.metadata.mono]\ndisplay_name = \"Sensor Hub\"\nicon = \"logo.png\"\n",
        )
        .expect("parse cargo metadata");
        assert_eq!(cargo_m.display_name.as_deref(), Some("Sensor Hub"));
        assert_eq!(cargo_m.icon.as_deref(), Some("logo.png"));

        for bad_icon in [
            "../secret.svg",
            "/etc/logo.svg",
            "assets/../../logo.png",
            "assets\\logo.svg",
            "assets/logo.exe",
            "assets/logo\x00.svg",
            "",
        ] {
            assert!(
                validate_plugin_icon_path(bad_icon).is_err(),
                "must reject icon {bad_icon:?}"
            );
        }
        assert!(validate_plugin_icon_path("assets/logo.webp").is_ok());

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("assets")).expect("mkdir");
        std::fs::write(dir.path().join("assets/logo.svg"), "<svg/>").expect("svg");
        std::fs::write(
            dir.path().join("mono.plugin.toml"),
            "display_name = \"My Custom\"\nicon = \"assets/logo.svg\"\n",
        )
        .expect("manifest");
        assert!(matches!(
            resolve_plugin_icon_in_dir(dir.path()),
            PluginIconResolution::Valid(_)
        ));
        assert_eq!(
            resolve_plugin_display_name(
                "home-guard-prototype",
                None,
                None,
                &[dir.path().to_path_buf()]
            ),
            "My Custom"
        );
        assert_eq!(
            resolve_plugin_display_name("home-guard-prototype", None, None, &[]),
            "Home Guard Prototype"
        );
    }
}
