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
        let Some((events, _status, started_at)) = turns.live_events(&turn_id) else {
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
        if let Some(message) = messages.iter_mut().find(|m| of_turn(m)) {
            message["events"] = json!(events);
            message["meta"] = meta;
            continue;
        }
        let answer = json!({
            "id": format!("turn-{turn_id}"),
            "role": "assistant",
            "text": "",
            "content": "",
            "kind": "action",
            "place": place,
            "turn_id": turn_id,
            "events": events,
            "meta": meta,
            "timestamp_ms": started_at,
        });
        let asked = messages
            .iter()
            .rposition(|m| m["role"] == "user" && m["turn_id"] == json!(turn_id));
        messages.insert(asked.map_or(messages.len(), |at| at + 1), answer);
    }
    messages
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
    // Person messages come authoritatively from `main`'s log (so repeated texts stay intact
    // and fan-out copies never double even if member clocks/appends differ by a few ms).
    // Include older person messages from other members only before `main`'s earliest message
    // (covers a newly joined or newly promoted main).
    let mut main_earliest_person_ts: Option<u64> = None;
    for (member, msgs) in &per_member {
        if member != main_member {
            continue;
        }
        for m in msgs {
            if m.get("role").and_then(Value::as_str) == Some("user") {
                let ts = m.get("timestamp_ms").and_then(Value::as_u64).unwrap_or(0);
                main_earliest_person_ts = Some(main_earliest_person_ts.map_or(ts, |cur| cur.min(ts)));
                merged.push(m.clone());
            }
        }
    }
    let mut seen_earlier_person: std::collections::BTreeSet<(u64, String)> =
        std::collections::BTreeSet::new();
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
            let ts = m.get("timestamp_ms").and_then(Value::as_u64).unwrap_or(0);
            if role == "user" {
                if member == main_member {
                    continue;
                }
                let before_main = main_earliest_person_ts.is_none_or(|earliest| ts < earliest);
                if before_main && seen_earlier_person.insert((ts, text)) {
                    merged.push(m.clone());
                }
            } else if role == "assistant" && kind != "percept" {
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

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    if let Some(ch) = s.owner.channel_by_place(&place) {
        let mut per_member: Vec<(String, Vec<Value>)> = Vec::with_capacity(ch.members.len());
        let mut max_eid = 0u64;
        for member in &ch.members {
            let Ok(events) = all_events_for_soul(&s.owner, member).await else {
                continue;
            };
            let member_max = events
                .iter()
                .filter(|ev| event_place(ev) == place)
                .map(event_id_value)
                .max()
                .unwrap_or(0);
            if member == &ch.main {
                max_eid = max_eid.max(member_max);
            }
            let msgs = crate::sse::messages_from_events_for_soul(
                &events,
                &place,
                &owner_actor,
                member,
            );
            per_member.push((member.clone(), msgs));
        }
        if max_eid > 0 {
            let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
            meta.mark_read_event(&place, max_eid);
        }
        let mut messages = merge_channel_messages(per_member, &ch.members, &ch.main);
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
                if m.get("role").and_then(Value::as_str) == Some("user") {
                    let mid = m
                        .get("id")
                        .map(|v| {
                            v.as_str()
                                .map(ToOwned::to_owned)
                                .unwrap_or_else(|| v.to_string())
                        })
                        .unwrap_or_default();
                    let route = ch_store.get_route(&place, &mid).or_else(|| {
                        m.get("turn_id")
                            .and_then(Value::as_str)
                            .and_then(|tid| ch_store.get_route(&place, tid))
                    });
                    m["route"] = match route {
                        Some(r) => serde_json::to_value(r).unwrap_or(Value::Null),
                        None => Value::Null,
                    };
                }
            }
        }
        enrich_message_attachments(&s, &mut messages);
        for member in &ch.members {
            messages = overlay_live_turns(&s.turns, member, &place, messages);
        }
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
            if m.get("role").and_then(Value::as_str) == Some("user") {
                let mid = m
                    .get("id")
                    .map(|v| {
                        v.as_str()
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default();
                let about = ch_store.get_about(&place, &mid).or_else(|| {
                    m.get("turn_id")
                        .and_then(Value::as_str)
                        .and_then(|tid| ch_store.get_about(&place, tid))
                });
                m["about"] = match about {
                    Some(a) => serde_json::to_value(a).unwrap_or(Value::Null),
                    None => Value::Null,
                };
            }
        }
    }
    enrich_message_attachments(&s, &mut messages);
    let mut messages = overlay_live_turns(&s.turns, &soul_id, &place, messages);
    let (asked, proposals) = {
        let ch_store = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for m in &mut messages {
            if let Some(mid) = m
                .get("id")
                .map(|v| v.as_str().map(ToOwned::to_owned).unwrap_or_else(|| v.to_string()))
                && let Some(kept) = ch_store.get_kept(&mid)
            {
                m["kept"] = serde_json::to_value(kept).unwrap_or(Value::Null);
            }
        }
        (ch_store.asked_for_place(&place), ch_store.proposals_for_place(&place))
    };
    if !asked.is_empty() {
        messages.push(json!({
            "id": format!("asked-{place}"),
            "role": "system",
            "soul_id": soul_id,
            "kind": "asked",
            "place": place,
            "asked": asked,
            "timestamp_ms": now_ms(&s.owner),
        }));
    }
    for p in proposals {
        messages.push(json!({
            "id": format!("prop-{}", p.proposal_id),
            "role": "system",
            "soul_id": p.soul_id,
            "kind": "proposal",
            "place": place,
            "proposal": {
                "proposal_id": p.proposal_id,
                "title": p.title,
                "risk": p.risk,
                "consequence": p.consequence,
                "rows": p.rows,
                "secret": p.secret,
                "state": p.state,
                "error": p.error,
            },
            "timestamp_ms": now_ms(&s.owner),
        }));
    }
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
            ok_json(json!({ "ok": true, "proposal": p }))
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

    // Cancel and retract every previously routed member that is NOT in the new `to`.
    let target_seq = message_id.trim().parse::<u64>().ok();
    for wrong in &prev_to {
        if to.iter().any(|t| t == wrong) {
            continue;
        }
        if let Some(tid) = s.turns.active_turn_id_for_place(wrong, &place) {
            let _ = s.owner.turn_cancel_by_id(wrong, &tid).await;
            s.turns
                .cancel_active_for_place(wrong, &place, now_ms(&s.owner));
            let _ = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retract_turn(&tid);
        }
        if let Ok(evs) = all_events_for_soul(&s.owner, wrong).await {
            let mut retract_ids: Vec<monoharness_protocol::EventId> = Vec::new();
            let mut retracted_tids: Vec<String> = Vec::new();
            for ev in &evs {
                if event_place(ev) != place {
                    continue;
                }
                let seq = ev.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let kind = event_kind(ev).to_ascii_lowercase();
                if target_seq.is_none_or(|t| seq >= t)
                    && matches!(kind.as_str(), "action" | "thought" | "receipt")
                    && let Some(eid) = ev.get("id").and_then(Value::as_u64)
                {
                    retract_ids.push(monoharness_protocol::EventId::new(eid));
                }
                if target_seq.is_none_or(|t| seq >= t)
                    && let Some(tid) = detail_field(ev, "correlation_id").and_then(Value::as_str)
                    && tid.starts_with("turn-")
                    && !retracted_tids.iter().any(|x| x == tid)
                {
                    retracted_tids.push(tid.to_owned());
                }
            }
            if !retract_ids.is_empty() {
                let _ = s.owner.retract_soul_events(wrong, &place, retract_ids).await;
            }
            let mut ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for tid in retracted_tids {
                let _ = ch_store.retract_turn(&tid);
            }
        }
    }

    // Read the original message text from the main log to re-deliver to the new assistant(s).
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let main_events = all_events_for_soul(&s.owner, &ch.main)
        .await
        .unwrap_or_default();
    let main_msgs =
        crate::sse::messages_from_events_for_soul(&main_events, &place, &owner_actor, &ch.main);
    let orig_text = main_msgs
        .iter()
        .find(|m| {
            m.get("id").and_then(Value::as_u64) == target_seq
                || m.get("id").and_then(Value::as_str) == Some(message_id.as_str())
                || m.get("turn_id").and_then(Value::as_str) == Some(message_id.as_str())
        })
        .and_then(|m| m.get("text").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();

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

#[derive(serde::Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
}

pub async fn search_handler(
    State(s): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(20).clamp(1, 50);
    match s.owner.messages_search(&q.q, limit).await {
        Ok(results) => ok_json(json!({ "query": q.q, "results": results })),
        Err(e) => admin_err(&e),
    }
}
