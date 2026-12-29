//! Explicit owner-takeover, return-to-assistant, and owner-direct-reply routes for connected-app chats.
use super::*;

pub async fn takeover_get_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
) -> Response {
    let soul_id = resolve_soul_for_task_place(&s.owner, &place).await;
    match s.owner.takeover_status(soul_id.as_deref(), &place).await {
        Ok(mut snap) => {
            if !monoharness_gateway::concierge::chats::is_connected_app(&place) {
                snap.can_reply = false;
            }
            ok_json(json!(snap))
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn takeover_start_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    if !monoharness_gateway::concierge::chats::is_connected_app(&place) {
        return err_json(StatusCode::CONFLICT, "not_connected_app");
    }
    let Some(soul_id) = resolve_soul_for_task_place(&s.owner, &place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let duration_minutes = match body
        .as_ref()
        .and_then(|Json(v)| v.get("duration_minutes"))
        .filter(|v| !v.is_null())
    {
        None => None,
        Some(v) => match v.as_u64().filter(|n| (1..=1_440).contains(n)) {
            Some(n) => Some(n as u32),
            None => return err_json(StatusCode::BAD_REQUEST, "invalid_duration_minutes"),
        },
    };
    s.turns
        .cancel_active_for_place(&soul_id, &place, now_ms(&s.owner));
    match s
        .owner
        .takeover_start(&soul_id, &place, duration_minutes)
        .await
    {
        Ok(snap) => ok_json(json!(snap)),
        Err(e) => admin_err(&e),
    }
}

pub async fn takeover_return_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
) -> Response {
    if !monoharness_gateway::concierge::chats::is_connected_app(&place) {
        return err_json(StatusCode::CONFLICT, "not_connected_app");
    }
    let Some(soul_id) = resolve_soul_for_task_place(&s.owner, &place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    match s.owner.takeover_return(&soul_id, &place).await {
        Ok((snap, catchup_triggered)) => {
            let mut val = json!(snap);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("catchup_triggered".to_owned(), json!(catchup_triggered));
            }
            ok_json(val)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn owner_reply_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !monoharness_gateway::concierge::chats::is_connected_app(&place) {
        return err_json(StatusCode::CONFLICT, "not_connected_app");
    }
    let Some(raw_text) = body
        .get("text")
        .or_else(|| body.get("message"))
        .or_else(|| body.get("content"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_text");
    };
    let Some(soul_id) = resolve_soul_for_task_place(&s.owner, &place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    s.turns
        .cancel_active_for_place(&soul_id, &place, now_ms(&s.owner));
    match s
        .owner
        .owner_reply_to_place(&soul_id, &place, &raw_text)
        .await
    {
        Ok((event_id, timestamp_ms, takeover)) => ok_json(json!({
            "place": place,
            "message_id": event_id.to_string(),
            "text": raw_text,
            "timestamp_ms": timestamp_ms,
            "takeover": takeover,
        })),
        Err(e) if e.code == monoharness_gateway::ERR_CAPABILITY_UNAVAILABLE => {
            err_json(StatusCode::CONFLICT, "app_not_connected")
        }
        Err(e) if e.message.starts_with("send_failed:") => {
            err_code_json(StatusCode::BAD_GATEWAY, "send_failed", &e.message)
        }
        Err(e) => admin_err(&e),
    }
}
