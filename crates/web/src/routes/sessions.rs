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
        let title = trimmed.starts_with('#')
            || (s.len() > 4 && s.starts_with("**") && s[2..].find("**") == Some(s.len() - 4));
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
        if title && out.ends_with(char::is_alphanumeric) {
            out.push(':');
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

/// The beginning of a message as one line without marks.
pub(crate) fn plain_line(text: &str) -> String {
    truncate_chars(&strip_markdown_plain(text), 120)
}

pub(super) fn active_schedule_count_for(schedules: &[Value], place: &str, soul_id: &str) -> usize {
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
    trouble: Option<monoharness_gateway::SoulTrouble>,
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
    if let Some(t) = trouble {
        obj["trouble"] = serde_json::to_value(t).unwrap_or(Value::Null);
    }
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
    trouble: Option<monoharness_gateway::SoulTrouble>,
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
        trouble,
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

    let mut summaries_by_soul: BTreeMap<String, BTreeMap<String, ChatState>> = BTreeMap::new();
    let mut schedules_by_soul: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for sid in &soul_ids {
        if !s.owner.soul_routable_known(sid) {
            continue;
        }
        let mut chats = s.chats.lock().await.chats(&s.owner, sid).await;
        if let Some(archive) = s.owner.handle().router().archive() {
            for (last, _) in archive.chats(sid) {
                let Some(old) = ChatState::of_archive(&last) else {
                    continue;
                };
                let at_ms = old.last_activity_ms;
                let chat = chats.entry(last.place.clone()).or_insert(old);
                chat.last_activity_ms = chat.last_activity_ms.max(at_ms);
                let is_private = last.message().is_some_and(|said| !said.is_group);
                if chat.title.is_none() || is_private {
                    chat.title = archive.title(sid, &last.place).or(chat.title.take());
                }
            }
        }
        summaries_by_soul.insert(sid.clone(), chats);
        let schedules = monoharness_gateway::list_schedules(&s.owner, Some(sid)).await;
        schedules_by_soul.insert(sid.clone(), schedules);
    }

    let plugins = s.owner.body_to_plugin_map();
    let channels_all = s.owner.channels_list();
    let mut takeovers: BTreeMap<String, Value> = BTreeMap::new();
    for (sid, m) in &summaries_by_soul {
        for place in m.keys() {
            if monoharness_gateway::concierge::chats::is_connected_app(place)
                && !takeovers.contains_key(place)
                && let Ok(t) = s.owner.takeover_status(Some(sid), place).await
            {
                takeovers.insert(place.clone(), json!(t));
            }
        }
    }
    let meta = session_meta(&s);

    // A chat that several assistants know belongs to the one that has its app now, or else to the one
    // that was there last.
    let mut holders: BTreeMap<&String, ((bool, u64), &String)> = BTreeMap::new();
    for (sid, chats) in &summaries_by_soul {
        let mut apps: BTreeMap<&str, bool> = BTreeMap::new();
        for (place, chat) in chats {
            let app = place.split(':').next().unwrap_or_default();
            let at = monoharness_protocol::PlaceId::new(place);
            let has_app = *(apps.entry(app)).or_insert_with(|| s.owner.has_app_of(Some(sid), &at));
            let rank = (has_app, chat.last_activity_ms);
            if holders.get(place).is_none_or(|(best, _)| rank > *best) {
                holders.insert(place, (rank, sid));
            }
        }
    }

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
            st.map_or(0, |x| x.unread(&meta, &contact_place)),
            meta.is_pinned(&contact_place),
            sched_cnt,
            running_souls_at(&s.turns, std::slice::from_ref(sid), &contact_place),
            s.owner.handle().soul_health().place_trouble(&contact_place),
            None,
            None,
            None,
        ));

        if let Some(m) = summaries_by_soul.get(sid) {
            for (place, st) in m {
                // The chat with another assistant is that one's contact, whoever else has a trace of it.
                let is_contact = place
                    .strip_prefix("web:")
                    .is_some_and(|id| soul_ids.iter().any(|s| s == id));
                if is_contact
                    || monoharness_gateway::is_group_place(place)
                    || meta.is_hidden(place)
                    || holders.get(place).is_some_and(|(_, holder)| *holder != sid)
                    || !seen_other.insert(place.clone())
                {
                    continue;
                }
                let kind = if monoharness_gateway::concierge::chats::is_connected_app(place) {
                    "app"
                } else {
                    "other"
                };
                // Somebody without a name is known by their number.
                let number = place.rsplit(':').next().and_then(|id| id.split('@').next());
                let known_as = s.owner.name_of_person_at(place);
                let title = meta
                    .title_for(place)
                    .or(known_as.as_deref())
                    .or(st.title.as_deref())
                    .or(number.filter(|_| kind == "app"))
                    .unwrap_or(place);
                let sched_cnt = schedules_by_soul
                    .get(sid)
                    .map_or(0, |sc| active_schedule_count_for(sc, place, sid));
                let mut plugin_for_row: Option<String> = None;
                if kind == "app" {
                    let (router, at) = (
                        s.owner.handle().router(),
                        monoharness_protocol::PlaceId::new(place),
                    );
                    let running = router.body_at(Some(sid), &at);
                    let running = running.and_then(|body| plugins.get(body.as_str()).cloned());
                    let resolved = running.or_else(|| router.plugin_of_app(&at));
                    // Tool/capability plugins with no messaging (no adapter/channel/pairing)
                    // must not show up as contact groups in the sidebar.
                    if let Some(ref pid) = resolved
                        && !s.owner.is_messaging_plugin(pid)
                        && st.last_message.is_none()
                    {
                        continue;
                    }
                    plugin_for_row = resolved;
                }
                let mut row = conversation_obj(
                    place,
                    kind,
                    title,
                    vec![sid.clone()],
                    sid,
                    st.last_message.clone(),
                    st.unread(&meta, place),
                    meta.is_pinned(place),
                    sched_cnt,
                    running_souls_at(&s.turns, std::slice::from_ref(sid), place),
                    s.owner.handle().soul_health().place_trouble(place),
                    None,
                    None,
                    None,
                );
                if kind == "app" {
                    row["plugin"] = json!(plugin_for_row);
                    if let Some(takeover) = takeovers.get(place) {
                        row["takeover"] = takeover.clone();
                    }
                }
                other.push(row);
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
            s.owner.handle().soul_health().place_trouble(place),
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
        let mut last_ts = last_msg
            .as_ref()
            .and_then(|m| m.get("timestamp_ms").and_then(Value::as_u64))
            .unwrap_or(0);
        for member in &ch.members {
            if let Some(lm) = summaries_by_soul
                .get(member)
                .and_then(|m| m.get(&ch.place))
                .and_then(|x| x.last_message.clone())
            {
                let ts = lm
                    .get("timestamp_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if last_msg.is_none() || ts > last_ts {
                    last_ts = ts;
                    last_msg = Some(lm);
                }
            }
        }
        let sched_cnt = schedules_by_soul
            .get(&ch.main)
            .map_or(0, |sc| active_schedule_count_for(sc, &ch.place, &ch.main));
        let obj = channel_to_conversation_obj(
            ch,
            last_msg,
            st.map_or(0, |x| x.unread(&meta, &ch.place)),
            meta.is_pinned(&ch.place),
            sched_cnt,
            running_souls_at(&s.turns, &ch.members, &ch.place),
            s.owner.handle().soul_health().place_trouble(&ch.place),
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

fn registry_channel_err(err: String) -> Response {
    if let Some(sid) = err.strip_prefix("unknown_assistant:") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unknown_assistant", "soul_id": sid })),
        )
            .into_response();
    }
    let status = match err.as_str() {
        "channel_not_found" => StatusCode::NOT_FOUND,
        "read_only" => StatusCode::CONFLICT,
        "no_members" | "invalid_main" => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    err_json(status, &err)
}

pub async fn channels_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    match monoharness_gateway::apply_action(&s.owner, "channel.create", &body, None).await {
        Ok(applied) => {
            match serde_json::from_value::<monoharness_gateway::ChannelRecord>(applied.result) {
                Ok(rec) => ok_json(channel_to_conversation_obj(
                    &rec,
                    None,
                    0,
                    false,
                    0,
                    Vec::new(),
                    None,
                )),
                Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
            }
        }
        Err(err) => registry_channel_err(err),
    }
}

pub async fn channels_patch_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(mut body): Json<Value>,
) -> Response {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("id".to_owned(), json!(id));
    }
    match monoharness_gateway::apply_action(&s.owner, "channel.update", &body, None).await {
        Ok(applied) => {
            match serde_json::from_value::<monoharness_gateway::ChannelRecord>(applied.result) {
                Ok(rec) => {
                    let pinned = session_meta(&s).is_pinned(&rec.place);
                    let running = running_souls_at(&s.turns, &rec.members, &rec.place);
                    ok_json(channel_to_conversation_obj(
                        &rec,
                        None,
                        0,
                        pinned,
                        0,
                        running,
                        s.owner.handle().soul_health().place_trouble(&rec.place),
                    ))
                }
                Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
            }
        }
        Err(err) => registry_channel_err(err),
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
    match monoharness_gateway::apply_action(&s.owner, "channel.delete", &json!({ "id": id }), None)
        .await
    {
        Ok(applied) => {
            match serde_json::from_value::<monoharness_gateway::ChannelRecord>(applied.result) {
                Ok(removed) => {
                    let _ = s.owner.handle().router().forget_contexts(&removed.place);
                    for member in &removed.members {
                        super::chat::cancel_turns_at(&s, member, &removed.place).await;
                    }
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
                Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
            }
        }
        Err(err) => registry_channel_err(err),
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
    let Some(source_soul) = resolve_soul_for_task_place(&s.owner, source_place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let events = chat_log::whole_chat(&s.owner, &source_soul, source_place).await;
    let msgs = chat_log::messages(&s.owner, &events, &source_soul, source_place);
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
        "channel": channel_to_conversation_obj(&ch, last_msg, 0, false, 0, Vec::new(), None),
        "source_place": source_place,
        "copied_message_id": target_msg_id,
    }))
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
    let chats = s.chats.lock().await.chats(&s.owner, &soul_id).await;
    let schedules = monoharness_gateway::list_schedules(&s.owner, Some(&soul_id)).await;
    let meta = session_meta(&s);
    let mut places: Vec<String> = Vec::new();
    let mut latest_by_place: BTreeMap<String, u64> = BTreeMap::new();
    let push = |places: &mut Vec<String>, p: &str| {
        if !p.is_empty() && !meta.is_hidden(p) && !places.iter().any(|x| x == p) {
            places.push(p.to_owned());
        }
    };
    for (place, chat) in &chats {
        let owns_place = place == &format!("web:{soul_id}")
            || place.starts_with(&format!("web:{soul_id}:"))
            || (!place.starts_with("web:") && chat.heard);
        if owns_place && !monoharness_gateway::is_group_place(place) {
            latest_by_place.insert(place.clone(), chat.last_activity_ms);
            push(&mut places, place);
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
            let st = chats.get(p);
            let ts = latest_by_place.get(p).copied().unwrap_or(0);
            let sched_cnt = active_schedule_count_for(&schedules, p, &soul_id);
            session_obj(
                &meta,
                p,
                &soul_id,
                ts,
                sched_cnt,
                st.is_some_and(|x| x.has_promise_alert(&meta, p)),
                st.map_or(0, |x| x.unread(&meta, p)),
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
        let chats = s.chats.lock().await.chats(&s.owner, &sid).await;
        let schedules = monoharness_gateway::list_schedules(&s.owner, Some(&sid)).await;
        let meta = session_meta(&s);
        let mut latest_by_place: BTreeMap<String, u64> = BTreeMap::new();
        let mut event_places: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (place, chat) in &chats {
            if !monoharness_gateway::is_group_place(place)
                && (place.starts_with(&format!("web:{sid}"))
                    || (!place.starts_with("web:") && chat.heard))
            {
                event_places.insert(place.clone());
                latest_by_place.insert(place.clone(), chat.last_activity_ms);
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
                let st = chats.get(&place);
                let sched_cnt = active_schedule_count_for(&schedules, &place, &sid);
                combined.push(session_obj(
                    &meta,
                    &place,
                    &sid,
                    ts,
                    sched_cnt,
                    st.is_some_and(|x| x.has_promise_alert(&meta, &place)),
                    st.map_or(0, |x| x.unread(&meta, &place)),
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
    let Some(soul_id) = resolve_soul_for_task_place(&s.owner, &place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let chats = s.chats.lock().await.chats(&s.owner, &soul_id).await;
    let st = chats.get(&place);
    let schedules = monoharness_gateway::list_schedules(&s.owner, Some(&soul_id)).await;
    let sched_cnt = active_schedule_count_for(&schedules, &place, &soul_id);
    let mut obj = {
        let meta = session_meta(&s);
        if meta.is_hidden(&place) {
            return err_json(StatusCode::NOT_FOUND, "session_not_found");
        }
        session_obj(
            &meta,
            &place,
            &soul_id,
            st.map_or(0, |x| x.last_activity_ms),
            sched_cnt,
            st.is_some_and(|x| x.has_promise_alert(&meta, &place)),
            st.map_or(0, |x| x.unread(&meta, &place)),
            st.and_then(|x| x.last_message.clone()),
        )
    };
    if monoharness_gateway::concierge::chats::is_connected_app(&place)
        && let Ok(takeover) = s.owner.takeover_status(Some(&soul_id), &place).await
    {
        obj["takeover"] = json!(takeover);
    }
    ok_json(obj)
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
    let Some(soul_id) = resolve_soul_for_task_place(&s.owner, &source_place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let payload = body.map_or(Value::Null, |Json(v)| v);
    let up_to_message_id = payload
        .get("up_to_message_id")
        .filter(|v| !v.is_null())
        .cloned();
    let events = chat_log::whole_chat(&s.owner, &soul_id, &source_place).await;
    let mut messages = chat_log::messages(&s.owner, &events, "", &source_place);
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

/// `POST /api/sessions/{place}/welcome` `{"locale", "timezone"}`: the main assistant speaks first in
/// a chat where nothing was said yet, and takes over the language and the time zone of the person's
/// device. In any other chat nothing happens.
pub async fn session_welcome_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let soul = DEFAULT_SOUL_ID;
    let said = [
        monoharness_core::EventKind::Percept,
        monoharness_core::EventKind::Action,
    ];
    // Two open pages must not both be greeted.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _only_one = ONE_AT_A_TIME.lock().await;
    let handle = s.owner.handle();
    let is_new = place == format!("web:{soul}")
        && handle
            .place_tail_for_soul(
                Some(soul),
                monoharness_protocol::PlaceId::new(&place),
                &said,
                None,
                1,
            )
            .await
            .is_ok_and(|events| events.is_empty());
    if is_new {
        let locale = body["locale"].as_str().unwrap_or("en");
        let first = monoharness_gateway::runtime::SeedSessionMessage {
            role: "assistant".to_owned(),
            text: monoharness_gateway::render_welcome(locale, &s.owner.soul_display_name(soul)),
            timestamp_ms: now_ms(&s.owner),
            untrusted: false,
            source: None,
        };
        if let Err(err) = s
            .owner
            .session_seed_messages(soul, &place, vec![first])
            .await
        {
            return admin_err(&err);
        }
        let mut device = json!({ "language": locale });
        if let Some(timezone) = body["timezone"].as_str() {
            device["timezone"] = json!(timezone);
        }
        if let Err(err) = s.owner.config_apply(&json!({ "soul": device })).await {
            eprintln!("language and time zone of the device were not taken over: {err}");
        }
    }
    ok_json(json!({ "ok": true, "welcomed": is_new }))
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
    let channel = s.owner.channel_by_place(&place);
    if monoharness_gateway::is_channel_place(&place)
        && let Err(err) = s.owner.channel_delete(&place)
    {
        return channel_err_response(err);
    }
    for member in channel.map_or_else(|| vec![soul.clone()], |channel| channel.members) {
        super::chat::cancel_turns_at(&s, &member, &place).await;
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
    for info in subscribers {
        let plugin_id = info.id.clone();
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
        assert_eq!(strip_markdown_plain(answer), "Diagram: See docs.");
        assert_eq!(
            strip_markdown_plain("**Bu Rina**\n\nMinta **gas** hari ini"),
            "Bu Rina: Minta gas hari ini"
        );
        assert_eq!(strip_markdown_plain("```sh\nls -la\n```"), "ls -la");
    }
}
