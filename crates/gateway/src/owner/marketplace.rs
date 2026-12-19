//! The plugin marketplace: catalog, plugin info and installs.
use super::*;

impl GatewayOwner {
    /// `marketplace.catalog`: versioned official catalog (`entries` preserved) plus
    /// `online_plugins` covering all release-backed built-in presets (`telegram`, `whatsapp`,
    /// `workspace`, `web-search`, `mcp-bridge`) with local install/config status.
    pub fn marketplace_catalog(&self) -> Result<Value, AdminError> {
        let catalog = crate::marketplace::official_catalog()
            .map_err(|e| AdminError::server(e.to_string()))?;
        let mut out = catalog.to_query_value();
        let install_root = crate::marketplace::plugin_install_root();
        let cfg = self.config_snapshot();
        let online_plugins: Vec<Value> = crate::plugin_presets::all_plugin_presets()
            .into_iter()
            .filter_map(|p| {
                let repo = crate::marketplace::official_release_repo(&p.id)?;
                let discovered = installed_or_builtin_binary(&install_root, &p);
                let configured = cfg.plugins.iter().any(|cp| cp.id == p.id);
                let enabled = cfg.plugins.iter().any(|cp| cp.id == p.id && cp.enabled);
                let icon_svg = self
                    .plugin_visual_metadata(&p.id, &[])
                    .icon_svg
                    .or_else(|| {
                        crate::marketplace::official_plugin_icon_svg(&p.id).map(ToOwned::to_owned)
                    });
                Some(json!({
                    "id": p.id,
                    "display_name": p.display_name,
                    "description": p.description,
                    "kind": p.kind.as_str(),
                    "tier": p.tier.as_str(),
                    "binary": p.binary,
                    "icon_svg": icon_svg,
                    "release_repo": repo,
                    "secrets": p.secret_hints,
                    "pairing_required": p.needs_pairing,
                    "installed": discovered.is_some(),
                    "installed_path": discovered.map(|d| d.display().to_string()),
                    "configured": configured,
                    "enabled": enabled,
                }))
            })
            .collect();
        if let Value::Object(ref mut map) = out {
            map.insert("online_plugins".to_owned(), Value::Array(online_plugins));
        }
        Ok(out)
    }

    /// `marketplace.info`: one official catalog entry (or release-backed official preset)
    /// by canonical id, with optional `locale` resolving beginner-friendly public copy.
    pub fn marketplace_info(&self, id: &str, locale: Option<&str>) -> Result<Value, AdminError> {
        let catalog = crate::marketplace::official_catalog()
            .map_err(|e| AdminError::server(e.to_string()))?;
        match catalog.info_query_value_for_locale(id, locale) {
            Ok(v) => Ok(v),
            Err(crate::marketplace::MarketplaceError::UnknownPlugin(_)) => {
                let (Some(preset), Some(repo)) = (
                    crate::plugin_presets::find_plugin_preset(id),
                    crate::marketplace::official_release_repo(id),
                ) else {
                    return Err(AdminError::invalid_params(format!(
                        "unknown marketplace plugin '{id}'"
                    )));
                };
                let install_root = crate::marketplace::plugin_install_root();
                let discovered = installed_or_builtin_binary(&install_root, &preset);
                let cfg = self.config_snapshot();
                let configured = cfg.plugins.iter().any(|cp| cp.id == preset.id);
                Ok(json!({
                    "schema_version": catalog.schema_version,
                    "catalog_version": catalog.catalog_version,
                    "publisher": catalog.publisher,
                    "entry": {
                        "id": preset.id,
                        "display_name": preset.display_name,
                        "description": preset.description,
                        "kind": preset.kind.as_str(),
                        "tier": preset.tier.as_str(),
                        "binary": preset.binary,
                        "release_repo": repo,
                        "requested_access": {
                            "secrets": preset.secret_hints,
                            "pairing_required": preset.needs_pairing,
                        },
                        "installed": discovered.is_some(),
                        "installed_path": discovered.map(|d| d.display().to_string()),
                        "configured": configured,
                    },
                    "resolved_copy": {
                        "display_name": preset.display_name,
                        "summary": preset.description,
                        "description": preset.description,
                    }
                }))
            }
            Err(e) => Err(AdminError::server(e.to_string())),
        }
    }

    /// Registers a pre-installed/on-disk plugin binary into `[plugins.<id>]`
    /// without overwriting or evicting any existing configured plugins.
    pub async fn register_local_plugin_install(
        &self,
        target: &str,
        command_path: &std::path::Path,
        explicit_enabled: Option<bool>,
    ) -> Result<Value, AdminError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(AdminError::invalid_params("missing string param 'id'"));
        }
        let preset_opt = crate::plugin_presets::find_plugin_preset(trimmed);
        let (enabled, report) = self
            .apply_installed_plugin_registration(
                trimmed,
                command_path,
                preset_opt.as_ref(),
                explicit_enabled,
            )
            .await?;
        Ok(json!({
            "ok": true,
            "id": trimmed,
            "plugin_id": trimmed,
            "installed": true,
            "preinstalled": true,
            "command": command_path.display().to_string(),
            "enabled": enabled,
            "reloaded": report,
        }))
    }

    async fn apply_installed_plugin_registration(
        &self,
        plugin_id: &str,
        command_path: &std::path::Path,
        preset_opt: Option<&crate::plugin_presets::PluginPreset>,
        explicit_enabled: Option<bool>,
    ) -> Result<(bool, ReloadReport), AdminError> {
        let kind = preset_opt.map(|p| p.kind.as_str()).unwrap_or("capability");
        let args = preset_opt
            .map(|p| p.default_args.clone())
            .unwrap_or_default();
        let deps = preset_opt
            .map(|p| p.dependencies.clone())
            .unwrap_or_default();
        let opt_deps = preset_opt
            .map(|p| p.optional_dependencies.clone())
            .unwrap_or_default();
        let needs_setup = preset_opt.is_some_and(|p| p.needs_pairing || !p.secret_hints.is_empty());
        let existing_enabled = self
            .config_snapshot()
            .plugins
            .into_iter()
            .find(|p| p.id == plugin_id)
            .map(|p| p.enabled);
        let enabled = explicit_enabled
            .or(existing_enabled)
            .unwrap_or(!needs_setup);

        let mut plugin_entry = json!({
            "kind": kind,
            "transport": "stdio",
            "command": command_path.display().to_string(),
            "args": args,
            "enabled": enabled,
        });
        if !deps.is_empty() {
            plugin_entry["dependencies"] = json!(deps);
        }
        if !opt_deps.is_empty() {
            plugin_entry["optional_dependencies"] = json!(opt_deps);
        }
        let mut plugins_patch = serde_json::Map::new();
        plugins_patch.insert(plugin_id.to_owned(), plugin_entry);
        let patch = json!({ "plugins": plugins_patch });
        let report = self.config_apply(&patch).await?;
        Ok((enabled, report))
    }

    /// `marketplace.install`: downloads/verifies (via `SHA256SUMS.txt` or `--from-source`) an
    /// official preset or explicit GitHub repo plugin and registers it in `monoharness.toml`.
    pub async fn marketplace_install(
        &self,
        target: &str,
        version: Option<&str>,
        from_source: bool,
        allow_unverified: bool,
    ) -> Result<Value, AdminError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(AdminError::invalid_params(
                "missing string param 'id' or 'repo'",
            ));
        }
        let (plugin_id, repo_spec, is_official, preset_opt) =
            if crate::marketplace::looks_like_github_target(trimmed) {
                let spec = crate::marketplace::parse_github_repo_spec(trimmed)
                    .map_err(AdminError::invalid_params)?;
                let id = spec.default_plugin_id();
                let preset = crate::plugin_presets::find_plugin_preset(&id);
                let official = crate::marketplace::official_release_repo(&id)
                    .is_some_and(|r| r == spec.slug());
                (id, spec, official, preset)
            } else {
                let preset =
                    crate::plugin_presets::find_plugin_preset(trimmed).ok_or_else(|| {
                        AdminError::invalid_params(format!(
                            "unknown marketplace plugin '{trimmed}'"
                        ))
                    })?;
                let repo_slug =
                    crate::marketplace::official_release_repo(trimmed).ok_or_else(|| {
                        AdminError::invalid_params(format!(
                            "plugin '{trimmed}' has no public online release"
                        ))
                    })?;
                let spec = crate::marketplace::parse_github_repo_spec(repo_slug)
                    .map_err(AdminError::server)?;
                (trimmed.to_owned(), spec, true, Some(preset))
            };

        let ver_owned = version.map(ToOwned::to_owned);
        let pid_clone = plugin_id.clone();
        let preset_bin = preset_opt.as_ref().map(|p| p.binary.to_owned());
        let outcome = tokio::task::spawn_blocking(move || {
            let req = crate::marketplace::GithubInstallRequest {
                plugin_id: &pid_clone,
                repo: &repo_spec,
                version: ver_owned.as_deref(),
                explicit_bin: None,
                preset_bin: preset_bin.as_deref(),
                allow_unverified,
                is_official,
                json_mode: true,
            };
            crate::marketplace::install_via_github(from_source, &req, None)
        })
        .await
        .map_err(|e| AdminError::server(format!("install task failed: {e}")))?
        .map_err(AdminError::server)?;

        let needs_setup = preset_opt
            .as_ref()
            .is_some_and(|p| p.needs_pairing || !p.secret_hints.is_empty());
        let (enabled, report) = self
            .apply_installed_plugin_registration(
                &plugin_id,
                &outcome.installed_path,
                preset_opt.as_ref(),
                None,
            )
            .await?;

        Ok(json!({
            "ok": true,
            "id": plugin_id,
            "installed_path": outcome.installed_path.display().to_string(),
            "provenance": outcome.provenance.as_str(),
            "integrity": outcome.integrity,
            "repo": outcome.repo_slug,
            "version": outcome.resolved_version,
            "enabled": enabled,
            "needs_setup": needs_setup,
            "reloaded": report,
        }))
    }
}

/// The preset's installed release binary if present, else its discovered local build.
fn installed_or_builtin_binary(
    install_root: &std::path::Path,
    preset: &crate::plugin_presets::PluginPreset,
) -> Option<PathBuf> {
    let installed =
        crate::marketplace::installed_plugin_binary_path(install_root, &preset.id, &preset.binary);
    if installed.is_file() {
        Some(installed)
    } else {
        crate::plugin_presets::discover_builtin_binary(preset)
    }
}
