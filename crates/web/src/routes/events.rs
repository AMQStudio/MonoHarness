//! The global event stream (`/api/events/stream`).
use super::*;

struct EventsStream {
    owner: Arc<GatewayOwner>,
    turns: Arc<ActiveTurnRegistry>,
    global_rx: tokio::sync::broadcast::Receiver<Value>,
    cursors: BTreeMap<String, usize>,
    started: bool,
    pending: VecDeque<Event>,
}

pub async fn events_stream_handler(State(s): State<AppState>) -> Response {
    let global_rx = s.turns.subscribe_global();
    let stream = futures_util::stream::unfold(
        EventsStream {
            owner: Arc::clone(&s.owner),
            turns: Arc::clone(&s.turns),
            global_rx,
            cursors: BTreeMap::new(),
            started: false,
            pending: VecDeque::new(),
        },
        |mut st| async move {
            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            let sleep_fut = tokio::time::sleep(Duration::from_millis(400));
            tokio::pin!(sleep_fut);
            let immediate_global = tokio::select! {
                () = &mut sleep_fut => None,
                recv = st.global_rx.recv() => match recv {
                    Ok(v) => Some(v),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
                },
            };
            if let Some(ev) = immediate_global {
                let kind = ev.get("type").and_then(Value::as_str).unwrap_or("event");
                return Some((Ok::<Event, Infallible>(sse_event(kind, &ev)), st));
            }
            let mut soul_ids: Vec<String> = st
                .owner
                .souls_list()
                .ok()
                .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|item| {
                    item.get("soul_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .collect();
            if soul_ids.is_empty() {
                soul_ids.push(DEFAULT_SOUL_ID.to_owned());
            }
            let mut grand_total = 0usize;
            let mut batch: Vec<Value> = Vec::new();
            let mut derived_events: Vec<Event> = Vec::new();
            for sid in &soul_ids {
                let cursor = st.cursors.get(sid).copied().unwrap_or(0);
                let res = if sid == DEFAULT_SOUL_ID {
                    st.owner.events_since(cursor).await
                } else {
                    st.owner.events_since_soul(cursor, Some(sid)).await
                };
                let Ok(v) = res else { continue };
                let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
                grand_total = grand_total.saturating_add(total);
                st.cursors.insert(sid.clone(), total);
                if st.started
                    && let Some(events) = v.get("events").and_then(Value::as_array)
                {
                    let batch_has_promise = events.iter().any(|ev| {
                        event_kind(ev).to_ascii_lowercase().contains("promise")
                            || detail_field(ev, "capability_id")
                                .and_then(Value::as_str)
                                .is_some_and(|c| c.starts_with("promise."))
                            || detail_field(ev, "trigger")
                                .and_then(Value::as_str)
                                .is_some_and(|t| t.contains("promise"))
                    });
                    for ev in events {
                        let place = event_place(ev);
                        let kind = event_kind(ev).to_ascii_lowercase();
                        if kind == "percept" && !place.is_empty() && !place.starts_with("web:") {
                            derived_events.push(sse_event(
                                "turn.started",
                                &json!({
                                    "type": "turn.started",
                                    "place": place,
                                    "soul_id": sid,
                                }),
                            ));
                        } else if (kind == "doorverdict" || kind == "door_verdict")
                            && !place.is_empty()
                        {
                            let verdict = detail_field(ev, "verdict")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if verdict.starts_with("hold:") {
                                st.turns.notify_place_approval(sid, &place, Some(verdict));
                                derived_events.push(sse_event(
                                    "approval.created",
                                    &json!({
                                        "type": "approval.created",
                                        "place": place,
                                        "soul_id": sid,
                                        "verdict": verdict,
                                    }),
                                ));
                            } else if verdict == "approval_granted" || verdict == "approval_denied"
                            {
                                derived_events.push(sse_event(
                                    "approval.resolved",
                                    &json!({
                                        "type": "approval.resolved",
                                        "place": place,
                                        "soul_id": sid,
                                        "approved": verdict == "approval_granted",
                                    }),
                                ));
                            }
                        } else if kind == "action"
                            && let Some(cap_id) =
                                detail_field(ev, "capability_id").and_then(Value::as_str)
                        {
                            if cap_id == "chat.speak" && !place.is_empty() {
                                let text = value_text(ev.get("payload").unwrap_or(&Value::Null));
                                if !text.is_empty() {
                                    let ev_name = if batch_has_promise {
                                        "promise"
                                    } else {
                                        "reply"
                                    };
                                    derived_events.push(sse_event(
                                        ev_name,
                                        &json!({
                                            "type": ev_name,
                                            "place": place,
                                            "soul_id": sid,
                                            "text": text,
                                        }),
                                    ));
                                    if !batch_has_promise && !place.starts_with("web:") {
                                        derived_events.push(sse_event(
                                            "turn.completed",
                                            &json!({
                                                "type": "turn.completed",
                                                "place": place,
                                                "soul_id": sid,
                                                "ok": true,
                                            }),
                                        ));
                                    }
                                }
                            } else if cap_id.starts_with("promise.") && !place.is_empty() {
                                derived_events.push(sse_event(
                                    "promise",
                                    &json!({
                                        "type": "promise",
                                        "place": place,
                                        "soul_id": sid,
                                    }),
                                ));
                            }
                        }
                        batch.push(ev.clone());
                    }
                }
            }
            if !st.started {
                st.started = true;
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "ready",
                        &json!({ "type": "ready", "total": grand_total }),
                    )),
                    st,
                ));
            }
            if batch.is_empty() {
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "keep-alive",
                        &json!({ "type": "keep-alive", "total": grand_total }),
                    )),
                    st,
                ));
            }
            for ev in derived_events {
                st.pending.push_back(ev);
            }
            Some((
                Ok::<Event, Infallible>(sse_event(
                    "event",
                    &json!({ "type": "event", "events": batch, "total": grand_total }),
                )),
                st,
            ))
        },
    );
    let mut resp = Sse::new(stream.boxed())
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    resp.headers_mut().extend(headers_event_stream());
    resp
}
