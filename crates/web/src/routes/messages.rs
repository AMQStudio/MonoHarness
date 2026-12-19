//! Message history: stored turns and live turn state folded into the messages a session shows.
use super::*;

/// Per-turn data folded from a persisted trace or the live registry view.
struct MsgTurn {
    turn_id: String,
    view: TurnView,
    started_at: u64,
    finished_at: Option<u64>,
}

impl MsgTurn {
    fn from_trace(trace: &TurnTrace) -> Self {
        Self {
            turn_id: trace.turn_id.clone(),
            view: trace.view(),
            started_at: trace.started_at,
            finished_at: Some(trace.finished_at),
        }
    }

    fn failed(&self) -> bool {
        self.view.error.is_some()
    }

    fn text(&self) -> String {
        self.view.speech_text()
    }

    fn has_work(&self) -> bool {
        !self.view.parts.is_empty()
    }
}

/// Writes `{turn_id, status, parts, meta}` onto an assistant message. Text/content mirror the
/// committed speech so history search and copy stay in sync with the parts.
fn apply_turn_to_assistant_msg(msg: &mut Value, turn: &MsgTurn) {
    let Some(obj) = msg.as_object_mut() else {
        return;
    };
    obj.insert("turn_id".into(), json!(turn.turn_id));
    obj.insert("status".into(), json!(turn.view.status));
    if let Some(reason) = turn.view.reason {
        obj.insert("park_reason".into(), json!(reason));
    }
    if !turn.view.parts.is_empty() {
        let text = turn.text();
        obj.insert("parts".into(), json!(turn.view.parts));
        obj.insert("text".into(), json!(text));
        obj.insert("content".into(), json!(text));
    }
    let mut meta = json!({ "started_at": iso_from_ms(turn.started_at) });
    if let Some(finished) = turn.finished_at {
        meta["finished_at"] = json!(iso_from_ms(finished));
        meta["duration_ms"] = json!(finished.saturating_sub(turn.started_at));
    }
    if let Some(err) = &turn.view.error {
        meta["error"] = json!(err);
    }
    obj.insert("meta".into(), meta);
}

fn synthesized_error_message(turn: &MsgTurn, place: &str) -> Value {
    let text = turn.text();
    let ts = turn.finished_at.unwrap_or(turn.started_at);
    let mut msg = json!({
        "id": format!("trace-{}", turn.turn_id),
        "role": "assistant",
        "text": text,
        "content": text,
        "kind": "trace_error",
        "place": place,
        "timestamp_ms": ts,
    });
    apply_turn_to_assistant_msg(&mut msg, turn);
    msg
}

fn normalize_trace_match_text(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("[attachment:")
                && !line.starts_with("[staged_workspace_file:")
        })
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Merges persisted per-place turn traces onto `messages_from_events` output
/// and synthesizes assistant error entries for failed turns that emitted no
/// `chat.speak` event, so page reload/relog restores thinking & error cards.
pub(crate) fn merge_traces_into_messages(
    messages: Vec<Value>,
    traces: &[TurnTrace],
    place: &str,
) -> Vec<Value> {
    if traces.is_empty() {
        return messages;
    }
    let turns: Vec<MsgTurn> = traces.iter().map(MsgTurn::from_trace).collect();
    let texts: Vec<String> = turns.iter().map(MsgTurn::text).collect();
    let mut used = vec![false; traces.len()];
    let mut out = Vec::with_capacity(messages.len() + traces.len());
    let mut i = 0usize;
    while i < messages.len() {
        let role = messages[i]
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("");
        if role != "user" {
            out.push(messages[i].clone());
            i += 1;
            continue;
        }
        let user_msg = messages[i].clone();
        if let Some(tid) = user_msg["turn_id"].as_str() {
            let trace = traces.iter().enumerate().find(|(_, t)| t.turn_id == tid);
            let mut next = i + 1;
            let mut assistant = None;
            while let Some(row) = messages.get(next) {
                if row["turn_id"] != tid {
                    break;
                }
                if row["role"] == "assistant" && assistant.is_none() {
                    assistant = Some(row.clone());
                }
                next += 1;
            }
            if let Some((idx, _)) = trace {
                used[idx] = true;
                let mut reply =
                    assistant.unwrap_or_else(|| synthesized_error_message(&turns[idx], place));
                apply_turn_to_assistant_msg(&mut reply, &turns[idx]);
                if !turns[idx].failed() {
                    reply["kind"] = json!("action");
                }
                out.push(user_msg);
                out.push(reply);
                i = next;
            } else {
                // An active/recently evicted turn must never borrow an older
                // trace just because its prompt happened to be identical.
                out.push(user_msg);
                i += 1;
            }
            continue;
        }
        let u_text = messages[i]
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let u_norm = normalize_trace_match_text(&u_text);
        let next_is_assistant = messages
            .get(i + 1)
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("assistant");
        if next_is_assistant {
            let mut assistant_msg = messages[i + 1].clone();
            let a_text = assistant_msg
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let a_norm = normalize_trace_match_text(&a_text);
            let a_ts = assistant_msg.get("timestamp_ms").and_then(Value::as_u64);
            let matched = traces
                .iter()
                .enumerate()
                .find(|(idx, tr)| {
                    !used[*idx]
                        && !turns[*idx].failed()
                        && (tr.user_text == u_text
                            || texts[*idx] == a_text
                            || (!u_norm.is_empty()
                                && normalize_trace_match_text(&tr.user_text) == u_norm)
                            || (!a_norm.is_empty()
                                && normalize_trace_match_text(&texts[*idx]) == a_norm))
                })
                .or_else(|| {
                    traces.iter().enumerate().find(|(idx, tr)| {
                        !used[*idx]
                            && (tr.user_text == u_text
                                || (!u_norm.is_empty()
                                    && normalize_trace_match_text(&tr.user_text) == u_norm))
                    })
                })
                .or_else(|| {
                    let ts = a_ts.filter(|&t| t > 0)?;
                    traces.iter().enumerate().find(|(idx, tr)| {
                        !used[*idx]
                            && !turns[*idx].failed()
                            && ts >= tr.started_at.saturating_sub(5_000)
                            && ts <= tr.finished_at.saturating_add(10_000)
                    })
                });
            if let Some((idx, _)) = matched {
                used[idx] = true;
                apply_turn_to_assistant_msg(&mut assistant_msg, &turns[idx]);
            }
            out.push(user_msg);
            out.push(assistant_msg);
            // Skip consecutive identical assistant echoes from the same turn.
            let mut advance = 2usize;
            while messages.get(i + advance).is_some_and(|m| {
                m.get("role").and_then(Value::as_str) == Some("assistant")
                    && m.get("text").and_then(Value::as_str).map(str::trim) == Some(a_text.trim())
            }) {
                advance += 1;
            }
            i += advance;
        } else {
            out.push(user_msg);
            let matched = traces
                .iter()
                .enumerate()
                .find(|(idx, tr)| {
                    !used[*idx]
                        && turns[*idx].failed()
                        && (tr.user_text == u_text || tr.user_text.is_empty())
                })
                .or_else(|| {
                    traces.iter().enumerate().find(|(idx, tr)| {
                        !used[*idx] && tr.user_text == u_text && turns[*idx].has_work()
                    })
                });
            if let Some((idx, _)) = matched {
                used[idx] = true;
                out.push(synthesized_error_message(&turns[idx], place));
            }
            i += 1;
        }
    }
    // Any failed trace recorded before a percept was persisted (e.g. early
    // admin error) is still surfaced in chronological order at the end.
    for (idx, tr) in traces.iter().enumerate() {
        if !used[idx] && turns[idx].failed() {
            if !tr.user_text.is_empty() {
                out.push(json!({
                    "id": format!("trace-user-{}", tr.turn_id),
                    "role": "user",
                    "text": tr.user_text,
                    "content": tr.user_text,
                    "kind": "percept",
                    "place": place,
                    "timestamp_ms": tr.started_at,
                    "created_at": iso_from_ms(tr.started_at),
                }));
            }
            out.push(synthesized_error_message(&turns[idx], place));
        }
    }
    out
}

/// Overlays the live registry view (durable parts plus in-flight drafts) onto the assistant
/// message of the turn that is still running, so history during a turn already carries parts.
fn overlay_active_turn(
    turns: &ActiveTurnRegistry,
    soul_id: &str,
    place: &str,
    mut messages: Vec<Value>,
) -> Vec<Value> {
    let Some(turn_id) = turns.active_turn_id_for_place(soul_id, place) else {
        return messages;
    };
    let Some((view, started_at)) = turns.live_turn(&turn_id) else {
        return messages;
    };
    let turn = MsgTurn {
        turn_id: turn_id.clone(),
        view,
        started_at,
        finished_at: None,
    };
    let existing = messages
        .iter_mut()
        .rev()
        .find(|m| m["role"] == "assistant" && m["turn_id"] == json!(turn_id));
    if let Some(msg) = existing {
        apply_turn_to_assistant_msg(msg, &turn);
    } else {
        let mut msg = json!({
            "id": format!("turn-{turn_id}"),
            "role": "assistant",
            "text": "",
            "content": "",
            "kind": "action",
            "place": place,
            "timestamp_ms": started_at,
        });
        apply_turn_to_assistant_msg(&mut msg, &turn);
        messages.push(msg);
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
    let traces = s.turns.traces_for_place(&place);
    let messages = merge_traces_into_messages(messages, &traces, &place);
    let messages = overlay_active_turn(&s.turns, &soul_id, &place, messages);
    ok_json(json!({ "place": place, "messages": messages }))
}
