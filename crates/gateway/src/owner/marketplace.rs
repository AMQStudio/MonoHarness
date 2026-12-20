//! External plugin catalog and generic GitHub release/local plugin installs.
use super::*;

impl GatewayOwner {
    /// Configured `plugin_catalog_url` (empty by default).
    #[must_use]
    pub fn plugin_catalog_url(&self) -> String {
        self.config_snapshot().plugin_catalog_url.clone()
    }

    /// Loads the configured external plugin catalog (`schema_version: 2`).
    pub fn load_plugin_catalog(&self) -> Result<crate::marketplace::CatalogLoadResult, AdminError> {
        let url = self.plugin_catalog_url();
        crate::marketplace::load_catalog_from_url(&url, &self.data_dir)
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// `marketplace.catalog`: entries from the configured `plugin_catalog_url`
    /// (with cache fallback and local configured/enabled status).
    pub fn marketplace_catalog(&self) -> Result<Value, AdminError> {
        let loaded = self.load_plugin_catalog()?;
        let declared = self.declared_plugins();
        let locale = self.config_snapshot().soul.language.clone();
        let locale_opt = (!locale.trim().is_empty()).then_some(locale.as_str());

        let entries: Vec<Value> = loaded
            .catalog
            .entries
            .iter()
            .map(|entry| {
                let mut val = entry.to_query_value(locale_opt);
                let configured = declared.iter().any(|cp| cp.id == entry.id);
                let enabled = declared.iter().any(|cp| cp.id == entry.id && cp.enabled);
                if let Value::Object(ref mut map) = val {
                    map.insert("configured".to_owned(), Value::Bool(configured));
                    map.insert("installed".to_owned(), Value::Bool(configured));
                    map.insert("enabled".to_owned(), Value::Bool(enabled));
                }
                val
            })
            .collect();

        Ok(json!({
            "schema_version": loaded.catalog.schema_version,
            "catalog_url": loaded.url,
            "source": loaded.source,
            "stale": loaded.stale,
            "message": loaded.message,
            "error": loaded.error,
            "entries": entries,
        }))
    }

    /// `marketplace.info`: one entry from the configured `plugin_catalog_url`.
    pub fn marketplace_info(&self, id: &str, locale: Option<&str>) -> Result<Value, AdminError> {
        let loaded = self.load_plugin_catalog()?;
        let entry = loaded
            .catalog
            .find_entry(id)
            .ok_or_else(|| AdminError::invalid_params(format!("unknown catalog plugin '{id}'")))?;
        let declared = self.declared_plugins();
        let configured = declared.iter().any(|cp| cp.id == entry.id);
        let enabled = declared.iter().any(|cp| cp.id == entry.id && cp.enabled);
        let mut entry_val = entry.to_query_value(locale);
        if let Value::Object(ref mut map) = entry_val {
            map.insert("configured".to_owned(), Value::Bool(configured));
            map.insert("installed".to_owned(), Value::Bool(configured));
            map.insert("enabled".to_owned(), Value::Bool(enabled));
        }
        Ok(json!({
            "schema_version": loaded.catalog.schema_version,
            "catalog_url": loaded.url,
            "source": loaded.source,
            "stale": loaded.stale,
            "entry": entry_val,
        }))
    }

    /// Registers an on-disk plugin binary into `[plugins.<id>]` without overwriting other plugins.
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
        let (enabled, report) = self
            .apply_installed_plugin_registration(
                trimmed,
                command_path,
                "capability",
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
        kind: &str,
        explicit_enabled: Option<bool>,
    ) -> Result<(bool, ReloadReport), AdminError> {
        let existing_enabled = self
            .declared_plugins()
            .into_iter()
            .find(|p| p.id == plugin_id)
            .map(|p| p.enabled);
        let enabled = explicit_enabled.or(existing_enabled).unwrap_or(true);

        let plugin_entry = json!({
            "kind": kind,
            "transport": "stdio",
            "command": command_path.display().to_string(),
            "args": [],
            "enabled": enabled,
        });
        let mut plugins_patch = serde_json::Map::new();
        plugins_patch.insert(plugin_id.to_owned(), plugin_entry);
        let patch = json!({ "plugins": plugins_patch });
        let report = self.config_apply(&patch).await?;
        Ok((enabled, report))
    }

    /// `marketplace.install`: installs from `owner/repo` (or a catalog id when `plugin_catalog_url`
    /// resolves it) via GitHub Release (`SHA256SUMS.txt`).
    pub async fn marketplace_install(
        &self,
        target: &str,
        version: Option<&str>,
        allow_unverified: bool,
    ) -> Result<Value, AdminError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(AdminError::invalid_params(
                "missing string param 'id' or 'repo'",
            ));
        }
        let (plugin_id, repo_spec, kind_str) = if crate::marketplace::looks_like_github_target(
            trimmed,
        ) {
            let spec = crate::marketplace::parse_github_repo_spec(trimmed)
                .map_err(AdminError::invalid_params)?;
            let id = spec.default_plugin_id();
            (id, spec, "capability".to_owned())
        } else {
            let loaded = self.load_plugin_catalog()?;
            let entry = loaded.catalog.find_entry(trimmed).ok_or_else(|| {
                    AdminError::invalid_params(format!(
                        "plugin '{trimmed}' was not found in the configured catalog; pass 'owner/repo' or a local binary path"
                    ))
                })?;
            let spec = crate::marketplace::parse_github_repo_spec(&entry.repo)
                .map_err(AdminError::server)?;
            (entry.id.clone(), spec, entry.kind.as_str().to_owned())
        };

        let ver_owned = version.map(ToOwned::to_owned);
        let pid_clone = plugin_id.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let req = crate::marketplace::GithubInstallRequest {
                plugin_id: &pid_clone,
                repo: &repo_spec,
                version: ver_owned.as_deref(),
                explicit_bin: None,
                allow_unverified,
                json_mode: true,
            };
            crate::marketplace::install_from_github_release(&req, None)
        })
        .await
        .map_err(|e| AdminError::server(format!("install task failed: {e}")))?
        .map_err(AdminError::server)?;

        let (enabled, report) = self
            .apply_installed_plugin_registration(
                &plugin_id,
                &outcome.installed_path,
                &kind_str,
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
            "reloaded": report,
        }))
    }
}
