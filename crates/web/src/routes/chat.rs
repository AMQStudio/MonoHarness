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
    let stream = futures_util::stream::unfold(st, |mut st| async move {
        let env = st.next_frame().await?;
        Some((Ok::<Event, Infallible>(crate::sse::sse_envelope(&env)), st))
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
            "No AI provider is configured yet. Open Settings \u{2192} AI Providers to add an API key.",
            "current provider is not configured (no API key set and not a keyless logged-in provider)",
            None,
        );
        err.record(&state.owner, &place);
        let frames = pre_turn_failure_frames(&place, auto_title, &err, now_ms(&state.owner));
        return turn_event_sse_stream(state, frames, None);
    }
    let gate = state.turns.place_gate(&soul_id, &place);
    if let Ok(place_guard) = gate.clone().try_lock_owned() {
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

    // Active turn is in progress at `(soul_id, place)`: enqueue cleanly in FIFO order without
    // dropping input or clobbering the running turn (OpenCode v2 pending-input queue contract).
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
        let place_guard = gate.lock_owned().await;
        let (turn_id, mut inner_rx) = spawn_queued_or_immediate_turn(
            state_q.clone(),
            place,
            soul_id,
            text,
            auto_title,
            attachment_handle_ids,
            place_guard,
        )
        .await;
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
    let (soul, place) = (text("soul_id"), text("place"));
    let mut body = String::new();
    for trace in s.turns.traces_since(since) {
        if soul.is_some_and(|v| trace.soul_id != v) || place.is_some_and(|v| trace.place != v) {
            continue;
        }
        let view = trace.view();
        let metrics = view.parts.iter().find_map(|p| match &p.body {
            PartBody::Metrics { metrics } => Some(metrics),
            _ => None,
        });
        let line = json!({
            "turn_id": trace.turn_id,
            "soul_id": trace.soul_id,
            "place": trace.place,
            "started_at": trace.started_at,
            "finished_at": trace.finished_at,
            "status": view.status,
            "metrics": metrics,
        });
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
    let Some(soul_id) = (if let Some(explicit) = body.get("soul_id").and_then(Value::as_str) {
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
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }

    let now_ms = s.owner.handle().clock().now().as_millis();
    let max_eid = all_events_for_soul(&s.owner, &soul_id)
        .await
        .ok()
        .and_then(|evs| {
            evs.iter()
                .filter(|ev| event_place(ev) == place)
                .map(event_id_value)
                .max()
        })
        .unwrap_or(0);
    let auto_title = {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.touch(&place, now_ms);
        if max_eid > 0 {
            meta.mark_read_event(&place, max_eid);
        }
        let cur = meta.title_for(&place).map(str::trim);
        let needs_auto = !is_concierge
            && matches!(cur, None | Some("") | Some("Chat baru") | Some("New chat"))
            || cur == Some(place.as_str());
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

    // Reference attachment handles (or stage non-PDF files into workspace
    // `.uploads/` via generic Waist-2 `workspace.stage_blob` when available).
    let mut text = raw_text;
    let can_stage_workspace = s
        .owner
        .has_live_capability("workspace.stage_blob", Some(&soul_id));
    let actor_str = s.owner.owner_actor().as_str().to_owned();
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
            let staged_line = if let Some((ref filename, ref mime)) = info
                && can_stage_workspace
                && !mime.starts_with("image/")
                && mime != "application/pdf"
                && !filename.to_ascii_lowercase().ends_with(".pdf")
            {
                let res = s
                    .owner
                    .invoke_body_capability(
                        "workspace.stage_blob",
                        json!({
                            "blob_ref": id,
                            "filename": filename,
                            "actor": actor_str,
                        }),
                        Some(&soul_id),
                    )
                    .await;
                if let Ok(val) = map_workspace_artifact_receipt(res)
                    && let Some(staged_path) = val.get("staged_path").and_then(Value::as_str)
                {
                    let safe_name = sanitize_attachment_filename(filename).replace('"', "");
                    Some(format!(
                        "\n[staged_workspace_file: path=\"{staged_path}\" filename=\"{safe_name}\" mime=\"{mime}\" handle=\"{id}\"]"
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(line) = staged_line {
                text.push_str(&line);
            } else if let Some((ref filename, ref mime)) = info {
                let safe_name = sanitize_attachment_filename(filename).replace('"', "");
                text.push_str(&format!(
                    "\n[attachment:{id} filename=\"{safe_name}\" mime=\"{mime}\"]"
                ));
            } else {
                text.push_str(&format!("\n[attachment:{id}]"));
            }
        }
    }
    chat_sse_response(&s, place, soul_id, text, auto_title, attachment_handle_ids).await
}

pub async fn cancel_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let soul = resolve_soul_for_place(&s.owner, &place).unwrap_or_else(|| soul_from_place(&place));
    if s.owner.soul_routable_known(&soul) {
        let turn_id = s.turns.active_turn_id_for_place(&soul, &place);
        if let Some(tid) = &turn_id {
            // Pending question cards settle as `cancelled` when the turn turns terminal.
            let _ = s.questions.cancel_for_turn(tid);
        }
        let cancelled = s
            .turns
            .cancel_active_for_place(&soul, &place, now_ms(&s.owner));
        let reasoning_cancelled = s
            .owner
            .turn_cancel_soul(Some(&soul))
            .ok()
            .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
            .unwrap_or(false);
        if let Some(tid) = &turn_id {
            // Mark the logical turn terminal so parked approvals, questions or
            // background jobs cannot wake it after the user stopped it.
            let _ = s.owner.turn_cancel_by_id(&soul, tid).await;
        }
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
        let _ = s.questions.cancel_for_turn(tid);
    }
    let cancelled_reg = s
        .turns
        .cancel_active_for_place(&soul, &place, now_ms(&s.owner));
    let cancelled_owner = if s.owner.soul_routable_known(&soul) {
        s.owner
            .turn_cancel_soul(Some(&soul))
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
    if let Some(tid) = &stale_turn_id
        && s.owner.soul_routable_known(&soul)
    {
        let _ = s.owner.turn_cancel_by_id(&soul, tid).await;
    }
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
    let traces = s.turns.traces_for_place(&place);
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("text").and_then(Value::as_str).map(ToOwned::to_owned))
        .or_else(|| {
            traces
                .iter()
                .rev()
                .find(|tr| !tr.user_text.trim().is_empty())
                .map(|tr| tr.user_text.clone())
        });
    let Some(last_user) = last_user else {
        return err_json(StatusCode::BAD_REQUEST, "no_user_message_to_regenerate");
    };
    chat_sse_response(&s, place, soul, last_user, None, Vec::new()).await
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
