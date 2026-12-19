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
    let cfg = owner.config_snapshot();
    let mut valve = json!({
        "mode": cfg.valve.mode,
        "max_chain_wakes": cfg.valve.max_chain_wakes,
        "guest_access": cfg.valve.guest_access,
        "cedar_abac": cfg.valve.cedar_abac,
        "line2_scope": cfg.valve.line2_scope,
        "taint_blocking": cfg.valve.taint_blocking,
        "pending_approval": cfg.valve.pending_approval,
        "budget_guard": cfg.valve.budget_guard,
        "chain_brake": cfg.valve.chain_brake,
        "quiet_hours": cfg.valve.quiet_hours,
        "quiet_hours_start": cfg.valve.quiet_hours_start,
        "quiet_hours_end": cfg.valve.quiet_hours_end,
        "proactive_cap": cfg.valve.proactive_cap,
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
                    json!({ "dictation": s.owner.config_snapshot().web.dictation }),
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
            match s.owner.souls_update(&params) {
                Ok(v) => ok_json(json!({ "ok": true, "soul": v })),
                Err(e) => admin_err(&e),
            }
        }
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
    let mut listed = s.owner.models_list();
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
