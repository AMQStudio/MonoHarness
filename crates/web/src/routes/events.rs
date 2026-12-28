//! The global event stream (`/api/events/stream`).
use super::*;

struct EventsStream {
    owner: Arc<GatewayOwner>,
    turns: Arc<ActiveTurnRegistry>,
    global_rx: tokio::sync::broadcast::Receiver<Value>,
    board_rx: tokio::sync::broadcast::Receiver<(String, String)>,
    souls_rx: tokio::sync::watch::Receiver<u64>,
    seq_rxs: BTreeMap<String, tokio::sync::watch::Receiver<u64>>,
    cursors: BTreeMap<String, u64>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    started: bool,
    pending: VecDeque<Event>,
}

fn known_soul_ids(owner: &GatewayOwner) -> Vec<String> {
    let mut soul_ids: Vec<String> = owner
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
    soul_ids
}

async fn sync_soul_subscriptions(st: &mut EventsStream, initialize_cursor: bool) {
    let listed = known_soul_ids(&st.owner);
    let listed_set: std::collections::BTreeSet<&str> = listed.iter().map(String::as_str).collect();
    // Drop subscriptions and cursors for assistants that were removed so the stream stays idle.
    st.seq_rxs
        .retain(|sid, _| listed_set.contains(sid.as_str()));
    st.cursors
        .retain(|sid, _| listed_set.contains(sid.as_str()));

    for sid in listed {
        if !st.seq_rxs.contains_key(&sid) {
            // Subscribe BEFORE reading last_seq so no append between reading and waiting is missed.
            let rx = st.owner.handle().subscribe_soul_seq(&sid);
            st.seq_rxs.insert(sid.clone(), rx);
            if initialize_cursor {
                let initial = st.owner.last_seq_for_soul(Some(&sid)).await.unwrap_or(0);
                st.cursors.insert(sid, initial);
            } else {
                st.cursors.entry(sid).or_insert(0);
            }
        }
    }
}

async fn wait_any_seq_changed(
    seq_rxs: &mut BTreeMap<String, tokio::sync::watch::Receiver<u64>>,
) -> Result<String, String> {
    if seq_rxs.is_empty() {
        return std::future::pending().await;
    }
    let futs: Vec<_> = seq_rxs
        .iter_mut()
        .map(|(sid, rx)| {
            let sid = sid.clone();
            Box::pin(async move {
                match rx.changed().await {
                    Ok(()) => Ok(sid),
                    Err(_) => Err(sid),
                }
            })
        })
        .collect();
    let (res, _idx, _rest) = futures_util::future::select_all(futs).await;
    res
}

pub async fn events_stream_handler(State(s): State<AppState>) -> Response {
    let global_rx = s.turns.subscribe_global();
    let board_rx = s.owner.handle().subscribe_board_changed();
    let souls_rx = s.owner.handle().subscribe_souls_changed();
    let shutdown_rx = s.shutdown.subscribe();
    let stream = futures_util::stream::unfold(
        EventsStream {
            owner: Arc::clone(&s.owner),
            turns: Arc::clone(&s.turns),
            global_rx,
            board_rx,
            souls_rx,
            seq_rxs: BTreeMap::new(),
            cursors: BTreeMap::new(),
            shutdown_rx,
            started: false,
            pending: VecDeque::new(),
        },
        |mut st| async move {
            loop {
                if *st.shutdown_rx.borrow() {
                    return None;
                }
                if let Some(ev) = st.pending.pop_front() {
                    return Some((Ok::<Event, Infallible>(ev), st));
                }
                if !st.started {
                    sync_soul_subscriptions(&mut st, true).await;
                    st.started = true;
                    let grand_total: u64 = st.cursors.values().copied().sum();
                    return Some((
                        Ok::<Event, Infallible>(sse_event(
                            "ready",
                            &json!({ "type": "ready", "total": grand_total }),
                        )),
                        st,
                    ));
                }

                if st.souls_rx.has_changed().unwrap_or(false) {
                    let _ = st.souls_rx.borrow_and_update();
                    sync_soul_subscriptions(&mut st, false).await;
                }

                if let Ok(ev) = st.global_rx.try_recv() {
                    sync_soul_subscriptions(&mut st, false).await;
                    let kind = ev.get("type").and_then(Value::as_str).unwrap_or("event");
                    return Some((Ok::<Event, Infallible>(sse_event(kind, &ev)), st));
                }

                if let Ok((soul_id, place)) = st.board_rx.try_recv() {
                    return Some((
                        Ok::<Event, Infallible>(sse_event(
                            "board.changed",
                            &json!({ "type": "board.changed", "soul_id": soul_id, "place": place }),
                        )),
                        st,
                    ));
                }

                // Drain any soul whose watch sequence is already ahead of our cursor
                // (catches events appended between the previous read and waiting).
                let ready_souls: Vec<String> = st
                    .seq_rxs
                    .iter_mut()
                    .filter_map(|(sid, rx)| {
                        let cursor = st.cursors.get(sid).copied().unwrap_or(0);
                        let latest = *rx.borrow_and_update();
                        (latest > cursor).then(|| sid.clone())
                    })
                    .collect();

                if !ready_souls.is_empty() {
                    let mut batch: Vec<Value> = Vec::new();
                    let mut derived_events: Vec<Event> = Vec::new();
                    let mut grand_total: u64 = st.cursors.values().copied().sum();
                    let mut dropped_souls: Vec<String> = Vec::new();
                    for sid in &ready_souls {
                        let cursor = st.cursors.get(sid).copied().unwrap_or(0);
                        let Ok(v) = st.owner.events_since_seq(cursor, 256, Some(sid)).await else {
                            // E.g. assistant was deleted while this stream was open: stop
                            // watching it instead of spinning with `latest > cursor`.
                            dropped_souls.push(sid.clone());
                            continue;
                        };
                        let total = v.get("total").and_then(Value::as_u64).unwrap_or(cursor);
                        let Some(events) = v.get("events").and_then(Value::as_array) else {
                            st.cursors.insert(sid.clone(), total);
                            continue;
                        };
                        if events.is_empty() {
                            st.cursors.insert(sid.clone(), total.max(cursor));
                            continue;
                        }
                        let new_cursor = events
                            .last()
                            .and_then(|ev| ev.get("seq").and_then(Value::as_u64))
                            .unwrap_or(total);
                        st.cursors.insert(sid.clone(), new_cursor.max(cursor));
                        grand_total = grand_total.max(total);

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
                            // Turns of this app's own chats are announced by the turn registry.
                            let elsewhere = !place.is_empty() && !place.starts_with("web:");
                            let label = detail_field(ev, "label").and_then(Value::as_str);
                            if kind == "percept" && elsewhere {
                                // It may get no answer: only the assistant's turn says that it works.
                                derived_events.push(sse_event(
                                    "message_changed",
                                    &json!({ "type": "message_changed", "place": place }),
                                ));
                            } else if kind == "verdict"
                                && elsewhere
                                && let Some(
                                    label @ ("turn.started" | "turn.completed" | "turn.failed"
                                    | "turn.cancelled"),
                                ) = label
                            {
                                let name = if label == "turn.started" {
                                    label
                                } else {
                                    "turn.completed"
                                };
                                derived_events.push(sse_event(
                                    name,
                                    &json!({
                                        "type": name,
                                        "place": place,
                                        "soul_id": sid,
                                        "ok": label != "turn.failed",
                                    }),
                                ));
                            } else if (kind == "doorverdict" || kind == "door_verdict")
                                && !place.is_empty()
                            {
                                let rule = detail_field(ev, "rule")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let verdict = detail_field(ev, "verdict")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if rule == monoharness_valve::TAKEOVER_RULE {
                                    if let Ok(takeover) =
                                        st.owner.takeover_status(Some(sid), &place).await
                                    {
                                        derived_events.push(sse_event(
                                            "takeover.changed",
                                            &json!({
                                                "type": "takeover.changed",
                                                "place": place,
                                                "soul_id": sid,
                                                "takeover": takeover,
                                            }),
                                        ));
                                    }
                                } else if verdict.starts_with("hold:") {
                                    let action_id = detail_field(ev, "action_id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    let warning = (!action_id.is_empty())
                                        .then(|| {
                                            st.owner.handle().router().approval_warning(action_id)
                                        })
                                        .flatten();
                                    st.turns.notify_place_approval(sid, &place, Some(verdict));
                                    let mut payload = json!({
                                        "type": "approval.created",
                                        "place": place,
                                        "soul_id": sid,
                                        "verdict": verdict,
                                    });
                                    if !action_id.is_empty() {
                                        payload["action_id"] = json!(action_id);
                                    }
                                    if let Some(w) = warning {
                                        payload["warning"] = json!(w);
                                    }
                                    derived_events.push(sse_event("approval.created", &payload));
                                } else if verdict == "approval_granted"
                                    || verdict == "approval_denied"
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
                                    let text =
                                        value_text(ev.get("payload").unwrap_or(&Value::Null));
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
                    for sid in dropped_souls {
                        st.seq_rxs.remove(&sid);
                        st.cursors.remove(&sid);
                    }
                    if !batch.is_empty() {
                        for ev in derived_events {
                            st.pending.push_back(ev);
                        }
                        return Some((
                            Ok::<Event, Infallible>(sse_event(
                                "event",
                                &json!({ "type": "event", "events": batch, "total": grand_total }),
                            )),
                            st,
                        ));
                    }
                }

                // Wait for a global notification, a new assistant, or any soul's sequence to
                // advance. Idle tabs perform zero event-log reads; SSE keep-alive runs separately.
                enum StreamWake {
                    Global(Option<Value>),
                    BoardChanged(Option<(String, String)>),
                    SoulsChanged,
                    SeqChanged,
                    SeqDropped(String),
                    Closed,
                }
                let wake = tokio::select! {
                    biased;
                    _ = st.shutdown_rx.changed() => StreamWake::Closed,
                    recv = st.global_rx.recv() => match recv {
                        Ok(v) => StreamWake::Global(Some(v)),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => StreamWake::Global(None),
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => StreamWake::Closed,
                    },
                    recv = st.board_rx.recv() => match recv {
                        Ok(v) => StreamWake::BoardChanged(Some(v)),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => StreamWake::BoardChanged(None),
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => StreamWake::Closed,
                    },
                    ch = st.souls_rx.changed() => match ch {
                        Ok(()) => StreamWake::SoulsChanged,
                        Err(_) => StreamWake::Closed,
                    },
                    changed = wait_any_seq_changed(&mut st.seq_rxs) => match changed {
                        Ok(_) => StreamWake::SeqChanged,
                        Err(sid) => StreamWake::SeqDropped(sid),
                    },
                };
                match wake {
                    StreamWake::Global(maybe_ev) => {
                        sync_soul_subscriptions(&mut st, false).await;
                        if let Some(ev) = maybe_ev {
                            let kind = ev.get("type").and_then(Value::as_str).unwrap_or("event");
                            return Some((Ok::<Event, Infallible>(sse_event(kind, &ev)), st));
                        }
                    }
                    StreamWake::BoardChanged(Some((soul_id, place))) => {
                        return Some((
                            Ok::<Event, Infallible>(sse_event(
                                "board.changed",
                                &json!({ "type": "board.changed", "soul_id": soul_id, "place": place }),
                            )),
                            st,
                        ));
                    }
                    StreamWake::BoardChanged(None) => {}
                    StreamWake::SoulsChanged => {
                        let _ = st.souls_rx.borrow_and_update();
                        sync_soul_subscriptions(&mut st, false).await;
                    }
                    StreamWake::SeqDropped(sid) => {
                        st.seq_rxs.remove(&sid);
                        st.cursors.remove(&sid);
                    }
                    StreamWake::SeqChanged => {}
                    StreamWake::Closed => return None,
                }
            }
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
