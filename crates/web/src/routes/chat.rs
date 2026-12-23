//! Chat turns over SSE: start, stream, reattach, cancel, regenerate and feedback routes.
use super::*;

/// Server closes a turn connection that saw no durable event for this long. The turn keeps
/// its status; clients reconnect with `?after=<last_seq>`.
const STREAM_IDLE_CLOSE: Duration = Duration::from_secs(10 * 60);

struct TurnSseState {
    turns: Arc<ActiveTurnRegistry>,
    owner: Arc<GatewayOwner>,
    initial: VecDeque<TurnEnvelope>,
    rx: Option<tokio::sync::broadcast::Receiver<TurnEnvelope>>,
    turn_id: Option<String>,
    last_sent: u64,
    last_durable_at: std::time::Instant,
    done: bool,
}

/// Only a terminal status (or a resync that already carries one) closes a turn stream;
/// parking for approval, questions, or background jobs keeps it open.
fn envelope_closes_stream(env: &TurnEnvelope) -> bool {
    match &env.ev {
        TurnEv::Status { status, .. } | TurnEv::Resync { status, .. } => status.is_terminal(),
        _ => false,
    }
}

impl TurnSseState {
    /// Next frame to send, handling lag with a `resync` and idle with a clean close.
    async fn next_frame(&mut self) -> Option<TurnEnvelope> {
        loop {
            if self.done {
                return None;
            }
            let env = if let Some(env) = self.initial.pop_front() {
                env
            } else {
                let remaining = STREAM_IDLE_CLOSE.saturating_sub(self.last_durable_at.elapsed());
                let rx = self.rx.as_mut()?;
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Err(_) => return None,
                    Ok(Ok(env)) => env,
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        let attach = self
                            .turn_id
                            .as_deref()
                            .and_then(|id| self.turns.resubscribe(id, now_ms(&self.owner)));
                        if let Some(attach) = attach {
                            self.initial.extend(attach.initial);
                            self.rx = attach.rx;
                        }
                        continue;
                    }
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => return None,
                }
            };
            if !env.turn_id.is_empty() {
                self.turn_id.get_or_insert_with(|| env.turn_id.clone());
            }
            let resync = matches!(env.ev, TurnEv::Resync { .. });
            if env.ev.is_durable() {
                if env.seq <= self.last_sent && !resync {
                    continue;
                }
                self.last_durable_at = std::time::Instant::now();
            }
            if resync || env.ev.is_durable() {
                self.last_sent = env.seq;
            }
            if envelope_closes_stream(&env) {
                self.done = true;
            }
            return Some(env);
        }
    }
}

fn turn_event_sse_stream(
    state: &AppState,
    initial: Vec<TurnEnvelope>,
    rx: Option<tokio::sync::broadcast::Receiver<TurnEnvelope>>,
) -> Response {
    let st = TurnSseState {
        turns: Arc::clone(&state.turns),
        owner: Arc::clone(&state.owner),
        initial: VecDeque::from(initial),
        rx,
        turn_id: None,
        last_sent: 0,
        last_durable_at: std::time::Instant::now(),
        done: false,
    };
    let shutdown_rx = state.shutdown.subscribe();
    let stream = futures_util::stream::unfold(st, move |mut st| {
        let mut shutdown_rx = shutdown_rx.clone();
        async move {
            if *shutdown_rx.borrow() {
                return None;
            }
            let env = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => return None,
                next = st.next_frame() => next?,
            };
            Some((Ok::<Event, Infallible>(crate::sse::sse_envelope(&env)), st))
        }
    });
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

/// Frames for a turn that failed before it could start (no registry record exists).
fn pre_turn_failure_frames(
    place: &str,
    auto_title: Option<String>,
    err: &TurnError,
    now: u64,
) -> Vec<TurnEnvelope> {
    let mut frames = Vec::new();
    if let Some(title) = auto_title {
        frames.push(TurnEnvelope::new(
            "",
            0,
            now,
            TurnEv::SessionTitle {
                place: place.to_owned(),
                title,
            },
        ));
    }
    let mut part = Part::new(
        "notice:error",
        PartStatus::Error,
        PartBody::Notice {
            level: NoticeLevel::Error,
            code: Some(err.code.clone()),
            text: err.message.clone(),
        },
    );
    part.seq = 1;
    part.t0 = now;
    part.t1 = Some(now);
    frames.push(TurnEnvelope::new("", 1, now, TurnEv::PartUpsert { part }));
    frames.push(TurnEnvelope::new(
        "",
        2,
        now,
        TurnEv::Status {
            status: TurnStatus::Failed,
            reason: None,
            error: Some(TurnErrorInfo {
                code: err.code.clone(),
                message: err.message.clone(),
                detail: Some(err.detail.clone()),
                upstream_status: err.upstream_status,
            }),
        },
    ));
    frames
}

async fn chat_sse_response(
    state: &AppState,
    place: String,
    soul_id: String,
    text: String,
    auto_title: Option<String>,
    attachment_handle_ids: Vec<String>,
) -> Response {
    if needs_setup(&state.owner) {
        let err = TurnError::new(
            "no_provider",
            "No AI provider is configured yet. Open Settings \u{2192} Models to add an API key.",
            "current provider is not configured (no API key set and not a keyless logged-in provider)",
            None,
        );
        err.record(&state.owner, &place);
        let frames = pre_turn_failure_frames(&place, auto_title, &err, now_ms(&state.owner));
        return turn_event_sse_stream(state, frames, None);
    }
    let gate = state.turns.place_gate(&soul_id, &place);
    let is_idle =
        |turns: &ActiveTurnRegistry| turns.active_turn_id_for_place(&soul_id, &place).is_none();
    if is_idle(&state.turns)
        && let Ok(place_guard) = gate.clone().try_lock_owned()
    {
        let (_, rx) = spawn_queued_or_immediate_turn(
            state.clone(),
            place,
            soul_id,
            text,
            auto_title,
            attachment_handle_ids,
            place_guard,
        )
        .await;
        return turn_event_sse_stream(state, Vec::new(), Some(rx));
    }

    // A turn works or waits here. The runtime takes the message into it or starts the next turn
    // beside it; a turn that is only being stored makes the message wait for its end.
    let (queue_tx, queue_rx) = tokio::sync::broadcast::channel(128);
    let now = now_ms(&state.owner);
    let _ = queue_tx.send(TurnEnvelope::new(
        "",
        0,
        now,
        TurnEv::Activity {
            activity: Activity {
                kind: ActivityKind::Queued,
                label_key: "activity.queued".to_owned(),
                tool_name: None,
                part_id: None,
                since_ms: now,
                last_event_ms: now,
            },
        },
    ));
    let state_q = state.clone();
    tokio::spawn(async move {
        let active = || state_q.turns.active_turn_id_for_place(&soul_id, &place);
        let mut running = active();
        let mut free = None;
        if running.is_none() {
            // The turn that has the place is only starting, or being stored.
            free = Some(gate.clone().lock_owned().await);
            running = active();
        }
        let (turn_id, initial, rx) = if let Some(running) = running {
            drop(free);
            let taken = join_or_follow_turn(
                &state_q,
                gate,
                &running,
                &soul_id,
                &place,
                &text,
                &attachment_handle_ids,
            )
            .await;
            match taken {
                Ok(taken) => taken,
                Err(err) => {
                    err.record(&state_q.owner, &place);
                    let now = now_ms(&state_q.owner);
                    for env in pre_turn_failure_frames(&place, auto_title, &err, now) {
                        let _ = queue_tx.send(env);
                    }
                    return;
                }
            }
        } else {
            let place_guard = match free {
                Some(guard) => guard,
                None => gate.lock_owned().await,
            };
            let (turn_id, rx) = spawn_queued_or_immediate_turn(
                state_q.clone(),
                place,
                soul_id,
                text,
                auto_title,
                attachment_handle_ids,
                place_guard,
            )
            .await;
            (turn_id, Vec::new(), Some(rx))
        };
        for env in initial {
            let _ = queue_tx.send(env);
        }
        let Some(mut inner_rx) = rx else {
            return;
        };
        loop {
            match inner_rx.recv().await {
                Ok(env) => {
                    let closes = envelope_closes_stream(&env);
                    let _ = queue_tx.send(env);
                    if closes {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let now = now_ms(&state_q.owner);
                    let Some(attach) = state_q.turns.resubscribe(&turn_id, now) else {
                        break;
                    };
                    for env in attach.initial {
                        let _ = queue_tx.send(env);
                    }
                    match attach.rx {
                        Some(rx) => inner_rx = rx,
                        None => break,
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    turn_event_sse_stream(state, Vec::new(), Some(queue_rx))
}

/// `GET /api/turns/metrics?since=<ms>[&soul_id=][&place=]`: one NDJSON line per terminal turn
/// (`{turn_id, soul_id, place, started_at, finished_at, status, metrics}`), oldest finish first.
/// Operator export for hypothesis analysis; the kit never calls it and it is not proxied.
pub async fn turn_metrics_export_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
) -> Response {
    let text = |key: &str| q.get(key).and_then(Value::as_str).filter(|v| !v.is_empty());
    let since = text("since")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let mut body = String::new();
    for line in s.turns.metrics_since(since, text("soul_id"), text("place")) {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    resp
}

pub async fn active_turns_handler(State(s): State<AppState>) -> Response {
    ok_json(json!({ "turns": s.turns.list_active() }))
}

pub async fn turn_stream_handler(
    State(s): State<AppState>,
    Path(turn_id): Path<String>,
    Query(q): Query<Value>,
    headers: HeaderMap,
) -> Response {
    // Cursor: `?after=<seq>` (what the kit sends), else the standard SSE header.
    let after = q
        .get("after")
        .and_then(Value::as_str)
        .or_else(|| headers.get("last-event-id").and_then(|v| v.to_str().ok()))
        .and_then(|v| v.trim().parse::<u64>().ok());
    let Some(attach) = s.turns.reattach(&turn_id, after, now_ms(&s.owner)) else {
        return err_json(StatusCode::NOT_FOUND, "turn_not_found");
    };
    turn_event_sse_stream(&s, attach.initial, attach.rx)
}

pub(super) fn headers_event_stream() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h
}

/// `POST /api/turns/feedback`: records the user's A/B answer preference.
/// `a` = prefer this answer, `b` = prefer a different answer. This is
/// the learning signal shared with the control plane (which mirrors it
/// into its own telemetry for optimization); persistence failure is
/// surfaced, never silently swallowed.
pub async fn feedback_handler(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let raw = body
        .get("choice")
        .or_else(|| body.get("preference"))
        .or_else(|| body.get("rating"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let choice = match raw.trim().to_lowercase().as_str() {
        "a" | "prefer_a" | "up" | "positive" | "good" => "a",
        "b" | "prefer_b" | "down" | "negative" | "bad" => "b",
        _ => return err_json(StatusCode::BAD_REQUEST, "invalid_choice"),
    };
    let subject = if let Some(hosted) = &s.hosted {
        crate::hosted::bearer_token(&headers)
            .and_then(|t| hosted.verify(t).ok())
            .map(|id| id.subject)
            .unwrap_or_default()
    } else {
        "owner".to_string()
    };
    let opt_str = |key: &str| body.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
    let mut record = serde_json::Map::new();
    record.insert("choice".to_string(), json!(choice));
    record.insert("subject".to_string(), json!(subject));
    for key in ["turn_id", "message_id", "soul_id", "model", "provider"] {
        if let Some(v) = opt_str(key) {
            record.insert(key.to_string(), json!(v));
        }
    }
    if let Some(comment) = body.get("comment").and_then(Value::as_str) {
        let comment: String = comment.chars().take(500).collect();
        record.insert("comment".to_string(), json!(comment));
    }
    if let Err(e) = crate::hosted::record_feedback(&s.data_dir, &Value::Object(record)) {
        crate::hosted::record_telemetry(
            &s.data_dir,
            "feedback_store_failed",
            json!({"choice": choice}),
        );
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    crate::hosted::record_telemetry(&s.data_dir, "feedback_recorded", json!({"choice": choice}));
    ok_json(json!({ "ok": true, "choice": choice }))
}

pub async fn chat_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let text = body
        .get("text")
        .or_else(|| body.get("message"))
        .or_else(|| body.get("content"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let Some(raw_text) = text.filter(|t| !t.trim().is_empty()) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_text");
    };
    let is_concierge = place == CONCIERGE_PLACE;
    if monoharness_gateway::is_pair_place(&place) {
        return err_json(StatusCode::CONFLICT, "read_only");
    }
    let ch_opt = s.owner.channel_by_place(&place);
    let mut resolved_route: Option<monoharness_gateway::RouteInfo> = None;
    let mut extra_parallel_targets: Vec<String> = Vec::new();
    let mut contact_about: Option<monoharness_gateway::AboutTask> = None;

    let Some(soul_id) = (if let Some(ref ch) = ch_opt {
        let explicit_to = match body.get("to") {
            Some(Value::String(s)) if s.eq_ignore_ascii_case("all") => {
                Some(monoharness_gateway::ExplicitTo::All)
            }
            Some(Value::Array(arr)) => {
                let ids: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                (!ids.is_empty()).then_some(monoharness_gateway::ExplicitTo::Members(ids))
            }
            _ => None,
        };
        let reply_to_soul = body
            .get("reply_to")
            .and_then(|v| v.as_str().map(ToOwned::to_owned).or_else(|| Some(v.to_string())))
            .and_then(|rid| {
                let rid_trim = rid.trim();
                ch.members.iter().find(|m| m.as_str() == rid_trim).cloned()
            });
        let last_asking = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .exchange_mut(&place)
            .last_asking_soul
            .clone();
        let routing_members: Vec<monoharness_gateway::RoutingMember> = {
            let souls_arr = s
                .owner
                .souls_list()
                .ok()
                .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
                .unwrap_or_default();
            ch.members
                .iter()
                .map(|mid| {
                    let row = souls_arr
                        .iter()
                        .find(|r| r.get("soul_id").and_then(Value::as_str) == Some(mid.as_str()));
                    let display_name = row
                        .and_then(|r| r.get("display_name").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(mid.as_str())
                        .to_owned();
                    let bio = row
                        .and_then(|r| r.get("bio").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    monoharness_gateway::RoutingMember {
                        soul_id: mid.clone(),
                        display_name,
                        bio,
                    }
                })
                .collect()
        };
        let route = match monoharness_gateway::route_deterministic(
            &raw_text,
            &routing_members,
            explicit_to.as_ref(),
            reply_to_soul.as_deref(),
            last_asking.as_deref(),
        ) {
            Some(r) => r,
            None => {
                let recent = all_events_for_soul(&s.owner, &ch.main)
                    .await
                    .unwrap_or_default();
                let owner_actor = s.owner.owner_actor().as_str().to_owned();
                let msgs = messages_from_events_for_soul(&recent, &place, &owner_actor, &ch.main);
                let history: Vec<(String, String)> = msgs
                    .iter()
                    .rev()
                    .take(40)
                    .rev()
                    .map(|m| {
                        let who = m
                            .get("soul_id")
                            .and_then(Value::as_str)
                            .unwrap_or("person")
                            .to_owned();
                        let txt = m
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        (who, txt)
                    })
                    .collect();
                let (r, _) = s.owner.run_channel_director(
                    &place,
                    &routing_members,
                    &ch.main,
                    ch.director.as_deref(),
                    &history,
                    &raw_text,
                    &[],
                );
                r
            }
        };
        let primary = route.to.first().cloned().unwrap_or_else(|| ch.main.clone());
        {
            let mut ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let ex = ch_store.exchange_mut(&place);
            ex.reset_for_person_message(None);
            if route.why == monoharness_gateway::RouteWhy::All {
                for m in &ch.members {
                    ex.all_round_remaining.insert(m.clone());
                }
            }
            if route.in_turn && route.to.len() > 1 {
                for next in route.to.iter().skip(1) {
                    ex.pending_sequential.push_back(next.clone());
                }
                ex.sequential_prompt = Some(raw_text.clone());
            } else if route.to.len() > 1 {
                for other in route.to.iter().skip(1) {
                    extra_parallel_targets.push(other.clone());
                }
            }
        }
        resolved_route = Some(route);
        Some(primary)
    } else if let Some(explicit) = body.get("soul_id").and_then(Value::as_str) {
        if is_concierge || s.owner.soul_routable_known(explicit) {
            Some(explicit.to_owned())
        } else {
            None
        }
    } else {
        resolve_soul_for_place(&s.owner, &place)
    }) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    if ch_opt.is_none()
        && let Some(tid) = body
            .get("task")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
    {
        contact_about = Some(monoharness_gateway::AboutTask {
            task_id: tid.to_owned(),
            title: tid.to_owned(),
        });
    }
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }

    let now_ms = s.owner.handle().clock().now().as_millis();
    let max_eid = s.owner.last_seq_for_soul(Some(&soul_id)).await.unwrap_or(0);
    let auto_title = {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.touch(&place, now_ms);
        if max_eid > 0 {
            meta.mark_read_event(&place, max_eid);
        }
        let cur = meta.title_for(&place).map(str::trim);
        let is_contact = place == format!("web:{soul_id}");
        let is_group = monoharness_gateway::is_group_place(&place);
        let needs_auto = !is_concierge
            && !is_contact
            && !is_group
            && (matches!(
                cur,
                None | Some("") | Some("Obrolan baru") | Some("New chat")
            ) || cur == Some(place.as_str()));
        if needs_auto {
            if let Some(derived) = derive_session_title(&raw_text) {
                meta.set_auto_title(&place, &derived);
                Some(derived)
            } else {
                None
            }
        } else {
            None
        }
    };

    // Reference attachment handles generically without calling any plugin capability.
    let mut text = raw_text;
    let mut attachment_handle_ids: Vec<String> = Vec::new();
    if let Some(handles) = body.get("attachments").and_then(Value::as_array) {
        let att_meta: Vec<(String, Option<(String, String)>)> = {
            let meta_map = s.attachment_meta.lock().unwrap_or_else(|e| e.into_inner());
            handles
                .iter()
                .filter_map(|h| {
                    h.as_str()
                        .or_else(|| h.get("handle").and_then(Value::as_str))
                        .map(|id| {
                            let info = meta_map.get(id).map(|m| {
                                let fname = m
                                    .get("filename")
                                    .and_then(Value::as_str)
                                    .unwrap_or("upload")
                                    .to_owned();
                                let mime = m
                                    .get("mime_type")
                                    .and_then(Value::as_str)
                                    .unwrap_or("application/octet-stream")
                                    .to_owned();
                                (fname, mime)
                            });
                            (id.to_owned(), info)
                        })
                })
                .collect()
        };
        attachment_handle_ids = att_meta.iter().map(|(id, _)| id.clone()).collect();
        for (id, info) in att_meta {
            if let Some((ref filename, ref mime)) = info {
                let safe_name = sanitize_attachment_filename(filename).replace('"', "");
                text.push_str(&format!(
                    "\n[attachment:{id} filename=\"{safe_name}\" mime=\"{mime}\"]"
                ));
            } else {
                text.push_str(&format!("\n[attachment:{id}]"));
            }
        }
    }
    let response = chat_sse_response(
        &s,
        place.clone(),
        soul_id.clone(),
        text.clone(),
        auto_title,
        attachment_handle_ids.clone(),
    )
    .await;
    // Fan out to remaining channel members: parallel targets are addressed; all others only read.
    if let Some(ref ch) = ch_opt {
        for member in &ch.members {
            if member == &soul_id {
                continue;
            }
            let addressed = extra_parallel_targets.iter().any(|t| t == member);
            let _ = s
                .owner
                .chat_turn_submit_with_addressing(
                    member,
                    &place,
                    &text,
                    &attachment_handle_ids,
                    None,
                    addressed,
                    None,
                )
                .await;
        }
    }
    let primary_seq = s.owner.last_seq_for_soul(Some(&soul_id)).await.unwrap_or(0);
    if let Some(ref route) = resolved_route {
        let main_ev_seq = if let Some(ref ch) = ch_opt {
            let owner_actor = s.owner.owner_actor().as_str().to_owned();
            all_events_for_soul(&s.owner, &ch.main)
                .await
                .unwrap_or_default()
                .iter()
                .rev()
                .find(|ev| {
                    event_place(ev) == place
                        && event_kind(ev).eq_ignore_ascii_case("percept")
                        && event_actor(ev) == owner_actor
                })
                .map(|ev| ev.get("seq").and_then(Value::as_u64).unwrap_or(0))
                .unwrap_or(0)
        } else {
            0
        };
        let mut ch_store = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if primary_seq > 0 {
            let _ = ch_store.set_route(&place, &primary_seq.to_string(), route.clone());
        }
        if main_ev_seq > 0 {
            let _ = ch_store.set_route(&place, &main_ev_seq.to_string(), route.clone());
        }
        if let Some(tid) = s.turns.last_turn_id_for_place(&place) {
            let _ = ch_store.set_route(&place, &tid, route.clone());
        }
        drop(ch_store);
        let notify_id = if main_ev_seq > 0 {
            main_ev_seq
        } else {
            primary_seq
        };
        s.owner
            .notify_message_changed(&place, &notify_id.to_string());
    } else if let Some(ref about) = contact_about {
        let owner_actor = s.owner.owner_actor().as_str().to_owned();
        let contact_seq = all_events_for_soul(&s.owner, &soul_id)
            .await
            .unwrap_or_default()
            .iter()
            .rev()
            .find(|ev| {
                event_place(ev) == place
                    && event_kind(ev).eq_ignore_ascii_case("percept")
                    && event_actor(ev) == owner_actor
            })
            .map(|ev| ev.get("seq").and_then(Value::as_u64).unwrap_or(0))
            .unwrap_or(primary_seq);
        let mut ch_store = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if contact_seq > 0 {
            let _ = ch_store.set_about(&place, &contact_seq.to_string(), Some(about.clone()));
        }
        if let Some(tid) = s.turns.last_turn_id_for_place(&place) {
            let _ = ch_store.set_about(&place, &tid, Some(about.clone()));
        }
        drop(ch_store);
        s.owner
            .notify_message_changed(&place, &contact_seq.to_string());
    }
    let replaced = body.get("replaces_turn").and_then(Value::as_str);
    mark_replaced_turn(&s, &soul_id, replaced, response.status().is_success()).await;
    response
}

pub async fn cancel_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    if let Some(action) = place.strip_prefix("task:") {
        let Some(soul) = resolve_soul_for_task_place(&s.owner, &place).await else {
            return err_json(StatusCode::NOT_FOUND, "soul_not_found");
        };
        let cancelled = s
            .owner
            .turn_cancel_by_id(&soul, &format!("turn-task-{action}"))
            .await
            .is_ok();
        return ok_json(json!({ "cancelled": cancelled }));
    }
    if let Some(ch) = s.owner.channel_by_place(&place) {
        {
            let mut ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ch_store.exchange_mut(&place).reset_for_person_message(None);
        }
        let mut any_cancelled = false;
        for member in &ch.members {
            let turn_id = s.turns.active_turn_id_for_place(member, &place);
            if let Some(tid) = &turn_id {
                cancel_questions_for_turn(&s, tid).await;
            }
            any_cancelled |= s
                .turns
                .cancel_active_for_place(member, &place, now_ms(&s.owner));
            if let Some(tid) = &turn_id {
                let _ = s.owner.turn_cancel_by_id(member, tid).await;
            }
            any_cancelled |= s
                .owner
                .turn_cancel_soul(Some(member), Some(&place))
                .ok()
                .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
                .unwrap_or(false);
        }
        return ok_json(json!({ "cancelled": any_cancelled }));
    }
    let soul = resolve_soul_for_place(&s.owner, &place).unwrap_or_else(|| soul_from_place(&place));
    if s.owner.soul_routable_known(&soul) {
        let turn_id = s.turns.active_turn_id_for_place(&soul, &place);
        if let Some(tid) = &turn_id {
            // Pending question cards settle as `cancelled` when the turn turns terminal.
            cancel_questions_for_turn(&s, tid).await;
        }
        let cancelled = s
            .turns
            .cancel_active_for_place(&soul, &place, now_ms(&s.owner));
        if let Some(tid) = &turn_id {
            // Before the model call: a turn that ended through its model call would keep its
            // actions and background jobs.
            let _ = s.owner.turn_cancel_by_id(&soul, tid).await;
        }
        let reasoning_cancelled = s
            .owner
            .turn_cancel_soul(Some(&soul), Some(&place))
            .ok()
            .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
            .unwrap_or(false);
        ok_json(json!({ "cancelled": cancelled || reasoning_cancelled }))
    } else {
        ok_json(s.owner.turn_cancel())
    }
}

pub async fn regenerate_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let Some(soul) = resolve_soul_for_place(&s.owner, &place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    // Cleanly cancel any lingering active turn on this soul/place before
    // submitting a retry so prior timeouts/stalls never contend for the turn lock.
    let stale_turn_id = s.turns.active_turn_id_for_place(&soul, &place);
    if let Some(tid) = &stale_turn_id {
        // Pending question cards settle as `cancelled` when the turn turns terminal.
        cancel_questions_for_turn(&s, tid).await;
    }
    let cancelled_reg = s
        .turns
        .cancel_active_for_place(&soul, &place, now_ms(&s.owner));
    if let Some(tid) = &stale_turn_id
        && s.owner.soul_routable_known(&soul)
    {
        let _ = s.owner.turn_cancel_by_id(&soul, tid).await;
    }
    let cancelled_owner = if s.owner.soul_routable_known(&soul) {
        s.owner
            .turn_cancel_soul(Some(&soul), Some(&place))
            .ok()
            .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
            .unwrap_or(false)
    } else {
        s.owner
            .turn_cancel()
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    if cancelled_reg || cancelled_owner {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let events = match all_events_for_soul(&s.owner, &soul).await {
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
    let messages = messages_from_events(&events, &place, &owner_actor);
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"));
    let Some(text) = last_user.and_then(|m| m["text"].as_str()) else {
        return err_json(StatusCode::BAD_REQUEST, "no_user_message_to_regenerate");
    };
    let replaced = last_user.and_then(|m| m["turn_id"].as_str());
    let response =
        chat_sse_response(&s, place, soul.clone(), text.to_owned(), None, Vec::new()).await;
    mark_replaced_turn(&s, &soul, replaced, response.status().is_success()).await;
    response
}

/// Once the turn that asks the same question again has started, the history shows it instead of
/// the turn it replaces.
async fn mark_replaced_turn(s: &AppState, soul_id: &str, turn_id: Option<&str>, started: bool) {
    let Some(turn_id) = turn_id.filter(|_| started) else {
        return;
    };
    s.turns.forget(turn_id);
    let view = crate::sse::replaced_turn_view();
    if let Err(e) = s.owner.turn_view_record(soul_id, turn_id, &view).await {
        s.owner.runlog().warn(
            "turn",
            &format!("replaced turn was not marked: {}", e.message),
        );
    }
}

pub async fn turn_spill_get_handler(
    State(s): State<AppState>,
    Path((turn_id, file)): Path<(String, String)>,
) -> Response {
    match crate::working_context::read_spill_file(&s.data_dir, &turn_id, &file) {
        Ok(content) => ok_json(json!({
            "turn_id": turn_id,
            "file": file,
            "content": content,
        })),
        Err(code) => {
            let status = if code == "invalid_spill_path" {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::NOT_FOUND
            };
            err_json(status, code)
        }
    }
}
