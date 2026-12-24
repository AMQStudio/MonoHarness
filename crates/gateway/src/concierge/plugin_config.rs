//! `system.plugin_config`: the settings of one plugin.
use super::*;
use crate::plugins::is_secret_like_plugin_key;

pub(super) async fn handle_plugin_config(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let action = extract_action_str(&args).unwrap_or("inspect");
    let Some(pid) = extract_plugin_id_arg(&args) else {
        return refuse(
            "MISSING_PLUGIN_ID",
            json!({ "code": "MISSING_PLUGIN_ID", "message": "plugin_id is required" }),
        );
    };
    if !is_valid_plugin_slug(pid) {
        return refuse(
            "INVALID_PLUGIN_ID",
            json!({ "code": "INVALID_PLUGIN_ID", "plugin_id": pid, "message": "invalid plugin_id" }),
        );
    }
    let soul_id = args
        .get("soul_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let result = match action {
        "inspect" => match owner.plugin_config_get(pid, soul_id) {
            Ok(mut settings) => {
                let declared = settings["config_schema"]
                    .as_array()
                    .is_some_and(|fields| !fields.is_empty());
                if !declared
                    && let Some(plugin) =
                        owner.effective_plugins().into_iter().find(|p| p.id == pid)
                {
                    let env = owner.plugin_env_context();
                    let setup = crate::readiness::probe_plugin_setup(&plugin, &env).await;
                    settings["config_schema"] = json!(setup.config_schema);
                }
                Ok(settings)
            }
            Err(e) => Err(e),
        },
        "set" => {
            let patch = match (
                args.get("patch").and_then(Value::as_object),
                args.get("key"),
            ) {
                (Some(patch), _) => patch.clone(),
                (None, Some(Value::String(key))) => args
                    .get("value")
                    .map(|value| (key.clone(), value.clone()))
                    .into_iter()
                    .collect(),
                _ => serde_json::Map::new(),
            };
            if patch.is_empty() {
                return refuse(
                    "EMPTY_PATCH",
                    json!({
                        "code": "EMPTY_PATCH",
                        "plugin_id": pid,
                        "message": "provide non-empty 'patch' object or 'key'/'value'",
                    }),
                );
            }
            // The person types a secret in a field of its own; it never passes the assistant.
            if let Some(key) = patch.keys().find(|k| is_secret_like_plugin_key(k)) {
                return refuse(
                    "SECRET_KEY_FORBIDDEN",
                    json!({
                        "code": "SECRET_KEY_FORBIDDEN",
                        "plugin_id": pid,
                        "key": key,
                        "message": format!("'{key}' looks like a secret; use system.interaction_request with kind='secret_input' instead"),
                    }),
                );
            }
            owner.plugin_config_set(pid, &patch, soul_id).await
        }
        other => {
            return refuse(
                "INVALID_ACTION",
                json!({
                    "code": "INVALID_ACTION",
                    "action": other,
                    "allowed": ["inspect", "set"],
                    "message": format!("unknown plugin_config action '{other}'"),
                }),
            );
        }
    };
    match result {
        Ok(mut settings) => {
            settings["action"] = json!(action);
            done(settings)
        }
        Err(e) => failed("PLUGIN_CONFIG_FAILED", e.message),
    }
}
