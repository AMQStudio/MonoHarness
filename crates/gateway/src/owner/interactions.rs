//! Interactive cards and shared user memory records.
use super::*;

impl GatewayOwner {
    /// Returns the owner's [`crate::interactions::InteractionManager`].
    #[must_use]
    pub fn interactions(&self) -> &crate::interactions::InteractionManager {
        &self.interactions
    }

    fn user_memory_store(&self) -> Result<Arc<crate::user_memory::UserMemoryStore>, AdminError> {
        self.handle
            .user_memory()
            .clone()
            .ok_or_else(|| AdminError::server("user memory store unavailable"))
    }

    /// Deletes a previously promoted shared user-memory fact by its event id string.
    pub fn forget_kept_memory(&self, id: &str) -> Result<bool, String> {
        let fact_id = id
            .parse::<u64>()
            .map_err(|_| format!("invalid kept memory id '{id}'"))?;
        let um = self
            .handle
            .user_memory()
            .clone()
            .ok_or_else(|| "user memory store unavailable".to_owned())?;
        um.forget_fact(fact_id, self.handle.clock().now().as_millis())
    }

    /// Records one shared user fact (owner socket only). Provenance is
    /// mandatory: origin soul is validated against the registry when given.
    pub fn user_memory_record(&self, params: &Value) -> Result<Value, AdminError> {
        let um = self.user_memory_store()?;
        let person_id = required_str(params, "person_id")?.to_owned();
        let category = params
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("fact")
            .to_owned();
        if !crate::user_memory::USER_MEMORY_CATEGORIES.contains(&category.as_str()) {
            return Err(AdminError::invalid_params(format!(
                "unknown user memory category '{category}'"
            )));
        }
        let text = required_str(params, "text")?.to_owned();
        let origin_soul_id = params
            .get("origin_soul_id")
            .and_then(Value::as_str)
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        if !self.soul_routable_known(&origin_soul_id) {
            return Err(AdminError::soul_not_found(&origin_soul_id));
        }
        um.record(&crate::user_memory::UserFact {
            person_id,
            category,
            key: params
                .get("key")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            text,
            origin_soul_id,
            source_event_id: params.get("source_event_id").and_then(Value::as_u64),
            created_ms: params
                .get("created_ms")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| self.handle.clock().now().as_millis()),
        })
        .map_err(AdminError::server)?;
        Ok(json!({ "ok": true }))
    }

    /// Lists current shared user facts for a person (owner socket only).
    pub fn user_memory_list(&self, params: &Value) -> Result<Value, AdminError> {
        let um = self.user_memory_store()?;
        let person_id = params
            .get("person_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let categories: Option<Vec<String>> =
            params.get("categories").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            });
        let facts = um.all_facts(person_id, categories.as_deref());
        Ok(json!({ "facts": facts }))
    }

    /// Lists active and recent surface-agnostic interactions (never containing secrets).
    #[must_use]
    pub fn interactions_list(&self) -> Value {
        json!({ "interactions": self.interactions.list() })
    }

    /// Submits a user response to an open interaction (`SecretInput`, `Form`, or `LiveStatus`).
    ///
    /// For `SecretInput`, writes directly to `secrets.toml` (`0600`) and stores zero secret bytes.
    pub async fn interactions_submit(&self, params: &Value) -> Result<Value, AdminError> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdminError::invalid_params("missing string param 'id'"))?;
        let Some(session) = self.interactions.get(id) else {
            return Err(AdminError::invalid_params(format!(
                "unknown interaction '{id}'"
            )));
        };
        if !session.state.is_open() {
            return Err(AdminError::invalid_params(format!(
                "interaction '{id}' is already closed"
            )));
        }
        if let Some(sid) = params.get("soul_id").and_then(Value::as_str)
            && !self.soul_routable_known(sid)
        {
            return Err(AdminError::soul_not_found(sid));
        }
        let now_ms = self.handle.clock().now().as_millis();
        let updated = match &session.kind {
            crate::interactions::InteractionKind::SecretInput { section, key, .. } => {
                let raw_val = params
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AdminError::invalid_params("missing non-empty secret 'value'")
                    })?;
                let soul = session.soul_id.as_deref();
                if section == "provider" {
                    self.secrets_set(key, raw_val).await?;
                } else {
                    self.secrets_set_for(soul, section, key, raw_val)?;
                }
                let updated = self
                    .interactions
                    .complete(id, format!("Saved secret '{key}' (redacted)"), None, now_ms)
                    .ok_or_else(|| AdminError::server("failed to finalize interaction"))?;
                if let Some(pid) = session.auto_start_plugin.as_deref() {
                    if let Some(supervisor) = self.supervisor_with(pid, soul) {
                        let _ = supervisor.restart(pid).await;
                    } else if let Some(soul) = soul {
                        self.wake_assistant(soul);
                    }
                } else if let Some(pid) = session.plugin_id.as_deref() {
                    self.restart_where_running(pid, soul).await;
                }
                Some(updated)
            }
            crate::interactions::InteractionKind::Form { .. } => {
                let values = params
                    .get("values")
                    .cloned()
                    .or_else(|| params.get("value").cloned())
                    .unwrap_or(Value::Null);
                self.interactions
                    .complete(id, "Form submitted", Some(values), now_ms)
            }
            crate::interactions::InteractionKind::LiveStatus { .. } => {
                let confirmed = params
                    .get("confirmed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if confirmed {
                    self.interactions.complete(
                        id,
                        "Confirmed by owner",
                        Some(json!({ "confirmed": true })),
                        now_ms,
                    )
                } else {
                    self.interactions.cancel(id, now_ms)
                }
            }
            crate::interactions::InteractionKind::QrOrCode { .. }
            | crate::interactions::InteractionKind::OAuthLink { .. } => {
                return Err(AdminError::invalid_params(
                    "streaming QR/OAuth interactions complete automatically or via interactions.cancel",
                ));
            }
        }
        .ok_or_else(|| AdminError::server("failed to finalize interaction"))?;
        Ok(json!({ "ok": true, "interaction": updated }))
    }

    /// Cancels an active interaction and terminates any attached plugin setup subprocess.
    pub fn interactions_cancel(&self, id: &str) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let Some(updated) = self.interactions.cancel(id, now_ms) else {
            return Err(AdminError::invalid_params(format!(
                "unknown interaction '{id}'"
            )));
        };
        Ok(json!({ "ok": true, "interaction": updated }))
    }
}

fn required_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, AdminError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AdminError::invalid_params(format!("missing string param '{key}'")))
}
