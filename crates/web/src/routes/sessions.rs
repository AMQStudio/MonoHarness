//! Session list, create, fork, import, rename and delete routes.
use super::*;

/// The words of a message without its Markdown marks. Code and diagrams are left out, unless the
/// message has nothing else.
pub(super) fn strip_markdown_plain(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut code = String::new();
    let mut in_fence = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if in_fence {
            code.push_str(trimmed);
            code.push(' ');
            continue;
        }
        let mut s = trimmed.trim_start_matches('#').trim_start();
        s = s.trim_start_matches('>').trim_start();
        if let Some(rest) = s
            .strip_prefix("- ")
            .or_else(|| s.strip_prefix("* "))
            .or_else(|| s.strip_prefix("+ "))
        {
            s = rest;
        }
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '[' {
                let mut label = String::new();
                let mut closed = false;
                for nc in chars.by_ref() {
                    if nc == ']' {
                        closed = true;
                        break;
                    }
                    label.push(nc);
                }
                if closed && chars.peek() == Some(&'(') {
                    chars.next();
                    for nc in chars.by_ref() {
                        if nc == ')' {
                            break;
                        }
                    }
                    out.push_str(&label);
                } else {
                    out.push('[');
                    out.push_str(&label);
                    if closed {
                        out.push(']');
                    }
                }
                continue;
            }
            if matches!(c, '*' | '_' | '`' | '~') {
                continue;
            }
            out.push(c);
        }
        out.push(' ');
    }
    if out.trim().is_empty() {
        out = code;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncates `text` to at most `max_chars` Unicode scalar values (never splits UTF-8/emoji).
pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        head.trim_end().to_owned()
    } else {
        head
    }
}

/// Single-pass per-place summary state computed while iterating `events`.
#[derive(Default)]
struct PlaceSummaryStats {
    last_activity_ms: u64,
    in_scheduled_turn: bool,
    has_promise_alert: bool,
    unread_count: usize,
    last_message: Option<Value>,
}

fn compute_place_summaries(
    events: &[Value],
    soul_id: &str,
    owner_actor: &str,
    meta: &crate::artifacts::SessionsMeta,
) -> BTreeMap<String, PlaceSummaryStats> {
    let mut map: BTreeMap<String, PlaceSummaryStats> = BTreeMap::new();
    for ev in events {
        let place = event_place(ev);
        if place.is_empty() || is_internal_place(&place) {
            continue;
        }
        let ts = event_timestamp_ms(ev);
        let st = map.entry(place.clone()).or_default();
        if ts > st.last_activity_ms {
            st.last_activity_ms = ts;
        }
        let kind = event_kind(ev).to_ascii_lowercase();
        let read_eid = meta.read_event_id(&place);
        if kind == "percept" {
            let txt = ev.get("payload").map_or_else(String::new, value_text);
            st.in_scheduled_turn = monoharness_gateway::fired_schedule(&txt).is_some();
            let (clean, _) = user_message(ev, &place);
            let plain = truncate_chars(&strip_markdown_plain(&clean), 120);
            if !plain.is_empty() {
                let actor = event_actor(ev);
                let from = if actor.is_empty() || actor == owner_actor {
                    "person".to_owned()
                } else {
                    actor
                };
                st.last_message = Some(json!({
                    "text": plain,
                    "from": from,
                    "timestamp_ms": ts,
                }));
            }
        } else if kind == "action"
            && detail_field(ev, "capability_id").and_then(Value::as_str) == Some("chat.speak")
        {
            let eid = event_id_value(ev);
            if eid > read_eid {
                if st.in_scheduled_turn {
                    st.has_promise_alert = true;
                } else {
                    st.unread_count += 1;
                }
            }
            let spoken = crate::sse::action_text(ev);
            let plain = truncate_chars(&strip_markdown_plain(&spoken), 120);
            if !plain.is_empty() {
                st.last_message = Some(json!({
                    "text": plain,
                    "from": soul_id,
                    "timestamp_ms": ts,
                }));
            }
        }
    }
    map
}

fn active_schedule_count_for(schedules: &[Value], place: &str, soul_id: &str) -> usize {
    let default_place = format!("web:{soul_id}");
    schedules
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
        .count()
}

fn soul_display_title(owner: &GatewayOwner, soul_id: &str) -> String {
    owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .and_then(|arr| {
            arr.into_iter().find_map(|item| {
                let id = item.get("soul_id").and_then(Value::as_str)?;
                if id == soul_id {
                    item.get("display_name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| soul_id.to_owned())
}

#[allow(clippy::too_many_arguments)]
fn conversation_obj(
    place: &str,
    kind: &str,
    title: &str,
    members: Vec<String>,
    main: &str,
    last_message: Option<Value>,
    unread_count: usize,
    pinned: bool,
    active_schedule_count: usize,
    running: Vec<String>,
    level: Option<&str>,
    director: Option<&str>,
    folder: Option<&str>,
) -> Value {
    let mut obj = json!({
        "place": place,
        "kind": kind,
        "title": title,
        "members": members,
        "main": main,
        "last_message": last_message,
        "unread_count": unread_count,
        "pinned": pinned,
        "active_schedule_count": active_schedule_count,
        "running": running,
    });
    if let Some(l) = level {
        obj["level"] = json!(l);
    }
    if kind == "channel" {
        obj["director"] = match director {
            Some(d) => json!(d),
            None => Value::Null,
        };
        obj["folder"] = match folder {
            Some(f) => json!(f),
            None => Value::Null,
        };
    }
    obj
}

fn channel_to_conversation_obj(
    ch: &monoharness_gateway::ChannelRecord,
    last_message: Option<Value>,
    unread_count: usize,
    pinned: bool,
    active_schedule_count: usize,
    running: Vec<String>,
) -> Value {
    let kind = if ch.pair { "pair" } else { "channel" };
    let unread = if ch.pair { 0 } else { unread_count };
    conversation_obj(
        &ch.place,
        kind,
        &ch.title,
        ch.members.clone(),
        &ch.main,
        last_message,
        unread,
        pinned,
        active_schedule_count,
        running,
        Some(ch.level.as_str()),
        ch.director.as_deref(),
        ch.folder.as_deref(),
    )
}

fn running_souls_at(turns: &ActiveTurnRegistry, members: &[String], place: &str) -> Vec<String> {
    members
        .iter()
        .filter(|sid| {
            turns
                .turn_ids_at_place(sid, place)
                .into_iter()
                .any(|tid| turns.ended_view(&tid).is_none())
        })
        .cloned()
        .collect()
}

pub async fn conversations_handler(State(s): State<AppState>) -> Response {
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let default_sid = default_soul_id(&s.owner);
    let mut soul_ids: Vec<String> = s
        .owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let state = item
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("active");
                    if state != "registered" && state != "active" {
                        return None;
                    }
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

    let mut summaries_by_soul: BTreeMap<String, BTreeMap<String, PlaceSummaryStats>> =
        BTreeMap::new();
    let mut schedules_by_soul: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for sid in &soul_ids {
        if !s.owner.soul_routable_known(sid) {
            continue;
        }
        let events = all_events_for_soul(&s.owner, sid).await.unwrap_or_default();
        let summary = {
            let meta = session_meta(&s);
            compute_place_summaries(&events, sid, &owner_actor, &meta)
        };
        summaries_by_soul.insert(sid.clone(), summary);
        let schedules = monoharness_gateway::list_schedules(&s.owner, Some(sid)).await;
        schedules_by_soul.insert(sid.clone(), schedules);
    }

    let channels_all = s.owner.channels_list();
    let meta = session_meta(&s);

    let mut contacts = Vec::with_capacity(soul_ids.len());
    let mut other = Vec::new();
    let mut seen_other = std::collections::BTreeSet::new();

    for sid in &soul_ids {
        let contact_place = format!("web:{sid}");
        let st = summaries_by_soul
            .get(sid)
            .and_then(|m| m.get(&contact_place));
        let title = meta
            .title_for(&contact_place)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| soul_display_title(&s.owner, sid));
        let sched_cnt = schedules_by_soul
            .get(sid)
            .map_or(0, |sc| active_schedule_count_for(sc, &contact_place, sid));
        contacts.push(conversation_obj(
            &contact_place,
            "contact",
            &title,
            vec![sid.clone()],
            sid,
            st.and_then(|x| x.last_message.clone()),
            st.map_or(0, |x| x.unread_count),
            meta.is_pinned(&contact_place),
            sched_cnt,
            running_souls_at(&s.turns, std::slice::from_ref(sid), &contact_place),
            None,
            None,
            None,
        ));

        if let Some(m) = summaries_by_soul.get(sid) {
            for (place, st) in m {
                if place == &contact_place
                    || monoharness_gateway::is_group_place(place)
                    || meta.is_hidden(place)
                    || !seen_other.insert(place.clone())
                {
                    continue;
                }
                let title = meta.title_for(place).unwrap_or(place);
                let sched_cnt = schedules_by_soul
                    .get(sid)
                    .map_or(0, |sc| active_schedule_count_for(sc, place, sid));
                other.push(conversation_obj(
                    place,
                    "other",
                    title,
                    vec![sid.clone()],
                    sid,
                    st.last_message.clone(),
                    st.unread_count,
                    meta.is_pinned(place),
                    sched_cnt,
                    running_souls_at(&s.turns, std::slice::from_ref(sid), place),
                    None,
                    None,
                    None,
                ));
            }
        }
    }

    for (place, entry) in &meta.extra {
        if meta.is_hidden(place)
            || monoharness_gateway::is_group_place(place)
            || seen_other.contains(place)
        {
            continue;
        }
        let sid = entry
            .get("soul_id")
            .and_then(Value::as_str)
            .unwrap_or(&default_sid);
        if place == &format!("web:{sid}") {
            continue;
        }
        let entry_title = entry.get("title").and_then(Value::as_str).unwrap_or("");
        if entry_title.is_empty() || entry_title == place.as_str() {
            continue;
        }
        seen_other.insert(place.clone());
        let sched_cnt = schedules_by_soul
            .get(sid)
            .map_or(0, |sc| active_schedule_count_for(sc, place, sid));
        other.push(conversation_obj(
            place,
            "other",
            meta.title_for(place).unwrap_or(entry_title),
            vec![sid.to_owned()],
            sid,
            None,
            0,
            meta.is_pinned(place),
            sched_cnt,
            running_souls_at(&s.turns, &[sid.to_owned()], place),
            None,
            None,
            None,
        ));
    }

    let mut channels = Vec::new();
    let mut pairs = Vec::new();
    for ch in &channels_all {
        let st = summaries_by_soul
            .get(&ch.main)
            .and_then(|m| m.get(&ch.place));
        let mut last_msg = st.and_then(|x| x.last_message.clone());
        if last_msg.is_none() {
            for member in &ch.members {
                if let Some(lm) = summaries_by_soul
                    .get(member)
                    .and_then(|m| m.get(&ch.place))
                    .and_then(|x| x.last_message.clone())
                {
                    last_msg = Some(lm);
                    break;
                }
            }
        }
        let sched_cnt = schedules_by_soul
            .get(&ch.main)
            .map_or(0, |sc| active_schedule_count_for(sc, &ch.place, &ch.main));
        let obj = channel_to_conversation_obj(
            ch,
            last_msg,
            st.map_or(0, |x| x.unread_count),
            meta.is_pinned(&ch.place),
            sched_cnt,
            running_souls_at(&s.turns, &ch.members, &ch.place),
        );
        if ch.pair {
            pairs.push(obj);
        } else {
            channels.push(obj);
        }
    }

    ok_json(json!({
        "contacts": contacts,
        "channels": channels,
        "pairs": pairs,
        "other": other,
    }))
}

fn channel_err_response(err: monoharness_gateway::ChannelError) -> Response {
    let status = match err {
        monoharness_gateway::ChannelError::NotFound => StatusCode::NOT_FOUND,
        monoharness_gateway::ChannelError::ReadOnly => StatusCode::CONFLICT,
        monoharness_gateway::ChannelError::NoMembers
        | monoharness_gateway::ChannelError::InvalidMain => StatusCode::BAD_REQUEST,
        monoharness_gateway::ChannelError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    err_json(status, err.code())
}

pub async fn channels_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let members: Vec<String> = body
        .get("members")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if members.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "no_members");
    }
    for m in &members {
        if !s.owner.soul_routable_known(m) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "unknown_assistant", "soul_id": m })),
            )
                .into_response();
        }
    }
    let main = body
        .get("main")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty());
    if let Some(m) = main
        && !s.owner.soul_routable_known(m)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unknown_assistant", "soul_id": m })),
        )
            .into_response();
    }
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Channel");
    let folder = body
        .get("folder")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let level = body
        .get("level")
        .and_then(Value::as_str)
        .and_then(monoharness_gateway::ChannelLevel::parse)
        .unwrap_or_default();
    let director = body
        .get("director")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    match s
        .owner
        .channel_create(title, &members, main, folder, level, director)
    {
        Ok(rec) => ok_json(channel_to_conversation_obj(
            &rec,
            None,
            0,
            false,
            0,
            Vec::new(),
        )),
        Err(err) => channel_err_response(err),
    }
}

pub async fn channels_patch_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut patch = monoharness_gateway::ChannelPatch::default();
    if let Some(t) = body.get("title").and_then(Value::as_str) {
        patch.title = Some(t.to_owned());
    }
    if let Some(arr) = body.get("members").and_then(Value::as_array) {
        let members: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if members.is_empty() {
            return err_json(StatusCode::BAD_REQUEST, "no_members");
        }
        for m in &members {
            if !s.owner.soul_routable_known(m) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "unknown_assistant", "soul_id": m })),
                )
                    .into_response();
            }
        }
        patch.members = Some(members);
    }
    if let Some(m) = body.get("main").and_then(Value::as_str) {
        if !s.owner.soul_routable_known(m) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "unknown_assistant", "soul_id": m })),
            )
                .into_response();
        }
        patch.main = Some(m.to_owned());
    }
    if let Some(fv) = body.get("folder") {
        patch.folder = Some(fv.as_str().map(ToOwned::to_owned));
    }
    if let Some(lv) = body
        .get("level")
        .and_then(Value::as_str)
        .and_then(monoharness_gateway::ChannelLevel::parse)
    {
        patch.level = Some(lv);
    }
    if let Some(dv) = body.get("director") {
        patch.director = Some(dv.as_str().map(ToOwned::to_owned));
    }
    match s.owner.channel_update(&id, patch) {
        Ok(rec) => {
            let pinned = session_meta(&s).is_pinned(&rec.place);
            let running = running_souls_at(&s.turns, &rec.members, &rec.place);
            ok_json(channel_to_conversation_obj(
                &rec, None, 0, pinned, 0, running,
            ))
        }
        Err(err) => channel_err_response(err),
    }
}

pub async fn channels_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<SessionDeleteQuery>,
    body: Bytes,
) -> Response {
    let delete_files_query = q
        .delete_files
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let delete_files_body =
        serde_json::from_slice::<SessionDeleteBody>(&body).is_ok_and(|b| b.delete_files);
    let delete_files = delete_files_query || delete_files_body;
    match s.owner.channel_delete(&id) {
        Ok(removed) => {
            let _ = s.owner.handle().router().forget_contexts(&removed.place);
            emit_plugin_event(
                &s,
                "session.deleted",
                json!({ "place": removed.place, "soul_id": removed.main, "delete_files": delete_files }),
            );
            ok_json(json!({
                "ok": true,
                "id": removed.id,
                "place": removed.place,
                "delete_files": delete_files,
            }))
        }
        Err(err) => channel_err_response(err),
    }
}

pub async fn channels_from_message_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let Some(source_place) = body
        .get("place")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_place");
    };
    let Some(target_msg_id) = body.get("message_id").filter(|v| !v.is_null()) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_message_id");
    };
    let Some(source_soul) = resolve_soul_for_place(&s.owner, source_place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let events = all_events_for_soul(&s.owner, &source_soul)
        .await
        .unwrap_or_default();
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let msgs = messages_from_events_for_soul(&events, source_place, &owner_actor, &source_soul);
    let Some(found) = msgs.iter().find(|m| {
        msg_id_matches(m.get("id"), target_msg_id)
            || msg_id_matches(m.get("turn_id"), target_msg_id)
    }) else {
        return err_json(StatusCode::NOT_FOUND, "message_not_found");
    };
    let role = found
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("user")
        .to_owned();
    let msg_text = found
        .get("text")
        .or_else(|| found.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let msg_ts = found
        .get("timestamp_ms")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| now_ms(&s.owner));
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| derive_session_title(&msg_text))
        .unwrap_or_else(|| "Channel".to_owned());
    let ch = match s.owner.channel_create(
        &title,
        std::slice::from_ref(&source_soul),
        Some(&source_soul),
        None,
        monoharness_gateway::ChannelLevel::Called,
        None,
    ) {
        Ok(c) => c,
        Err(err) => return channel_err_response(err),
    };
    let seed = vec![monoharness_gateway::runtime::SeedSessionMessage {
        role: role.clone(),
        text: msg_text.clone(),
        timestamp_ms: msg_ts,
        untrusted: false,
        source: None,
    }];
    if let Err(err) = s
        .owner
        .session_seed_messages(&source_soul, &ch.place, seed)
        .await
    {
        return admin_err(&err);
    }
    let source_title = session_meta(&s)
        .title_for(source_place)
        .unwrap_or(source_place)
        .to_owned();
    let _ = s
        .owner
        .channel_append_link(
            &source_soul,
            source_place,
            &ch.place,
            &ch.title,
            &format!("Moved to channel {}", ch.title),
        )
        .await;
    let _ = s
        .owner
        .channel_append_link(
            &source_soul,
            &ch.place,
            source_place,
            &source_title,
            &format!("Started from {}", source_title),
        )
        .await;
    let from = if role == "user" {
        "person".to_owned()
    } else {
        source_soul.clone()
    };
    let last_msg = (!msg_text.trim().is_empty()).then(|| {
        json!({
            "text": truncate_chars(&strip_markdown_plain(&msg_text), 120),
            "from": from,
            "timestamp_ms": msg_ts,
        })
    });
    ok_json(json!({
        "channel": channel_to_conversation_obj(&ch, last_msg, 0, false, 0, Vec::new()),
        "source_place": source_place,
        "copied_message_id": target_msg_id,
    }))
}

#[cfg(test)]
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

#[allow(clippy::too_many_arguments)]
fn session_obj(
    meta: &crate::artifacts::SessionsMeta,
    place: &str,
    soul_id: &str,
    last_activity_ms: u64,
    active_schedule_count: usize,
    has_promise_alert: bool,
    unread_count: usize,
    last_message: Option<Value>,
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
        "pinned": meta.is_pinned(place),
        "last_message": last_message,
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
        if owns_place && !is_internal_place(&place) && !monoharness_gateway::is_group_place(&place)
        {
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
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let summaries = compute_place_summaries(&events, &soul_id, &owner_actor, &meta);
    let mut sessions: Vec<Value> = places
        .iter()
        .map(|p| {
            let st = summaries.get(p);
            let ts = latest_by_place.get(p).copied().unwrap_or(0);
            let sched_cnt = active_schedule_count_for(&schedules, p, &soul_id);
            session_obj(
                &meta,
                p,
                &soul_id,
                ts,
                sched_cnt,
                st.is_some_and(|x| x.has_promise_alert),
                st.map_or(0, |x| x.unread_count),
                st.and_then(|x| x.last_message.clone()),
            )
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
                && !monoharness_gateway::is_group_place(&place)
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
        let owner_actor = s.owner.owner_actor().as_str().to_owned();
        let summaries = compute_place_summaries(&events, &sid, &owner_actor, &meta);
        for (place, ts) in latest_by_place {
            if !meta.is_hidden(&place) && seen_places.insert(place.clone()) {
                let st = summaries.get(&place);
                let sched_cnt = active_schedule_count_for(&schedules, &place, &sid);
                combined.push(session_obj(
                    &meta,
                    &place,
                    &sid,
                    ts,
                    sched_cnt,
                    st.is_some_and(|x| x.has_promise_alert),
                    st.map_or(0, |x| x.unread_count),
                    st.and_then(|x| x.last_message.clone()),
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
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let summaries = compute_place_summaries(&events, &soul_id, &owner_actor, &meta);
    let st = summaries.get(&place);
    let sched_cnt = active_schedule_count_for(&schedules, &place, &soul_id);
    ok_json(session_obj(
        &meta,
        &place,
        &soul_id,
        last_activity_ms,
        sched_cnt,
        st.is_some_and(|x| x.has_promise_alert),
        st.map_or(0, |x| x.unread_count),
        st.and_then(|x| x.last_message.clone()),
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
    let title = body.get("title").and_then(Value::as_str);
    let pinned = body.get("pinned").and_then(Value::as_bool);
    if title.is_none() && pinned.is_none() {
        return err_json(StatusCode::BAD_REQUEST, "missing_title");
    }
    let mut meta = session_meta(&s);
    if let Some(t) = title {
        meta.rename(&place, t);
    }
    if let Some(p) = pinned {
        meta.set_pinned(&place, p);
    }
    let mut resp = json!({ "place": place, "pinned": meta.is_pinned(&place) });
    if let Some(t) = title.or_else(|| meta.title_for(&place)) {
        resp["title"] = json!(t);
    }
    ok_json(resp)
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
    if monoharness_gateway::is_pair_place(&place) {
        return err_json(StatusCode::CONFLICT, "read_only");
    }
    if place == format!("web:{soul}") {
        return err_json(StatusCode::CONFLICT, "main_conversation");
    }
    if monoharness_gateway::is_channel_place(&place)
        && let Err(err) = s.owner.channel_delete(&place)
    {
        return channel_err_response(err);
    }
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

#[cfg(test)]
mod preview_tests {
    use super::strip_markdown_plain;

    #[test]
    fn a_preview_leaves_out_diagrams_unless_there_is_nothing_else() {
        let answer =
            "**Diagram**\n```mermaid\nflowchart LR\nA[Air] --> B\n```\nSee [docs](https://x.test).";
        assert_eq!(strip_markdown_plain(answer), "Diagram See docs.");
        assert_eq!(strip_markdown_plain("```sh\nls -la\n```"), "ls -la");
    }
}
