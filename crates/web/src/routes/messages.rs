//! Message history: stored events plus durable active-turn envelopes.
//! The server never folds turn views; the WebUI client folds `events`.
use super::*;

/// Shows the turn that is running, or has ended but is not stored yet, on its assistant message.
/// The client folds live and reloaded turns through the same single TypeScript fold function.
fn overlay_latest_turn(
    turns: &ActiveTurnRegistry,
    soul_id: &str,
    place: &str,
    mut messages: Vec<Value>,
) -> Vec<Value> {
    let Some(turn_id) = turns.active_turn_id_for_place(soul_id, place) else {
        if let Some(id) = turns.last_turn_id_for_place(place)
            && !messages
                .iter()
                .any(|m| m["turn_id"] == json!(id) && m["events"].is_array())
            && let Some(view) = turns.ended_view(&id)
        {
            let message_id = json!(format!("turn-{id}"));
            crate::sse::show_ended_turn(&mut messages, &id, &view, &message_id, place);
        }
        return messages;
    };
    let Some((events, _status, started_at)) = turns.live_events(&turn_id) else {
        return messages;
    };
    crate::sse::drop_joined_messages(&mut messages, &turn_id);
    // The frames show everything the turn said, so one message is enough to carry them.
    let of_turn = |m: &Value| m["role"] == "assistant" && m["turn_id"] == json!(turn_id);
    let said = messages.iter().filter(|m| of_turn(m)).count();
    let mut earlier = said.saturating_sub(1);
    messages.retain(|m| {
        let drop = earlier > 0 && of_turn(m);
        earlier -= usize::from(drop);
        !drop
    });
    let existing = messages
        .iter_mut()
        .rev()
        .find(|m| m["role"] == "assistant" && m["turn_id"] == json!(turn_id));
    if let Some(msg) = existing {
        if let Some(obj) = msg.as_object_mut() {
            obj.insert("turn_id".into(), json!(turn_id));
            obj.insert("events".into(), json!(events));
            obj.insert(
                "meta".into(),
                json!({ "started_at": iso_from_ms(started_at) }),
            );
        }
    } else {
        messages.push(json!({
            "id": format!("turn-{turn_id}"),
            "role": "assistant",
            "text": "",
            "content": "",
            "kind": "action",
            "place": place,
            "turn_id": turn_id,
            "events": events,
            "meta": { "started_at": iso_from_ms(started_at) },
            "timestamp_ms": started_at,
        }));
    }
    messages
}

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let Some(soul_id) = resolve_soul_for_place(&s.owner, &place) else {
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
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let mut messages = messages_from_events(&events, &place, &owner_actor);
    enrich_message_attachments(&s, &mut messages);
    let messages = overlay_latest_turn(&s.turns, &soul_id, &place, messages);
    ok_json(json!({ "place": place, "messages": messages }))
}
