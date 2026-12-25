//! Plugin dependency resolution and spawn environment injection (`[plugins.<id>]`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use monoharness_reason::SecretString;

use crate::config::{PluginConfig, PluginKind};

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

/// Extension shipped inside the host binary and started over Waist-2 like any plugin.
#[derive(Debug, Clone)]
pub struct BuiltinExtension {
    pub id: String,
    pub display_name: String,
    pub kind: PluginKind,
    pub manifest_toml: &'static str,
    pub metadata_json: &'static str,
    pub ui_files: &'static [(&'static str, &'static str)],
    pub skills: &'static [(&'static str, &'static str)],
    pub command: PathBuf,
    pub args: Vec<String>,
}

impl BuiltinExtension {
    /// Converts this built-in descriptor into a supervised [`PluginConfig`].
    #[must_use]
    pub fn to_plugin_config(&self) -> PluginConfig {
        PluginConfig {
            id: self.id.clone(),
            display_name: Some(self.display_name.clone()),
            enabled: true,
            kind: self.kind,
            transport: crate::config::BodyTransportConfig::Stdio {
                command: self.command.display().to_string(),
                args: self.args.clone(),
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: true,
            runtime_managed_lifecycle: true,
            builtin: true,
        }
    }

    /// Parses `[contributes]` from the embedded manifest TOML.
    pub fn contributes(&self) -> Result<Option<PluginContributes>, String> {
        let parsed = parse_plugin_contributes(self.manifest_toml)?;
        Ok((!parsed.is_empty()).then_some(parsed))
    }

    /// Parses `[contributes.ui]` from the embedded manifest TOML.
    #[must_use]
    pub fn ui_contributions(&self) -> Option<PluginUiContributions> {
        self.contributes()
            .ok()
            .flatten()
            .and_then(|c| (!c.ui.is_empty()).then_some(c.ui))
    }

    /// Parses visual/config metadata from the embedded `plugin-metadata.json`.
    #[must_use]
    pub fn visual_metadata(&self) -> Option<PluginVisualMetadata> {
        parse_plugin_metadata_json(self.metadata_json)
            .ok()
            .map(|(_, visual)| visual)
    }

    /// Looks up a single embedded UI asset by normalized relative path.
    #[must_use]
    pub fn ui_asset(&self, path: &str) -> Option<&'static str> {
        let rel = path.trim_start_matches('/');
        if rel.is_empty() || rel.contains("..") || rel.contains('\\') {
            return None;
        }
        self.ui_files
            .iter()
            .find(|(name, _)| *name == rel)
            .map(|(_, body)| *body)
    }
}

/// Finds `[contributes.changes]` across enabled built-in and external plugins,
/// returning `(plugin_id, changes)`.
#[must_use]
pub fn find_changes_provider(
    plugins: &[PluginConfig],
    builtins: &[BuiltinExtension],
) -> Option<(String, PluginChangesContributes)> {
    for plugin in plugins {
        if !plugin.enabled {
            continue;
        }
        let contrib = if let Some(ext) = builtins.iter().find(|b| b.id == plugin.id) {
            ext.contributes().ok().flatten()
        } else {
            crate::supervisor::plugin_contributes_for_config(plugin)
                .ok()
                .flatten()
        };
        if let Some(changes) = contrib.and_then(|c| c.changes) {
            return Some((plugin.id.clone(), changes));
        }
    }
    None
}

/// Prepends built-in extensions to `configured`, returning ignored duplicate plugin IDs.
#[must_use]
pub fn merge_builtin_plugins(
    builtins: &[BuiltinExtension],
    configured: Vec<PluginConfig>,
) -> (Vec<PluginConfig>, Vec<String>) {
    let builtin_ids: BTreeSet<&str> = builtins.iter().map(|b| b.id.as_str()).collect();
    let mut merged: Vec<PluginConfig> = builtins
        .iter()
        .map(BuiltinExtension::to_plugin_config)
        .collect();
    let mut ignored = Vec::new();
    for cfg in configured {
        if builtin_ids.contains(cfg.id.as_str()) {
            ignored.push(cfg.id);
        } else {
            merged.push(cfg);
        }
    }
    (merged, ignored)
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
// VS Code-style plugin contribution points (`[contributes.*]` manifest section)
//
// A plugin declares contributions in its manifest TOML under top-level
// `[contributes]` (or `[package.metadata.mono.contributes]` in `Cargo.toml`):
//
// ```toml
// activation_events = ["on_startup"]
//
// [[contributes.ui.sidebar_views]]
// id = "chat"
// title = "Chat"
// entry = "ui/chat.html"
//
// [[contributes.ui.chat_panels]]
// id = "files"
// title = "Files"
// entry = "ui/files.html"
//
// [[contributes.ui.message_parts]]
// id = "card"
// title = "Card"
// entry = "ui/card.html"
//
// [[contributes.ui.composer_actions]]
// id = "attach"
// title = "Attach"
//
// [[contributes.ui.commands]]
// id = "demo.open"
// title = "Open demo"
//
// [contributes.capabilities."demo.read"]
// kind = "read"
// spill = false
// label = "Read"
// subject = "path"
// activity.en = { running = "Reading {subject}", done = "Read {subject}" }
//
// [contributes.channel]
// place_prefixes = ["demo:"]
// text_path = "text"
//
// [contributes.events]
// observe = ["session.deleted"]
// ```
//
// `entry` paths are relative to the plugin's `ui/` asset root and are
// validated here so the web layer can confine serving to that root.

/// Capability classification metadata declared in `[contributes.capabilities.<id>]`.
pub use monoharness_protocol::{CapabilityKind, HookEvent};

/// Metadata declared for one capability under `[contributes.capabilities.<id>]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginCapabilityMeta {
    /// Left out, the capability counts as changing state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<CapabilityKind>,
    /// JSON pointer to what the capability works on in its payload, such as `/path`. Calls that
    /// change the same resource run one after the other. Left out, it is the whole plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(default)]
    pub spill: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The argument that says what the action works on, such as `path` or `command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Step sentences by language. `{subject}` stands for the value of the subject argument.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub activity: BTreeMap<String, ActivityText>,
}

/// What a step says while it runs and after it ran.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActivityText {
    pub running: String,
    pub done: String,
}

/// How a plugin names the context of a conversation, under `[contributes.context]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginContextContributes {
    /// Where the plugin works when nothing is chosen, by language: an approval says "In <label>".
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub default_label: BTreeMap<String, String>,
}

/// Channel adapter metadata declared under `[contributes.channel]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginChannelContributes {
    #[serde(default)]
    pub place_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_path: Option<String>,
}

/// Time-bounded hook declaration under `[contributes.events.hooks]`.
/// A hook can stop an action Guardrails allowed, never allow one they refused.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginHookSpec {
    pub event: HookEvent,
    pub capability_id: String,
    #[serde(default = "default_hook_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub on_failure: HookOnFailure,
}

/// What happens to the action when the plugin gives no answer in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookOnFailure {
    /// The action continues, so one broken plugin never stops the assistant.
    #[default]
    Allow,
    /// The action is refused, for a plugin whose purpose is protection.
    Deny,
}

const fn default_hook_timeout_ms() -> u64 {
    250
}

/// Maximum allowed timeout for a plugin hook (`5000 ms`).
pub const MAX_PLUGIN_HOOK_TIMEOUT_MS: u64 = 5_000;

/// Event subscriptions and narrowing hooks declared under `[contributes.events]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginEventsContributes {
    #[serde(default)]
    pub observe: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<PluginHookSpec>,
}

/// One declared UI contribution point in a plugin's `[contributes.ui]` manifest section.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginUiContribution {
    /// Stable machine id (e.g. `"chat"`, `"demo.open"`), unique within its list.
    pub id: String,
    /// Human-readable label; filled with `id` when the manifest omits it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The label in other languages, by language code.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub titles: BTreeMap<String, String>,
    /// Asset path relative to the plugin `ui/` root (required for views,
    /// panels, message_parts, and settings sections; optional for status items/commands/composer_actions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Optional icon name (`[a-zA-Z0-9._-]` plus `:` for namespaced icons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional placement inside an existing side-panel tab (`"files"` only, for `chat_panels`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<String>,
}

/// All VS Code-style UI contribution points declared by one plugin under `[contributes.ui]`.
/// An unknown surface is an error that names it and lists the supported ones.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginUiContributions {
    #[serde(default)]
    pub sidebar_views: Vec<PluginUiContribution>,
    #[serde(default)]
    pub chat_panels: Vec<PluginUiContribution>,
    #[serde(default)]
    pub message_parts: Vec<PluginUiContribution>,
    #[serde(default)]
    pub composer_actions: Vec<PluginUiContribution>,
    #[serde(default)]
    pub status_bar: Vec<PluginUiContribution>,
    #[serde(default)]
    pub settings_sections: Vec<PluginUiContribution>,
    #[serde(default)]
    pub commands: Vec<PluginUiContribution>,
}

/// Full `[contributes]` table parsed from a plugin manifest.
/// Internal capability names declared by an extension that records reversible task changes.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginChangesContributes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<String>,
    pub list: String,
    pub restore: String,
    pub reapply: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginContributes {
    #[serde(default)]
    pub ui: PluginUiContributions,
    #[serde(default)]
    pub capabilities: BTreeMap<String, PluginCapabilityMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<PluginChannelContributes>,
    #[serde(default)]
    pub context: PluginContextContributes,
    #[serde(default)]
    pub events: PluginEventsContributes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<PluginChangesContributes>,
    #[serde(default)]
    pub activation_events: Vec<String>,
}

impl PluginContributes {
    /// True when the manifest declared no contributions and no activation events.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ui.is_empty()
            && self.capabilities.is_empty()
            && self.channel.is_none()
            && self.events.observe.is_empty()
            && self.events.hooks.is_empty()
            && self.changes.is_none()
            && self.activation_events.is_empty()
    }

    /// Validates UI, channel, events/hooks, and activation events.
    pub fn validate(&mut self) -> Result<(), String> {
        self.ui.validate()?;
        if let Some(ch) = &mut self.channel {
            for prefix in &mut ch.place_prefixes {
                let p = prefix.trim();
                if p.is_empty() || !p.ends_with(':') {
                    return Err(format!(
                        "channel.place_prefixes entry '{p}' must end with ':'"
                    ));
                }
                *prefix = p.to_owned();
            }
        }
        for hook in &mut self.events.hooks {
            if hook.capability_id.trim().is_empty() {
                return Err("events.hooks requires a non-empty capability_id".to_owned());
            }
            hook.timeout_ms = hook.timeout_ms.clamp(1, MAX_PLUGIN_HOOK_TIMEOUT_MS);
        }
        for ev in &self.activation_events {
            let ok = ev == "on_startup"
                || ev.starts_with("on_capability:")
                || ev.starts_with("on_place:")
                || ev.starts_with("on_ui:");
            if !ok {
                return Err(format!("unsupported activation_event '{ev}'"));
            }
        }
        Ok(())
    }

    /// True if the plugin should activate for `event` (e.g. `on_startup`, `on_capability:<id>`).
    #[must_use]
    pub fn matches_activation(&self, event: &str) -> bool {
        self.activation_events.is_empty()
            || self.activation_events.iter().any(|e| {
                e == event
                    || (e.starts_with("on_place:")
                        && event
                            .strip_prefix("on_place:")
                            .is_some_and(|p| p.starts_with(&e["on_place:".len()..])))
            })
    }
}

impl PluginUiContributions {
    /// True when the plugin declared no UI surface at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sidebar_views.is_empty()
            && self.chat_panels.is_empty()
            && self.message_parts.is_empty()
            && self.composer_actions.is_empty()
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
                if let Some(under) = &item.under
                    && (label != "chat_panels" || under != "files")
                {
                    return Err(format!(
                        "{label} '{}': unsupported under '{under}' (only 'files' is supported on chat_panels)",
                        item.id
                    ));
                }
            }
            Ok(())
        }
        check_list("sidebar_views", &mut self.sidebar_views, true)?;
        check_list("chat_panels", &mut self.chat_panels, true)?;
        check_list("message_parts", &mut self.message_parts, true)?;
        check_list("composer_actions", &mut self.composer_actions, false)?;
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

/// Parses and validates `[contributes]` (and optional top-level `activation_events`)
/// from a plugin manifest TOML (top-level or `[package.metadata.mono.contributes]`).
pub fn parse_plugin_contributes(manifest_toml: &str) -> Result<PluginContributes, String> {
    let doc: toml_edit::DocumentMut = manifest_toml
        .parse()
        .map_err(|e| format!("invalid plugin manifest TOML: {e}"))?;
    let item = doc
        .get("contributes")
        .filter(|item| !matches!(item, toml_edit::Item::None))
        .or_else(|| {
            doc.get("package")
                .and_then(|p| p.get("metadata"))
                .and_then(|m| m.get("mono"))
                .and_then(|m| m.get("contributes"))
        });
    let mut contributes = match item {
        Some(raw) => {
            let value = ui_item_to_json(raw);
            if !value.is_object() {
                return Err("plugin manifest [contributes] must be a table".to_owned());
            }
            serde_json::from_value::<PluginContributes>(value)
                .map_err(|e| format!("invalid plugin [contributes]: {e}"))?
        }
        None => PluginContributes::default(),
    };
    if let Some(ev_item) = doc
        .get("activation_events")
        .filter(|i| !matches!(i, toml_edit::Item::None))
        && let Ok(evs) = serde_json::from_value::<Vec<String>>(ui_item_to_json(ev_item))
    {
        contributes.activation_events = evs;
    }
    contributes.validate()?;
    Ok(contributes)
}

/// Parses and validates `[contributes.ui]` from a plugin manifest TOML.
pub fn parse_plugin_ui_contributions(manifest_toml: &str) -> Result<PluginUiContributions, String> {
    parse_plugin_contributes(manifest_toml).map(|c| c.ui)
}

/// Maximum allowed size (`16 KiB`) for an inline plugin `icon_svg`.
pub const MAX_ICON_SVG_BYTES: usize = 16 * 1024;

/// Metadata filename emitted by `mono-sdk` v2 plugins.
pub const PLUGIN_METADATA_JSON_FILE: &str = "plugin-metadata.json";

/// Scope determining whether a plugin applies across all assistants or per assistant.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AssistantScope {
    /// Plugin is shared across all assistants (e.g. `workspace`, `web-search`).
    #[default]
    AllAssistants,
    /// Plugin is configured/paired per assistant (e.g. `whatsapp`, `telegram`).
    PerAssistant,
}

impl AssistantScope {
    /// Canonical snake_case wire label (`"all_assistants"` or `"per_assistant"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AllAssistants => "all_assistants",
            Self::PerAssistant => "per_assistant",
        }
    }
}

fn default_field_type() -> String {
    "string".to_owned()
}

fn deserialize_localized_map<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::Null => Ok(BTreeMap::new()),
        serde_json::Value::String(s) => {
            let mut m = BTreeMap::new();
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                m.insert("en".to_owned(), trimmed.to_owned());
            }
            Ok(m)
        }
        serde_json::Value::Object(obj) => {
            let mut m = BTreeMap::new();
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    m.insert(k, s.to_owned());
                }
            }
            Ok(m)
        }
        _ => Err(serde::de::Error::custom(
            "localized field must be an object map or string",
        )),
    }
}

/// Declarative descriptor for a single configurable field in a plugin's `config_schema`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PluginConfigField {
    /// Canonical configuration key (TOML key, dotted section key, or env var name).
    pub key: String,
    /// Field input type (`"string"`, `"boolean"`, `"number"`, `"select"`, `"secret"`, `"string_list"`).
    #[serde(rename = "type", default = "default_field_type")]
    pub field_type: String,
    /// Localized field labels keyed by BCP-47/locale code (e.g. `"en"`, `"id"`).
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_localized_map"
    )]
    pub label: BTreeMap<String, String>,
    /// Localized field descriptions keyed by locale code.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_localized_map"
    )]
    pub description: BTreeMap<String, String>,
    /// Optional default value for the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    /// Whether this field is required before the plugin can operate.
    #[serde(default)]
    pub required: bool,
    /// Whether the field holds a secret (API key, bot token) that must be masked in UIs.
    #[serde(default)]
    pub secret: bool,
    /// Whether this field identifies the connected account for a link plugin
    /// (enforced unique per assistant when connecting accounts).
    #[serde(default)]
    pub account: bool,
    /// Allowed choices when `field_type == "select"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

impl Default for PluginConfigField {
    fn default() -> Self {
        Self {
            key: String::new(),
            field_type: default_field_type(),
            label: BTreeMap::new(),
            description: BTreeMap::new(),
            default: None,
            required: false,
            secret: false,
            account: false,
            options: None,
        }
    }
}

/// Visual, scoping, and declarative configuration metadata for a plugin (`schema: 2`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PluginVisualMetadata {
    /// Self-contained inline `<svg ...>...</svg>` icon (`<= 16 KiB`, no `<script>` or event handlers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    /// Assistant attachment scope (`"all_assistants"` or `"per_assistant"`).
    #[serde(default)]
    pub assistant_scope: AssistantScope,
    /// Declarative typed config fields representing the plugin's real configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_schema: Vec<PluginConfigField>,
    /// One sentence for the owner on what the plugin is for, by language.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub summary: BTreeMap<String, String>,
}

impl PluginVisualMetadata {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Takes over everything that `other` declares.
    pub fn declare(&mut self, other: Self) {
        if other.icon_svg.is_some() {
            self.icon_svg = other.icon_svg;
        }
        if other.assistant_scope != AssistantScope::AllAssistants {
            self.assistant_scope = other.assistant_scope;
        }
        if !other.config_schema.is_empty() {
            self.config_schema = other.config_schema;
        }
        if !other.summary.is_empty() {
            self.summary = other.summary;
        }
    }
}

/// Validates an inline `icon_svg` string for size, structure, and XSS safety.
pub fn validate_icon_svg(svg: &str) -> Result<(), String> {
    let trimmed = svg.trim();
    if trimmed.is_empty() {
        return Err("icon_svg must not be empty".to_owned());
    }
    if trimmed.len() > MAX_ICON_SVG_BYTES {
        return Err(format!(
            "icon_svg exceeds {MAX_ICON_SVG_BYTES} bytes (got {} bytes)",
            trimmed.len()
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("<svg") || !lower.ends_with("</svg>") {
        return Err("icon_svg must be a self-contained <svg ...>...</svg> element".to_owned());
    }
    if lower.contains("<script")
        || lower.contains("<foreignobject")
        || lower.contains("javascript:")
    {
        return Err("icon_svg contains forbidden active content".to_owned());
    }
    if has_inline_svg_event_handler(&lower) {
        return Err("icon_svg must not contain inline on* event handlers".to_owned());
    }
    Ok(())
}

fn has_inline_svg_event_handler(lower_svg: &str) -> bool {
    let bytes = lower_svg.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        let prev_is_ws = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if prev_is_ws
            && bytes[i] == b'o'
            && bytes[i + 1] == b'n'
            && bytes[i + 2].is_ascii_alphabetic()
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Parses and validates visual metadata from a `plugin-metadata.json` document.
pub fn parse_plugin_metadata_json(
    raw_json: &str,
) -> Result<(Option<String>, PluginVisualMetadata), String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid plugin-metadata.json: {e}"))?;
    let display_name = root
        .pointer("/locales/en/display_name")
        .and_then(serde_json::Value::as_str)
        .or_else(|| root.get("display_name").and_then(serde_json::Value::as_str))
        .or_else(|| {
            root.get("canonical_name")
                .and_then(serde_json::Value::as_str)
        })
        .and_then(|s| validate_plugin_display_name(s).ok().flatten());
    let summary = summaries(&root);
    let mut visual: PluginVisualMetadata = serde_json::from_value(root)
        .map_err(|e| format!("invalid plugin-metadata.json visual fields: {e}"))?;
    if let Some(svg) = visual.icon_svg.take() {
        let trimmed = svg.trim().to_owned();
        if validate_icon_svg(&trimmed).is_ok() {
            visual.icon_svg = Some(trimmed);
        }
    }
    visual.config_schema.retain(|f| !f.key.trim().is_empty());
    if !summary.is_empty() {
        visual.summary = summary;
    }
    Ok((display_name, visual))
}

/// The `summary` of every language in `locales`.
fn summaries(metadata: &serde_json::Value) -> BTreeMap<String, String> {
    const MAX_CHARS: usize = 300;
    let locales = metadata["locales"].as_object().into_iter().flatten();
    locales
        .filter_map(|(language, texts)| {
            let summary = texts["summary"].as_str()?.trim();
            (!summary.is_empty()).then(|| {
                let summary = summary.chars().take(MAX_CHARS).collect();
                (language.clone(), summary)
            })
        })
        .collect()
}

/// Manifest filenames tried, in order, inside a plugin directory.
pub const PLUGIN_UI_MANIFEST_FILES: [&str; 4] = [
    "mono.plugin.toml",
    "plugin.toml",
    "manifest.toml",
    "Cargo.toml",
];

/// Top-level metadata declared in a plugin manifest (`mono.plugin.toml`,
/// `plugin.toml`, `manifest.toml`, `[package.metadata.mono]` in `Cargo.toml`,
/// and/or `plugin-metadata.json`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PluginManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// What the plugin is to MonoHarness, whichever way it was installed.
    #[serde(skip)]
    pub kind: Option<PluginKind>,
    #[serde(flatten)]
    pub visual: PluginVisualMetadata,
}

impl PluginManifest {
    fn has_any_metadata(&self) -> bool {
        self.display_name.is_some()
            || self.icon.is_some()
            || self.kind.is_some()
            || !self.visual.is_empty()
    }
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

    let kind = manifest_field(&doc, "kind")
        .map(|item| {
            item.as_str()
                .and_then(PluginKind::parse)
                .ok_or_else(|| "plugin manifest kind must be 'adapter' or 'capability'".to_owned())
        })
        .transpose()?;

    let assistant_scope = match manifest_field(&doc, "assistant_scope") {
        Some(item) => {
            let s = item
                .as_str()
                .ok_or_else(|| "plugin manifest assistant_scope must be a string".to_owned())?;
            match s.trim() {
                "all_assistants" => AssistantScope::AllAssistants,
                "per_assistant" => AssistantScope::PerAssistant,
                other => {
                    return Err(format!(
                        "plugin manifest assistant_scope must be 'all_assistants' or 'per_assistant', got '{other}'"
                    ));
                }
            }
        }
        None => AssistantScope::AllAssistants,
    };

    Ok(PluginManifest {
        display_name,
        icon,
        kind,
        visual: PluginVisualMetadata {
            assistant_scope,
            ..PluginVisualMetadata::default()
        },
    })
}

/// Loads validated [`PluginManifest`] metadata (`display_name`, `icon`,
/// `icon_svg`, `assistant_scope`, `config_schema`) from `plugin_dir`, merging
/// any TOML manifest (`mono.plugin.toml`, `plugin.toml`, `manifest.toml`,
/// `Cargo.toml`) with `plugin-metadata.json`.
#[must_use]
pub fn load_plugin_manifest(plugin_dir: &std::path::Path) -> Option<PluginManifest> {
    let mut merged = PluginManifest::default();
    for name in PLUGIN_UI_MANIFEST_FILES {
        let path = plugin_dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_plugin_manifest(&text) {
            Ok(m) if m.has_any_metadata() => {
                merged = m;
                break;
            }
            Ok(_) => continue,
            Err(reason) => {
                eprintln!("[WARN][plugins] {}: {reason}", path.display());
                return None;
            }
        }
    }

    let meta_path = plugin_dir.join(PLUGIN_METADATA_JSON_FILE);
    if let Ok(raw_json) = std::fs::read_to_string(&meta_path)
        && let Ok((meta_display_name, visual)) = parse_plugin_metadata_json(&raw_json)
    {
        if merged.display_name.is_none() {
            merged.display_name = meta_display_name;
        }
        merged.visual.declare(visual);
    }

    merged.has_any_metadata().then_some(merged)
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

/// Directories that may hold the manifest of `plugin_id`: where plugins are installed, and the
/// `plugins` folder of the data directory in use.
#[must_use]
pub fn default_plugin_candidate_dirs(data_dir: &Path, plugin_id: &str) -> Vec<PathBuf> {
    if plugin_id.is_empty()
        || plugin_id == ".."
        || !plugin_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Vec::new();
    }
    let install_root = crate::marketplace::plugin_install_root();
    let mut dirs = vec![install_root.join(plugin_id)];
    let own = data_dir.join("plugins").join(plugin_id);
    if !data_dir.as_os_str().is_empty() && !dirs.contains(&own) {
        dirs.push(own);
    }
    dirs
}

/// Whether plugin `id` is on for an assistant. `own` is the assistant's own `plugins` setting: a
/// list names all its plugins, a table changes single ones. `general` is the switch of the
/// gateway. An `all_assistants` plugin is on where the general switch is, and an assistant can
/// only switch it off for itself. A `per_assistant` plugin is on where an assistant switched it
/// on; the general switch is that of the main one.
#[must_use]
pub fn plugin_on_for(
    soul_id: &str,
    own: Option<&serde_json::Value>,
    id: &str,
    scope: AssistantScope,
    general: bool,
) -> bool {
    use serde_json::Value;
    let main = soul_id == crate::souls::DEFAULT_SOUL_ID;
    let chosen = match own {
        Some(Value::Array(ids)) => Some(ids.iter().any(|v| v.as_str() == Some(id))),
        Some(Value::Object(map)) => map
            .get(id)
            .and_then(|v| v.get("enabled"))
            .and_then(Value::as_bool),
        _ => None,
    };
    match scope {
        AssistantScope::AllAssistants => general && chosen != Some(false),
        AssistantScope::PerAssistant if main => general,
        AssistantScope::PerAssistant => chosen == Some(true),
    }
}

/// What a plugin declares about itself, from its manifest and from the running plugin, which
/// `body_id` names when the supervisor started it.
#[must_use]
pub fn plugin_visual_metadata(
    router: &crate::waist2::BodyRouter,
    body_id: Option<&str>,
    plugin_id: &str,
    candidate_dirs: &[PathBuf],
) -> PluginVisualMetadata {
    use monoharness_protocol::BodyId;
    let bodies = router.body_visual_metadata();
    let prefix = format!("{plugin_id}@");
    let live = body_id
        .and_then(|bid| bodies.get(&BodyId::new(bid)))
        .or_else(|| bodies.get(&BodyId::new(plugin_id)))
        .or_else(|| {
            bodies
                .iter()
                .find(|(bid, _)| bid.as_str().starts_with(&prefix))
                .map(|(_, m)| m)
        });
    let mut merged = load_plugin_manifest_from_dirs(candidate_dirs)
        .map(|m| m.visual)
        .unwrap_or_default();
    if let Some(look) = router.plugin_look(plugin_id) {
        merged.declare(look.visual);
    }
    if let Some(live) = live {
        merged.declare(live.clone());
    }
    merged
}

/// Scope of a plugin as the runtime sees it.
#[must_use]
pub fn plugin_scope(
    router: &crate::waist2::BodyRouter,
    data_dir: &Path,
    body_id: Option<&str>,
    plugin_id: &str,
) -> AssistantScope {
    let dirs = default_plugin_candidate_dirs(data_dir, plugin_id);
    plugin_visual_metadata(router, body_id, plugin_id, &dirs).assistant_scope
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
/// manifest `display_name` -> Title-Case humanized `plugin_id`.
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
    crate::capabilities::friendly_plugin_label(plugin_id, None)
}

/// Loads validated `[contributes]` from the first manifest file found in `plugin_dir`.
///
/// # Errors
/// Names the file and what is wrong with it when a manifest does not parse.
pub fn load_plugin_contributes(
    plugin_dir: &std::path::Path,
) -> Result<Option<PluginContributes>, String> {
    for name in PLUGIN_UI_MANIFEST_FILES {
        let path = plugin_dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_plugin_contributes(&text) {
            Ok(c) if !c.is_empty() => return Ok(Some(c)),
            Ok(_) => continue,
            Err(err) => return Err(format!("{name}: {err}")),
        }
    }
    Ok(None)
}

/// Loads validated `[contributes.ui]` from the first manifest file found in `plugin_dir`.
#[must_use]
pub fn load_plugin_ui_contributions(plugin_dir: &std::path::Path) -> Option<PluginUiContributions> {
    load_plugin_contributes(plugin_dir)
        .ok()
        .flatten()
        .and_then(|c| (!c.ui.is_empty()).then_some(c.ui))
}

/// True when a plugin config key looks like a credential/secret that must never
/// be stored or echoed in plaintext `plugins/<id>.toml`.
#[must_use]
pub fn is_secret_like_plugin_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("private_key")
        || lower.ends_with("_key")
}

/// The first key in `settings`, however deep, that looks like a secret.
pub fn secret_like_key(settings: &serde_json::Map<String, serde_json::Value>) -> Option<&str> {
    settings.iter().find_map(|(key, value)| {
        if is_secret_like_plugin_key(key) {
            return Some(key.as_str());
        }
        match value {
            serde_json::Value::Object(inner) => secret_like_key(inner),
            serde_json::Value::Array(items) => {
                (items.iter().filter_map(|item| item.as_object())).find_map(secret_like_key)
            }
            _ => None,
        }
    })
}

fn toml_item_to_redacted_json(item: &toml_edit::Item) -> serde_json::Value {
    match item {
        toml_edit::Item::Value(v) => toml_val_to_redacted_json(v),
        toml_edit::Item::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                if is_secret_like_plugin_key(k) {
                    map.insert(k.to_owned(), serde_json::json!("[REDACTED]"));
                } else {
                    map.insert(k.to_owned(), toml_item_to_redacted_json(v));
                }
            }
            serde_json::Value::Object(map)
        }
        toml_edit::Item::ArrayOfTables(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|t| toml_item_to_redacted_json(&toml_edit::Item::Table(t.clone())))
                .collect(),
        ),
        toml_edit::Item::None => serde_json::Value::Null,
    }
}

fn toml_val_to_redacted_json(v: &toml_edit::Value) -> serde_json::Value {
    match v {
        toml_edit::Value::String(s) => serde_json::Value::String(s.value().clone()),
        toml_edit::Value::Integer(i) => serde_json::json!(*i.value()),
        toml_edit::Value::Float(f) => serde_json::json!(*f.value()),
        toml_edit::Value::Boolean(b) => serde_json::Value::Bool(*b.value()),
        toml_edit::Value::Datetime(d) => serde_json::Value::String(d.value().to_string()),
        toml_edit::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(toml_val_to_redacted_json).collect())
        }
        toml_edit::Value::InlineTable(t) => {
            let mut map = serde_json::Map::new();
            for (k, val) in t.iter() {
                if is_secret_like_plugin_key(k) {
                    map.insert(k.to_owned(), serde_json::json!("[REDACTED]"));
                } else {
                    map.insert(k.to_owned(), toml_val_to_redacted_json(val));
                }
            }
            serde_json::Value::Object(map)
        }
    }
}

fn json_val_to_toml_item(v: &serde_json::Value) -> Option<toml_edit::Item> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(b) => Some(toml_edit::value(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(toml_edit::value(i))
            } else {
                n.as_f64().map(toml_edit::value)
            }
        }
        serde_json::Value::String(s) => Some(toml_edit::value(s.as_str())),
        serde_json::Value::Array(arr) => {
            let mut out = toml_edit::Array::new();
            for elem in arr {
                match elem {
                    serde_json::Value::Bool(b) => out.push(*b),
                    serde_json::Value::Number(n) => {
                        if let Some(i) = n.as_i64() {
                            out.push(i);
                        } else if let Some(f) = n.as_f64() {
                            out.push(f);
                        }
                    }
                    serde_json::Value::String(s) => out.push(s.as_str()),
                    _ => {}
                }
            }
            Some(toml_edit::value(out))
        }
        serde_json::Value::Object(map) => {
            let mut tbl = toml_edit::Table::new();
            for (k, val) in map {
                if let Some(item) = json_val_to_toml_item(val) {
                    tbl.insert(k, item);
                }
            }
            Some(toml_edit::Item::Table(tbl))
        }
    }
}

fn set_dotted_toml_key(tbl: &mut toml_edit::Table, key: &str, val: &serde_json::Value) {
    let mut parts = key
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    let Some(first) = parts.next() else {
        return;
    };
    if parts.peek().is_none() {
        match json_val_to_toml_item(val) {
            Some(item) => {
                tbl[first] = item;
            }
            None => {
                tbl.remove(first);
            }
        }
        return;
    }
    let mut cur = tbl;
    let mut seg = first;
    for next in parts {
        if !cur.get(seg).is_some_and(toml_edit::Item::is_table) {
            if val.is_null() {
                return;
            }
            cur[seg] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        cur = cur[seg].as_table_mut().expect("ensured table");
        seg = next;
    }
    match json_val_to_toml_item(val) {
        Some(item) => {
            cur[seg] = item;
        }
        None => {
            cur.remove(seg);
        }
    }
}

/// Reads and redacts a plugin's `plugins/<id>.toml` file into a JSON map.
#[must_use]
pub fn read_plugin_toml_config(
    cfg_file: &std::path::Path,
) -> (bool, serde_json::Map<String, serde_json::Value>) {
    let exists = cfg_file.exists();
    let mut values = serde_json::Map::new();
    if exists
        && let Ok(raw) = std::fs::read_to_string(cfg_file)
        && let Ok(doc) = raw.parse::<toml_edit::DocumentMut>()
    {
        for (k, item) in doc.iter() {
            if is_secret_like_plugin_key(k) {
                values.insert(k.to_owned(), serde_json::json!("[REDACTED]"));
            } else {
                values.insert(k.to_owned(), toml_item_to_redacted_json(item));
            }
        }
    }
    (exists, values)
}

/// Applies non-secret JSON keys (including dotted keys) to `plugins/<id>.toml` atomically with `.bak`.
pub fn write_plugin_toml_config(
    cfg_file: &std::path::Path,
    patch: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<String>, String> {
    if let Some(parent) = cfg_file.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create plugins dir: {e}"))?;
    }
    let existing = std::fs::read_to_string(cfg_file).unwrap_or_default();
    let mut doc = existing
        .parse::<toml_edit::DocumentMut>()
        .unwrap_or_else(|_| toml_edit::DocumentMut::new());
    let mut applied_keys = Vec::new();
    for (k, v) in patch {
        set_dotted_toml_key(doc.as_table_mut(), k, v);
        applied_keys.push(k.clone());
    }
    if cfg_file.exists() {
        let bak = cfg_file.with_extension("toml.bak");
        let _ = std::fs::copy(cfg_file, bak);
    }
    std::fs::write(cfg_file, doc.to_string())
        .map_err(|e| format!("failed to write plugin config: {e}"))?;
    Ok(applied_keys)
}

#[cfg(test)]
mod ui_contribution_tests {
    use super::*;

    #[test]
    fn parses_top_level_contributes_table() {
        let manifest = r#"
activation_events = ["on_startup", "on_place:demo:"]

[[contributes.ui.sidebar_views]]
id = "chat"
entry = "ui/chat.html"

[[contributes.ui.chat_panels]]
id = "files"
entry = "ui/files.html"

[[contributes.ui.message_parts]]
id = "card"
entry = "ui/card.html"

[[contributes.ui.composer_actions]]
id = "attach"

[[contributes.ui.commands]]
id = "demo.open"
title = "Open demo"

[contributes.capabilities."demo.read"]
kind = "read"
spill = true
label = "Read"
subject = "path"
activity.en = { running = "Reading {subject}", done = "Read {subject}" }

[contributes.channel]
place_prefixes = ["demo:"]
text_path = "message.text"

[contributes.events]
observe = ["session.deleted"]
"#;
        let full = parse_plugin_contributes(manifest).expect("parse contributes");
        assert_eq!(full.ui.sidebar_views.len(), 1);
        assert_eq!(full.ui.chat_panels.len(), 1);
        assert_eq!(full.ui.message_parts.len(), 1);
        assert_eq!(full.ui.composer_actions.len(), 1);
        assert_eq!(full.ui.command_ids(), ["demo.open"]);
        assert_eq!(
            full.capabilities["demo.read"].kind,
            Some(CapabilityKind::Read)
        );
        assert!(full.capabilities["demo.read"].spill);
        assert_eq!(
            full.capabilities["demo.read"].subject.as_deref(),
            Some("path")
        );
        assert_eq!(
            full.capabilities["demo.read"].activity["en"].done,
            "Read {subject}"
        );
        assert_eq!(full.channel.as_ref().unwrap().place_prefixes, vec!["demo:"]);
        assert_eq!(full.events.observe, vec!["session.deleted"]);
        assert!(full.matches_activation("on_startup"));
        assert!(full.matches_activation("on_place:demo:123"));
        assert!(!full.matches_activation("on_ui:other"));
    }

    #[test]
    fn parses_package_metadata_ui() {
        let manifest = r#"
[package]
name = "demo"
[package.metadata.mono.contributes.ui]
[[package.metadata.mono.contributes.ui.chat_panels]]
id = "inspector"
entry = "panels/inspector.html"
icon = "lucide:bot"
"#;
        let c = parse_plugin_ui_contributions(manifest).expect("parse");
        assert_eq!(c.chat_panels.len(), 1);
        assert_eq!(c.chat_panels[0].icon.as_deref(), Some("lucide:bot"));
    }

    #[test]
    fn unknown_ui_surface_is_rejected_by_name() {
        let manifest =
            "[[contributes.ui.right_panels]]\nid = \"preview\"\nentry = \"preview.html\"\n";
        let err = parse_plugin_ui_contributions(manifest).expect_err("unknown surface");
        assert!(err.contains("right_panels"), "{err}");
        assert!(err.contains("chat_panels"), "{err}");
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
        let bad = "[[contributes.ui.sidebar_views]]\nid = \"x\"\nentry = \"../x.html\"\n";
        assert!(parse_plugin_ui_contributions(bad).is_err());
    }

    #[test]
    fn rejects_bad_ids_duplicates_and_missing_required_entry() {
        let bad_id = "[[contributes.ui.commands]]\nid = \"bad id!\"\n";
        assert!(parse_plugin_ui_contributions(bad_id).is_err());
        let dup =
            "[[contributes.ui.commands]]\nid = \"a\"\n[[contributes.ui.commands]]\nid = \"a\"\n";
        assert!(parse_plugin_ui_contributions(dup).is_err());
        let no_entry = "[[contributes.ui.sidebar_views]]\nid = \"v\"\n";
        assert!(parse_plugin_ui_contributions(no_entry).is_err());
        let ok = "[[contributes.ui.status_bar]]\nid = \"s\"\n[[contributes.ui.commands]]\nid = \"c\"\n[[contributes.ui.composer_actions]]\nid = \"a\"\n";
        assert!(parse_plugin_ui_contributions(ok).is_ok());
        let ok_under = "[[contributes.ui.chat_panels]]\nid = \"dir\"\nentry = \"dir.html\"\nunder = \"files\"\n";
        assert_eq!(
            parse_plugin_ui_contributions(ok_under).unwrap().chat_panels[0]
                .under
                .as_deref(),
            Some("files")
        );
        let bad_under = "[[contributes.ui.chat_panels]]\nid = \"dir\"\nentry = \"dir.html\"\nunder = \"other\"\n";
        assert!(parse_plugin_ui_contributions(bad_under).is_err());
    }

    #[test]
    fn loads_from_plugin_dir_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("mono.plugin.toml"),
            "[[contributes.ui.commands]]\nid = \"demo.ping\"\n",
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

    #[test]
    fn metadata_v2_and_icon_svg_security_validation() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("mono.plugin.toml"),
            "display_name = \"WhatsApp Bridge\"\n",
        )
        .expect("write manifest");
        std::fs::write(
            dir.path().join("plugin-metadata.json"),
            r#"{
                "icon_svg": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><circle cx=\"12\" cy=\"12\" r=\"10\"/></svg>",
                "assistant_scope": "per_assistant",
                "locales": {"en": {"summary": "Answer on WhatsApp."}, "id": {"summary": "Menjawab di WhatsApp."}},
                "config_schema": [
                    {
                        "key": "session_mode",
                        "type": "select",
                        "label": {"en": "Session Mode", "id": "Mode Sesi"},
                        "description": "Per-assistant WhatsApp session",
                        "default": "qr",
                        "required": true,
                        "secret": false,
                        "options": ["qr", "pairing_code"]
                    },
                    {
                        "key": "webhook_token",
                        "type": "string",
                        "label": "Webhook Token",
                        "secret": true
                    }
                ]
            }"#,
        )
        .expect("write plugin-metadata.json");

        let manifest = load_plugin_manifest(dir.path()).expect("load manifest");
        assert_eq!(manifest.display_name.as_deref(), Some("WhatsApp Bridge"));
        assert_eq!(
            manifest.visual.assistant_scope,
            AssistantScope::PerAssistant
        );
        assert!(
            manifest
                .visual
                .icon_svg
                .as_deref()
                .is_some_and(|s| s.contains("<circle"))
        );
        assert_eq!(manifest.visual.summary["id"], "Menjawab di WhatsApp.");
        assert_eq!(manifest.visual.config_schema.len(), 2);
        assert_eq!(manifest.visual.config_schema[0].key, "session_mode");
        assert_eq!(manifest.visual.config_schema[0].field_type, "select");
        assert_eq!(
            manifest.visual.config_schema[0]
                .label
                .get("id")
                .map(String::as_str),
            Some("Mode Sesi")
        );
        assert_eq!(
            manifest.visual.config_schema[0].options,
            Some(vec!["qr".to_owned(), "pairing_code".to_owned()])
        );
        assert!(manifest.visual.config_schema[1].secret);

        assert!(validate_icon_svg("<svg><script>alert(1)</script></svg>").is_err());
        assert!(validate_icon_svg("<svg onclick=\"alert(1)\"></svg>").is_err());
        assert!(validate_icon_svg("<svg><a href=\"javascript:void(0)\"/></svg>").is_err());
        let oversized = format!("<svg>{}</svg>", "a".repeat(MAX_ICON_SVG_BYTES + 1));
        assert!(validate_icon_svg(&oversized).is_err());
        assert!(validate_icon_svg("<div>not svg</div>").is_err());
    }
}
