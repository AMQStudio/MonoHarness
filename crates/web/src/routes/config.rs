//! Config schema/get/patch, provider and model routes.
use super::*;

pub async fn config_schema_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.config_schema())
}

/// Effective `[valve]` state for the WebUI approval-preset selector: the
/// live gateway snapshot overlaid with the soul's own valve patch (soul
/// scope), so the UI can reflect the active preset truthfully instead of
/// guessing from the raw TOML text `config.get` returns.
fn valve_projection(owner: &GatewayOwner, soul_config: Option<&Value>) -> Value {
    let valve_cfg = owner.valve_settings();
    let mut valve = json!({
        "mode": valve_cfg.mode,
        "max_chain_wakes": valve_cfg.max_chain_wakes,
        "owner_takeover_minutes": valve_cfg.owner_takeover_minutes,
        "answer_everyone": valve_cfg.answer_everyone,
        "never_answer": valve_cfg.never_answer,
        "always_answer": valve_cfg.always_answer,
        "guest_in": valve_cfg.guest_in,
        "cedar_abac": valve_cfg.cedar_abac,
        "line2_scope": valve_cfg.line2_scope,
        "taint_blocking": valve_cfg.taint_blocking,
        "pending_approval": valve_cfg.pending_approval,
        "budget_guard": valve_cfg.budget_guard,
        "chain_brake": valve_cfg.chain_brake,
        "quiet_hours": valve_cfg.quiet_hours,
        "quiet_hours_start": valve_cfg.quiet_hours_start,
        "quiet_hours_end": valve_cfg.quiet_hours_end,
        "proactive_cap": valve_cfg.proactive_cap,
    });
    if let Some(patch) = soul_config
        .and_then(|c| c.get("valve"))
        .and_then(Value::as_object)
        && let Some(obj) = valve.as_object_mut()
    {
        for (key, value) in patch {
            obj.insert(key.clone(), value.clone());
        }
    }
    valve
}

pub async fn config_get_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = serde_json::Map::new();
    let queried_soul = q
        .get("soul_id")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_SOUL_ID);
    if let Some(sid) = q.get("soul_id").and_then(Value::as_str) {
        params.insert("soul_id".to_owned(), json!(sid));
    }
    let stats_map = s.owner.all_souls_memory_stats().await.ok();
    match s.owner.config_get_soul(&Value::Object(params)) {
        Ok(mut v) => {
            let soul_config = v.get("soul_config").cloned();
            let valve = valve_projection(&s.owner, soul_config.as_ref());
            if let Some(obj) = v.as_object_mut() {
                obj.insert("valve".to_owned(), valve);
                obj.insert(
                    "web".to_owned(),
                    json!({ "dictation": s.owner.web_settings().dictation }),
                );
                if let Some(stats) = stats_map.as_ref().and_then(|m| m.get(queried_soul)) {
                    inject_memory_stats(obj, stats);
                }
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn config_patch_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match soul_id {
        None | Some(DEFAULT_SOUL_ID) => match s.owner.config_apply(&body).await {
            Ok(report) => ok_json(json!({ "ok": true, "reload": report })),
            Err(e) => admin_err(&e),
        },
        Some(sid) => {
            let epoch = s
                .owner
                .config_get_soul(&json!({ "soul_id": sid }))
                .ok()
                .and_then(|v| v.get("epoch").and_then(Value::as_u64));
            let mut params = json!({ "soul_id": sid, "config_patch": body });
            if let Some(epoch) = epoch {
                params["expected_epoch"] = json!(epoch);
            }
            match s.owner.souls_update(&params).await {
                Ok(v) => ok_json(json!({ "ok": true, "soul": v })),
                Err(e) => admin_err(&e),
            }
        }
    }
}

/// `GET /api/providers/presets`: embedded provider presets with whether each is already added.
pub async fn providers_presets_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.providers_presets())
}

/// `POST /api/providers` `{preset_id, api_key?}`: add a preset provider to the
/// registry (and store the key when given). The key is never echoed back.
pub async fn providers_add_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    if let Some(custom) = body.get("custom") {
        let spec: monoharness_gateway::provider_presets::CustomProvider =
            match serde_json::from_value(custom.clone()) {
                Ok(spec) => spec,
                Err(_) => return err_json(StatusCode::BAD_REQUEST, "invalid_custom_provider"),
            };
        return match s.owner.provider_add_custom(&spec).await {
            Ok(v) => ok_json(v),
            Err(e) => admin_err(&e),
        };
    }
    let Some(preset_id) = body.get("preset_id").and_then(Value::as_str) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_preset_id");
    };
    let api_key = match body.get("api_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(api_key)) => Some(api_key.as_str()),
        Some(_) => return err_json(StatusCode::BAD_REQUEST, "invalid_api_key"),
    };
    match s.owner.provider_add_from_preset(preset_id, api_key).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `PATCH /api/providers/{id}` `{enabled}`: switch a registry provider on or off.
pub async fn provider_enabled_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_enabled");
    };
    match s.owner.provider_set_enabled(&id, enabled).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `GET /api/providers/{id}/models`: discovered models and existing aliases for one provider.
pub async fn provider_models_list_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match s.owner.provider_models_list(&id).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `PATCH /api/providers/{id}/models` `{model_id, enabled}`: enable (creating an immutable alias
/// and updating `models.lock`) or disable (retiring) a model for one provider.
pub async fn provider_model_enabled_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(model_id) = body.get("model_id").and_then(Value::as_str) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_model_id");
    };
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_enabled");
    };
    match s
        .owner
        .provider_set_model_enabled(&id, model_id, enabled)
        .await
    {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `GET /api/providers`: the registry's providers with key state (never key material).
pub async fn providers_list_handler(State(s): State<AppState>) -> Response {
    match s.owner.providers_list() {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_secret_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(api_key) = body
        .get("api_key")
        .or_else(|| body.get("key"))
        .and_then(Value::as_str)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_api_key");
    };
    match s.owner.secrets_set(&id, api_key).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `GET /api/models`: model aliases of the registry (`alias`, `display_name`, `efforts`,
/// `supports_reasoning`, `floating`, `retired`, `current`). Upstream model ids and routes are
/// never exposed; in hosted mode only entitled aliases are listed.
pub async fn models_list_handler(State(s): State<AppState>) -> Response {
    let mut listed = s.owner.models_list().await;
    if s.hosted.is_some() {
        let snapshot = s.tenant_policy.snapshot();
        if let Some(rows) = listed.get_mut("models").and_then(Value::as_array_mut) {
            rows.retain(|m| {
                m.get("alias")
                    .and_then(Value::as_str)
                    .is_some_and(|alias| snapshot.allows_model(None, alias))
            });
        }
    }
    ok_json(listed)
}
