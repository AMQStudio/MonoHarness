//! Message history: stored events plus durable active-turn envelopes.
//! The server never folds turn views; the WebUI client folds `events`.
use super::*;

/// Shows the turns that run or wait, or have ended but are not stored yet, on their assistant
/// messages. The client folds live and reloaded turns through the same single TypeScript fold
/// function.
fn overlay_live_turns(
    turns: &ActiveTurnRegistry,
    soul_id: &str,
    place: &str,
    mut messages: Vec<Value>,
) -> Vec<Value> {
    for turn_id in turns.turn_ids_at_place(soul_id, place) {
        let of_turn = |m: &Value| m["role"] == "assistant" && m["turn_id"] == json!(turn_id);
        if let Some(view) = turns.ended_view(&turn_id) {
            if !messages
                .iter()
                .any(|m| m["turn_id"] == json!(turn_id) && m["events"].is_array())
            {
                let message_id = json!(format!("turn-{turn_id}"));
                crate::sse::show_ended_turn(&mut messages, &turn_id, &view, &message_id, place);
            }
            continue;
        }
        let Some((events, works_again, started_at)) = turns.live_events(&turn_id) else {
            continue;
        };
        crate::sse::drop_joined_messages(&mut messages, &turn_id);
        // The frames show everything the turn said, so one message is enough to carry them.
        let said = messages.iter().filter(|m| of_turn(m)).count();
        let mut earlier = said.saturating_sub(1);
        messages.retain(|m| {
            let drop = earlier > 0 && of_turn(m);
            earlier -= usize::from(drop);
            !drop
        });
        let meta = json!({ "started_at": iso_from_ms(started_at) });
        let written = messages.iter().position(of_turn);
        let mut answer = written.map_or_else(
            || {
                json!({
                    "id": format!("turn-{turn_id}"),
                    "role": "assistant",
                    "text": "",
                    "content": "",
                    "kind": "action",
                    "place": place,
                    "turn_id": turn_id,
                    "timestamp_ms": started_at,
                })
            },
            |at| messages[at].clone(),
        );
        answer["events"] = json!(events);
        answer["meta"] = meta;
        let asked = messages
            .iter()
            .rposition(|m| m["role"] == "user" && m["turn_id"] == json!(turn_id));
        // A turn that waits stays where it asked; one that works again comes to the end.
        let last = json!(messages.last().map(|m| m["timestamp_ms"].clone()));
        let late = works_again
            && asked.is_some_and(|asked| {
                crate::sse::quote_when_late(&messages, asked, &turn_id, &mut answer, &last)
            });
        if let Some(at) = written {
            messages.remove(at);
        }
        let at = match (late, written, asked) {
            (true, ..) | (_, None, None) => messages.len(),
            (_, Some(at), _) => at,
            (_, None, Some(at)) => at + 1,
        };
        messages.insert(at, answer);
    }
    messages
}

/// What people wrote in a channel. Every member has a copy of each message, written a few
/// milliseconds apart, so they are read from one log: that of the main assistant, and for the
/// time before it joined, that of the member who has been there longest.
fn person_messages(per_member: &[(String, Vec<Value>)], main_member: &str) -> Vec<Value> {
    /// Copies of one message are written closer together than this.
    const COPIES_WITHIN_MS: u64 = 10_000;
    let at = |m: &Value| m["timestamp_ms"].as_u64().unwrap_or(0);
    let written = |msgs: &[Value]| -> Vec<Value> {
        let of_people = msgs.iter().filter(|m| m["role"] == "user");
        of_people.cloned().collect()
    };
    let (main, others): (Vec<_>, Vec<_>) = per_member
        .iter()
        .partition(|(member, _)| member == main_member);
    let main = main.first().map(|(_, m)| written(m)).unwrap_or_default();
    let mut before = others
        .iter()
        .map(|(_, msgs)| written(msgs))
        .filter(|msgs| !msgs.is_empty())
        .min_by_key(|msgs| at(&msgs[0]))
        .unwrap_or_default();
    if let Some(first) = main.first() {
        before.retain(|m| {
            let copy = m["text"] == first["text"] && at(m) + COPIES_WITHIN_MS > at(first);
            at(m) < at(first) && !copy
        });
    }
    before.extend(main);
    before
}

fn merge_channel_messages(
    per_member: Vec<(String, Vec<Value>)>,
    current_members: &[String],
    main_member: &str,
) -> Vec<Value> {
    let member_set: std::collections::BTreeSet<&str> =
        current_members.iter().map(String::as_str).collect();
    let mut seen_own_assistant: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut merged: Vec<Value> = Vec::new();
    merged.extend(person_messages(&per_member, main_member));
    for (member, msgs) in &per_member {
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("");
            let kind = m.get("kind").and_then(Value::as_str).unwrap_or("");
            let text = m
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            if role == "assistant" && kind != "percept" {
                let sid = m
                    .get("soul_id")
                    .and_then(Value::as_str)
                    .unwrap_or(member.as_str())
                    .to_owned();
                seen_own_assistant.insert((sid, text));
                merged.push(m.clone());
            } else if role == "system" {
                merged.push(m.clone());
            }
        }
    }
    // Keep peer percepts only from former/removed members (so what a removed member said
    // stays visible without duplicating a current member's own `chat.speak` action).
    let mut seen_former_peer: std::collections::BTreeSet<(String, u64, String)> =
        std::collections::BTreeSet::new();
    for (_member, msgs) in &per_member {
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("");
            let kind = m.get("kind").and_then(Value::as_str).unwrap_or("");
            if role == "assistant" && kind == "percept" {
                let sid = m
                    .get("soul_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if member_set.contains(sid.as_str()) {
                    continue;
                }
                let text = m
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();
                let ts = m.get("timestamp_ms").and_then(Value::as_u64).unwrap_or(0);
                if !seen_own_assistant.contains(&(sid.clone(), text.clone()))
                    && seen_former_peer.insert((sid, ts, text))
                {
                    merged.push(m.clone());
                }
            }
        }
    }
    merged.sort_by_key(|m| {
        let ts = m.get("timestamp_ms").and_then(Value::as_u64).unwrap_or(0);
        let id = m.get("id").and_then(Value::as_u64).unwrap_or(0);
        (ts, id)
    });
    merged
}

/// What was said in a channel, from the logs of all members, and the newest event of the main
/// assistant there.
pub(super) async fn channel_messages(
    owner: &GatewayOwner,
    ch: &monoharness_gateway::ChannelRecord,
) -> (Vec<Value>, u64) {
    let owner_actor = owner.owner_actor().as_str().to_owned();
    let mut per_member: Vec<(String, Vec<Value>)> = Vec::with_capacity(ch.members.len());
    let mut newest = 0;
    for member in &ch.members {
        let Ok(events) = all_events_for_soul(owner, member).await else {
            continue;
        };
        if member == &ch.main {
            newest = events
                .iter()
                .filter(|ev| event_place(ev) == ch.place)
                .map(event_id_value)
                .max()
                .unwrap_or(0);
        }
        let said =
            crate::sse::messages_from_events_for_soul(&events, &ch.place, &owner_actor, member);
        per_member.push((member.clone(), said));
    }
    (
        merge_channel_messages(per_member, &ch.members, &ch.main),
        newest,
    )
}

/// A suggested change as the page shows it.
fn proposal_card(p: &monoharness_gateway::channels::ProposalItem) -> Value {
    json!({
        "proposal_id": p.proposal_id,
        "title": p.title,
        "risk": p.risk,
        "consequence": p.consequence,
        "rows": p.rows,
        "secret": p.secret,
        "state": p.state,
        "undoable": p.undoable(),
        "error": p.error,
    })
}

/// Adds what the harness knows about the answers: what was kept, whom they asked and which
/// change they suggest. A note without an answer stands on its own, at its time.
fn attach_notes(s: &AppState, place: &str, messages: &mut Vec<Value>) {
    let store = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for m in messages.iter_mut() {
        let id = m["id"].as_str().map(ToOwned::to_owned);
        if let Some(kept) = store.get_kept(&id.unwrap_or_else(|| m["id"].to_string())) {
            m["kept"] = json!(kept);
        }
    }
    let answer_of = |messages: &[Value], turn: Option<&str>| {
        let turn = turn?;
        messages
            .iter()
            .rposition(|m| m["role"] == "assistant" && m["turn_id"] == turn)
    };
    let mut alone: Vec<Value> = Vec::new();
    for asked in store.asked_for_place(place) {
        match answer_of(messages, asked.turn_id.as_deref()) {
            Some(at) => match messages[at]["asked"].as_array_mut() {
                Some(list) => list.push(json!(asked)),
                None => messages[at]["asked"] = json!([asked]),
            },
            None => alone.push(json!({
                "id": format!("asked-{}-{}", asked.at_ms, asked.to),
                "role": "system",
                "soul_id": Value::Null,
                "kind": "asked",
                "place": place,
                "asked": [asked],
                "timestamp_ms": asked.at_ms,
            })),
        }
    }
    for p in store.proposals_for_place(place) {
        let card = proposal_card(&p);
        match answer_of(messages, p.turn_id.as_deref()) {
            Some(at) if messages[at]["proposal"].is_null() => messages[at]["proposal"] = card,
            _ => alone.push(json!({
                "id": format!("prop-{}", p.proposal_id),
                "role": "system",
                "soul_id": p.soul_id,
                "kind": "proposal",
                "place": place,
                "proposal": card,
                "timestamp_ms": p.at_ms,
            })),
        }
    }
    for note in alone {
        let at = messages
            .iter()
            .rposition(|m| m["timestamp_ms"].as_u64() <= note["timestamp_ms"].as_u64())
            .map_or(0, |i| i + 1);
        messages.insert(at, note);
    }
}

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    if let Some(ch) = s.owner.channel_by_place(&place) {
        let (mut messages, max_eid) = channel_messages(&s.owner, &ch).await;
        if max_eid > 0 {
            let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
            meta.mark_read_event(&place, max_eid);
        }
        {
            let ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            messages.retain(|m| {
                m.get("turn_id")
                    .and_then(Value::as_str)
                    .is_none_or(|tid| !ch_store.is_turn_retracted(tid))
            });
            for m in &mut messages {
                let mid = m
                    .get("id")
                    .map(|v| {
                        v.as_str()
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default();
                if let Some(react) = ch_store.get_react(&place, &mid) {
                    m["react"] = serde_json::to_value(react).unwrap_or(Value::Null);
                }
                if m.get("role").and_then(Value::as_str) == Some("user") {
                    let route = ch_store.get_route(&place, &mid).or_else(|| {
                        m.get("turn_id")
                            .and_then(Value::as_str)
                            .and_then(|tid| ch_store.get_route(&place, tid))
                    });
                    m["route"] = match route {
                        Some(r) => serde_json::to_value(r).unwrap_or(Value::Null),
                        None => Value::Null,
                    };
                    let reply_ref = ch_store.get_reply_ref(&place, &mid).or_else(|| {
                        m.get("turn_id")
                            .and_then(Value::as_str)
                            .and_then(|tid| ch_store.get_reply_ref(&place, tid))
                    });
                    if let Some(rr) = reply_ref {
                        m["reply_to"] = serde_json::to_value(rr).unwrap_or(Value::Null);
                    }
                }
            }
        }
        enrich_message_attachments(&s, &mut messages);
        for member in &ch.members {
            messages = overlay_live_turns(&s.turns, member, &place, messages);
        }
        attach_notes(&s, &place, &mut messages);
        return ok_json(json!({ "place": place, "messages": messages }));
    }
    let Some(soul_id) = resolve_soul_for_task_place(&s.owner, &place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let events = match all_events_for_soul(&s.owner, &soul_id).await {
        Ok(e) => e,
        Err(e) => return admin_err(&e),
    };
    let max_eid = events
        .iter()
        .filter(|ev| event_place(ev) == place)
        .map(event_id_value)
        .max()
        .unwrap_or(0);
    if max_eid > 0 {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.mark_read_event(&place, max_eid);
    }
    let mut messages =
        crate::sse::messages_from_events_for_soul(&events, &place, &owner_actor, &soul_id);
    if place == format!("web:{soul_id}") {
        let ch_store = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for m in &mut messages {
            let mid = m
                .get("id")
                .map(|v| {
                    v.as_str()
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_default();
            if let Some(react) = ch_store.get_react(&place, &mid) {
                m["react"] = serde_json::to_value(react).unwrap_or(Value::Null);
            }
            if m.get("role").and_then(Value::as_str) == Some("user") {
                let about = ch_store.get_about(&place, &mid).or_else(|| {
                    m.get("turn_id")
                        .and_then(Value::as_str)
                        .and_then(|tid| ch_store.get_about(&place, tid))
                });
                m["about"] = match about {
                    Some(a) => serde_json::to_value(a).unwrap_or(Value::Null),
                    None => Value::Null,
                };
                let reply_ref = ch_store.get_reply_ref(&place, &mid).or_else(|| {
                    m.get("turn_id")
                        .and_then(Value::as_str)
                        .and_then(|tid| ch_store.get_reply_ref(&place, tid))
                });
                if let Some(rr) = reply_ref {
                    m["reply_to"] = serde_json::to_value(rr).unwrap_or(Value::Null);
                }
            }
        }
    }
    enrich_message_attachments(&s, &mut messages);
    let mut messages = overlay_live_turns(&s.turns, &soul_id, &place, messages);
    attach_notes(&s, &place, &mut messages);
    ok_json(json!({ "place": place, "messages": messages }))
}

pub async fn proposal_action_handler(
    State(s): State<AppState>,
    Path(proposal_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(action) = body.get("action").and_then(Value::as_str) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_action");
    };
    let existing = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_proposal(&proposal_id);
    let Some(proposal) = existing else {
        return err_json(StatusCode::NOT_FOUND, "proposal_not_found");
    };
    let secret = body
        .get("secret")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());

    let updated = match action {
        "apply" => {
            if proposal.state != "open" {
                return err_json(StatusCode::CONFLICT, "proposal_not_open");
            }
            if proposal.pending_changes.is_empty() {
                return err_json(StatusCode::BAD_REQUEST, "proposal_has_no_changes");
            }
            match monoharness_gateway::apply_changes_atomic(
                &s.owner,
                &proposal.pending_changes,
                secret,
            )
            .await
            {
                Ok(undos) => s
                    .owner
                    .handle()
                    .channels()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .update_proposal(&proposal_id, |p| {
                        p.state = "applied".to_owned();
                        p.undo_records = undos;
                        p.error = None;
                    }),
                Err(err) => {
                    let msg = err.to_string();
                    let _ = s
                        .owner
                        .handle()
                        .channels()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .update_proposal(&proposal_id, |p| {
                            p.state = "failed".to_owned();
                            p.error = Some(msg.clone());
                        });
                    let refreshed = s
                        .owner
                        .handle()
                        .channels()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_proposal(&proposal_id);
                    s.owner
                        .notify_message_changed(&proposal.place, &format!("prop-{proposal_id}"));
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({ "ok": false, "error": msg, "proposal": refreshed })),
                    )
                        .into_response();
                }
            }
        }
        "undo" => {
            if proposal.state != "applied" {
                return err_json(StatusCode::CONFLICT, "proposal_not_applied");
            }
            if !proposal.undoable() {
                return err_json(StatusCode::CONFLICT, "proposal_not_undoable");
            }
            if let Err(reason) =
                monoharness_gateway::undo_changes_checked(&s.owner, &proposal.undo_records).await
            {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "ok": false, "error": reason })),
                )
                    .into_response();
            }
            s.owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update_proposal(&proposal_id, |p| {
                    p.state = "undone".to_owned();
                    p.error = None;
                })
        }
        "cancel" => {
            if proposal.state != "open" {
                return err_json(StatusCode::CONFLICT, "proposal_not_open");
            }
            s.owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_proposal_state(&proposal_id, "cancelled")
        }
        _ => return err_json(StatusCode::BAD_REQUEST, "invalid_action"),
    };
    match updated {
        Ok(p) => {
            s.owner
                .notify_message_changed(&p.place, &format!("prop-{}", p.proposal_id));
            ok_json(json!({ "ok": true, "proposal": proposal_card(&p) }))
        }
        Err(_) => err_json(StatusCode::NOT_FOUND, "proposal_not_found"),
    }
}

pub async fn message_kept_delete_handler(
    State(s): State<AppState>,
    Path(message_id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let removed = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove_kept(&message_id);
    match removed {
        Ok(Some(item)) => {
            let memory_deleted = s.owner.forget_kept_memory(&item.id).unwrap_or(false);
            if let Some(place) = q.get("place").and_then(Value::as_str) {
                s.owner.notify_message_changed(place, &message_id);
            }
            ok_json(json!({
                "ok": true,
                "message_id": message_id,
                "removed": item,
                "memory_deleted": memory_deleted,
            }))
        }
        Ok(None) => err_json(StatusCode::NOT_FOUND, "kept_not_found"),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, e.code()),
    }
}

pub async fn place_quiet_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let quiet = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .quiet_for_place(&place);
    ok_json(json!({ "place": place, "quiet": quiet }))
}

pub async fn message_route_handler(
    State(s): State<AppState>,
    Path(message_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let place = body
        .get("place")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            s.owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .find_place_by_msg_id(&message_id)
        });
    let Some(place) = place else {
        return err_json(StatusCode::NOT_FOUND, "message_not_found");
    };

    // Task attachment change inside a contact: `{ task: id | null }`.
    if let Some(task_val) = body.get("task") {
        let about = task_val
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|tid| {
                let title = body
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(tid)
                    .to_owned();
                monoharness_gateway::AboutTask {
                    task_id: tid.to_owned(),
                    title,
                    why: Some("chosen".to_owned()),
                }
            });
        let _ = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_about(&place, &message_id, about.clone());
        s.owner.notify_message_changed(&place, &message_id);
        return ok_json(json!({
            "ok": true,
            "place": place,
            "message_id": message_id,
            "about": about,
        }));
    }

    // Channel redirect: `{ to: [soul_id] }`.
    let Some(ch) = s.owner.channel_by_place(&place) else {
        return err_json(StatusCode::NOT_FOUND, "channel_not_found");
    };
    let to: Vec<String> = body
        .get("to")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|id| ch.members.iter().any(|m| m == id))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if to.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "unknown_assistant");
    }

    // Find the original person message text and the previously routed assistants.
    let target_seq = message_id.trim().parse::<u64>().ok();
    let prev_route = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_route(&place, &message_id);
    let prev_to: Vec<String> = prev_route
        .as_ref()
        .map(|r| r.to.clone())
        .unwrap_or_else(|| vec![ch.main.clone()]);

    let (said, _) = channel_messages(&s.owner, &ch).await;
    let original = said.iter().find(|m| {
        m["role"] == "user" && (m["id"] == json!(target_seq) || m["turn_id"] == json!(message_id))
    });
    let orig_text = original
        .and_then(|m| m["text"].as_str())
        .unwrap_or_default()
        .to_owned();
    let sent_at = original
        .and_then(|m| m["timestamp_ms"].as_u64())
        .unwrap_or(0);
    for wrong in prev_to.iter().filter(|w| !to.contains(w)) {
        withdraw_answer(&s, &ch, wrong, &orig_text, sent_at).await;
    }

    let route = monoharness_gateway::RouteInfo {
        to: to.clone(),
        in_turn: false,
        sure: true,
        why: monoharness_gateway::RouteWhy::Chosen,
        note: None,
    };
    let _ = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_route(&place, &message_id, route.clone());

    let mut started_turns = Vec::new();
    if !orig_text.is_empty() {
        for target in &to {
            if let Ok(res) = s
                .owner
                .chat_turn_submit_with_addressing(target, &place, &orig_text, &[], None, true, None)
                .await
            {
                let tid = res
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                started_turns.push(json!({ "turn_id": tid, "soul_id": target }));
            }
        }
    }
    s.owner.notify_message_changed(&place, &message_id);
    ok_json(json!({
        "ok": true,
        "place": place,
        "message_id": message_id,
        "route": route,
        "turns": started_turns,
    }))
}

/// Stops the turn in which `wrong` answers the message, and takes what it said out of the chat
/// and out of the prompts of every member.
async fn withdraw_answer(
    s: &AppState,
    ch: &monoharness_gateway::ChannelRecord,
    wrong: &str,
    message: &str,
    sent_at: u64,
) {
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let place = ch.place.as_str();
    let events = all_events_for_soul(&s.owner, wrong)
        .await
        .unwrap_or_default();
    // Every member has its own copy of the message, written at nearly the same time.
    let turn = crate::sse::messages_from_events_for_soul(&events, place, &owner_actor, wrong)
        .into_iter()
        .filter(|m| m["role"] == "user" && m["text"] == message && m["turn_id"].is_string())
        .min_by_key(|m| m["timestamp_ms"].as_u64().unwrap_or(0).abs_diff(sent_at))
        .and_then(|m| m["turn_id"].as_str().map(ToOwned::to_owned));
    let Some(turn) = turn else { return };
    if s.turns.active_turn_id_for_place(wrong, place).as_deref() == Some(&*turn) {
        let _ = s.owner.turn_cancel_by_id(wrong, &turn).await;
        s.turns
            .cancel_active_for_place(wrong, place, now_ms(&s.owner));
    }
    let _ = s
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retract_turn(&turn);

    let id = |ev: &Value| ev["id"].as_u64().map(monoharness_protocol::EventId::new);
    let said: Vec<&Value> = events
        .iter()
        .filter(|ev| {
            event_place(ev) == place
                && matches!(&*event_kind(ev), "action" | "thought" | "receipt")
                && detail_field(ev, "correlation_id").and_then(Value::as_str) == Some(&turn)
        })
        .collect();
    let own = said.iter().filter_map(|ev| id(ev)).collect();
    let _ = s.owner.retract_soul_events(wrong, place, own).await;
    // The others got each answer as a message from `wrong`, with the time of the answer.
    let times: Vec<&Value> = said.iter().map(|ev| &ev["timestamp_ms"]).collect();
    for member in ch.members.iter().filter(|m| *m != wrong) {
        let events = all_events_for_soul(&s.owner, member)
            .await
            .unwrap_or_default();
        let copies: Vec<_> = events
            .iter()
            .filter(|ev| {
                event_place(ev) == place
                    && event_kind(ev) == "percept"
                    && crate::sse::event_actor(ev) == wrong
                    && times.contains(&&ev["timestamp_ms"])
            })
            .filter_map(id)
            .collect();
        if !copies.is_empty() {
            let _ = s.owner.retract_soul_events(member, place, copies).await;
        }
    }
}

#[derive(serde::Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
}

pub async fn search_handler(State(s): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let limit = q.limit.unwrap_or(20).clamp(1, 50);
    match s.owner.messages_search(&q.q, limit).await {
        Ok(results) => ok_json(json!({ "query": q.q, "results": results })),
        Err(e) => admin_err(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(at: u64, text: &str) -> Value {
        json!({ "role": "user", "text": text, "timestamp_ms": at })
    }

    #[test]
    fn a_message_to_a_channel_shows_once_whoever_wrote_it_down_first() {
        let logs = [
            (
                "main".to_owned(),
                vec![said(50_005, "hi all"), said(60_001, "ok")],
            ),
            (
                "a".to_owned(),
                vec![said(50_000, "hi all"), said(60_000, "ok")],
            ),
            (
                "b".to_owned(),
                vec![
                    said(1_000, "before main"),
                    said(2_000, "hi all"),
                    said(50_001, "hi all"),
                ],
            ),
        ];
        let shown: Vec<_> = person_messages(&logs, "main")
            .iter()
            .map(|m| m["text"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(shown, ["before main", "hi all", "hi all", "ok"]);
    }
}
