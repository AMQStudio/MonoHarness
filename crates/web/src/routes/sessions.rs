//! Session list, create, fork, import, rename and delete routes.
use super::*;

pub(super) fn compute_session_bell_fields(
    events: &[Value],
    schedules: &[Value],
    place: &str,
    soul_id: &str,
    read_event_id: u64,
) -> (usize, bool, usize) {
    let default_place = format!("web:{soul_id}");
    let active_schedule_count = schedules
        .iter()
        .filter(|s| s.get("status").and_then(Value::as_str) == Some("active"))
        .filter(|s| {
            let sp = s
                .get("place")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            sp == place || (sp.is_empty() && place == default_place)
        })
        .count();

    let mut in_scheduled_turn = false;
    let mut has_promise_alert = false;
    let mut unread_count = 0usize;
    for ev in events {
        if event_place(ev) != place {
            continue;
        }
        let kind = event_kind(ev).to_ascii_lowercase();
        if kind == "percept" {
            let txt = ev.get("payload").map_or_else(String::new, value_text);
            in_scheduled_turn = monoharness_gateway::fired_schedule(&txt).is_some();
        } else if kind == "action"
            && detail_field(ev, "capability_id").and_then(Value::as_str) == Some("chat.speak")
        {
            let eid = event_id_value(ev);
            if eid > read_event_id {
                if in_scheduled_turn {
                    has_promise_alert = true;
                } else {
                    unread_count += 1;
                }
            }
        }
    }
    (active_schedule_count, has_promise_alert, unread_count)
}

fn session_meta(s: &AppState) -> std::sync::MutexGuard<'_, crate::artifacts::SessionsMeta> {
    s.sessions.lock().unwrap_or_else(|e| e.into_inner())
}

fn session_obj(
    meta: &crate::artifacts::SessionsMeta,
    place: &str,
    soul_id: &str,
    last_activity_ms: u64,
    active_schedule_count: usize,
    has_promise_alert: bool,
    unread_count: usize,
) -> Value {
    let title = if place == CONCIERGE_PLACE {
        meta.title_for(place).unwrap_or("Concierge")
    } else {
        meta.title_for(place).unwrap_or(place)
    };
    let effective_activity = last_activity_ms.max(meta.activity_for(place));
    let mut obj = json!({
        "place": place,
        "soul_id": soul_id,
        "title": title,
        "last_activity_ms": effective_activity,
        "active_schedule_count": active_schedule_count,
        "has_promise_alert": has_promise_alert,
        "unread_count": unread_count,
        "untrusted": meta.is_untrusted(place),
        "manual_title": meta.is_manual_title(place),
    });
    if let Some(src) = meta.source_for(place) {
        obj["source"] = json!(src);
    }
    if let Some(parent) = meta
        .extra
        .get(place)
        .and_then(|e| e.get("forked_from"))
        .and_then(Value::as_str)
    {
        obj["forked_from"] = json!(parent);
    }
    if effective_activity > 0 {
        obj["updated_at"] = json!(effective_activity.to_string());
    }
    obj
}

pub async fn sessions_list_handler(
    State(s): State<AppState>,
    Path(soul_id): Path<String>,
) -> Response {
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    let schedules = monoharness_gateway::list_schedules(&s.owner, Some(&soul_id)).await;
    let meta = session_meta(&s);
    let mut places: Vec<String> = Vec::new();
    let mut latest_by_place: BTreeMap<String, u64> = BTreeMap::new();
    let push = |places: &mut Vec<String>, p: &str| {
        if !p.is_empty() && !meta.is_hidden(p) && !places.iter().any(|x| x == p) {
            places.push(p.to_owned());
        }
    };
    for ev in &events {
        let place = event_place(ev);
        let ts = event_timestamp_ms(ev);
        let owns_place = place == format!("web:{soul_id}")
            || place.starts_with(&format!("web:{soul_id}:"))
            || (!place.starts_with("web:") && event_audience(ev).iter().any(|a| a == &soul_id));
        if owns_place && !is_internal_place(&place) {
            latest_by_place
                .entry(place.clone())
                .and_modify(|cur| *cur = (*cur).max(ts))
                .or_insert(ts);
            push(&mut places, &place);
        }
    }
    let default_place = format!("web:{soul_id}");
    for (place, entry) in &meta.extra {
        let owns_extra = (!place.starts_with("web:") || soul_from_place(place) == soul_id)
            && !is_internal_place(place)
            && entry.get("soul_id").and_then(Value::as_str) == Some(soul_id.as_str());
        if !owns_extra {
            continue;
        }
        // Hide empty untitled sessions (duplicate "New chat" rows after reload);
        // keep the default place and any session that has events or something attached.
        let entry_title = entry.get("title").and_then(Value::as_str).unwrap_or("");
        let untitled = entry_title.is_empty() || entry_title == place.as_str();
        if !latest_by_place.contains_key(place)
            && untitled
            && place != &default_place
            && s.owner.handle().router().contexts_at(place).is_empty()
        {
            continue;
        }
        push(&mut places, place);
    }
    push(&mut places, &default_place);
    let mut sessions: Vec<Value> = places
        .iter()
        .map(|p| {
            let ts = latest_by_place.get(p).copied().unwrap_or(0);
            let read_eid = meta.read_event_id(p);
            let (sched_cnt, alert, unread) =
                compute_session_bell_fields(&events, &schedules, p, &soul_id, read_eid);
            session_obj(&meta, p, &soul_id, ts, sched_cnt, alert, unread)
        })
        .collect();
    sessions.sort_by(|a, b| {
        let ta = a
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let tb = b
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tb.cmp(&ta)
    });
    ok_json(json!({ "soul_id": soul_id, "sessions": sessions }))
}

pub async fn all_sessions_list_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(soul_id) = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        return sessions_list_handler(State(s), Path(soul_id.to_owned())).await;
    }
    let default_sid = default_soul_id(&s.owner);
    let mut soul_ids: Vec<String> = s
        .owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("soul_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    if !soul_ids.iter().any(|id| id == &default_sid) {
        soul_ids.insert(0, default_sid.clone());
    }
    let mut combined: Vec<Value> = Vec::new();
    let mut seen_places = std::collections::HashSet::new();
    for sid in soul_ids {
        if !s.owner.soul_routable_known(&sid) {
            continue;
        }
        let events = all_events_for_soul(&s.owner, &sid)
            .await
            .unwrap_or_default();
        let schedules = monoharness_gateway::list_schedules(&s.owner, Some(&sid)).await;
        let meta = session_meta(&s);
        let mut latest_by_place: BTreeMap<String, u64> = BTreeMap::new();
        let mut event_places: std::collections::HashSet<String> = std::collections::HashSet::new();
        for ev in &events {
            let place = event_place(ev);
            let ts = event_timestamp_ms(ev);
            if !is_internal_place(&place)
                && (place.starts_with(&format!("web:{sid}"))
                    || (!place.starts_with("web:") && event_audience(ev).iter().any(|a| a == &sid)))
            {
                event_places.insert(place.clone());
                latest_by_place
                    .entry(place)
                    .and_modify(|cur| *cur = (*cur).max(ts))
                    .or_insert(ts);
            }
        }
        let default_place = format!("web:{sid}");
        latest_by_place.entry(default_place.clone()).or_insert(0);
        for (place, entry) in &meta.extra {
            if is_internal_place(place)
                || entry.get("soul_id").and_then(Value::as_str) != Some(sid.as_str())
            {
                continue;
            }
            let entry_title = entry.get("title").and_then(Value::as_str).unwrap_or("");
            let untitled = entry_title.is_empty() || entry_title == place.as_str();
            if !event_places.contains(place) && untitled && place != &default_place {
                continue;
            }
            latest_by_place.entry(place.clone()).or_insert(0);
        }
        for (place, ts) in latest_by_place {
            if !meta.is_hidden(&place) && seen_places.insert(place.clone()) {
                let read_eid = meta.read_event_id(&place);
                let (sched_cnt, alert, unread) =
                    compute_session_bell_fields(&events, &schedules, &place, &sid, read_eid);
                combined.push(session_obj(
                    &meta, &place, &sid, ts, sched_cnt, alert, unread,
                ));
            }
        }
    }
    combined.sort_by(|a, b| {
        let ta = a
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let tb = b
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tb.cmp(&ta)
    });
    ok_json(json!({ "sessions": combined }))
}

pub async fn session_get_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let Some(soul_id) = resolve_soul_for_place(&s.owner, &place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    let last_activity_ms = events
        .iter()
        .filter(|ev| event_place(ev) == place)
        .map(event_timestamp_ms)
        .max()
        .unwrap_or(0);
    let schedules = monoharness_gateway::list_schedules(&s.owner, Some(&soul_id)).await;
    let meta = session_meta(&s);
    if meta.is_hidden(&place) {
        return err_json(StatusCode::NOT_FOUND, "session_not_found");
    }
    let read_eid = meta.read_event_id(&place);
    let (sched_cnt, alert, unread) =
        compute_session_bell_fields(&events, &schedules, &place, &soul_id, read_eid);
    ok_json(session_obj(
        &meta,
        &place,
        &soul_id,
        last_activity_ms,
        sched_cnt,
        alert,
        unread,
    ))
}

pub async fn sessions_create_handler(
    State(s): State<AppState>,
    Path(soul_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let explicit_place = body
        .get("place")
        .and_then(Value::as_str)
        .filter(|p| !p.trim().is_empty())
        .map(ToOwned::to_owned);
    let mut meta = session_meta(&s);
    let place = explicit_place.unwrap_or_else(|| {
        format!(
            "web:{soul_id}:{}",
            crate::auth::random_hex_32()[..8].to_owned()
        )
    });
    if place.len() > 128 || place.chars().any(char::is_whitespace) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_place");
    }
    let title = body.get("title").and_then(Value::as_str);
    let entry = meta.add_session(&soul_id, &place, title);
    ok_json(entry)
}

fn msg_id_matches(msg_id: Option<&Value>, target: &Value) -> bool {
    let Some(mid) = msg_id else {
        return false;
    };
    if mid == target {
        return true;
    }
    match (mid, target) {
        (Value::Number(n), Value::String(s)) => s.trim().parse::<u64>().ok() == n.as_u64(),
        (Value::String(s), Value::Number(n)) => s.trim().parse::<u64>().ok() == n.as_u64(),
        _ => false,
    }
}

pub async fn session_fork_handler(
    State(s): State<AppState>,
    Path(source_place): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let Some(soul_id) = resolve_soul_for_place(&s.owner, &source_place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let payload = body.map_or(Value::Null, |Json(v)| v);
    let up_to_message_id = payload
        .get("up_to_message_id")
        .filter(|v| !v.is_null())
        .cloned();
    let events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let mut messages = messages_from_events(&events, &source_place, &owner_actor);
    if let Some(target_id) = up_to_message_id.as_ref() {
        let Some(pos) = messages
            .iter()
            .position(|m| msg_id_matches(m.get("id"), target_id))
        else {
            return err_json(StatusCode::NOT_FOUND, "message_not_found");
        };
        messages.truncate(pos + 1);
    }

    let new_place = format!(
        "web:{soul_id}:{}",
        crate::auth::random_hex_32()[..8].to_owned()
    );
    let (fork_title, is_untrusted, source_tag) = {
        let meta = session_meta(&s);
        let parent_title = meta
            .title_for(&source_place)
            .unwrap_or(source_place.as_str())
            .to_owned();
        let explicit = payload
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned);
        let title = explicit.unwrap_or_else(|| format!("{parent_title} (Fork)"));
        (
            title,
            meta.is_untrusted(&source_place),
            meta.source_for(&source_place).map(ToOwned::to_owned),
        )
    };

    let base_ts = now_ms(&s.owner);
    let seed_items: Vec<monoharness_gateway::runtime::SeedSessionMessage> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, m)| {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let text = m
                .get("text")
                .or_else(|| m.get("content"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())?
                .to_owned();
            let ts = m
                .get("timestamp_ms")
                .and_then(Value::as_u64)
                .filter(|&v| v > 0)
                .unwrap_or_else(|| base_ts.saturating_add(u64::try_from(idx).unwrap_or(0)));
            Some(monoharness_gateway::runtime::SeedSessionMessage {
                role: role.to_owned(),
                text,
                timestamp_ms: ts,
                untrusted: is_untrusted,
                source: source_tag.clone(),
            })
        })
        .collect();
    let count = seed_items.len();
    if let Err(err) = s
        .owner
        .session_seed_messages(&soul_id, &new_place, seed_items)
        .await
    {
        return admin_err(&err);
    }

    let router = s.owner.handle().router();
    if let Err(e) = router.copy_contexts(&source_place, &new_place) {
        return admin_err(&AdminError::server(e.to_string()));
    }
    let entry = {
        let mut meta = session_meta(&s);
        let mut ent = meta.add_session(&soul_id, &new_place, Some(&fork_title));
        if is_untrusted {
            meta.mark_untrusted(&new_place, source_tag.as_deref());
            ent["untrusted"] = json!(true);
        }
        meta.mark_forked(&new_place, &source_place);
        ent["forked_from"] = json!(source_place);
        ent
    };

    ok_json(json!({
        "ok": true,
        "id": new_place,
        "place": new_place,
        "soul_id": soul_id,
        "title": fork_title,
        "forked_from": source_place,
        "untrusted": is_untrusted,
        "message_count": count,
        "session": entry,
    }))
}

pub async fn session_import_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let Some(raw_msgs) = body.get("messages").and_then(Value::as_array) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_messages_array");
    };
    let soul_id = body
        .get("soul_id")
        .or_else(|| body.get("soul"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map_or_else(|| default_soul_id(&s.owner), ToOwned::to_owned);
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("Imported Chat")
        .to_owned();
    let source = body
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("public_share")
        .to_owned();
    let new_place = body
        .get("place")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map_or_else(
            || {
                format!(
                    "web:{soul_id}:{}",
                    crate::auth::random_hex_32()[..8].to_owned()
                )
            },
            ToOwned::to_owned,
        );
    if new_place.len() > 128 || new_place.chars().any(char::is_whitespace) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_place");
    }

    let base_ts = now_ms(&s.owner);
    let mut seed_items = Vec::with_capacity(raw_msgs.len());
    for (idx, item) in raw_msgs.iter().enumerate() {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("user");
        let text = item
            .get("text")
            .or_else(|| item.get("content"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let ts = item
            .get("timestamp_ms")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .unwrap_or_else(|| base_ts.saturating_add(u64::try_from(idx).unwrap_or(0)));
        seed_items.push(monoharness_gateway::runtime::SeedSessionMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            timestamp_ms: ts,
            untrusted: true,
            source: Some(source.clone()),
        });
    }
    let count = seed_items.len();
    if let Err(err) = s
        .owner
        .session_seed_messages(&soul_id, &new_place, seed_items)
        .await
    {
        return admin_err(&err);
    }

    let entry = {
        let mut meta = session_meta(&s);
        let mut ent = meta.add_session(&soul_id, &new_place, Some(&title));
        meta.mark_untrusted(&new_place, Some(&source));
        ent["untrusted"] = json!(true);
        ent["source"] = json!(source);
        ent
    };

    ok_json(json!({
        "ok": true,
        "id": new_place,
        "place": new_place,
        "soul_id": soul_id,
        "title": title,
        "source": source,
        "taint": "untrusted",
        "untrusted": true,
        "message_count": count,
        "session": entry,
    }))
}

pub async fn session_patch_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(title) = body.get("title").and_then(Value::as_str) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_title");
    };
    session_meta(&s).rename(&place, title);
    ok_json(json!({ "place": place, "title": title }))
}

/// `?delete_files=1|true|yes` on `DELETE /api/sessions/{place}`.
#[derive(serde::Deserialize)]
pub struct SessionDeleteQuery {
    delete_files: Option<String>,
}

/// Optional JSON body `{ "delete_files": true }` on the same route; anything else means `false`.
#[derive(serde::Deserialize)]
struct SessionDeleteBody {
    #[serde(default)]
    delete_files: bool,
}

pub async fn session_delete_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Query(q): Query<SessionDeleteQuery>,
    body: Bytes,
) -> Response {
    let delete_files_query = q
        .delete_files
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let delete_files_body =
        serde_json::from_slice::<SessionDeleteBody>(&body).is_ok_and(|b| b.delete_files);
    let delete_files = delete_files_query || delete_files_body;
    let soul = soul_from_place(&place);
    if let Err(e) = s.owner.handle().router().forget_contexts(&place) {
        return admin_err(&AdminError::server(e.to_string()));
    }
    session_meta(&s).hide(&place);
    emit_plugin_event(
        &s,
        "session.deleted",
        json!({ "place": place, "soul_id": soul, "delete_files": delete_files }),
    );
    ok_json(json!({ "ok": true, "place": place, "delete_files": delete_files }))
}

/// Publishes a host lifecycle event (`session.deleted`, `soul.deleted`, `turn.completed`)
/// to each enabled, running plugin subscribed via `[contributes.events].observe`
/// without blocking the caller.
pub(crate) fn emit_plugin_event_for_owner(
    owner: &std::sync::Arc<monoharness_gateway::GatewayOwner>,
    event: &str,
    payload: Value,
) {
    let subscribers = owner.plugin_observers_for_event(event);
    if subscribers.is_empty() {
        return;
    }
    let sup = owner.supervisor();
    for plugin_id in subscribers {
        let Some(info) = sup.info(&plugin_id) else {
            continue;
        };
        if !info.enabled || !matches!(info.state, monoharness_gateway::PluginState::Running) {
            continue;
        }
        let body_id = info
            .body_id
            .as_deref()
            .map(monoharness_protocol::BodyId::new)
            .unwrap_or_else(|| monoharness_protocol::BodyId::new(&plugin_id));
        let owner = std::sync::Arc::clone(owner);
        let event_owned = event.to_owned();
        let payload_clone = payload.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                if let Err(err) = owner
                    .handle()
                    .router()
                    .notify_body_event(&body_id, &event_owned, payload_clone)
                    .await
                {
                    owner.runlog().warn(
                        "gateway",
                        &format!(
                            "plugin event '{event_owned}' delivery to '{plugin_id}' failed: {err}"
                        ),
                    );
                }
            });
        }
    }
}

/// Convenience wrapper for HTTP handlers holding [`AppState`].
pub(crate) fn emit_plugin_event(s: &AppState, event: &str, payload: Value) {
    emit_plugin_event_for_owner(&s.owner, event, payload);
}
