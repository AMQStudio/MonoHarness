//! Soul list, create, update and delete routes.
use super::*;

pub(super) fn inject_memory_stats(obj: &mut Map<String, Value>, stats: &SoulMemoryStats) {
    for (key, count) in [
        ("memory_events", stats.memory_events),
        ("events_count", stats.memory_events),
        ("memory_facts", stats.memory_facts),
        ("facts_count", stats.memory_facts),
        ("memory_embeddings", stats.memory_embeddings),
        ("embeddings_count", stats.memory_embeddings),
    ] {
        obj.insert(key.to_owned(), json!(count));
    }
}

pub async fn souls_list_handler(State(s): State<AppState>) -> Response {
    let mut v = match s.owner.souls_list() {
        Ok(v) => v,
        Err(e) => return admin_err(&e),
    };
    let stats_map = s.owner.all_souls_memory_stats().await.unwrap_or_default();
    if let Some(arr) = v.get_mut("souls").and_then(Value::as_array_mut) {
        for item in arr {
            if let Some(obj) = item.as_object_mut() {
                let id = obj
                    .get("soul_id")
                    .or_else(|| obj.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_SOUL_ID)
                    .to_owned();
                let stats = stats_map.get(&id).cloned().unwrap_or_default();
                inject_memory_stats(obj, &stats);
                let peers = obj
                    .get("config")
                    .and_then(|c| c.get("peers"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let look = obj
                    .get("config")
                    .and_then(|c| c.get("look"))
                    .filter(|v| v.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({ "icon": "bot", "color": "#4f46e5" }));
                let limit = obj
                    .get("config")
                    .and_then(|c| c.get("daily_limit"))
                    .and_then(Value::as_f64);
                let (trouble, today_usd, month_usd) = s
                    .owner
                    .handle()
                    .soul_health()
                    .snapshot(&id, now_ms(&s.owner));
                obj.insert("peers".to_owned(), json!(peers));
                obj.insert("look".to_owned(), look);
                obj.insert(
                    "trouble".to_owned(),
                    trouble.map_or(Value::Null, |t| serde_json::to_value(t).unwrap_or(Value::Null)),
                );
                obj.insert(
                    "usage".to_owned(),
                    json!({ "today": today_usd, "month": month_usd, "limit": limit }),
                );
            }
        }
    }
    ok_json(v)
}

fn with_idempotency(mut params: Value) -> Value {
    if let Some(obj) = params.as_object_mut()
        && !obj.contains_key("idempotency_key")
    {
        obj.insert(
            "idempotency_key".to_owned(),
            json!(format!("web-{}", &crate::auth::random_hex_32()[..16])),
        );
    }
    params
}

/// Lifts the WebUI's flat soul profile fields onto the gateway's canonical
/// soul params: `name` → `display_name`, and `instructions`/`timezone`/
/// `model`/`effort` into the allowlisted `config_patch` sections. Without
/// this the gateway silently dropped `name` and `instructions` on create
/// (new souls appeared as `bot-N`) and rejected edits. `bio`/`avatar_url`
/// stay top-level — the gateway's `with_profile_patch` lifts those itself.
fn normalize_soul_params(params: &mut Map<String, Value>) {
    if !params.contains_key("display_name")
        && let Some(name) = params.get("name").and_then(Value::as_str)
        && !name.trim().is_empty()
    {
        params.insert("display_name".to_owned(), json!(name));
    }
    let take_str = |params: &mut Map<String, Value>, key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };
    let instructions = take_str(params, "instructions");
    let timezone = take_str(params, "timezone").filter(|v| !v.trim().is_empty());
    let alias = take_str(params, "model").filter(|v| !v.trim().is_empty());
    let effort = take_str(params, "effort").filter(|v| !v.trim().is_empty());
    let peers = params.get("peers").and_then(Value::as_bool);
    let look = params.get("look").filter(|v| v.is_object()).cloned();
    let daily_limit = params.get("daily_limit").cloned();
    let bio_null = params.get("bio").is_some_and(Value::is_null);
    let avatar_null = params.get("avatar_url").is_some_and(Value::is_null);
    if instructions.is_none()
        && timezone.is_none()
        && alias.is_none()
        && effort.is_none()
        && peers.is_none()
        && look.is_none()
        && daily_limit.is_none()
        && !bio_null
        && !avatar_null
    {
        return;
    }
    let mut patch = match params.get("config_patch") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    if let Some(p) = peers {
        patch.insert("peers".to_owned(), json!(p));
    }
    if let Some(l) = look {
        patch.insert("look".to_owned(), l);
    }
    if let Some(dl) = daily_limit {
        patch.insert("daily_limit".to_owned(), dl);
    }
    if bio_null {
        patch.insert("bio".to_owned(), Value::Null);
    }
    if avatar_null {
        patch.insert("avatar_url".to_owned(), Value::Null);
    }
    if instructions.is_some() || timezone.is_some() {
        let mut soul = match patch.get("soul") {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        if let Some(v) = instructions {
            soul.insert("instructions".to_owned(), json!(v));
        }
        if let Some(v) = timezone {
            soul.insert("timezone".to_owned(), json!(v));
        }
        patch.insert("soul".to_owned(), Value::Object(soul));
    }
    if alias.is_some() || effort.is_some() {
        let mut model_section = match patch.get("model") {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        if let Some(v) = alias {
            model_section.insert("alias".to_owned(), json!(v));
        }
        // Only reasoning-effort values the soul allowlist accepts.
        if let Some(v) = effort
            && matches!(
                v.as_str(),
                "auto" | "none" | "minimal" | "low" | "medium" | "high" | "max" | "xhigh"
            )
        {
            model_section.insert("reasoning_effort".to_owned(), json!(v));
        }
        patch.insert("model".to_owned(), Value::Object(model_section));
    }
    params.insert("config_patch".to_owned(), Value::Object(patch));
}

/// Current registry epoch for `id` (optimistic-concurrency token for
/// `souls.update`), when the soul is known.
fn soul_epoch(owner: &GatewayOwner, id: &str) -> Option<u64> {
    owner
        .souls_get(&json!({ "soul_id": id }))
        .ok()
        .and_then(|v| v.get("epoch").and_then(Value::as_u64))
}

pub async fn souls_create_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let mut params = body.as_object().cloned().unwrap_or_default();
    normalize_soul_params(&mut params);
    match s
        .owner
        .souls_create(&with_idempotency(Value::Object(params)))
    {
        Ok(v) => {
            let activated = v
                .get("soul_id")
                .and_then(Value::as_str)
                .and_then(|id| s.owner.souls_activate(id).ok())
                .unwrap_or(v);
            (StatusCode::CREATED, Json(activated)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn souls_update_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let mut params = body.as_object().cloned().unwrap_or_default();
    params.insert("soul_id".to_owned(), json!(id.clone()));
    normalize_soul_params(&mut params);
    // The gateway requires `expected_epoch`; mirror the soul-config path and
    // inject the current epoch when the client did not send one. On an epoch
    // mismatch (stale client state) refresh the epoch and retry exactly once
    // so a normal edit succeeds instead of surfacing a raw conflict error.
    for attempt in 0..2 {
        if params
            .get("expected_epoch")
            .and_then(Value::as_u64)
            .is_none()
            && let Some(epoch) = soul_epoch(&s.owner, &id)
        {
            params.insert("expected_epoch".to_owned(), json!(epoch));
        }
        let candidate = with_idempotency(Value::Object(params.clone()));
        match s.owner.souls_update(&candidate) {
            Ok(v) => return ok_json(v),
            Err(e) => {
                let stale = e.message.contains("epoch mismatch");
                if !(attempt == 0 && stale) {
                    return admin_err(&e);
                }
                params.remove("expected_epoch");
            }
        }
    }
    err_json(StatusCode::INTERNAL_SERVER_ERROR, "soul_update_failed")
}

pub async fn souls_delete_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if id == default_soul_id(&s.owner) {
        return err_json(StatusCode::BAD_REQUEST, "cannot_delete_default_soul");
    }
    // An unknown assistant has no epoch; the registry then answers with its own error.
    let params = json!({ "soul_id": id, "expected_epoch": soul_epoch(&s.owner, &id).unwrap_or(0) });
    match s.owner.souls_delete(&with_idempotency(params)) {
        Ok(v) => {
            crate::routes::sessions::emit_plugin_event(
                &s,
                "soul.deleted",
                json!({ "soul_id": id }),
            );
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}
