//! Skills: listing, reading, editing and promoting learned skills.
use super::*;

impl GatewayOwner {
    fn configured_plugins(&self) -> Vec<crate::config::PluginConfig> {
        self.config
            .lock_unpoisoned("owner config lock")
            .plugins
            .clone()
    }

    /// Lists custom `SKILL.md` skills, plugin-bundled skills, and learned `SkillBook` procedures/lessons.
    pub async fn skills_list(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        let sid = soul_or_default(soul_id);
        let custom_skills = crate::skills::list_custom_skills(&self.data_dir, Some(sid));
        let plugins = self.configured_plugins();
        let plugin_skills = crate::skills::list_plugin_skills(&self.data_dir, &plugins);
        let learned_skills = self
            .handle
            .learned_skills_list_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({
            "custom_skills": custom_skills,
            "plugin_skills": plugin_skills,
            "learned_skills": learned_skills,
        }))
    }

    /// Reads full `SKILL.md` / SOP content across custom, plugin-bundled, and learned layers.
    pub async fn skills_read(
        &self,
        slug: &str,
        soul_id: Option<&str>,
    ) -> Result<crate::skills::SkillEntry, AdminError> {
        let sid = soul_or_default(soul_id);
        let plugins = self.configured_plugins();
        let learned = self
            .handle
            .learned_skills_list_for_soul(Some(sid))
            .await
            .unwrap_or_default();
        crate::skills::resolve_skill_for_read(&self.data_dir, &plugins, &learned, slug, Some(sid))
    }

    /// Creates a new `<data_dir>/[souls/<id>/]skills/<slug>/SKILL.md` entry.
    pub fn skills_create(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let skill = crate::skills::upsert_custom_skill(&self.data_dir, None, params, true, now_ms)?;
        Ok(json!({ "ok": true, "skill": skill }))
    }

    /// Updates a custom `SKILL.md` entry OR toggles a plugin-bundled skill's enabled override.
    pub fn skills_update(&self, slug: &str, params: &Value) -> Result<Value, AdminError> {
        let source = params
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let plugins = self.configured_plugins();
        if source == "plugin" {
            let enabled = params
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| AdminError::invalid_params("missing bool field 'enabled'"))?;
            let plugin_id = params.get("plugin_id").and_then(Value::as_str);
            crate::skills::set_plugin_skill_enabled(&self.data_dir, plugin_id, slug, enabled)?;
            let updated = crate::skills::list_plugin_skills(&self.data_dir, &plugins)
                .into_iter()
                .find(|s| {
                    s.slug == slug
                        && plugin_id.is_none_or(|pid| s.plugin_id.as_deref() == Some(pid))
                })
                .ok_or_else(|| {
                    AdminError::invalid_params(format!("plugin skill '{slug}' not found"))
                })?;
            return Ok(json!({ "ok": true, "skill": updated }));
        }
        let now_ms = self.handle.clock().now().as_millis();
        match crate::skills::upsert_custom_skill(&self.data_dir, Some(slug), params, false, now_ms)
        {
            Ok(skill) => Ok(json!({ "ok": true, "skill": skill })),
            Err(err) => {
                // The toggle may omit scope/soul_id while the skill lives
                // in another scope — resolve it anywhere and retry the upsert there.
                if let Some(enabled) = params.get("enabled").and_then(Value::as_bool)
                    && let Some(existing) =
                        crate::skills::find_custom_skill_any_scope(&self.data_dir, slug)
                {
                    let mut retry = params.clone();
                    if let Some(obj) = retry.as_object_mut() {
                        obj.insert("scope".to_owned(), json!(existing.scope.clone()));
                        obj.insert("enabled".to_owned(), json!(enabled));
                        if !obj.contains_key("name") {
                            obj.insert("name".to_owned(), json!(existing.name.clone()));
                        }
                    }
                    return crate::skills::upsert_custom_skill(
                        &self.data_dir,
                        Some(slug),
                        &retry,
                        false,
                        now_ms,
                    )
                    .map(|skill| json!({ "ok": true, "skill": skill }));
                }
                // If no custom skill matched and only `enabled` toggle was passed, check plugin skills.
                if let Some(enabled) = params.get("enabled").and_then(Value::as_bool) {
                    let plugin_matches: Vec<_> =
                        crate::skills::list_plugin_skills(&self.data_dir, &plugins)
                            .into_iter()
                            .filter(|s| s.slug == slug)
                            .collect();
                    if let Some(ps) = plugin_matches.first() {
                        crate::skills::set_plugin_skill_enabled(
                            &self.data_dir,
                            ps.plugin_id.as_deref(),
                            slug,
                            enabled,
                        )?;
                        let mut updated = ps.clone();
                        updated.enabled = enabled;
                        return Ok(json!({ "ok": true, "skill": updated }));
                    }
                }
                Err(err)
            }
        }
    }

    /// Deletes a `SKILL.md` directory for `slug` under `scope`/`soul_id` (`"global"` by default).
    pub fn skills_delete(
        &self,
        slug: &str,
        scope: Option<&str>,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        match crate::skills::delete_custom_skill(&self.data_dir, slug, scope, soul_id) {
            Ok(()) => Ok(json!({ "ok": true, "deleted": slug })),
            Err(err) => {
                // Delete may omit scope/soul_id; resolve the skill in
                // whichever scope it was created and delete it there.
                if let Some(existing) =
                    crate::skills::find_custom_skill_any_scope(&self.data_dir, slug)
                {
                    crate::skills::delete_custom_skill(
                        &self.data_dir,
                        slug,
                        Some(&existing.scope),
                        None,
                    )?;
                    Ok(json!({ "ok": true, "deleted": slug }))
                } else {
                    Err(err)
                }
            }
        }
    }

    /// Promotes a learned `SkillBook` procedure or lesson into a persistent `SKILL.md` SOP.
    pub async fn skills_promote_learned(
        &self,
        id: &str,
        soul_id: Option<&str>,
        scope: Option<&str>,
    ) -> Result<Value, AdminError> {
        let sid = soul_or_default(soul_id);
        let learned = self
            .handle
            .learned_skills_list_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let proc_match = format!("proc:{id}");
        let lesson_match = format!("lesson:{id}");
        let Some(item) = learned
            .into_iter()
            .find(|l| l.id == id || l.id == proc_match || l.id == lesson_match)
        else {
            return Err(AdminError::invalid_params(format!(
                "learned skill '{id}' not found"
            )));
        };
        let target_scope = scope
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("global");
        let payload = crate::skills::learned_skill_to_upsert_json(&item, target_scope);
        let now_ms = self.handle.clock().now().as_millis();
        let skill =
            crate::skills::upsert_custom_skill(&self.data_dir, None, &payload, false, now_ms)?;
        Ok(json!({ "ok": true, "skill": skill }))
    }
}

/// `soul_id` when given and not blank, else the default assistant.
fn soul_or_default(soul_id: Option<&str>) -> &str {
    soul_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
}
