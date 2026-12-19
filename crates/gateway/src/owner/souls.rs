//! Assistants (souls): listing, per-assistant config, grants and lifecycle.
use super::*;

impl GatewayOwner {
    pub fn souls_grant_list(&self) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .grant_list_value()
    }

    pub fn souls_approval_bind(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .bind_approval(params, "owner", now_ms)
    }

    /// Whether `sid` names a registered, non-tombstoned soul the dispatcher
    /// will route turns to (default soul always known).
    pub fn soul_routable_known(&self, sid: &str) -> bool {
        if sid == crate::souls::DEFAULT_SOUL_ID {
            return true;
        }
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        reg.soul_record(sid)
            .is_some_and(|r| r.state == "registered" || r.state == "active")
    }

    fn default_soul_config_merged(&self, rec_cfg: Option<&Value>) -> Value {
        let (soul, model) = (self.soul_settings(), self.model_settings());
        let mut out = serde_json::Map::new();
        let mut soul_map = serde_json::Map::new();
        if !soul.timezone.trim().is_empty() {
            soul_map.insert("timezone".to_owned(), json!(soul.timezone));
        }
        if !soul.language.trim().is_empty() {
            soul_map.insert("language".to_owned(), json!(soul.language));
        }
        if !soul.name.trim().is_empty() {
            soul_map.insert("name".to_owned(), json!(soul.name));
        }
        if let Some(src_soul) = rec_cfg
            .and_then(|c| c.get("soul"))
            .and_then(Value::as_object)
        {
            for (k, v) in src_soul {
                soul_map.insert(k.clone(), v.clone());
            }
        } else if let Some(instr) = rec_cfg.and_then(|c| c.get("instructions")) {
            soul_map.insert("instructions".to_owned(), instr.clone());
        }
        if !soul_map.is_empty() {
            out.insert("soul".to_owned(), Value::Object(soul_map));
        }

        let mut model_map = serde_json::Map::new();
        if !model.model.trim().is_empty() {
            model_map.insert("model".to_owned(), json!(model.model));
        }
        if let Some(effort) = model.reasoning_effort {
            model_map.insert("reasoning_effort".to_owned(), json!(effort.as_str()));
        }
        if let Some(src_model) = rec_cfg
            .and_then(|c| c.get("model"))
            .and_then(Value::as_object)
        {
            for (k, v) in src_model {
                model_map.insert(k.clone(), v.clone());
            }
        }
        if !model_map.is_empty() {
            out.insert("model".to_owned(), Value::Object(model_map));
        }

        if let Some(rec_obj) = rec_cfg.and_then(Value::as_object) {
            for (k, v) in rec_obj {
                if k != "soul" && k != "model" && k != "instructions" {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        Value::Object(out)
    }

    pub fn config_get_soul(&self, params: &Value) -> Result<Value, AdminError> {
        match params.get("soul_id").and_then(Value::as_str) {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => {
                let rec = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.ensure_healthy()?;
                    reg.soul_record(crate::souls::DEFAULT_SOUL_ID)
                };
                let mut base = self.config_get()?;
                if let Some(obj) = base.as_object_mut() {
                    obj.insert(
                        "soul_id".to_owned(),
                        Value::String(crate::souls::DEFAULT_SOUL_ID.to_owned()),
                    );
                    if let Some(ref r) = rec {
                        obj.insert("epoch".to_owned(), json!(r.epoch));
                    }
                    obj.insert(
                        "soul_config".to_owned(),
                        self.default_soul_config_merged(rec.as_ref().map(|r| &r.config_redacted)),
                    );
                }
                Ok(base)
            }
            Some(sid) => {
                let rec = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.ensure_healthy()?;
                    reg.soul_record(sid)
                };
                let rec = rec.ok_or_else(|| AdminError::soul_not_found(sid))?;
                let mut base = self.config_get()?;
                if let Some(obj) = base.as_object_mut() {
                    obj.insert("soul_id".to_owned(), Value::String(sid.to_owned()));
                    obj.insert("epoch".to_owned(), json!(rec.epoch));
                    obj.insert("soul_config".to_owned(), rec.config_redacted.clone());
                }
                Ok(base)
            }
        }
    }

    /// Derives the effective [`GatewayConfig`] for a registered non-default soul.
    pub fn soul_effective_config(&self, sid: &str) -> Result<GatewayConfig, AdminError> {
        let rec = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(sid)
            .ok_or_else(|| AdminError::soul_not_found(sid))?;
        crate::runtime::soul_effective_gateway_config(&self.config_snapshot(), &rec)
            .map(|(cfg, _)| cfg)
            .map_err(AdminError::server)
    }

    /// `(soul_id, display_name)` for approval entries: the registry record's display name when
    /// present, else the configured default-soul name, else the raw id.
    pub(super) fn approval_soul_identity(&self, soul_id: &str) -> (String, String) {
        let from_registry = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.soul_record(soul_id)
                .map(|rec| rec.display_name)
                .filter(|name| !name.trim().is_empty())
        };
        if let Some(name) = from_registry {
            return (soul_id.to_owned(), name);
        }
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            let configured = self
                .config
                .lock_unpoisoned("owner config lock")
                .soul
                .name
                .trim()
                .to_owned();
            if !configured.is_empty() {
                return (soul_id.to_owned(), configured);
            }
        }
        (soul_id.to_owned(), soul_id.to_owned())
    }

    /// Pending approvals for a registered non-default soul (`events` and `valve` are scoped to
    /// that soul). Default soul callers use [`Self::approvals_pending`] for incremental caching.
    pub async fn approvals_pending_for_soul(
        &self,
        sid: &str,
    ) -> Result<Vec<crate::governance::PendingApprovalEntry>, AdminError> {
        self.require_soul_known(Some(sid))?;
        let eff_cfg = self.soul_effective_config(sid)?;
        let events = self
            .handle
            .read_events_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let secrets = crate::secrets::load_approval_secrets(Some(&self.secrets_path), |k| {
            std::env::var(k).ok()
        })
        .map_err(|e| AdminError::server(e.to_string()))?;
        let mac_key = crate::secrets::resolve_approval_mac_key(&secrets);
        let b2p = self.body_to_plugin_map();
        let (soul_id, soul_name) = self.approval_soul_identity(sid);
        Ok(crate::governance::pending_approvals_with_router_for_soul(
            &events,
            &self.owner_actor,
            &crate::governance::build_valve_config(eff_cfg.policy_sections()),
            mac_key,
            Some(self.handle.router()),
            &b2p,
            &soul_id,
            &soul_name,
        ))
    }

    pub async fn all_souls_memory_stats(
        &self,
    ) -> Result<std::collections::BTreeMap<String, crate::SoulMemoryStats>, AdminError> {
        self.handle
            .all_souls_memory_stats()
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    pub fn souls_list(&self) -> Result<Value, AdminError> {
        let mut out = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .list_value()?;
        if let Some(arr) = out.get_mut("souls").and_then(Value::as_array_mut) {
            for item in arr {
                if let Some(obj) = item.as_object_mut()
                    && obj.get("is_default").and_then(Value::as_bool) == Some(true)
                {
                    let existing = obj.get("config").cloned();
                    obj.insert(
                        "config".to_owned(),
                        self.default_soul_config_merged(existing.as_ref()),
                    );
                }
            }
        }
        Ok(out)
    }

    pub fn souls_get(&self, params: &Value) -> Result<Value, AdminError> {
        let soul_id = params
            .get("soul_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AdminError::invalid_params("missing string param 'soul_id'"))?;
        self.souls
            .lock_unpoisoned("souls registry lock")
            .get_value(soul_id)
    }

    /// Registers the live `soul_created` notification hook (web SSE bridge).
    pub fn set_soul_created_hook(&self, hook: OwnerLiveHook) {
        *self
            .soul_created_hook
            .lock_unpoisoned("soul created hook lock") = Some(hook);
    }

    /// Registers the live `schedule_fired` / `promise_alert` notification hook
    /// (web SSE bridge) invoked by the concierge schedule pump when a job comes due.
    pub fn set_schedule_fired_hook(&self, hook: OwnerLiveHook) {
        *self
            .schedule_fired_hook
            .lock_unpoisoned("schedule fired hook lock") = Some(hook);
    }

    /// Emits a live schedule-due notification to the registered web hook, if any.
    pub fn notify_schedule_fired(&self, payload: Value) {
        let hook = self
            .schedule_fired_hook
            .lock_unpoisoned("schedule fired hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(payload);
        }
    }

    pub fn souls_create(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let created = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .create_soul(params, "owner", true, now_ms)?;
        // Live sidebar update (BUG-07): notify the web SSE bridge immediately so the
        // new bot appears without a reload.
        let hook = self
            .soul_created_hook
            .lock_unpoisoned("soul created hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(json!({
                "type": "soul_created",
                "soul_id": created.get("soul_id").cloned().unwrap_or(Value::Null),
                "soul": created.clone(),
            }));
        }
        Ok(created)
    }

    pub fn souls_activate(&self, soul_id: &str) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .activate_soul(soul_id)
    }

    pub fn souls_update(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .update_soul(params, "owner", true, now_ms)
    }

    pub fn souls_delete(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .delete_soul(params, "owner", true, now_ms)
    }

    pub fn souls_grant(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .issue_grant(params, "owner", now_ms)
    }

    pub fn souls_grant_revoke(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .revoke_grant(params, "owner", now_ms)
    }

    /// Refuses unknown / tombstoned souls with [`crate::souls::ERR_SOUL_NOT_FOUND`].
    pub fn require_soul_known(&self, soul_id: Option<&str>) -> Result<(), AdminError> {
        match soul_id {
            Some(sid) if !self.soul_routable_known(sid) => Err(AdminError::soul_not_found(sid)),
            _ => Ok(()),
        }
    }
}
