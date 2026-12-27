//! Plugin listing, per-assistant enablement, plugin config and start/stop.
use super::*;
use std::path::Path;

impl GatewayOwner {
    /// What people call `plugin_id`, also while it does not run.
    #[must_use]
    pub fn plugin_name(&self, plugin_id: &str) -> String {
        let kept = (self.handle.router().plugin_look(plugin_id)).and_then(|look| look.name);
        let configured = (self.effective_plugins().into_iter())
            .find(|p| p.id == plugin_id)
            .and_then(|p| p.display_name);
        let dirs = crate::plugins::default_plugin_candidate_dirs(&self.data_dir, plugin_id);
        crate::plugins::resolve_plugin_display_name(
            plugin_id,
            kept.as_deref(),
            configured.as_deref(),
            &dirs,
        )
    }

    /// Resolves merged [`PluginVisualMetadata`] for `plugin_id` from live `body/discover` `_meta`,
    /// `default_plugin_candidate_dirs`, and any extra caller-provided `extra_dirs`.
    #[must_use]
    pub fn plugin_visual_metadata(
        &self,
        plugin_id: &str,
        extra_dirs: &[PathBuf],
    ) -> crate::plugins::PluginVisualMetadata {
        if let Some(ext) = self.supervisor.builtin(plugin_id)
            && let Some(visual) = ext.visual_metadata()
        {
            return visual;
        }
        let mut candidate_dirs =
            crate::plugins::default_plugin_candidate_dirs(&self.data_dir, plugin_id);
        for d in extra_dirs {
            if !candidate_dirs.contains(d) {
                candidate_dirs.push(d.clone());
            }
        }
        let body = self.supervisor.info(plugin_id).and_then(|i| i.body_id);
        crate::plugins::plugin_visual_metadata(
            self.handle.router(),
            body.as_deref(),
            plugin_id,
            &candidate_dirs,
        )
    }

    /// Whether plugin `id` is on for the assistant `soul_id`.
    #[must_use]
    pub fn plugin_on(&self, soul_id: &str, id: &str) -> bool {
        let own = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(soul_id)
            .and_then(|r| r.config_redacted.get("plugins").cloned());
        let general = self
            .effective_plugins()
            .iter()
            .any(|p| p.id == id && p.enabled);
        let scope = self.plugin_assistant_scope(id, &[]);
        crate::plugins::plugin_on_for(soul_id, own.as_ref(), id, scope, general)
    }

    /// What runs plugin `id` for an assistant: its own one, or else the shared one, also for an
    /// assistant that answers in chats of the main one's app. `None` while an assistant that has the
    /// plugin for itself is not loaded: the shared one is somebody else's.
    #[must_use]
    pub fn supervisor_with(&self, id: &str, soul_id: Option<&str>) -> Option<PluginSupervisor> {
        let Some(soul) = soul_id.filter(|_| !Self::is_default_soul(soul_id)) else {
            return Some(self.supervisor.clone());
        };
        let own = self.handle.soul_supervisor(soul);
        if let Some(own) = own.filter(|own| own.info(id).is_some()) {
            return Some(own.as_ref().clone());
        }
        let is_shared = self.plugin_assistant_scope(id, &[])
            != crate::plugins::AssistantScope::PerAssistant
            || !self.plugin_on(soul, id);
        is_shared.then(|| self.supervisor.clone())
    }

    /// Whether `soul_id` (the main one without it) has the app that `place` belongs to, connected or
    /// not.
    #[must_use]
    pub fn has_app_of(&self, soul_id: Option<&str>, place: &monoharness_protocol::PlaceId) -> bool {
        let router = self.handle.router();
        let soul = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        router.has_app_at(soul_id, place)
            || (router.plugin_of_app(place)).is_some_and(|plugin| {
                // The main one has every installed app; one that was never linked does not count.
                let is_unlinked = Self::is_default_soul(Some(soul))
                    && (self.supervisor.info(&plugin))
                        .is_some_and(|i| i.state == crate::supervisor::PluginState::NeedsSetup);
                !is_unlinked && self.plugin_on(soul, &plugin)
            })
    }

    /// The assistant that plugin `id` is on for, the main one first.
    #[must_use]
    pub fn plugin_holder(&self, id: &str) -> Option<String> {
        let mut souls = self.souls.lock_unpoisoned("souls registry lock").soul_ids();
        souls.sort_by_key(|soul| soul != crate::souls::DEFAULT_SOUL_ID);
        souls.into_iter().find(|soul| self.plugin_on(soul, id))
    }

    /// Which assistant a request about plugin `id` means: the one that it names, else the one that
    /// holds the plugin. `None` is the main assistant.
    #[must_use]
    pub fn plugin_meant(&self, id: &str, named: Option<&str>) -> Option<String> {
        let per_assistant =
            self.plugin_assistant_scope(id, &[]) == crate::plugins::AssistantScope::PerAssistant;
        named
            .map(ToOwned::to_owned)
            .or_else(|| self.plugin_holder(id).filter(|_| per_assistant))
            .filter(|soul| !Self::is_default_soul(Some(soul)))
    }

    /// The plugins that one assistant holds for itself alone, such as a linked account.
    #[must_use]
    pub fn plugins_held_by(&self, soul_id: &str) -> Vec<String> {
        (self.effective_plugins().into_iter())
            .map(|plugin| plugin.id)
            .filter(|id| {
                self.plugin_assistant_scope(id, &[]) == crate::plugins::AssistantScope::PerAssistant
                    && self.plugin_on(soul_id, id)
            })
            .collect()
    }

    /// True when `[plugins.<id>].managed = true` is configured for `id`.
    #[must_use]
    pub fn is_plugin_managed(&self, id: &str) -> bool {
        self.effective_plugins()
            .into_iter()
            .any(|p| p.id == id && p.managed)
    }

    /// Resolves `assistant_scope` for `id` (`"all_assistants"` or `"per_assistant"`).
    #[must_use]
    pub fn plugin_assistant_scope(
        &self,
        id: &str,
        extra_dirs: &[PathBuf],
    ) -> crate::plugins::AssistantScope {
        self.plugin_visual_metadata(id, extra_dirs).assistant_scope
    }

    fn enrich_plugin_list(&self, plugins: Vec<PluginInfo>) -> Vec<Value> {
        let body_display_names = self.handle.router().body_display_names();
        let cfg_plugins = self.effective_plugins();
        let env_ctx = self.plugin_env_context();
        let cfg_dir = env_ctx
            .config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let mut out = Vec::with_capacity(plugins.len());
        for info in plugins {
            let declared_body_name = info
                .body_id
                .as_deref()
                .and_then(|bid| body_display_names.get(&BodyId::new(bid)))
                .or_else(|| body_display_names.get(&BodyId::new(&info.id)))
                .map(String::as_str);
            let cfg_entry = cfg_plugins.iter().find(|p| p.id == info.id);
            let configured_name = cfg_entry.and_then(|p| p.display_name.as_deref());
            let managed = cfg_entry.is_some_and(|p| p.managed);
            let runtime_managed_lifecycle = cfg_entry.is_some_and(|p| p.runtime_managed_lifecycle);
            let candidate_dirs =
                crate::plugins::default_plugin_candidate_dirs(&self.data_dir, &info.id);
            let kept_name = (self.handle.router().plugin_look(&info.id)).and_then(|l| l.name);
            let display_name = crate::plugins::resolve_plugin_display_name(
                &info.id,
                declared_body_name.or(kept_name.as_deref()),
                configured_name,
                &candidate_dirs,
            );
            let visual = crate::plugins::plugin_visual_metadata(
                self.handle.router(),
                info.body_id.as_deref(),
                &info.id,
                &candidate_dirs,
            );
            let icon_path = match crate::plugins::resolve_plugin_icon_from_dirs(&candidate_dirs) {
                crate::plugins::PluginIconResolution::Valid(p) => Some(p),
                _ => None,
            };
            let has_icon = icon_path.is_some() || visual.icon_svg.is_some();
            let cfg_file = cfg_dir.join("plugins").join(format!("{}.toml", info.id));
            let (_, mut cfg_values) = crate::plugins::read_plugin_toml_config(&cfg_file);
            for field in &visual.config_schema {
                if field.secret
                    && env_ctx
                        .plugin_env
                        .get(&field.key)
                        .is_some_and(|s| !s.expose().trim().is_empty())
                {
                    cfg_values.insert(field.key.clone(), json!("[REDACTED]"));
                }
            }
            let mut val = serde_json::to_value(&info).unwrap_or(Value::Null);
            let plugin_kind_label = match cfg_entry.map(|p| p.kind) {
                Some(crate::config::PluginKind::Capability) => "tool",
                _ => "link",
            };
            if let Value::Object(ref mut map) = val {
                map.insert(
                    "kind".to_owned(),
                    Value::String(plugin_kind_label.to_owned()),
                );
                map.insert("display_name".to_owned(), Value::String(display_name));
                map.insert("has_icon".to_owned(), Value::Bool(has_icon));
                map.insert("icon_svg".to_owned(), json!(visual.icon_svg));
                map.insert(
                    "assistant_scope".to_owned(),
                    Value::String(visual.assistant_scope.as_str().to_owned()),
                );
                map.insert("config_schema".to_owned(), json!(visual.config_schema));
                map.insert("summary".to_owned(), json!(visual.summary));
                map.insert("managed".to_owned(), Value::Bool(managed));
                map.insert(
                    "runtime_managed_lifecycle".to_owned(),
                    Value::Bool(runtime_managed_lifecycle),
                );
                map.insert("config".to_owned(), Value::Object(cfg_values));
            }
            out.push(val);
        }
        out
    }

    /// `plugins.list`: every non-built-in plugin with its general switch, `kind` (`"tool"|"link"`),
    /// `assistants`, `assistants_scope`, and `per_assistant` settings/link details.
    #[must_use]
    pub fn plugins_list(&self) -> Value {
        let visible: Vec<PluginInfo> = self
            .supervisor
            .list()
            .into_iter()
            .filter(|info| !self.supervisor.is_builtin(&info.id))
            .collect();
        let mut plugins = self.enrich_plugin_list(visible);
        let cfg_dir = self
            .plugin_env_context()
            .config_dir
            .unwrap_or_else(|| PathBuf::from("."));
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        let souls = reg.soul_ids();
        let soul_records: Vec<_> = souls
            .iter()
            .filter_map(|sid| reg.soul_record(sid))
            .collect();
        drop(reg);
        let declared_cfg = self.effective_plugins();
        for item in &mut plugins {
            let id = item["id"].as_str().unwrap_or_default().to_owned();
            let kind = item["kind"].as_str().unwrap_or("link").to_owned();
            let general_on = declared_cfg.iter().any(|p| p.id == id && p.enabled);
            let scope = self.plugin_assistant_scope(&id, &[]);
            let on: Vec<&String> = souls.iter().filter(|s| self.plugin_on(s, &id)).collect();
            let scope_val = if kind == "tool"
                && scope == crate::plugins::AssistantScope::AllAssistants
                && general_on
                && on.len() == souls.len()
            {
                json!("all")
            } else {
                json!(on)
            };
            let (_, common_cfg) = crate::plugins::read_plugin_toml_config(
                &cfg_dir.join("plugins").join(format!("{id}.toml")),
            );
            let per_assistant: Vec<Value> = soul_records
                .iter()
                .map(|rec| {
                    let is_main = rec.soul_id == crate::souls::DEFAULT_SOUL_ID;
                    let enabled = self.plugin_on(&rec.soul_id, &id);
                    let own_map = if is_main {
                        serde_json::Map::new()
                    } else {
                        rec.plugin_config(&id)
                            .and_then(|v| v.as_object().cloned())
                            .unwrap_or_default()
                    };
                    let mut fields = serde_json::Map::new();
                    let mut effective_cfg = common_cfg.clone();
                    for (k, v) in &common_cfg {
                        fields.insert(k.clone(), json!({ "value": v, "inherited": true }));
                    }
                    for (k, v) in &own_map {
                        effective_cfg.insert(k.clone(), v.clone());
                        fields.insert(k.clone(), json!({ "value": v, "inherited": false }));
                    }
                    let mut entry = json!({
                        "soul_id": rec.soul_id,
                        "enabled": enabled,
                        "config": Value::Object(effective_cfg.clone()),
                        "fields": Value::Object(fields),
                    });
                    if kind == "link" {
                        let schema = item
                            .get("config_schema")
                            .and_then(|v| {
                                serde_json::from_value::<Vec<crate::plugins::PluginConfigField>>(
                                    v.clone(),
                                )
                                .ok()
                            })
                            .unwrap_or_default();
                        let account = extract_link_account(&effective_cfg, &schema);
                        entry["account"] = json!(account);
                        entry["answering_assistant"] = if enabled && account.is_some() {
                            json!(rec.soul_id)
                        } else {
                            Value::Null
                        };
                    }
                    entry
                })
                .collect();
            item["assistants"] = json!(on);
            item["assistants_scope"] = scope_val;
            item["per_assistant"] = Value::Array(per_assistant);
        }
        json!({ "plugins": plugins })
    }

    /// Resolves the supervisor serving `soul_id`: the gateway supervisor for the default soul,
    /// else the live per-soul supervisor (`None` when that soul has no plugins running yet).
    pub(crate) fn supervisor_for_soul(
        &self,
        soul_id: Option<&str>,
    ) -> Result<Option<Arc<PluginSupervisor>>, AdminError> {
        self.require_soul_known(soul_id)?;
        match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => Ok(None),
            Some(sid) => Ok(self.handle.soul_supervisor(sid)),
        }
    }

    fn is_default_soul(soul_id: Option<&str>) -> bool {
        matches!(soul_id, None | Some(crate::souls::DEFAULT_SOUL_ID))
    }

    /// `plugins.list` with additive `soul_id` (per-soul supervisor plugins + config for extra souls).
    pub fn plugins_list_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        let sup = self.supervisor_for_soul(soul_id)?;
        let Some(sid) = soul_id else {
            return Ok(self.plugins_list());
        };
        let rec_opt = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(sid);
        let sup_list = sup.map(|s| s.list()).unwrap_or_default();
        let global_list = self.supervisor.list();

        let mut merged_infos: Vec<PluginInfo> =
            Vec::with_capacity(global_list.len().max(sup_list.len()));
        let mut seen = std::collections::BTreeSet::new();
        for g in &global_list {
            if self.supervisor.is_builtin(&g.id) {
                continue;
            }
            seen.insert(g.id.clone());
            let mut info = g.clone();
            let main = Self::is_default_soul(soul_id);
            if let Some(s_info) = sup_list.iter().find(|s| s.id == g.id) {
                info = s_info.clone();
            } else if !main
                && self.plugin_assistant_scope(&g.id, &[])
                    == crate::plugins::AssistantScope::PerAssistant
            {
                info.state = crate::supervisor::PluginState::Stopped;
                info.pid = None;
                info.body_id = None;
                info.reason = None;
                info.needs = Vec::new();
            }
            info.enabled = self.plugin_on(sid, &g.id);
            merged_infos.push(info);
        }
        for s_info in sup_list {
            if self.supervisor.is_builtin(&s_info.id) {
                continue;
            }
            if seen.insert(s_info.id.clone()) {
                merged_infos.push(s_info);
            }
        }

        let mut enriched = self.enrich_plugin_list(merged_infos);
        if let Some(rec) = rec_opt.as_ref().filter(|_| !Self::is_default_soul(soul_id)) {
            for item in &mut enriched {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                let Some(pid) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
                    continue;
                };
                if let Some(per_soul_cfg) = rec.plugin_config(&pid) {
                    obj.insert("config".to_owned(), per_soul_cfg);
                } else if obj.get("assistant_scope").and_then(Value::as_str)
                    == Some(crate::plugins::AssistantScope::PerAssistant.as_str())
                {
                    obj.insert("config".to_owned(), json!({}));
                }
            }
        }
        Ok(json!({ "plugins": enriched, "soul_id": soul_id }))
    }

    /// Switches a plugin on or off: without `soul_id` for all assistants (`[plugins.<id>]`), with
    /// it for that assistant only. A `per_assistant` plugin of the main assistant has no other
    /// switch than `[plugins.<id>]`.
    pub async fn plugin_set_enabled_soul(
        &self,
        id: &str,
        enabled: bool,
        soul_id: Option<&str>,
    ) -> Result<(), AdminError> {
        if self.supervisor.is_builtin(id) {
            if enabled {
                return Ok(());
            }
            return Err(AdminError::invalid_params(format!(
                "'{id}' is built into MonoHarness and cannot be disabled"
            )));
        }
        self.require_soul_known(soul_id)?;
        let per_assistant =
            self.plugin_assistant_scope(id, &[]) == crate::plugins::AssistantScope::PerAssistant;
        if soul_id.is_none() || (Self::is_default_soul(soul_id) && per_assistant) {
            let declared = self.declared_plugins();
            let existing = declared.iter().find(|p| p.id == id);
            let missing_command = existing.is_none_or(|p| {
                matches!(
                    &p.transport,
                    crate::config::BodyTransportConfig::Stdio { command, .. }
                        if command.trim().is_empty()
                )
            });
            let patch = if enabled && missing_command {
                if existing.is_none() {
                    return Err(AdminError::invalid_params(format!(
                        "plugin '{id}' is not configured (install it first from owner/repo or a local binary path)"
                    )));
                }
                json!({ "plugins": { id: { "enabled": true } } })
            } else if !enabled && existing.is_none() {
                return Ok(());
            } else {
                json!({ "plugins": { id: { "enabled": enabled } } })
            };
            self.config_apply(&patch).await?;
            return Ok(());
        }
        let sid = soul_id.unwrap_or_default();
        let general = self
            .effective_plugins()
            .iter()
            .any(|p| p.id == id && p.enabled);
        if enabled && !general && !per_assistant {
            return Err(AdminError::invalid_params(format!(
                "plugin '{id}' is off for all assistants; switch it on for all first"
            )));
        }
        let (epoch, existing_plugins) = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            let rec = reg
                .soul_record(sid)
                .ok_or_else(|| AdminError::invalid_params(format!("soul not found: {sid}")))?;
            (rec.epoch, rec.config_redacted.get("plugins").cloned())
        };
        let plugins_patch = match existing_plugins {
            Some(Value::Array(arr)) => {
                let mut map = serde_json::Map::new();
                for item in arr {
                    if let Some(existing_id) = item.as_str() {
                        map.insert(existing_id.to_owned(), json!({ "enabled": true }));
                    }
                }
                map.insert(id.to_owned(), json!({ "enabled": enabled }));
                Value::Object(map)
            }
            _ => json!({ id: { "enabled": enabled } }),
        };
        self.update_soul_record(&json!({
            "soul_id": sid,
            "expected_epoch": epoch,
            "config_patch": { "plugins": plugins_patch },
        }))?;
        let did = if enabled {
            crate::changes::Did::SwitchedOn
        } else {
            crate::changes::Did::SwitchedOff
        };
        let (app, assistant) = (self.plugin_name(id), self.soul_display_name(sid));
        self.note_change(did, crate::changes::Thing::App, &app, &assistant);
        if let Some(sup) = self.handle.soul_supervisor(sid)
            && sup.info(id).is_some()
        {
            if enabled {
                let _ = sup.start(id).await;
            } else {
                let _ = sup.stop(id).await;
            }
        }
        self.wake_assistant(sid);
        if enabled && per_assistant {
            self.main_lets_go(id).await?;
        }
        Ok(())
    }

    /// Switches on a plugin that is about to be linked for the assistant `soul_id`.
    pub(crate) async fn plugin_only_for(
        &self,
        plugin: &crate::config::PluginConfig,
        soul_id: &str,
    ) -> Result<(), AdminError> {
        let id = plugin.id.as_str();
        if self.plugin_assistant_scope(id, &[]) != crate::plugins::AssistantScope::PerAssistant {
            return Ok(());
        }
        if self.plugin_on(soul_id, id) {
            return self.main_lets_go(id).await;
        }
        self.plugin_set_enabled_soul(id, true, Some(soul_id)).await
    }

    /// The main assistant has every installed plugin. One that another assistant gets is no longer
    /// its own, unless it has a link of its own there: the next link would be made for the wrong one.
    async fn main_lets_go(&self, id: &str) -> Result<(), AdminError> {
        let plugins = self.effective_plugins();
        let Some(plugin) = (plugins.iter())
            .find(|p| p.id == id && self.plugin_on(crate::souls::DEFAULT_SOUL_ID, id))
        else {
            return Ok(());
        };
        let main = self.plugin_env_context_for(None)?;
        if !(self.plugin_readiness(plugin, &main).await).ready {
            let off = json!({ "plugins": { id: { "enabled": false } } });
            self.config_apply(&off).await?;
        }
        Ok(())
    }

    /// Hands the connection of plugin `id`, such as a linked phone number, to the assistant `to`:
    /// the account itself, its own settings and keys, and its chats. Gives back who had it.
    pub async fn plugin_move(&self, id: &str, to: &str) -> Result<String, AdminError> {
        self.require_soul_known(Some(to))?;
        let scope = self.plugin_assistant_scope(id, &[]);
        if scope != crate::plugins::AssistantScope::PerAssistant {
            return Err(AdminError::invalid_params(format!(
                "'{id}' is not connected to one assistant: all of them can use it"
            )));
        }
        let plugins = self.effective_plugins();
        let plugin = plugins.iter().find(|p| p.id == id);
        let mut others = self.souls.lock_unpoisoned("souls registry lock").soul_ids();
        others.retain(|other| other != to);
        let from = others.into_iter().find(|other| self.plugin_on(other, id));
        let (Some(plugin), Some(from)) = (plugin, from) else {
            return Err(AdminError::invalid_params(format!(
                "no other assistant has '{id}' connected"
            )));
        };
        let (had, gets) = (
            self.plugin_env_context_for(Some(&from))?,
            self.plugin_env_context_for(Some(to))?,
        );
        if self.plugin_on(to, id) && self.plugin_readiness(plugin, &gets).await.ready {
            return Err(AdminError::invalid_params(format!(
                "assistant '{to}' has a connection of its own to '{id}': switch that off first"
            )));
        }
        // How the ids of its chats begin, which is known also while it is stopped.
        let look = self.handle.router().plugin_look(id);
        let app = look.and_then(|look| look.app).map(|app| format!("{app}:"));

        self.plugin_set_enabled_soul(id, false, Some(&from)).await?;
        if Self::is_default_soul(Some(&from)) {
            let _ = self.supervisor.stop(id).await;
        }
        let command = match &plugin.transport {
            crate::config::BodyTransportConfig::Stdio { command, .. } => {
                Path::new(command).file_name().map(ToOwned::to_owned)
            }
            _ => None,
        };
        if let (Some(had), Some(gets)) = (&had.data_dir, &gets.data_dir) {
            let dir = |data: &Path| data.join("plugins").join(id);
            if let Err(e) = move_plugin_state(&dir(had), &dir(gets), command.as_deref()) {
                let _ = move_plugin_state(&dir(gets), &dir(had), command.as_deref());
                let _ = self.plugin_set_enabled_soul(id, true, Some(&from)).await;
                return Err(AdminError::server(format!("'{id}' was not moved: {e}")));
            }
        }
        self.move_plugin_settings(id, &from, to, &had).await?;
        if let Some(app) = app {
            self.give_chats(&app, &from, to).await?;
        }
        self.plugin_set_enabled_soul(id, true, Some(to)).await?;
        Ok(from)
    }

    async fn move_plugin_settings(
        &self,
        id: &str,
        from: &str,
        to: &str,
        had: &crate::plugins::PluginEnvContext,
    ) -> Result<(), AdminError> {
        let own = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(from)
            .and_then(|r| r.plugin_config(id));
        let mut settings = match own {
            Some(Value::Object(own)) if !Self::is_default_soul(Some(from)) => own,
            _ => serde_json::Map::new(),
        };
        for field in self.plugin_visual_metadata(id, &[]).config_schema {
            if let Some(secret) = had.plugin_env.get(&field.key).filter(|_| field.secret) {
                settings.insert(field.key, json!(secret.expose()));
            }
        }
        if settings.is_empty() {
            return Ok(());
        }
        // Two assistants with one key would both answer.
        let gone = settings.keys().map(|k| (k.clone(), Value::Null)).collect();
        self.write_plugin_config(id, &gone, Some(from)).await?;
        self.write_plugin_config(id, &settings, Some(to)).await?;
        Ok(())
    }

    /// Lets `to` look up what was written in the chats of `app` so far.
    async fn give_chats(&self, app: &str, from: &str, to: &str) -> Result<(), AdminError> {
        let Some(archive) = self.handle.router().archive() else {
            return Ok(());
        };
        let log = self.handle.read_events_for_soul(Some(from)).await;
        let log = log.map_err(|e| AdminError::server(e.to_string()))?;
        let owner = |soul: &str| match soul {
            crate::souls::DEFAULT_SOUL_ID => String::new(),
            other => other.to_owned(),
        };
        let answers = crate::app_archive::answers_of(&log, from, &self.soul_display_name(from));
        let (app, from, to) = (app.to_owned(), owner(from), owner(to));
        tokio::task::spawn_blocking(move || {
            archive.give(&from, &to, &app)?;
            for (place, payload, at) in answers.iter().filter(|(p, _, _)| p.starts_with(&app)) {
                archive.keep_message(&to, place, payload.as_bytes(), *at)?;
            }
            for event in &log {
                let place = event.place.as_str();
                if event.kind == monoharness_core::EventKind::Percept && place.starts_with(&app) {
                    archive.keep_message(
                        &to,
                        place,
                        event.payload.as_bytes(),
                        event.timestamp_ms,
                    )?;
                }
            }
            Ok::<_, rusqlite::Error>(())
        })
        .await
        .map_err(|e| AdminError::server(e.to_string()))?
        .map_err(|e| AdminError::server(format!("old chats were not handed over: {e}")))
    }

    /// What the plugins of an assistant get: its own state directory and only its secrets.
    pub(crate) fn plugin_env_context_for(
        &self,
        soul_id: Option<&str>,
    ) -> Result<crate::plugins::PluginEnvContext, AdminError> {
        let mut ctx = self.plugin_env_context();
        if let Some(sid) = soul_id.filter(|_| !Self::is_default_soul(soul_id)) {
            let plugins = self.effective_plugins();
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            let rec = reg
                .soul_record(sid)
                .ok_or_else(|| AdminError::invalid_params(format!("soul not found: {sid}")))?;
            ctx.data_dir = Some(self.data_dir.join("souls").join(sid));
            ctx.plugin_env = crate::runtime::soul_plugin_env(
                self.handle.router(),
                &self.data_dir,
                Some(&self.secrets_path),
                &reg,
                &rec,
                plugins.iter().map(|p| p.id.as_str()),
            )
            .map_err(|e| AdminError::server(e.to_string()))?;
        }
        Ok(ctx)
    }

    /// Hands changed secrets to the plugins of every assistant.
    pub(super) fn refresh_plugin_env(&self) {
        let env = self.plugin_env_context().plugin_env;
        self.supervisor.set_plugin_env(env);
        let ids = self.souls.lock_unpoisoned("souls registry lock").soul_ids();
        for id in ids {
            if let Some(own) = self.handle.soul_supervisor(&id)
                && let Ok(ctx) = self.plugin_env_context_for(Some(&id))
            {
                own.set_plugin_env(ctx.plugin_env);
            }
        }
    }

    /// Loads an assistant now, which starts its plugins, instead of at its next message.
    pub(super) fn wake_assistant(&self, soul_id: &str) {
        let ingress = self.handle.ingress();
        if ingress
            .try_submit_for_soul(Some(soul_id.to_owned()), Input::Tick, None)
            .is_err()
        {
            self.runlog
                .warn("gateway", "an assistant was not woken: the queue is full");
        }
    }

    /// Gets the local model for search in memory ready, which is fetched the first time.
    pub fn prepare_embedder(&self) {
        let Some(service) = self.handle().pre_queue_service().cloned() else {
            return;
        };
        if let Some(gemma) = service.local().cloned() {
            let fill = move || service.fill_vectors();
            tokio::spawn(crate::gemma_files::prepare(
                gemma,
                self.runlog().clone(),
                fill,
            ));
        }
    }

    /// Starts the plugins that assistants switched on for themselves, such as a chat app that is
    /// connected to one of them. Plugins they only inherit start with their first message.
    pub fn start_assistant_plugins(&self) {
        let with_own: Vec<String> = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            let mut ids = reg.soul_ids();
            ids.retain(|id| {
                let own = reg
                    .soul_record(id)
                    .map(|r| r.config_redacted["plugins"].clone());
                !Self::is_default_soul(Some(id))
                    && match own {
                        Some(Value::Array(on)) => !on.is_empty(),
                        Some(Value::Object(own)) => own.values().any(|p| p["enabled"] == true),
                        _ => false,
                    }
            });
            ids
        };
        for id in &with_own {
            self.wake_assistant(id);
        }
    }

    /// Runs the step that connects plugin `id` for one assistant (the main one without
    /// `soul_id`) and returns its card.
    pub async fn plugin_pair(
        &self,
        id: &str,
        soul_id: Option<&str>,
    ) -> Result<crate::interactions::InteractionSession, AdminError> {
        self.require_soul_known(soul_id)?;
        let plugins = self.effective_plugins();
        let plugin = plugins.iter().find(|p| p.id == id);
        if let (Some(plugin), Some(soul)) = (plugin, soul_id)
            && !Self::is_default_soul(soul_id)
        {
            self.plugin_only_for(plugin, soul).await?;
        }
        let env_ctx = self.plugin_env_context_for(soul_id)?;
        let step = match plugin {
            Some(plugin) => self
                .plugin_readiness(plugin, &env_ctx)
                .await
                .effective_setup_steps(id)
                .into_iter()
                .find(|step| step.kind == "subprocess_stream"),
            None => None,
        };
        plugin
            .zip(step)
            .and_then(|(plugin, step)| {
                let none = serde_json::Map::new();
                // It starts by itself once it is linked, also when nobody looks at the card.
                let starts_for = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
                self.connect_plugin(plugin, &step, &env_ctx, "", &none, Some(starts_for))
            })
            .ok_or_else(|| {
                AdminError::invalid_params(format!("plugin '{id}' has nothing to connect"))
            })
    }

    /// What `plugin` says is left to set up, with its keys out of `env`.
    pub(crate) async fn plugin_readiness(
        &self,
        plugin: &crate::config::PluginConfig,
        env: &crate::plugins::PluginEnvContext,
    ) -> crate::readiness::Readiness {
        let all = self.effective_plugins();
        crate::plugin_keys::readiness(self.handle.router(), plugin, &all, env, true).await
    }

    /// Shows the card of a setup step whose command talks to a phone or a website. `None` for a
    /// plugin without a command of its own. `starts_for` is the assistant for whom the plugin starts
    /// once it is connected.
    pub(crate) fn connect_plugin(
        &self,
        plugin: &crate::config::PluginConfig,
        step: &crate::readiness::PluginSetupStep,
        env_ctx: &crate::plugins::PluginEnvContext,
        explain: &str,
        params: &serde_json::Map<String, Value>,
        starts_for: Option<&str>,
    ) -> Option<crate::interactions::InteractionSession> {
        let crate::config::BodyTransportConfig::Stdio { command, .. } = &plugin.transport else {
            return None;
        };
        if let Some(dir) = &env_ctx.data_dir {
            let _ = std::fs::create_dir_all(dir.join("plugins").join(&plugin.id));
        }
        let session = self.interactions().create(
            step.title.clone(),
            explain,
            Some(plugin.id.clone()),
            crate::interactions::InteractionKind::LiveStatus {
                message: String::new(),
                progress_pct: None,
                can_confirm: false,
            },
            starts_for.is_some().then(|| plugin.id.clone()),
            self.handle.clock().now().as_millis(),
        );
        let run = crate::interactions::SetupRun {
            command: command.clone(),
            args: step.command_args.clone(),
            envs: crate::plugins::build_plugin_env(
                &plugin.id,
                &env_ctx.only_for(self.handle.router(), plugin),
            ),
            starts: starts_for.map(|soul| self.starter(&plugin.id, soul)),
        };
        self.interactions()
            .run_setup(&session.id, run, params, step.asks());
        self.interactions().get(&session.id)
    }

    /// Starts plugin `id` of an assistant later, who may not be loaded yet now.
    fn starter(&self, id: &str, soul_id: &str) -> crate::interactions::Starter {
        let (handle, shared) = (self.handle.clone(), self.supervisor.clone());
        let soul = Some(soul_id.to_owned()).filter(|soul| !Self::is_default_soul(Some(soul)));
        let is_own =
            self.plugin_assistant_scope(id, &[]) == crate::plugins::AssistantScope::PerAssistant;
        crate::interactions::Starter {
            plugin: id.to_owned(),
            supervisor: std::sync::Arc::new(move || match &soul {
                Some(soul) => (handle.soul_supervisor(soul))
                    .map(|own| own.as_ref().clone())
                    .or_else(|| (!is_own).then(|| shared.clone())),
                None => Some(shared.clone()),
            }),
        }
    }

    /// Whom assistants answer in connected apps, for an assistant that connects or explains one.
    #[must_use]
    pub fn who_is_answered(&self) -> String {
        let config = self.config_snapshot();
        let valve = &config.valve;
        let mut text = if valve.answer_everyone {
            "Everyone who writes in a private chat there is answered. In a group you answer only when somebody calls you or answers you, except in the groups named in valve.always_answer: if people are to get answers in a group, add its full name there with system.config_set, and do not say before that they are answered. What came while the app was not connected got no answer: look with chats.read who still waits and answer them.".to_owned()
        } else {
            "Only the owner and people the owner added are answered there. Messages of everybody else are kept (chats.read shows them) but get no answer, so do not say that you answer them. If the owner wants only a few people or groups answered, name them in {\"valve.always_answer\": [\"<phone number, the name they write under, or the full name of a group>\"]} with system.config_set, and leave the rest as it is; a number is safer than a name, which anybody can take. In a group named there you answer what people ask without being called, as far as your instructions let you; in every other group only when somebody calls you or answers you. If the owner wants customers or others answered, first put up one form (system.interaction_request, kind form, no field required) with what those people may be told and you do not know yet, such as what is offered with its prices, the area, days and hours, how much fits into a day, what only the owner decides (discounts, refunds), and always who writes there but is no customer (family, staff, suppliers). Then call system.config_set once with {\"valve.answer_everyone\": true, \"valve.always_answer\": [\"<full name of each group whose members ask there>\"], \"valve.never_answer\": [\"<phone number, the name they write under, or the full name of a group>\"]}, and answer what people wrote before that (chats.read). Those people get only what the instructions of the assistant say (harness.change soul.character: prices, area, hours, what it must not promise), nothing from this chat; so ask for that, and never put anything private there. A single person, such as family or staff, is added with harness.change people.allow.".to_owned()
        };
        text.push_str(" Where the app is linked to the own account of the owner, what you write to them there comes from themselves and makes no sound: keep their reminders in this chat, and do not ask them to write to themselves.");
        let main = crate::souls::DEFAULT_SOUL_ID;
        let apps = self.plugins_held_by(main);
        let souls = self.souls_list().unwrap_or_default();
        let idle: Vec<&str> = (souls["souls"].as_array().into_iter().flatten())
            .filter(|soul| {
                let id = soul["soul_id"].as_str().unwrap_or(main);
                id != main && self.plugins_held_by(id).is_empty()
            })
            .filter_map(|soul| soul["display_name"].as_str())
            .collect();
        if !apps.is_empty() && !idle.is_empty() {
            text.push_str(&format!(
                " In {} it is {} who answers, by its own instructions. {} answers in no app: if it was made for the people there, propose plugin.move now, and do not say before that it answers.",
                apps.join(", "),
                self.soul_display_name(main),
                idle.join(", "),
            ));
        }
        if !valve.always_answer.is_empty() {
            text.push_str(&format!(
                " Answered without being called: {}.",
                valve.always_answer.join(", ")
            ));
        }
        if !valve.guest_in.is_empty() {
            text.push_str(&format!(
                " Groups where you join in as a guest, and only with what you know: {}.",
                valve.guest_in.join(", ")
            ));
        }
        let open: Vec<String> = (config.persons.iter())
            .filter(|person| {
                person
                    .accounts
                    .iter()
                    .any(|a| a.body_id.as_str() == crate::config::GROUP)
            })
            .filter_map(|person| Some((person.name.as_deref()?, person.limits.as_ref()?)))
            .filter(|(_, limits)| !limits.may.is_empty())
            .map(|(name, limits)| format!("{name} ({})", limits.may))
            .collect();
        if !open.is_empty() {
            text.push_str(&format!(
                " Groups that are open already, without being called and only for this: {}.",
                open.join("; ")
            ));
        }
        if !valve.never_answer.is_empty() {
            text.push_str(&format!(
                " Never answered: {}.",
                valve.never_answer.join(", ")
            ));
        }
        text
    }

    /// Reads redacted configuration and schema for `id` (global or per-soul).
    pub fn plugin_config_get(&self, id: &str, soul_id: Option<&str>) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let env_ctx = self.plugin_env_context_for(soul_id)?;
        let visual = self.plugin_visual_metadata(id, &[]);
        if !Self::is_default_soul(soul_id) {
            let sid = soul_id.unwrap_or_default();
            let cfg_dir = env_ctx
                .config_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("."));
            let cfg_file = cfg_dir.join("plugins").join(format!("{id}.toml"));
            let (_, common_cfg) = crate::plugins::read_plugin_toml_config(&cfg_file);
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            let rec = reg
                .soul_record(sid)
                .ok_or_else(|| AdminError::invalid_params(format!("soul not found: {sid}")))?;
            let own_cfg = rec
                .plugin_config(id)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let mut cfg = common_cfg.clone();
            let mut fields = serde_json::Map::new();
            for (k, v) in &common_cfg {
                fields.insert(k.clone(), json!({ "value": v, "inherited": true }));
            }
            for (k, v) in &own_cfg {
                cfg.insert(k.clone(), v.clone());
                fields.insert(k.clone(), json!({ "value": v, "inherited": false }));
            }
            for field in &visual.config_schema {
                if field.secret
                    && env_ctx
                        .plugin_env
                        .get(&field.key)
                        .is_some_and(|s| !s.expose().trim().is_empty())
                {
                    cfg.insert(field.key.clone(), json!("[REDACTED]"));
                    let inherited = !own_cfg.contains_key(&field.key);
                    fields.insert(
                        field.key.clone(),
                        json!({ "value": "[REDACTED]", "inherited": inherited }),
                    );
                }
            }
            return Ok(json!({
                "ok": true,
                "plugin_id": id,
                "soul_id": sid,
                "config": Value::Object(cfg),
                "fields": Value::Object(fields),
                "config_schema": visual.config_schema,
            "summary": visual.summary,
            }));
        }
        let cfg_dir = env_ctx
            .config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let cfg_file = cfg_dir.join("plugins").join(format!("{id}.toml"));
        let (exists, mut cfg) = crate::plugins::read_plugin_toml_config(&cfg_file);
        for field in &visual.config_schema {
            if field.secret
                && env_ctx
                    .plugin_env
                    .get(&field.key)
                    .is_some_and(|s| !s.expose().trim().is_empty())
            {
                cfg.insert(field.key.clone(), json!("[REDACTED]"));
            }
        }
        Ok(json!({
            "ok": true,
            "plugin_id": id,
            "soul_id": soul_id,
            "exists": exists,
            "config": Value::Object(cfg),
            "config_schema": visual.config_schema,
        "summary": visual.summary,
        }))
    }

    /// Changes the settings of `id` and starts it again where it runs, so that it uses them.
    pub async fn plugin_config_set(
        &self,
        id: &str,
        patch: &serde_json::Map<String, Value>,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        let mut saved = self.write_plugin_config(id, patch, soul_id).await?;
        saved["restarted"] = json!(self.restart_where_running(id, soul_id).await);
        Ok(saved)
    }

    /// Starts `id` again for the assistants that run it: a plugin reads its settings and secrets
    /// at its start. The settings of the main assistant count for the others too.
    pub(crate) async fn restart_where_running(&self, id: &str, soul_id: Option<&str>) -> bool {
        let mut supervisors = Vec::new();
        if Self::is_default_soul(soul_id) {
            supervisors.push(Arc::new(self.supervisor.clone()));
            let ids = self.souls.lock_unpoisoned("souls registry lock").soul_ids();
            supervisors.extend(ids.iter().filter_map(|id| self.handle.soul_supervisor(id)));
        } else {
            supervisors.extend(soul_id.and_then(|sid| self.handle.soul_supervisor(sid)));
        }
        let mut restarted = false;
        for supervisor in supervisors {
            let running = supervisor
                .info(id)
                .is_some_and(|i| i.state == crate::supervisor::PluginState::Running);
            if running {
                restarted |= supervisor.restart(id).await.is_ok();
            }
        }
        restarted
    }

    /// Updates configuration for `id` (global `plugins/<id>.toml` or per-soul `plugins.<id>.config`),
    /// routing `secret: true` / secret-like keys safely into `secrets.toml` `[env]`.
    async fn write_plugin_config(
        &self,
        id: &str,
        patch: &serde_json::Map<String, Value>,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let visual = self.plugin_visual_metadata(id, &[]);
        let secrets_path = match soul_id.filter(|_| !Self::is_default_soul(soul_id)) {
            Some(sid) => crate::runtime::soul_secrets_path(&self.data_dir, sid),
            None => self.secrets_path.clone(),
        };
        if let Some(dir) = secrets_path.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| AdminError::server(format!("secrets directory: {e}")))?;
        }
        let mut non_secret_patch = serde_json::Map::new();
        let mut updated_keys = Vec::new();
        for (k, v) in patch {
            let is_schema_secret = visual
                .config_schema
                .iter()
                .any(|f| f.key == *k && (f.secret || f.field_type == "secret"));
            if is_schema_secret || crate::plugins::is_secret_like_plugin_key(k) {
                match v {
                    Value::Null => {
                        self.write_secret(&secrets_path, "env", k, None)?;
                        updated_keys.push(k.clone());
                    }
                    Value::String(s) => {
                        let trimmed = s.trim();
                        if trimmed != "[REDACTED]" {
                            let val_opt = (!trimmed.is_empty()).then_some(trimmed);
                            self.write_secret(&secrets_path, "env", k, val_opt)?;
                            updated_keys.push(k.clone());
                        }
                    }
                    _ => {
                        return Err(AdminError::invalid_params(format!(
                            "secret field '{k}' must be a string or null"
                        )));
                    }
                }
            } else if let Some(key) = v.as_object().and_then(crate::plugins::secret_like_key) {
                return Err(AdminError::invalid_params(format!(
                    "'{key}' inside '{k}' looks like a secret; secrets have a field of their own"
                )));
            } else {
                non_secret_patch.insert(k.clone(), v.clone());
                updated_keys.push(k.clone());
            }
        }

        if !Self::is_default_soul(soul_id) {
            if !non_secret_patch.is_empty() {
                let sid = soul_id.unwrap_or_default();
                let is_link = self
                    .effective_plugins()
                    .iter()
                    .find(|p| p.id == id)
                    .is_some_and(|p| p.kind == crate::config::PluginKind::Adapter);
                if is_link
                    && let Some(new_account) =
                        extract_link_account(&non_secret_patch, &visual.config_schema)
                {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    for other_id in reg.soul_ids() {
                        if other_id == sid {
                            continue;
                        }
                        if let Some(other_cfg) = reg
                            .soul_record(&other_id)
                            .and_then(|r| r.plugin_config(id))
                            .and_then(|v| v.as_object().cloned())
                            && extract_link_account(&other_cfg, &visual.config_schema).as_deref()
                                == Some(new_account.as_str())
                        {
                            return Err(AdminError::invalid_params(format!(
                                "account '{new_account}' is already connected to assistant '{other_id}'"
                            )));
                        }
                    }
                }
                let (epoch, existing_plugins) = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    let rec = reg.soul_record(sid).ok_or_else(|| {
                        AdminError::invalid_params(format!("soul not found: {sid}"))
                    })?;
                    (rec.epoch, rec.config_redacted.get("plugins").cloned())
                };
                let mut merged_cfg = existing_plugins
                    .as_ref()
                    .and_then(|p| p.get(id))
                    .and_then(|e| e.get("config"))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (k, v) in &non_secret_patch {
                    merged_cfg.insert(k.clone(), v.clone());
                }
                let plugins_patch = match existing_plugins {
                    Some(Value::Array(arr)) => {
                        let mut map = serde_json::Map::new();
                        for item in arr {
                            if let Some(existing_id) = item.as_str() {
                                map.insert(existing_id.to_owned(), json!({ "enabled": true }));
                            }
                        }
                        let own = map.entry(id.to_owned()).or_insert_with(|| json!({}));
                        own["config"] = Value::Object(merged_cfg);
                        Value::Object(map)
                    }
                    _ => json!({ id: { "config": Value::Object(merged_cfg) } }),
                };
                self.update_soul_record(&json!({
                    "soul_id": sid,
                    "expected_epoch": epoch,
                    "config_patch": { "plugins": plugins_patch },
                }))?;
            }
            return Ok(json!({
                "ok": true,
                "plugin_id": id,
                "soul_id": soul_id,
                "applied_keys": updated_keys,
            }));
        }

        if !non_secret_patch.is_empty() {
            let env_ctx = self.plugin_env_context();
            let cfg_dir = env_ctx.config_dir.unwrap_or_else(|| PathBuf::from("."));
            let cfg_file = cfg_dir.join("plugins").join(format!("{id}.toml"));
            tokio::task::spawn_blocking(move || {
                crate::plugins::write_plugin_toml_config(&cfg_file, &non_secret_patch)
            })
            .await
            .map_err(|e| AdminError::server(format!("plugin config write failed: {e}")))?
            .map_err(AdminError::server)?;
        }
        Ok(json!({
            "ok": true,
            "plugin_id": id,
            "soul_id": soul_id,
            "applied_keys": updated_keys,
        }))
    }

    /// Stops and removes `[plugins.<id>]` from `monoharness.toml`.
    pub async fn plugin_remove(&self, id: &str) -> Result<ReloadReport, AdminError> {
        if self.supervisor.is_builtin(id) {
            return Err(AdminError::invalid_params(format!(
                "'{id}' is built into MonoHarness and cannot be removed"
            )));
        }
        let _ = self.plugins_stop(id).await;
        let patch = json!({ "plugins": { id: Value::Null } });
        self.config_apply(&patch).await
    }

    /// `plugins.start|stop|restart` with additive `soul_id`.
    pub async fn plugins_action_soul(
        &self,
        action: &str,
        id: &str,
        soul_id: Option<&str>,
    ) -> Result<(), AdminError> {
        let sup = self.supervisor_for_soul(soul_id)?;
        if Self::is_default_soul(soul_id) {
            return match action {
                "start" => self.plugins_start(id).await,
                "stop" => self.plugins_stop(id).await,
                _ => self.plugins_restart(id).await,
            };
        }
        let sid = soul_id.unwrap_or_default();
        let sup = sup.ok_or_else(|| {
            AdminError::invalid_params(format!("plugin '{id}' is not configured for soul '{sid}'"))
        })?;
        let outcome = match action {
            "start" => sup.start(id).await?,
            "stop" => return Ok(sup.stop(id).await?),
            _ => sup.restart(id).await?,
        };
        refuse_if_needs_setup(&sup, id, outcome)
    }

    /// `plugins.start`.
    pub async fn plugins_start(&self, id: &str) -> Result<(), AdminError> {
        let outcome = self.supervisor.start(id).await?;
        refuse_if_needs_setup(&self.supervisor, id, outcome)
    }

    /// `plugins.stop`.
    pub async fn plugins_stop(&self, id: &str) -> Result<(), AdminError> {
        self.supervisor.stop(id).await?;
        Ok(())
    }

    /// `plugins.restart`.
    pub async fn plugins_restart(&self, id: &str) -> Result<(), AdminError> {
        let outcome = self.supervisor.restart(id).await?;
        refuse_if_needs_setup(&self.supervisor, id, outcome)
    }
}

/// Extracts the connected-account identifier using fields marked `account: true`
/// in the plugin's declared `config_schema` (never hardcoded plugin field names).
fn extract_link_account(
    cfg: &serde_json::Map<String, Value>,
    schema: &[crate::plugins::PluginConfigField],
) -> Option<String> {
    for field in schema {
        if !field.account {
            continue;
        }
        if let Some(s) = cfg
            .get(&field.key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "[REDACTED]")
        {
            return Some(s.to_owned());
        }
    }
    None
}

/// Moves what a plugin keeps about its account. What was installed stays: the program, its
/// manifest and its skills serve every assistant.
fn move_plugin_state(
    from: &Path,
    to: &Path,
    command: Option<&std::ffi::OsStr>,
) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let installed = crate::marketplace::INSTALLED_BESIDE_PROGRAM;
        if Some(name.as_os_str()) == command || installed.iter().any(|file| name == *file) {
            continue;
        }
        let target = to.join(&name);
        if target.is_dir() {
            std::fs::remove_dir_all(&target)?;
        }
        std::fs::rename(entry.path(), target)?;
    }
    Ok(())
}

/// Turns a `needs_setup` start into an error carrying the reason (`needs pairing`).
fn refuse_if_needs_setup(
    sup: &PluginSupervisor,
    id: &str,
    outcome: crate::supervisor::FirstOutcome,
) -> Result<(), AdminError> {
    if outcome != crate::supervisor::FirstOutcome::NeedsSetup {
        return Ok(());
    }
    let reason = sup
        .info(id)
        .and_then(|i| i.reason)
        .unwrap_or_else(|| "needs setup".to_owned());
    Err(AdminError::invalid_params(format!(
        "cannot start '{id}': {reason}"
    )))
}
