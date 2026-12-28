//! External plugin catalog and generic GitHub release/local plugin installs.
use super::*;

impl GatewayOwner {
    /// Configured `plugin_catalog_url` (empty by default).
    #[must_use]
    pub fn plugin_catalog_url(&self) -> String {
        self.config_snapshot().plugin_catalog_url.clone()
    }

    /// Loads the configured external plugin catalog (`schema_version: 2`).
    pub async fn load_plugin_catalog(
        &self,
    ) -> Result<crate::marketplace::CatalogLoadResult, AdminError> {
        let url = self.plugin_catalog_url();
        let data_dir = self.data_dir.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            crate::marketplace::load_catalog_from_url(&url, &data_dir)
        })
        .await
        .map_err(|e| AdminError::server(format!("catalog task failed: {e}")))?
        .map_err(|e| AdminError::server(e.to_string()))?;
        // Known by the name and logo of the catalog until they run and tell their own.
        let router = self.handle.router();
        let language = self.config_snapshot().soul.language.clone();
        for entry in &loaded.catalog.entries {
            if router.plugin_look(&entry.id).is_none() {
                let names = &entry.display_name;
                let look = crate::plugin_looks::PluginLook {
                    name: names.get(&language).or_else(|| names.get("en")).cloned(),
                    visual: crate::plugins::PluginVisualMetadata {
                        icon_svg: entry.icon_svg.clone(),
                        summary: entry.summary.clone(),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                router.remember_plugin_look(&entry.id, look);
            }
        }
        let about = |e: &crate::marketplace::PluginCatalogEntry| {
            let line = e.summary.get("en").or_else(|| e.summary.values().next());
            line.map_or_else(String::new, |s| s.chars().take(120).collect())
        };
        let entries = loaded.catalog.entries.iter();
        self.handle
            .set_apps_to_have(entries.map(|e| (e.id.clone(), about(e))).collect());
        Ok(loaded)
    }

    /// Reads the catalog once in the background, so that assistants know what can be installed.
    /// Uses the bundled catalog locally when `plugin_catalog_url` is empty (zero network calls).
    pub fn look_at_catalog(self: &Arc<Self>) {
        let owner = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(e) = owner.load_plugin_catalog().await {
                owner.runlog().warn("marketplace", &e.message);
            }
        });
    }

    pub(crate) async fn is_in_catalog(&self, plugin_id: &str) -> bool {
        self.load_plugin_catalog()
            .await
            .is_ok_and(|loaded| loaded.catalog.find_entry(plugin_id).is_some())
    }

    /// Plugins that are here or can be installed, for an assistant: only ids and state. What a
    /// catalog says about them was written by others, and must not reach an assistant as fact.
    pub(crate) async fn plugins_to_have(&self) -> Vec<Value> {
        let mut plugins: Vec<Value> = self
            .effective_plugins()
            .iter()
            .map(|p| json!({ "id": p.id, "installed": true, "enabled": p.enabled }))
            .collect();
        if let Ok(loaded) = self.load_plugin_catalog().await {
            for entry in &loaded.catalog.entries {
                if !plugins.iter().any(|p| p["id"] == entry.id.as_str()) {
                    plugins.push(json!({ "id": entry.id, "installed": false, "summary": entry.summary.get("en") }));
                }
            }
        }
        plugins
    }

    /// `marketplace.catalog`: entries from the configured `plugin_catalog_url`
    /// (with cache fallback and local configured/enabled status).
    pub async fn marketplace_catalog(&self) -> Result<Value, AdminError> {
        let loaded = self.load_plugin_catalog().await?;
        let declared = self.declared_plugins();
        let locale = self.config_snapshot().soul.language.clone();
        let locale_opt = (!locale.trim().is_empty()).then_some(locale.as_str());

        let entries: Vec<Value> = loaded
            .catalog
            .entries
            .iter()
            .filter(|entry| !self.supervisor.is_builtin(&entry.id))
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
    pub async fn marketplace_info(
        &self,
        id: &str,
        locale: Option<&str>,
    ) -> Result<Value, AdminError> {
        let loaded = self.load_plugin_catalog().await?;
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

    pub(super) async fn apply_installed_plugin_registration(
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
        let (plugin_id, repo_spec, listed_kind) = if crate::marketplace::looks_like_github_target(
            trimmed,
        ) {
            let spec = crate::marketplace::parse_github_repo_spec(trimmed)
                .map_err(AdminError::invalid_params)?;
            let id = spec.default_plugin_id();
            (id, spec, crate::config::PluginKind::Capability)
        } else {
            let loaded = self.load_plugin_catalog().await?;
            let entry = loaded.catalog.find_entry(trimmed).ok_or_else(|| {
                    AdminError::invalid_params(format!(
                        "plugin '{trimmed}' was not found in the configured catalog; pass 'owner/repo' or a local binary path"
                    ))
                })?;
            let spec = crate::marketplace::parse_github_repo_spec(&entry.repo)
                .map_err(AdminError::server)?;
            (entry.id.clone(), spec, entry.kind)
        };
        if self.supervisor.is_builtin(&plugin_id) {
            return Err(AdminError::invalid_params(format!(
                "'{plugin_id}' is built into MonoHarness and cannot be replaced by an installed plugin"
            )));
        }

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
                outcome.kind.unwrap_or(listed_kind).as_str(),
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
