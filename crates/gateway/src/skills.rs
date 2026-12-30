//! MH-First Unified Skills Engine (`ALL-IS-PLUGIN` progressive disclosure):
//! - User/owner custom skills: `<data_dir>/skills/<slug>/SKILL.md` and
//!   per-soul `<data_dir>/souls/<soul_id>/skills/<slug>/SKILL.md` (`source: "custom"`).
//! - Plugin-bundled skills: `<plugin_dir>/skills/<slug>/SKILL.md` or
//!   `<data_dir>/plugins/<plugin_id>/skills/<slug>/SKILL.md` (`source: "plugin"`),
//!   toggleable via `<data_dir>/skills_state.json` without mutating plugin files.
//! - Learned `SkillBook` procedures & contrastive lessons (`source: "learned"`),
//!   promotable into custom `SKILL.md` files.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use monoharness_core::consolidation::SkillBook;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{BodyTransportConfig, PluginConfig};
use crate::owner::AdminError;
use crate::plugins::default_plugin_candidate_dirs;

const SKILL_FILENAME: &str = "SKILL.md";
const SKILLS_STATE_FILE: &str = "skills_state.json";
const MAX_ACTIVE_SKILLS_INDEX_COUNT: usize = 32;
const MAX_ACTIVE_SKILLS_INDEX_BYTES: usize = 4 * 1024;
const MAX_SLUG_LEN: usize = 64;

/// A custom or plugin-bundled `SKILL.md` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    /// `"global"` or `"soul:<soul_id>"`.
    pub scope: String,
    /// `"custom"`, `"plugin"`, or `"learned"`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Markdown SOP body rendered below YAML frontmatter.
    pub content: String,
    /// Relative path inside `<data_dir>` or plugin directory.
    pub path: String,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// A read-only view of an automatically learned procedure or contrastive lesson
/// inside `CoreState.skill_book`, eligible for inspection and promotion to `SKILL.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LearnedSkillSummary {
    /// Canonical id: `"proc:<event_id>"` or `"lesson:<event_id>"`.
    pub id: String,
    /// `"procedure"` or `"lesson"`.
    pub kind: String,
    /// `"learned"`.
    pub source: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub required_cap_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    pub status: String,
    pub trial_count: u64,
    pub posterior_mean: f64,
    pub created_at_ms: u64,
}

/// Normalizes and validates a `SKILL.md` slug (`[a-z0-9_-]{1,64}`).
pub fn validate_skill_slug(raw: &str) -> Result<String, AdminError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > MAX_SLUG_LEN {
        return Err(AdminError::invalid_params(
            "skill slug must be 1..=64 ASCII characters",
        ));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(AdminError::invalid_params("invalid skill slug"));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(AdminError::invalid_params(
            "skill slug may only contain a-z, 0-9, '-', and '_'",
        ));
    }
    Ok(trimmed)
}

/// Derives a safe slug from a free-text title when `slug` is omitted on create.
pub fn derive_skill_slug(name: &str) -> Result<String, AdminError> {
    let mut slug = String::with_capacity(name.len().min(MAX_SLUG_LEN));
    let mut prev_dash = true;
    for ch in name.trim().chars() {
        if slug.len() >= MAX_SLUG_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch == '_' {
            slug.push('_');
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        return Err(AdminError::invalid_params(
            "cannot derive valid slug from empty skill name",
        ));
    }
    validate_skill_slug(&slug)
}

fn normalize_scope(raw: Option<&str>, soul_id: Option<&str>) -> Result<String, AdminError> {
    if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        if s.eq_ignore_ascii_case("global") {
            return Ok("global".to_owned());
        }
        // `soul` alone says that it belongs to one assistant; `soul_id` says to which.
        let named = soul_id
            .map(str::trim)
            .filter(|id| !id.is_empty() && s == "soul");
        let sid = named.unwrap_or_else(|| s.strip_prefix("soul:").unwrap_or(s).trim());
        validate_soul_id_segment(sid)?;
        return Ok(format!("soul:{sid}"));
    }
    if let Some(sid) = soul_id.map(str::trim).filter(|s| !s.is_empty()) {
        validate_soul_id_segment(sid)?;
        return Ok(format!("soul:{sid}"));
    }
    Ok("global".to_owned())
}

fn validate_soul_id_segment(sid: &str) -> Result<(), AdminError> {
    if sid.is_empty()
        || sid.len() > MAX_SLUG_LEN
        || sid == "."
        || sid == ".."
        || !sid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AdminError::invalid_params(format!(
            "invalid skill soul scope '{sid}'"
        )));
    }
    Ok(())
}

fn skills_root_for_scope(data_dir: &Path, scope: &str) -> Result<PathBuf, AdminError> {
    if scope == "global" {
        return Ok(data_dir.join("skills"));
    }
    let sid = scope.strip_prefix("soul:").unwrap_or(scope).trim();
    validate_soul_id_segment(sid)?;
    Ok(data_dir.join("souls").join(sid).join("skills"))
}

fn relative_skill_path(scope: &str, slug: &str) -> String {
    if scope == "global" {
        format!("skills/{slug}/{SKILL_FILENAME}")
    } else {
        let sid = scope.strip_prefix("soul:").unwrap_or(scope);
        format!("souls/{sid}/skills/{slug}/{SKILL_FILENAME}")
    }
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        if trimmed.starts_with('"') {
            return inner
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
                .replace("\\n", "\n");
        }
        return inner.replace("''", "'");
    }
    trimmed.to_owned()
}

fn yaml_quote(raw: &str) -> String {
    let clean = raw.replace(['\r', '\n'], " ");
    let escaped = clean.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Parses a `SKILL.md` document (optional YAML frontmatter + Markdown SOP body).
#[must_use]
pub fn parse_skill_md_with_source(
    slug: &str,
    scope: &str,
    source: &str,
    plugin_id: Option<&str>,
    path_label: String,
    raw: &str,
    updated_at_ms: u64,
) -> SkillEntry {
    let mut name = slug.to_owned();
    let mut description = String::new();
    let mut enabled = true;
    let mut effective_scope = scope.to_owned();
    let mut tags: Vec<String> = Vec::new();
    let normalized = raw.replace("\r\n", "\n");

    let body = if let Some(rest) = normalized.strip_prefix("---\n")
        && let Some(end_idx) = rest.find("\n---")
    {
        let fm = &rest[..end_idx];
        let after = &rest[end_idx + 4..];
        let body_start = after.strip_prefix('\n').unwrap_or(after);
        let mut in_tags_list = false;

        for line in fm.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if in_tags_list && let Some(item) = trimmed.strip_prefix("- ") {
                let tag = unquote_yaml_scalar(item);
                if !tag.is_empty() {
                    tags.push(tag);
                }
                continue;
            }
            in_tags_list = false;
            let Some((k, v)) = trimmed.split_once(':') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "name" => {
                    let parsed = unquote_yaml_scalar(val);
                    if !parsed.trim().is_empty() {
                        name = parsed;
                    }
                }
                "description" => {
                    description = unquote_yaml_scalar(val);
                }
                "enabled" => {
                    enabled = !matches!(
                        unquote_yaml_scalar(val).to_ascii_lowercase().as_str(),
                        "false" | "0" | "no" | "off"
                    );
                }
                "scope" => {
                    let parsed = unquote_yaml_scalar(val);
                    if !parsed.trim().is_empty() {
                        effective_scope = parsed;
                    }
                }
                "tags" => {
                    if val.is_empty() {
                        in_tags_list = true;
                    } else if val.starts_with('[') && val.ends_with(']') {
                        for part in val[1..val.len() - 1].split(',') {
                            let tag = unquote_yaml_scalar(part);
                            if !tag.is_empty() {
                                tags.push(tag);
                            }
                        }
                    } else {
                        for part in val.split(',') {
                            let tag = unquote_yaml_scalar(part);
                            if !tag.is_empty() {
                                tags.push(tag);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        body_start.trim_start_matches('\n').to_owned()
    } else {
        normalized
    };

    SkillEntry {
        slug: slug.to_owned(),
        name,
        description,
        enabled,
        scope: effective_scope,
        source: source.to_owned(),
        plugin_id: plugin_id.map(ToOwned::to_owned),
        tags,
        content: body,
        path: path_label,
        updated_at_ms,
    }
}

/// Parses a custom `SKILL.md` document.
#[must_use]
pub fn parse_skill_md(slug: &str, scope: &str, raw: &str, updated_at_ms: u64) -> SkillEntry {
    parse_skill_md_with_source(
        slug,
        scope,
        "custom",
        None,
        relative_skill_path(scope, slug),
        raw,
        updated_at_ms,
    )
}

/// Formats a [`SkillEntry`] as `SKILL.md` with YAML frontmatter + Markdown SOP body.
#[must_use]
pub fn format_skill_md(entry: &SkillEntry) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    let _ = writeln!(out, "name: {}", yaml_quote(&entry.name));
    let _ = writeln!(out, "description: {}", yaml_quote(&entry.description));
    let _ = writeln!(out, "enabled: {}", entry.enabled);
    let _ = writeln!(out, "scope: {}", yaml_quote(&entry.scope));
    if !entry.tags.is_empty() {
        let quoted_tags: Vec<String> = entry
            .tags
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .map(yaml_quote)
            .collect();
        if !quoted_tags.is_empty() {
            let _ = writeln!(out, "tags: [{}]", quoted_tags.join(", "));
        }
    }
    out.push_str("---\n\n");
    out.push_str(entry.content.trim_start_matches('\n'));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn file_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn scan_skills_dir(dir: &Path, scope: &str, out: &mut Vec<SkillEntry>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_dir() {
            continue;
        }
        let Some(raw_slug) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(slug) = validate_skill_slug(raw_slug) else {
            continue;
        };
        let md_path = path.join(SKILL_FILENAME);
        let Ok(raw) = fs::read_to_string(&md_path) else {
            continue;
        };
        let updated_at_ms = file_mtime_ms(&md_path);
        out.push(parse_skill_md(&slug, scope, &raw, updated_at_ms));
    }
}

/// Lists all valid custom `SKILL.md` entries under `<data_dir>/skills/` plus optional
/// per-soul `<data_dir>/souls/<soul_id>/skills/`.
#[must_use]
pub fn list_custom_skills(data_dir: &Path, soul_id: Option<&str>) -> Vec<SkillEntry> {
    let mut out = Vec::new();
    scan_skills_dir(&data_dir.join("skills"), "global", &mut out);
    if let Some(sid) = soul_id.map(str::trim).filter(|s| !s.is_empty())
        && validate_soul_id_segment(sid).is_ok()
    {
        let scope = format!("soul:{sid}");
        scan_skills_dir(
            &data_dir.join("souls").join(sid).join("skills"),
            &scope,
            &mut out,
        );
    }
    out.sort_by(|a, b| a.slug.cmp(&b.slug).then_with(|| a.scope.cmp(&b.scope)));
    out
}

fn load_plugin_skill_overrides(data_dir: &Path) -> BTreeMap<String, bool> {
    let path = data_dir.join(SKILLS_STATE_FILE);
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    val.get("plugin_enabled")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_bool().map(|b| (k.clone(), b)))
                .collect()
        })
        .unwrap_or_default()
}

/// Persists an enable/disable toggle override for a plugin-bundled skill without mutating
/// the plugin directory or binary.
pub fn set_plugin_skill_enabled(
    data_dir: &Path,
    plugin_id: Option<&str>,
    slug: &str,
    enabled: bool,
) -> Result<(), AdminError> {
    let valid_slug = validate_skill_slug(slug)?;
    let mut overrides = load_plugin_skill_overrides(data_dir);
    let key = match plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pid) => format!("{pid}:{valid_slug}"),
        None => valid_slug,
    };
    overrides.insert(key, enabled);
    let state_path = data_dir.join(SKILLS_STATE_FILE);
    let payload = serde_json::json!({ "plugin_enabled": overrides });
    let bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|e| AdminError::server(format!("failed to encode skills state: {e}")))?;
    fs::write(&state_path, bytes)
        .map_err(|e| AdminError::server(format!("failed to persist skills state: {e}")))
}

fn is_valid_plugin_id(plugin_id: &str) -> bool {
    !plugin_id.is_empty()
        && plugin_id != "."
        && plugin_id != ".."
        && plugin_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn normalize_path_for_prefix(path: &Path) -> PathBuf {
    use std::path::Component;

    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    // Canonicalize the deepest existing ancestor so symlinks (e.g. /var -> /private/var)
    // compare consistently with `data_dir`, then replay the remaining lexical components.
    let mut existing = abs.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut base = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in suffix.into_iter().rev() {
        base.push(part);
    }

    let mut out = PathBuf::new();
    for comp in base.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn overlaps_or_encloses_data_dir(candidate_root: &Path, norm_data_dir: Option<&Path>) -> bool {
    let Some(data) = norm_data_dir else {
        return false;
    };
    let root = normalize_path_for_prefix(candidate_root);
    // Reject anything at or above `data_dir`, and anything inside `data_dir`
    // (the plugin's own `<data_dir>/plugins/<id>/skills` is already added explicitly).
    data.starts_with(&root) || root.starts_with(data)
}

fn is_shared_dir_name(dir: &Path) -> bool {
    matches!(
        dir.file_name().and_then(|n| n.to_str()),
        Some("bin" | "sbin" | "plugins" | "souls" | "target" | "debug" | "release")
    )
}

fn cargo_repo_root_for_binary(cmd_dir: &Path) -> Option<&Path> {
    let profile = cmd_dir.file_name()?.to_str()?;
    if !matches!(profile, "debug" | "release") {
        return None;
    }
    let parent = cmd_dir.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("target") {
        return parent.parent().filter(|p| !p.as_os_str().is_empty());
    }
    let target_dir = parent.parent()?;
    if target_dir.file_name().and_then(|n| n.to_str()) == Some("target") {
        return target_dir.parent().filter(|p| !p.as_os_str().is_empty());
    }
    None
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

fn plugin_skill_candidate_dirs(
    data_dir: &Path,
    plugin_id: &str,
    command: Option<&str>,
) -> Vec<PathBuf> {
    if !is_valid_plugin_id(plugin_id) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    let has_data_dir = !data_dir.as_os_str().is_empty();
    let norm_data_dir = has_data_dir.then(|| normalize_path_for_prefix(data_dir));

    // 1. Live plugin state dir (`<data_dir>/plugins/<id>/skills`, written on boot by standalone plugins).
    if has_data_dir {
        push_unique_dir(
            &mut dirs,
            data_dir.join("plugins").join(plugin_id).join("skills"),
        );
    }
    // 2. Where the plugin is installed (`<install_root>/<id>/skills` and `<data_dir>/plugins/<id>/skills`).
    for base in default_plugin_candidate_dirs(data_dir, plugin_id) {
        push_unique_dir(&mut dirs, base.join("skills"));
    }
    // 3. Explicit plugin-owned layouts derived from `command` (never walking into or above `data_dir`).
    if let Some(cmd) = command.map(str::trim).filter(|s| !s.is_empty())
        && let Some(cmd_dir) = Path::new(cmd)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
    {
        if let Some(repo_root) = cargo_repo_root_for_binary(cmd_dir) {
            // Development build: `<repo>/target/[<triple>/](debug|release)/body-<id>` -> `<repo>/skills`.
            if !overlaps_or_encloses_data_dir(repo_root, norm_data_dir.as_deref()) {
                push_unique_dir(&mut dirs, repo_root.join("skills"));
            }
        } else if cmd_dir.file_name().and_then(|n| n.to_str()) == Some("bin") {
            // System prefix install: `<prefix>/bin/body-<id>` -> `<prefix>/share/monoharness/plugins/<id>/skills`.
            if let Some(prefix) = cmd_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
                let norm_prefix = normalize_path_for_prefix(prefix);
                let inside_data = norm_data_dir
                    .as_deref()
                    .is_some_and(|d| norm_prefix.starts_with(d));
                if !inside_data {
                    push_unique_dir(
                        &mut dirs,
                        prefix
                            .join("share")
                            .join("monoharness")
                            .join("plugins")
                            .join(plugin_id)
                            .join("skills"),
                    );
                }
            }
        } else if !is_shared_dir_name(cmd_dir)
            && !overlaps_or_encloses_data_dir(cmd_dir, norm_data_dir.as_deref())
        {
            // Standalone plugin folder outside `data_dir`: `<plugin_dir>/body-<id>` -> `<plugin_dir>/skills`.
            push_unique_dir(&mut dirs, cmd_dir.join("skills"));
        }
    }
    dirs
}

/// Discovers plugin-bundled `skills/<slug>/SKILL.md` entries across configured plugins
/// (only enabled plugins contribute active entries).
#[must_use]
pub fn list_plugin_skills(data_dir: &Path, plugins: &[PluginConfig]) -> Vec<SkillEntry> {
    let overrides = load_plugin_skill_overrides(data_dir);
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();

    for plugin in plugins {
        if !plugin.enabled {
            continue;
        }
        let command = match &plugin.transport {
            BodyTransportConfig::Stdio { command, .. } => Some(command.as_str()),
            BodyTransportConfig::UnixSocket { .. } => None,
        };
        let dirs = plugin_skill_candidate_dirs(data_dir, &plugin.id, command);
        for dir in dirs {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for ent in entries.flatten() {
                let skill_dir = ent.path();
                if !skill_dir.is_dir() {
                    continue;
                }
                let Some(raw_slug) = skill_dir.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Ok(slug) = validate_skill_slug(raw_slug) else {
                    continue;
                };
                if !seen.insert((plugin.id.clone(), slug.clone())) {
                    continue;
                }
                let md_path = skill_dir.join(SKILL_FILENAME);
                let Ok(raw) = fs::read_to_string(&md_path) else {
                    continue;
                };
                let updated_at_ms = file_mtime_ms(&md_path);
                let mut entry = parse_skill_md_with_source(
                    &slug,
                    "global",
                    "plugin",
                    Some(&plugin.id),
                    format!("plugins/{}/skills/{slug}/{SKILL_FILENAME}", plugin.id),
                    &raw,
                    updated_at_ms,
                );
                let compound_key = format!("{}:{slug}", plugin.id);
                if let Some(&ov) = overrides
                    .get(&compound_key)
                    .or_else(|| overrides.get(&slug))
                {
                    entry.enabled = ov;
                }
                out.push(entry);
            }
        }
    }

    out.sort_by(|a, b| {
        a.plugin_id
            .cmp(&b.plugin_id)
            .then_with(|| a.slug.cmp(&b.slug))
    });
    out
}

fn parse_tags_value(v: Option<&Value>) -> Vec<String> {
    let Some(val) = v else {
        return Vec::new();
    };
    match val {
        Value::Array(arr) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Creates or updates `<data_dir>/[souls/<id>/]skills/<slug>/SKILL.md`.
pub fn upsert_custom_skill(
    data_dir: &Path,
    explicit_slug: Option<&str>,
    params: &Value,
    require_absent: bool,
    now_ms: u64,
) -> Result<SkillEntry, AdminError> {
    let raw_name = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let slug = match explicit_slug
        .or_else(|| params.get("slug").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => validate_skill_slug(s)?,
        None => {
            let name = raw_name.ok_or_else(|| {
                AdminError::invalid_params("missing string field 'name' or 'slug'")
            })?;
            derive_skill_slug(name)?
        }
    };
    let scope = normalize_scope(
        params.get("scope").and_then(Value::as_str),
        params.get("soul_id").and_then(Value::as_str),
    )?;
    let root = skills_root_for_scope(data_dir, &scope)?;
    let skill_dir = root.join(&slug);
    let md_path = skill_dir.join(SKILL_FILENAME);

    let existing = fs::read_to_string(&md_path)
        .ok()
        .map(|raw| parse_skill_md(&slug, &scope, &raw, file_mtime_ms(&md_path)));
    if require_absent && existing.is_some() {
        return Err(AdminError::invalid_params(format!(
            "skill '{slug}' already exists in scope '{scope}'"
        )));
    }
    if !require_absent
        && existing.is_none()
        && raw_name.is_none()
        && params.get("content").is_none()
    {
        return Err(AdminError::invalid_params(format!(
            "skill '{slug}' not found in scope '{scope}'"
        )));
    }

    let name = raw_name
        .map(ToOwned::to_owned)
        .or_else(|| existing.as_ref().map(|e| e.name.clone()))
        .unwrap_or_else(|| slug.clone());
    let description = params
        .get("description")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
        .or_else(|| existing.as_ref().map(|e| e.description.clone()))
        .unwrap_or_default();
    let enabled = params
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| existing.as_ref().is_none_or(|e| e.enabled));
    let tags = if params.get("tags").is_some() {
        parse_tags_value(params.get("tags"))
    } else {
        existing.as_ref().map_or_else(Vec::new, |e| e.tags.clone())
    };
    let content = params
        .get("content")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| existing.as_ref().map(|e| e.content.clone()))
        .unwrap_or_default();

    let entry = SkillEntry {
        slug: slug.clone(),
        name,
        description,
        enabled,
        scope: scope.clone(),
        source: "custom".to_owned(),
        plugin_id: None,
        tags,
        content,
        path: relative_skill_path(&scope, &slug),
        updated_at_ms: now_ms,
    };

    fs::create_dir_all(&skill_dir)
        .map_err(|e| AdminError::server(format!("failed to create skill directory: {e}")))?;
    let formatted = format_skill_md(&entry);
    fs::write(&md_path, formatted)
        .map_err(|e| AdminError::server(format!("failed to write SKILL.md: {e}")))?;
    Ok(entry)
}

/// Finds a custom skill by slug across the global scope and every per-soul scope:
/// UI toggle/delete calls may omit scope/soul_id, so update/delete must
/// resolve the skill wherever it was actually created instead of 400ing.
#[must_use]
pub fn find_custom_skill_any_scope(data_dir: &Path, slug: &str) -> Option<SkillEntry> {
    let valid_slug = validate_skill_slug(slug).ok()?;
    let mut scopes: Vec<(PathBuf, String)> = vec![(data_dir.join("skills"), "global".to_owned())];
    if let Ok(entries) = fs::read_dir(data_dir.join("souls")) {
        for ent in entries.flatten() {
            if !ent.path().is_dir() {
                continue;
            }
            let Some(sid) = ent.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            if validate_soul_id_segment(&sid).is_err() {
                continue;
            }
            scopes.push((ent.path().join("skills"), format!("soul:{sid}")));
        }
    }
    for (root, scope) in scopes {
        let md_path = root.join(&valid_slug).join(SKILL_FILENAME);
        if let Ok(raw) = fs::read_to_string(&md_path) {
            return Some(parse_skill_md(
                &valid_slug,
                &scope,
                &raw,
                file_mtime_ms(&md_path),
            ));
        }
    }
    None
}

/// Deletes `<data_dir>/[souls/<id>/]skills/<slug>`.
pub fn delete_custom_skill(
    data_dir: &Path,
    slug: &str,
    scope: Option<&str>,
    soul_id: Option<&str>,
) -> Result<(), AdminError> {
    let valid_slug = validate_skill_slug(slug)?;
    let normalized_scope = normalize_scope(scope, soul_id)?;
    let dir = skills_root_for_scope(data_dir, &normalized_scope)?.join(&valid_slug);
    if !dir.exists() {
        return Err(AdminError::invalid_params(format!(
            "skill '{valid_slug}' not found in scope '{normalized_scope}'"
        )));
    }
    fs::remove_dir_all(&dir)
        .map_err(|e| AdminError::server(format!("failed to delete skill '{valid_slug}': {e}")))
}

/// Extracts read-only learned procedure & contrastive lesson summaries from [`SkillBook`].
#[must_use]
pub fn collect_learned_skills(book: &SkillBook) -> Vec<LearnedSkillSummary> {
    let mut items = Vec::new();
    for (id, proc_rec) in &book.procedures {
        let description = if proc_rec.steps.is_empty() {
            String::new()
        } else {
            proc_rec.steps.join(" -> ")
        };
        items.push(LearnedSkillSummary {
            id: format!("proc:{id}"),
            kind: "procedure".to_owned(),
            source: "learned".to_owned(),
            title: proc_rec.name.clone(),
            description,
            steps: proc_rec.steps.clone(),
            required_cap_ids: proc_rec
                .required_cap_ids
                .iter()
                .map(|c| c.as_str().to_owned())
                .collect(),
            domain: proc_rec.domain.as_ref().map(|d| d.as_str().to_owned()),
            status: format!("{:?}", proc_rec.state).to_ascii_lowercase(),
            trial_count: proc_rec.trial_count,
            posterior_mean: proc_rec.posterior_mean(),
            created_at_ms: proc_rec.created_at_ms.as_millis(),
        });
    }
    for (id, lesson) in &book.lessons {
        if !lesson.active {
            continue;
        }
        items.push(LearnedSkillSummary {
            id: format!("lesson:{id}"),
            kind: "lesson".to_owned(),
            source: "learned".to_owned(),
            title: lesson.pattern.chars().take(72).collect(),
            description: lesson.pattern.clone(),
            steps: vec![lesson.pattern.clone()],
            required_cap_ids: Vec::new(),
            domain: lesson.domain.as_ref().map(|d| d.as_str().to_owned()),
            status: "active".to_owned(),
            trial_count: (lesson.failure_ids.len() + lesson.contrastive_success_ids.len()) as u64,
            posterior_mean: lesson.credence.expected(),
            created_at_ms: lesson.created_at_ms.as_millis(),
        });
    }
    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

/// Formats a learned skill into a `SKILL.md` payload suitable for promotion.
#[must_use]
pub fn learned_skill_to_upsert_json(learned: &LearnedSkillSummary, scope: &str) -> Value {
    let content = learned_skill_markdown(learned);
    let mut tags = vec!["promoted".to_owned(), learned.kind.clone()];
    if let Some(dom) = &learned.domain {
        tags.push(dom.clone());
    }
    serde_json::json!({
        "name": learned.title,
        "description": learned.description,
        "enabled": true,
        "scope": scope,
        "tags": tags,
        "content": content,
    })
}

fn learned_skill_markdown(learned: &LearnedSkillSummary) -> String {
    let mut body = String::new();
    let _ = writeln!(body, "# {}\n", learned.title);
    if !learned.description.trim().is_empty() && learned.description != learned.title {
        let _ = writeln!(body, "{}\n", learned.description.trim());
    }
    if !learned.steps.is_empty() {
        body.push_str("## Procedure\n\n");
        for (idx, step) in learned.steps.iter().enumerate() {
            let _ = writeln!(body, "{}. {}", idx + 1, step.trim());
        }
        body.push('\n');
    }
    if !learned.required_cap_ids.is_empty() {
        let _ = writeln!(
            body,
            "## Capabilities\n\n- {}",
            learned.required_cap_ids.join("\n- ")
        );
    }
    body
}

/// Merges enabled custom `SKILL.md` skills and enabled plugin-bundled `SKILL.md` skills
/// for `soul_id` (`custom` takes precedence over `plugin` on slug collisions).
#[must_use]
pub fn active_skills_for_soul(
    data_dir: &Path,
    plugins: &[PluginConfig],
    soul_id: &str,
) -> Vec<SkillEntry> {
    let mut merged: BTreeMap<String, SkillEntry> = BTreeMap::new();
    for item in list_plugin_skills(data_dir, plugins) {
        if item.enabled {
            merged.insert(item.slug.clone(), item);
        }
    }
    for item in list_custom_skills(data_dir, Some(soul_id)) {
        if item.enabled {
            merged.insert(item.slug.clone(), item);
        } else if item.scope != "global"
            || merged.get(&item.slug).is_some_and(|m| m.source == "custom")
        {
            merged.remove(&item.slug);
        }
    }
    merged.into_values().collect()
}

/// Resolves full `SKILL.md` / SOP content for `skill.read` across all 3 layers:
/// 1) custom `SKILL.md` (soul-scoped -> global)
/// 2) plugin-bundled `SKILL.md`
/// 3) learned `SkillBook` procedures/lessons
pub fn resolve_skill_for_read(
    data_dir: &Path,
    plugins: &[PluginConfig],
    learned: &[LearnedSkillSummary],
    raw_slug: &str,
    soul_id: Option<&str>,
) -> Result<SkillEntry, AdminError> {
    let trimmed = raw_slug.trim();
    if trimmed.is_empty() {
        return Err(AdminError::invalid_params(
            "missing string parameter 'slug'",
        ));
    }
    let normalized = trimmed.to_ascii_lowercase();
    let sid = soul_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(crate::souls::DEFAULT_SOUL_ID);

    // 1 & 2. Active custom (soul-scoped -> global) and plugin-bundled skills.
    // Sharing `active_skills_for_soul` guarantees `skill.read` and `[SKILLS]` never disagree
    // (for example, a soul-scoped disabled override also blocks reading the global/plugin copy).
    let active = active_skills_for_soul(data_dir, plugins, sid);
    let matches = |s: &SkillEntry| s.slug == normalized || s.name.eq_ignore_ascii_case(trimmed);
    if let Some(entry) = active
        .iter()
        .find(|s| s.source == "custom" && s.scope != "global" && matches(s))
        .or_else(|| active.iter().find(|s| s.source == "custom" && matches(s)))
        .or_else(|| active.iter().find(|s| matches(s)))
    {
        return Ok(entry.clone());
    }

    // 3. Learned `SkillBook` entries.
    let proc_key = format!("proc:{normalized}");
    let lesson_key = format!("lesson:{normalized}");
    if let Some(item) = learned.iter().find(|l| {
        l.id.eq_ignore_ascii_case(trimmed)
            || l.id.eq_ignore_ascii_case(&proc_key)
            || l.id.eq_ignore_ascii_case(&lesson_key)
            || derive_skill_slug(&l.title).is_ok_and(|s| s == normalized)
    }) {
        return Ok(SkillEntry {
            slug: derive_skill_slug(&item.title).unwrap_or_else(|_| item.id.clone()),
            name: item.title.clone(),
            description: item.description.clone(),
            enabled: true,
            scope: "global".to_owned(),
            source: "learned".to_owned(),
            plugin_id: None,
            tags: item
                .domain
                .as_ref()
                .map(|d| vec![item.kind.clone(), d.clone()])
                .unwrap_or_else(|| vec![item.kind.clone()]),
            content: learned_skill_markdown(item),
            path: format!("skill_book/{}", item.id),
            updated_at_ms: item.created_at_ms,
        });
    }

    Err(AdminError::invalid_params(format!(
        "skill '{trimmed}' not found or disabled"
    )))
}

/// Renders ONLY the compact 1-line enabled skills index for progressive disclosure via `skill.read`.
/// Never dumps full `SKILL.md` bodies into every turn's context.
#[must_use]
pub fn load_active_skills_index_prompt(
    data_dir: &Path,
    plugins: &[PluginConfig],
    soul_id: &str,
) -> Option<String> {
    let active = active_skills_for_soul(data_dir, plugins, soul_id);
    if active.is_empty() {
        return None;
    }

    let mut out = String::from(
        "[SKILLS]\nBefore performing a task that matches any listed skill below, call skill.read({\"slug\": \"<slug>\"}) first to load the full SOP:\n",
    );
    let mut count = 0usize;
    for skill in active {
        if count >= MAX_ACTIVE_SKILLS_INDEX_COUNT {
            break;
        }
        let origin_tag = match skill.plugin_id.as_deref() {
            Some(pid) if skill.source == "plugin" => format!("plugin:{pid}"),
            _ => skill.source.clone(),
        };
        let desc = if skill.description.trim().is_empty() {
            skill.name.trim()
        } else {
            skill.description.trim()
        };
        let clean_desc: String = desc
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(180)
            .collect();
        let line = format!("- {} [{}]: {}\n", skill.slug, origin_tag, clean_desc);
        if out.len() + line.len() > MAX_ACTIVE_SKILLS_INDEX_BYTES {
            break;
        }
        out.push_str(&line);
        count += 1;
    }
    (count > 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_core::consolidation::RegisterProcedureParams;
    use monoharness_protocol::{
        Audience, CapabilityId, CapabilitySchemaHash, EventId, Taint, Time,
    };

    #[test]
    fn custom_skill_crud_and_slug_validation() {
        let dir = tempfile::tempdir().unwrap();
        assert!(validate_skill_slug("../escape").is_err());

        let created = upsert_custom_skill(
            dir.path(),
            None,
            &serde_json::json!({
                "name": "Quarterly Financial Audit",
                "description": "Use when reviewing quarterly CSV/XLSX statements.",
                "tags": ["finance", "audit"],
                "content": "# Audit Steps\n\n1. Verify totals."
            }),
            true,
            1000,
        )
        .expect("create custom skill");
        assert_eq!(created.slug, "quarterly-financial-audit");
        assert_eq!(created.source, "custom");
        assert!(
            dir.path()
                .join("skills/quarterly-financial-audit/SKILL.md")
                .exists()
        );

        let listed = list_custom_skills(dir.path(), None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].tags, vec!["finance", "audit"]);

        let updated = upsert_custom_skill(
            dir.path(),
            Some("quarterly-financial-audit"),
            &serde_json::json!({ "enabled": false }),
            false,
            2000,
        )
        .expect("toggle disabled");
        assert!(!updated.enabled);
        assert!(updated.content.contains("Verify totals."));

        delete_custom_skill(dir.path(), "quarterly-financial-audit", None, None).expect("delete");
        assert!(list_custom_skills(dir.path(), None).is_empty());
    }

    #[test]
    fn plugin_bundled_skills_toggle_and_progressive_index_plus_three_layer_read() {
        let dir = tempfile::tempdir().unwrap();
        let ws_skills_dir = dir.path().join("plugins/office/skills/docx");
        fs::create_dir_all(&ws_skills_dir).unwrap();
        fs::write(
            ws_skills_dir.join("SKILL.md"),
            "---\nname: \"Word Documents\"\ndescription: \"When creating or editing .docx reports.\"\nenabled: true\n---\n\n# Secret Full SOP Body\n\nDo step 1 and step 2.\n",
        )
        .unwrap();

        let plugins = vec![PluginConfig {
            id: "office".to_owned(),
            display_name: Some("Workspace".to_owned()),
            enabled: true,
            kind: crate::config::PluginKind::Capability,
            transport: BodyTransportConfig::Stdio {
                command: "body-office".to_owned(),
                args: Vec::new(),
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        }];

        // 1. Compact prompt index ONLY: must NOT leak full SOP body!
        let idx =
            load_active_skills_index_prompt(dir.path(), &plugins, "soul").expect("index rendered");
        assert!(idx.contains("skill.read({\"slug\": \"<slug>\"})"));
        assert!(idx.contains("- docx [plugin:office]: When creating or editing .docx reports."));
        assert!(
            !idx.contains("Secret Full SOP Body"),
            "compact index must not dump full SOP body into every wake: {idx}"
        );

        // 2. Toggle plugin skill off without mutating plugin file.
        set_plugin_skill_enabled(dir.path(), Some("office"), "docx", false).unwrap();
        assert!(load_active_skills_index_prompt(dir.path(), &plugins, "soul").is_none());
        set_plugin_skill_enabled(dir.path(), Some("office"), "docx", true).unwrap();

        // 3. Resolve across plugin + learned SkillBook layers via skill.read.
        let mut book = SkillBook::new();
        book.register_consolidated_procedure(
            RegisterProcedureParams {
                procedure_id: Some(EventId::new(7)),
                name: "Deploy Check".to_owned(),
                steps: vec!["Run tests".to_owned(), "Check health".to_owned()],
                required_cap_ids: vec![CapabilityId::new("office.run")],
                capability_schema_hash: CapabilitySchemaHash::new("h"),
                audience: Audience::default(),
                domain: None,
                taint: Taint::Trusted,
                now_ms: Time::from_millis(1234),
            },
            &BTreeMap::new(),
        );
        let learned = collect_learned_skills(&book);

        let plugin_loaded =
            resolve_skill_for_read(dir.path(), &plugins, &learned, "docx", Some("soul"))
                .expect("resolve plugin skill");
        assert_eq!(plugin_loaded.source, "plugin");
        assert!(plugin_loaded.content.contains("Secret Full SOP Body"));

        let learned_loaded =
            resolve_skill_for_read(dir.path(), &plugins, &learned, "deploy-check", Some("soul"))
                .expect("resolve learned skill");
        assert_eq!(learned_loaded.source, "learned");
        assert!(learned_loaded.content.contains("Run tests"));
    }

    #[test]
    fn a_skill_of_one_assistant_is_kept_for_the_one_that_is_named() {
        let scope = |raw, soul| normalize_scope(raw, soul).expect("a scope");
        assert_eq!(scope(Some("soul"), Some("mia")), "soul:mia");
        assert_eq!(scope(Some("soul"), None), "soul:soul");
        assert_eq!(scope(Some("soul:budi"), Some("mia")), "soul:budi");
        assert_eq!(scope(Some("global"), Some("mia")), "global");
        assert_eq!(scope(None, Some("mia")), "soul:mia");
    }

    fn test_plugin(id: &str, command: &str) -> PluginConfig {
        PluginConfig {
            id: id.to_owned(),
            display_name: Some(id.to_owned()),
            enabled: true,
            kind: crate::config::PluginKind::Capability,
            transport: BodyTransportConfig::Stdio {
                command: command.to_owned(),
                args: Vec::new(),
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        }
    }

    fn write_skill(dir: &Path, slug: &str, name: &str, enabled: bool, body: &str) {
        let skill_dir = dir.join(slug);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!(
                "---\nname: \"{name}\"\ndescription: \"{name} desc\"\nenabled: {enabled}\n---\n\n{body}\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn plugin_skills_never_read_owner_plugins_root_or_other_soul_skills() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        // Owner global skills (one ON, one OFF).
        write_skill(
            &data_dir.join("skills"),
            "owner-on",
            "Owner On",
            true,
            "owner on body",
        );
        write_skill(
            &data_dir.join("skills"),
            "owner-off",
            "Owner Off",
            false,
            "owner off body",
        );
        // Even if skills_state.json had an enabled override for the owner's disabled slug under
        // telegram, it must never resurrect the owner's disabled skill because telegram cannot
        // discover `<data>/skills` in the first place.
        set_plugin_skill_enabled(&data_dir, Some("telegram"), "owner-off", true).unwrap();
        // Folder directly under `<data>/plugins/skills` (not owned by any plugin).
        write_skill(
            &data_dir.join("plugins/skills"),
            "shared-plugins-dir",
            "Shared Plugins Dir",
            true,
            "not a plugin skill",
        );
        // One assistant's private skill.
        write_skill(
            &data_dir.join("souls/mia/skills"),
            "mia-secret",
            "Mia Secret",
            true,
            "mia only",
        );
        // Legitimate plugin skill inside `<data>/plugins/telegram/skills`.
        write_skill(
            &data_dir.join("plugins/telegram/skills"),
            "tg-real",
            "TG Real",
            true,
            "real telegram skill",
        );
        // Parent of data_dir skill (ancestor 4).
        write_skill(
            &root.path().join("skills"),
            "above-data",
            "Above Data",
            true,
            "above",
        );
        // Plugin binary inside a soul folder and catalog binary inside `<data>/plugins/telegram/`.
        let soul_cmd = data_dir.join("souls/mia/bin/body-helper");
        fs::create_dir_all(soul_cmd.parent().unwrap()).unwrap();
        let tg_cmd = data_dir.join("plugins/telegram/body-telegram");
        fs::create_dir_all(tg_cmd.parent().unwrap()).unwrap();
        // Bare binary name on PATH must not resolve relative `./skills`.
        let plugins = vec![
            test_plugin("telegram", &tg_cmd.to_string_lossy()),
            test_plugin("helper", &soul_cmd.to_string_lossy()),
            test_plugin("bare", "body-bare"),
        ];

        let tg_dirs =
            plugin_skill_candidate_dirs(&data_dir, "telegram", Some(&tg_cmd.to_string_lossy()));
        assert!(!tg_dirs.contains(&data_dir.join("skills")));
        assert!(!tg_dirs.contains(&data_dir.join("plugins/skills")));
        assert!(!tg_dirs.contains(&root.path().join("skills")));
        if let Ok(cwd) = std::env::current_dir() {
            assert!(!tg_dirs.contains(&cwd.join("telegram/skills")));
            assert!(!tg_dirs.contains(&cwd.join("mono-telegram/skills")));
            if let Some(parent) = cwd.parent() {
                assert!(!tg_dirs.contains(&parent.join("telegram/skills")));
                assert!(!tg_dirs.contains(&parent.join("mono-telegram/skills")));
            }
        }

        let plugin_skills = list_plugin_skills(&data_dir, &plugins);
        let slugs: Vec<(&str, &str)> = plugin_skills
            .iter()
            .map(|s| (s.plugin_id.as_deref().unwrap_or(""), s.slug.as_str()))
            .collect();
        assert_eq!(
            slugs,
            vec![("telegram", "tg-real")],
            "list_plugin_skills must only return plugin-owned skills, got: {slugs:?}"
        );

        let budi_active: Vec<String> = active_skills_for_soul(&data_dir, &plugins, "budi")
            .into_iter()
            .map(|s| s.slug)
            .collect();
        assert!(budi_active.contains(&"owner-on".to_owned()));
        assert!(budi_active.contains(&"tg-real".to_owned()));
        assert!(
            !budi_active.contains(&"owner-off".to_owned()),
            "disabled global custom skill leaked as active: {budi_active:?}"
        );
        assert!(
            !budi_active.contains(&"mia-secret".to_owned()),
            "mia private skill leaked to budi: {budi_active:?}"
        );
        assert!(
            resolve_skill_for_read(&data_dir, &plugins, &[], "owner-off", Some("budi")).is_err(),
            "disabled global custom skill must not be readable"
        );
        assert!(
            resolve_skill_for_read(&data_dir, &plugins, &[], "mia-secret", Some("budi")).is_err(),
            "mia private skill must not be readable by budi"
        );
    }

    #[test]
    fn customized_plugin_skill_falls_back_when_global_copy_is_off_and_soul_disable_blocks_read() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            &dir.path().join("plugins/office/skills"),
            "docx",
            "Word Documents",
            true,
            "plugin original body",
        );
        // Customize makes a global copy with the same slug; while ON it overrides the plugin original.
        write_skill(
            &dir.path().join("skills"),
            "docx",
            "Word Documents",
            true,
            "custom active body",
        );
        let plugins = vec![test_plugin("office", "body-office")];

        let active_on = active_skills_for_soul(dir.path(), &plugins, "soul");
        let docx_on = active_on
            .iter()
            .find(|s| s.slug == "docx")
            .expect("docx active");
        assert_eq!(docx_on.source, "custom");
        let read_on = resolve_skill_for_read(dir.path(), &plugins, &[], "docx", Some("soul"))
            .expect("read custom docx");
        assert_eq!(read_on.source, "custom");
        assert!(read_on.content.contains("custom active body"));

        // Switching the custom global copy OFF leaves the plugin's own toggle ON, so the
        // plugin's original becomes active again (matching Settings copy: "makes a copy of your own").
        write_skill(
            &dir.path().join("skills"),
            "docx",
            "Word Documents",
            false,
            "custom disabled body",
        );
        let active_off = active_skills_for_soul(dir.path(), &plugins, "soul");
        let docx_off = active_off
            .iter()
            .find(|s| s.slug == "docx")
            .expect("plugin original active");
        assert_eq!(docx_off.source, "plugin");
        let read_off = resolve_skill_for_read(dir.path(), &plugins, &[], "docx", Some("soul"))
            .expect("read plugin original");
        assert_eq!(read_off.source, "plugin");

        // A per-soul disabled override explicitly disables the skill for that soul in both index and read.
        write_skill(
            &dir.path().join("souls/mia/skills"),
            "docx",
            "Word Documents",
            false,
            "disabled for mia",
        );
        assert!(
            active_skills_for_soul(dir.path(), &plugins, "mia")
                .iter()
                .all(|s| s.slug != "docx"),
            "per-soul disabled override must remove plugin skill for mia"
        );
        assert!(
            resolve_skill_for_read(dir.path(), &plugins, &[], "docx", Some("mia")).is_err(),
            "per-soul disabled override must block skill.read for mia"
        );
    }

    #[test]
    fn dev_target_and_prefix_plugin_layouts_still_discover_skills() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        // Dev repo: `<repo>/target/debug/body-devplug` -> `<repo>/skills`
        let dev_repo = root.path().join("mono-devplug");
        write_skill(
            &dev_repo.join("skills"),
            "dev-sop",
            "Dev SOP",
            true,
            "dev body",
        );
        let dev_cmd = dev_repo.join("target/debug/body-devplug");
        fs::create_dir_all(dev_cmd.parent().unwrap()).unwrap();

        // Cross-target dev repo: `<repo>/target/x86_64-unknown-linux-gnu/release/body-xplug` -> `<repo>/skills`
        let cross_repo = root.path().join("mono-xplug");
        write_skill(
            &cross_repo.join("skills"),
            "cross-sop",
            "Cross SOP",
            true,
            "cross body",
        );
        let cross_cmd = cross_repo.join("target/x86_64-unknown-linux-gnu/release/body-xplug");
        fs::create_dir_all(cross_cmd.parent().unwrap()).unwrap();

        // System prefix: `<prefix>/bin/body-sysplug` -> `<prefix>/share/monoharness/plugins/sysplug/skills`
        let prefix = root.path().join("usr-local");
        write_skill(
            &prefix.join("share/monoharness/plugins/sysplug/skills"),
            "sys-sop",
            "Sys SOP",
            true,
            "sys body",
        );
        // Unrelated `<prefix>/skills` must NOT be picked up for `<prefix>/bin/body-sysplug`.
        write_skill(
            &prefix.join("skills"),
            "prefix-unrelated",
            "Unrelated",
            true,
            "nope",
        );
        let sys_cmd = prefix.join("bin/body-sysplug");
        fs::create_dir_all(sys_cmd.parent().unwrap()).unwrap();

        // Custom standalone dir: `<custom>/body-solo` -> `<custom>/skills`
        let solo_dir = root.path().join("solo-plugin");
        write_skill(
            &solo_dir.join("skills"),
            "solo-sop",
            "Solo SOP",
            true,
            "solo body",
        );
        let solo_cmd = solo_dir.join("body-solo");

        // Owner skill inside data_dir (must never leak into any plugin above).
        write_skill(
            &data_dir.join("skills"),
            "owner-only",
            "Owner Only",
            true,
            "owner",
        );

        let plugins = vec![
            test_plugin("devplug", &dev_cmd.to_string_lossy()),
            test_plugin("xplug", &cross_cmd.to_string_lossy()),
            test_plugin("sysplug", &sys_cmd.to_string_lossy()),
            test_plugin("solo", &solo_cmd.to_string_lossy()),
        ];

        let found_pairs: Vec<(String, String)> = list_plugin_skills(&data_dir, &plugins)
            .into_iter()
            .map(|s| (s.plugin_id.unwrap_or_default(), s.slug))
            .collect();
        assert_eq!(
            found_pairs,
            vec![
                ("devplug".to_owned(), "dev-sop".to_owned()),
                ("solo".to_owned(), "solo-sop".to_owned()),
                ("sysplug".to_owned(), "sys-sop".to_owned()),
                ("xplug".to_owned(), "cross-sop".to_owned()),
            ]
        );
    }
}
