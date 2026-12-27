use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use monoharness_gateway::marketplace::{
    GithubInstallRequest, install_from_github_release, load_catalog_from_url,
    resolve_localized_text,
};
use monoharness_gateway::{
    BodyTransportConfig, ConfigError, GatewayConfig, GitHubRepoSpec, InstallProvenance,
    PluginCatalogEntry, PluginConfig, PluginKind, load_plugin_env_secrets,
    looks_like_github_target, parse_github_repo_spec, plugin_key_names, update_config_with_backup,
    write_default_config,
};
use serde::Serialize;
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
    repo: String,
    kind: &'static str,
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
        .map(|cfg| cfg.effective_plugins())
        .unwrap_or_default();
    let configured: Vec<ConfiguredPluginSummary> = configured_raw
        .iter()
        .map(plugin_config_to_summary)
        .collect();

    let catalog_url = cfg_opt
        .as_ref()
        .map(|cfg| cfg.plugin_catalog_url.clone())
        .unwrap_or_default();
    let catalog: Vec<CatalogPluginSummary> = load_catalog_from_url(&catalog_url, &paths.data_dir)
        .map(|loaded| {
            let locale = cfg_opt.as_ref().map(|c| c.soul.language.as_str());
            loaded
                .catalog
                .entries
                .into_iter()
                .map(|entry| {
                    let installed = configured.iter().any(|c| c.id == entry.id);
                    CatalogPluginSummary {
                        display_name: resolve_localized_text(&entry.display_name, locale),
                        id: entry.id,
                        repo: entry.repo,
                        kind: entry.kind.as_str(),
                        installed,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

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

    writeln!(out, "catalog ({}):", catalog.len()).map_err(|e| e.to_string())?;
    for item in &catalog {
        let status = if item.installed {
            "installed"
        } else {
            "available"
        };
        writeln!(
            out,
            "  - {} ({}) kind={} repo={} status={}",
            item.id, item.display_name, item.kind, item.repo, status
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

struct ResolvedPluginDefaults {
    kind: PluginKind,
    args: Vec<String>,
    deps: Vec<String>,
    opt_deps: Vec<String>,
}

fn resolve_plugin_defaults(
    parsed_kind: Option<PluginKind>,
    args: &[String],
    deps: &[String],
    opt_deps: &[String],
) -> ResolvedPluginDefaults {
    ResolvedPluginDefaults {
        kind: parsed_kind.unwrap_or(PluginKind::Capability),
        args: args.to_vec(),
        deps: deps.to_vec(),
        opt_deps: opt_deps.to_vec(),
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
        no_download,
        repo,
        id: id_override,
        bin: bin_override,
        allow_unverified,
    } = opts;
    if command.is_some() && socket.is_some() {
        return Err("cannot specify both --command and --socket".to_owned());
    }
    if no_download && repo.is_some() {
        return Err("cannot combine --no-download and --repo".to_owned());
    }
    if allow_unverified && no_download {
        return Err("cannot combine --allow-unverified and --no-download".to_owned());
    }
    if repo.is_some() && !names.is_empty() {
        return Err("pass either positional plugin target(s) or --repo, not both".to_owned());
    }
    if repo.is_none() && names.is_empty() {
        return Err("provide at least one plugin id or --repo <owner/repo>".to_owned());
    }
    if let Some(id) = id_override.as_deref()
        && crate::common::is_builtin_extension(id)
    {
        return Err(format!(
            "'{id}' is built into MonoHarness and cannot be replaced by an installed plugin"
        ));
    }
    for target in &names {
        let candidate = target.rsplit('/').next().unwrap_or(target);
        let trimmed = candidate.strip_prefix("mono-").unwrap_or(candidate);
        if crate::common::is_builtin_extension(target)
            || crate::common::is_builtin_extension(trimmed)
        {
            return Err(format!(
                "'{trimmed}' is built into MonoHarness and cannot be replaced by an installed plugin"
            ));
        }
    }
    if names.len() > 1
        && (command.is_some()
            || socket.is_some()
            || version.is_some()
            || id_override.is_some()
            || bin_override.is_some()
            || allow_unverified)
    {
        return Err(
            "--command, --socket, --version, --id, --bin, and --allow-unverified can only be used with a single plugin"
                .to_owned(),
        );
    }

    let validated_version = version.as_deref().map(validate_version_tag).transpose()?;
    let validated_bin = bin_override
        .as_deref()
        .map(validate_binary_name)
        .transpose()?;
    let validated_id_override = id_override.as_deref().map(validate_plugin_id).transpose()?;

    let parsed_kind = match kind {
        Some(raw) => Some(PluginKind::parse(&raw).ok_or_else(|| {
            format!("invalid --kind '{raw}' (expected 'adapter' or 'capability')")
        })?),
        None => None,
    };

    let (cfg_opt, paths) = load_paths(config_path)?;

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
        let resolved = resolve_plugin_defaults(parsed_kind, &args, &deps, &opt_deps);

        let outcome = install_from_github_release(
            &GithubInstallRequest {
                plugin_id: &id,
                repo: &repo_spec,
                version: validated_version.as_deref(),
                explicit_bin: validated_bin.as_deref(),
                allow_unverified,
                json_mode,
            },
            Some(err),
        )?;

        installs.push(PendingInstall {
            spec: PluginConfig {
                id,
                display_name: None,
                enabled: true,
                kind: parsed_kind.or(outcome.kind).unwrap_or(resolved.kind),
                transport: BodyTransportConfig::Stdio {
                    command: outcome.installed_path.display().to_string(),
                    args: resolved.args,
                },
                dependencies: resolved.deps,
                optional_dependencies: resolved.opt_deps,
                sandbox: false,
                managed: false,
                runtime_managed_lifecycle: false,
                builtin: false,
            },
            provenance: outcome.provenance,
            integrity: outcome.integrity,
            repo: Some(outcome.repo_slug),
            version: Some(outcome.resolved_version),
        });
    } else {
        let catalog_url = cfg_opt
            .as_ref()
            .map(|c| c.plugin_catalog_url.clone())
            .unwrap_or_default();
        for raw_name in names {
            let id = match validated_id_override {
                Some(ref ov) => ov.clone(),
                None => validate_plugin_id(&raw_name)?,
            };
            let resolved = resolve_plugin_defaults(parsed_kind, &args, &deps, &opt_deps);
            let (transport, provenance, integrity, repo_used, version_used, entry_kind) =
                if let Some(sock) = &socket {
                    (
                        BodyTransportConfig::UnixSocket { path: sock.clone() },
                        InstallProvenance::Local,
                        "local",
                        None,
                        None,
                        resolved.kind,
                    )
                } else if let Some(cmd) = &command {
                    let trimmed = cmd.trim();
                    if trimmed.is_empty() {
                        return Err("--command must not be empty".to_owned());
                    }
                    (
                        BodyTransportConfig::Stdio {
                            command: trimmed.to_owned(),
                            args: resolved.args,
                        },
                        InstallProvenance::Local,
                        "local",
                        None,
                        None,
                        resolved.kind,
                    )
                } else {
                    if no_download {
                        return Err(format!(
                            "--no-download requires --command <path> or --socket <path> for plugin '{id}'"
                        ));
                    }
                    let loaded = load_catalog_from_url(&catalog_url, &paths.data_dir)
                        .map_err(|e| e.to_string())?;
                    let entry = loaded.catalog.find_entry(&id).ok_or_else(|| {
                        format!(
                            "plugin '{id}' is not in the configured catalog; pass --repo <owner/repo>, --command <path>, or --socket <path>"
                        )
                    })?;
                    let repo_spec = parse_github_repo_spec(&entry.repo)?;
                    let outcome = install_from_github_release(
                        &GithubInstallRequest {
                            plugin_id: &id,
                            repo: &repo_spec,
                            version: validated_version.as_deref(),
                            explicit_bin: validated_bin.as_deref(),
                            allow_unverified,
                            json_mode,
                        },
                        Some(err),
                    )?;
                    (
                        BodyTransportConfig::Stdio {
                            command: outcome.installed_path.display().to_string(),
                            args: resolved.args,
                        },
                        outcome.provenance,
                        outcome.integrity,
                        Some(outcome.repo_slug),
                        Some(outcome.resolved_version),
                        parsed_kind.or(outcome.kind).unwrap_or(entry.kind),
                    )
                };

            installs.push(PendingInstall {
                spec: PluginConfig {
                    id,
                    display_name: None,
                    enabled: true,
                    kind: entry_kind,
                    transport,
                    dependencies: resolved.deps,
                    optional_dependencies: resolved.opt_deps,
                    sandbox: false,
                    managed: false,
                    runtime_managed_lifecycle: false,
                    builtin: false,
                },
                provenance,
                integrity,
                repo: repo_used,
                version: version_used,
            });
        }
    }

    if !paths.config_path.exists() {
        write_default_config(&paths.config_path, &GatewayConfig::for_new_installation())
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

fn format_catalog_entry(entry: &PluginCatalogEntry, locale: Option<&str>) -> String {
    let name = resolve_localized_text(&entry.display_name, locale);
    let summary = resolve_localized_text(&entry.summary, locale);
    format!(
        "{name} ({id})\n    {summary}\n    repo={repo} kind={kind}",
        id = entry.id,
        repo = entry.repo,
        kind = entry.kind.as_str(),
    )
}

fn cmd_plugin_catalog(
    config_path: Option<&Path>,
    json_mode: bool,
    locale: Option<String>,
    id: Option<String>,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let (cfg_opt, paths) = load_paths(config_path)?;
    let catalog_url = cfg_opt
        .as_ref()
        .map(|c| c.plugin_catalog_url.clone())
        .unwrap_or_default();
    let loaded = load_catalog_from_url(&catalog_url, &paths.data_dir).map_err(|e| e.to_string())?;
    let default_locale = cfg_opt.as_ref().map(|c| c.soul.language.as_str());
    let requested_locale = locale.as_deref().or(default_locale);

    if let Some(raw_id) = id {
        let entry_id = validate_plugin_id(&raw_id)?;
        let entry = loaded
            .catalog
            .find_entry(&entry_id)
            .ok_or_else(|| format!("unknown catalog entry '{entry_id}'"))?;
        if json_mode {
            write_json_pretty(
                out,
                &json!({
                    "schema_version": loaded.catalog.schema_version,
                    "catalog_url": loaded.url,
                    "source": loaded.source,
                    "stale": loaded.stale,
                    "entry": entry.to_query_value(requested_locale),
                }),
            )?;
            return Ok(0);
        }
        writeln!(out, "  - {}", format_catalog_entry(entry, requested_locale))
            .map_err(|e| e.to_string())?;
        return Ok(0);
    }

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "schema_version": loaded.catalog.schema_version,
                "catalog_url": loaded.url,
                "source": loaded.source,
                "stale": loaded.stale,
                "message": loaded.message,
                "error": loaded.error,
                "entries": loaded
                    .catalog
                    .entries
                    .iter()
                    .map(|e| e.to_query_value(requested_locale))
                    .collect::<Vec<_>>(),
            }),
        )?;
        return Ok(0);
    }

    if let Some(msg) = &loaded.message {
        writeln!(out, "{msg}").map_err(|e| e.to_string())?;
    }
    writeln!(
        out,
        "plugin catalog schema_version={} source={} stale={} entries={}",
        loaded.catalog.schema_version,
        loaded.source,
        loaded.stale,
        loaded.catalog.entries.len()
    )
    .map_err(|e| e.to_string())?;
    for entry in &loaded.catalog.entries {
        writeln!(out, "  - {}", format_catalog_entry(entry, requested_locale))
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
        PluginSubcommand::Catalog { id, locale } => {
            cmd_plugin_catalog(config_path, json_mode, locale, id, out)
        }
        PluginSubcommand::Install(opts) => {
            cmd_plugin_install(config_path, json_mode, *opts, out, err)
        }
        PluginSubcommand::Enable { id } => {
            cmd_plugin_set_enabled(config_path, json_mode, id, true, out)
        }
        PluginSubcommand::Disable { id } => {
            if crate::common::is_builtin_extension(&id) {
                return Err(format!(
                    "'{id}' is built into MonoHarness and cannot be disabled"
                ));
            }
            cmd_plugin_set_enabled(config_path, json_mode, id, false, out)
        }
        PluginSubcommand::Remove { id } => {
            if crate::common::is_builtin_extension(&id) {
                return Err(format!(
                    "'{id}' is built into MonoHarness and cannot be removed"
                ));
            }
            cmd_plugin_remove(config_path, json_mode, id, out)
        }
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

    let key_names;
    let binary = if let Some(plugin) = configured_plugin {
        key_names = plugin_key_names(&paths.data_dir, &plugin);
        match plugin.transport {
            BodyTransportConfig::Stdio { command, .. } => command,
            BodyTransportConfig::UnixSocket { path } => {
                return Err(format!(
                    "plugin '{plugin_id}' uses unix_socket ({}) and has no CLI binary for pairing",
                    path.display()
                ));
            }
        }
    } else {
        return Err(format!(
            "plugin '{plugin_id}' is not configured in monoharness.toml (install it first)"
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
    for (key, secret) in plugin_env
        .iter()
        .filter(|(key, _)| key_names.contains(*key))
    {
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
