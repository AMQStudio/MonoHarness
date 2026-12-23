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

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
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
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let mut messages = messages_from_events(&events, &place, &owner_actor);
    enrich_message_attachments(&s, &mut messages);
    let messages = overlay_live_turns(&s.turns, &soul_id, &place, messages);
    ok_json(json!({ "place": place, "messages": messages }))
}
