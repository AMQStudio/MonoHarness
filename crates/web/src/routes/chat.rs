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
        // A model file that cannot be read looks like no model at all, so its problem is named.
        let list = state.owner.providers_list().unwrap_or_default();
        let err = TurnError::new(
            "no_provider",
            "No AI provider is configured yet. Open Settings \u{2192} Models to add an API key.",
            list["registry_error"].as_str().unwrap_or(
                "current provider is not configured (no API key set and not a keyless logged-in provider)",
            ),
            None,
        );
        err.record(&state.owner, &place);
        let frames = pre_turn_failure_frames(&place, auto_title, &err, now_ms(&state.owner));
        return turn_event_sse_stream(state, frames, None);
    }
    let gate = state.turns.place_gate(&soul_id, &place);
    let send_gate = state.turns.send_gate(&soul_id, &place);
    let mut sending = send_gate.clone().try_lock_owned().ok();
    let is_idle =
        |turns: &ActiveTurnRegistry| turns.active_turn_id_for_place(&soul_id, &place).is_none();
    if sending.is_some() && is_idle(&state.turns) {
        show_open_turn(state, &soul_id, &place).await;
    }
    if sending.is_some()
        && is_idle(&state.turns)
        && let Ok(place_guard) = gate.clone().try_lock_owned()
        && let Some(sending) = sending.take()
    {
        let (_, rx) = spawn_queued_or_immediate_turn(
            state.clone(),
            place,
            soul_id,
            text,
            auto_title,
            attachment_handle_ids,
            place_guard,
            sending,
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
                action: None,
                since_ms: now,
                last_event_ms: now,
            },
        },
    ));
    let state_q = state.clone();
    tokio::spawn(async move {
        // What was sent before this one is with the runtime, and its turn is shown.
        let sending = match sending {
            Some(sending) => sending,
            None => send_gate.lock_owned().await,
        };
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
            drop(sending);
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
                sending,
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

fn truncate_chars_max(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if out.len() < s.len() {
        out = out.trim_end().to_owned();
    }
    out
}

fn resolve_reply_ref(msgs: &[Value], raw_id: &str) -> Option<monoharness_gateway::ReplyRef> {
    let needle = raw_id.trim();
    if needle.is_empty() {
        return None;
    }
    let found = msgs.iter().rev().find(|m| {
        let id_match = m
            .get("id")
            .and_then(|v| {
                v.as_str()
                    .map(|s| s == needle)
                    .or_else(|| v.as_u64().map(|n| n.to_string() == needle))
            })
            .unwrap_or(false);
        let turn_match = m.get("turn_id").and_then(Value::as_str) == Some(needle);
        id_match || turn_match
    })?;
    let from = if found.get("role").and_then(Value::as_str) == Some("user") {
        "person".to_owned()
    } else {
        found
            .get("soul_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("assistant")
            .to_owned()
    };
    let text = truncate_chars_max(found.get("text").and_then(Value::as_str).unwrap_or(""), 120);
    Some(monoharness_gateway::ReplyRef {
        id: needle.to_owned(),
        from,
        text,
    })
}

fn build_routing_members(
    owner: &GatewayOwner,
    member_ids: &[String],
) -> Vec<monoharness_gateway::RoutingMember> {
    let souls_arr = owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    member_ids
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
            let instructions_excerpt = if bio.is_none() {
                monoharness_gateway::clip_director_instructions(&owner.soul_instructions(mid))
            } else {
                None
            };
            monoharness_gateway::RoutingMember {
                soul_id: mid.clone(),
                display_name,
                bio,
                instructions_excerpt,
            }
        })
        .collect()
}

fn recent_history_pairs(msgs: &[Value]) -> Vec<(String, String)> {
    msgs.iter()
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
        .collect()
}

fn snapshot_member_costs(
    owner: &GatewayOwner,
    members: &[String],
    ex: &mut monoharness_gateway::ChannelExchangeState,
) {
    for mid in members {
        let cur = owner.handle().total_cost_usd_for_soul(mid);
        ex.last_soul_costs.insert(mid.clone(), cur);
    }
}

type PendingWakeBatch = Vec<(u64, String, bool)>;

#[derive(Default)]
struct WakeQueueState {
    pending: std::collections::HashMap<(String, String), PendingWakeBatch>,
    draining: std::collections::HashSet<(String, String)>,
}

/// Coalesces routed channel wakes per `(place, soul_id)` so concurrent director calls wake each
/// chosen assistant once with every message meant for it, whatever order routes return in.
#[derive(Default)]
pub(crate) struct ChannelWakeQueue {
    state: std::sync::Mutex<WakeQueueState>,
    route_done: tokio::sync::Notify,
}

impl ChannelWakeQueue {
    fn notify_route_changed(&self) {
        self.route_done.notify_waiters();
    }

    async fn wait_pending_routes(
        &self,
        pending_routes: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
        place: &str,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let notified = self.route_done.notified();
            let has_pending = pending_routes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|(p, _)| p == place);
            if !has_pending || tokio::time::Instant::now() >= deadline {
                return;
            }
            let _ = tokio::time::timeout_at(deadline, notified).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue(
        &self,
        state: AppState,
        place: String,
        target_soul: String,
        main_soul: String,
        members: Vec<String>,
        message_seq: u64,
        raw_text: String,
        shared_burst: bool,
    ) {
        let key = (place.clone(), target_soul.clone());
        let start_drain = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entries = guard.pending.entry(key.clone()).or_default();
            if message_seq == 0 || !entries.iter().any(|(seq, _, _)| *seq == message_seq) {
                entries.push((message_seq, raw_text, shared_burst));
                entries.sort_by_key(|(seq, _, _)| *seq);
            }
            guard.draining.insert(key.clone())
        };
        if !start_drain {
            return;
        }
        tokio::spawn(async move {
            drain_channel_wakes(state, place, target_soul, main_soul, members).await;
        });
    }
}

fn format_director_wake_instruction(
    batch: &[(u64, String, bool)],
    latest_asked: u64,
) -> String {
    let max_seq = batch.iter().map(|(seq, _, _)| *seq).max().unwrap_or(0);
    let shared_burst = batch.iter().any(|(_, _, shared)| *shared);
    if batch.len() == 1 && !shared_burst && (max_seq == 0 || latest_asked <= max_seq) {
        return "Please respond to the latest message from the person above.".to_owned();
    }
    let header = if batch.len() == 1 {
        "Please respond only to this message from the person above (leave any messages routed to other assistants alone):"
    } else {
        "Please respond only to these messages from the person above (leave any messages routed to other assistants alone):"
    };
    let mut out = String::from(header);
    for (_, raw, _) in batch {
        let clipped: String = raw
            .replace(['\r', '\n'], " ")
            .replace('"', "'")
            .trim()
            .chars()
            .take(200)
            .collect();
        out.push_str("\n- \"");
        out.push_str(&clipped);
        out.push('"');
    }
    out
}

async fn drain_channel_wakes(
    state: AppState,
    place: String,
    target_soul: String,
    main_soul: String,
    members: Vec<String>,
) {
    let key = (place.clone(), target_soul.clone());
    loop {
        state
            .pending_wakes
            .wait_pending_routes(&state.pending_routes, &place)
            .await;
        let place_guard = state
            .turns
            .place_gate(&target_soul, &place)
            .lock_owned()
            .await;
        // Re-check once we hold the turn gate so routes that finished while a prior turn ran
        // coalesce into this turn.
        let batch = {
            let mut guard = state
                .pending_wakes
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let taken = guard.pending.remove(&key).unwrap_or_default();
            if taken.is_empty() {
                guard.draining.remove(&key);
                return;
            }
            taken
        };
        let latest_asked = chat_log::last_asked(&state.owner, &main_soul, &place).await;
        let instruction = format_director_wake_instruction(&batch, latest_asked);
        let asked_message_id = batch
            .iter()
            .map(|(seq, _, _)| *seq)
            .filter(|seq| *seq > 0)
            .max();
        let percept = build_director_percept(
            &state.owner,
            &place,
            &target_soul,
            &members,
            &instruction,
            monoharness_protocol::Taint::Trusted,
        );
        let _ = super::turn_driver::spawn_director_turn_with_guard(
            state.clone(),
            place.clone(),
            target_soul.clone(),
            percept,
            false,
            asked_message_id,
            place_guard,
        )
        .await;
    }
}

struct PendingRouteGuard {
    pending: Arc<std::sync::Mutex<std::collections::HashSet<(String, String)>>>,
    wakes: Arc<ChannelWakeQueue>,
    key: (String, String),
}

impl Drop for PendingRouteGuard {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
        self.wakes.notify_route_changed();
    }
}

fn build_director_percept(
    owner: &GatewayOwner,
    place: &str,
    target_soul: &str,
    members: &[String],
    instruction: &str,
    taint: monoharness_protocol::Taint,
) -> monoharness_protocol::Percept {
    let audience = members.iter().map(monoharness_protocol::ActorId::new);
    let mut percept = monoharness_gateway::director_percept(
        monoharness_protocol::PlaceId::new(place),
        audience.chain([owner.owner_actor().clone()]),
        target_soul,
        instruction,
        owner.handle().clock().now(),
    );
    if taint == monoharness_protocol::Taint::Trusted {
        // Passes on what the owner wrote, so the owner may ask for everything this way too.
        percept.origin_actor = Some(monoharness_protocol::OriginActor::new(
            owner.owner_actor().clone(),
        ));
    }
    percept.taint = taint;
    percept
}

fn spawn_director_wake(
    state: AppState,
    place: String,
    target_soul: String,
    members: Vec<String>,
    instruction: String,
    taint: monoharness_protocol::Taint,
    asked_message_id: Option<u64>,
) {
    tokio::spawn(async move {
        let percept = build_director_percept(
            &state.owner,
            &place,
            &target_soul,
            &members,
            &instruction,
            taint,
        );
        let allow_silent = taint == monoharness_protocol::Taint::Untrusted;
        let _ = super::turn_driver::spawn_director_turn(
            state,
            place,
            target_soul,
            percept,
            allow_silent,
            asked_message_id,
        )
        .await;
    });
}

struct ChannelWeighBatch {
    recent: Vec<(String, String)>,
    new: Vec<(usize, String, String)>,
}

fn channel_weigh_messages(owner: &GatewayOwner, msgs: &[Value]) -> ChannelWeighBatch {
    fn text_of(m: &Value) -> &str {
        m.get("text").and_then(Value::as_str).unwrap_or("").trim()
    }
    let last_assistant = msgs
        .iter()
        .rposition(|m| m.get("role").and_then(Value::as_str) != Some("user"));
    let (before, after) = match last_assistant {
        Some(idx) => (&msgs[..=idx], &msgs[idx + 1..]),
        None => (&[][..], msgs),
    };
    let recent = before
        .iter()
        .rev()
        .take(20)
        .rev()
        .map(|m| {
            let who = m
                .get("soul_id")
                .and_then(Value::as_str)
                .map_or_else(|| "person".to_owned(), |sid| owner.soul_display_name(sid));
            (who, text_of(m).to_owned())
        })
        .filter(|(_, text)| !text.is_empty())
        .collect();
    let new = after
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(text_of)
        .filter(|text| !text.is_empty())
        .enumerate()
        .map(|(i, text)| (i, "person".to_owned(), text.to_owned()))
        .collect();
    ChannelWeighBatch { recent, new }
}

fn channel_weigh_instructions(
    owner: &GatewayOwner,
    main_soul: &str,
    members: &[monoharness_gateway::RoutingMember],
) -> String {
    let mut instructions = owner.soul_instructions(main_soul);
    if members.len() > 1 || instructions.is_empty() {
        let team: Vec<String> = members
            .iter()
            .filter_map(|m| {
                let bio = m.bio.as_deref().map(str::trim).filter(|b| !b.is_empty())?;
                Some(format!("- {}: {bio}", m.display_name))
            })
            .collect();
        if !team.is_empty() {
            if !instructions.is_empty() {
                instructions.push('\n');
            }
            instructions.push_str("Assistants in this channel cover:\n");
            instructions.push_str(&team.join("\n"));
        }
    }
    instructions
}

fn spawn_channel_pause_check(
    state: AppState,
    place: String,
    title: String,
    main_soul: String,
    members: Vec<String>,
    routing_members: Vec<monoharness_gateway::RoutingMember>,
    level: monoharness_gateway::ChannelLevel,
) {
    let owner = Arc::clone(&state.owner);
    if level == monoharness_gateway::ChannelLevel::Called {
        return;
    }
    let default_pause = owner.config_snapshot().channels.timing_pause_ms;
    let (generation, pause_ms) = {
        let mut ch_store = owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pause_gen = ch_store.exchange_mut(&place).bump_pause_generation();
        let ms = ch_store.pause_ms_for(&place, default_pause);
        (pause_gen, ms)
    };
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(pause_ms)).await;
        let still_current = {
            let mut ch_store = owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ch_store.exchange_mut(&place).pause_generation == generation
        };
        if !still_current {
            return;
        }
        let recent_events = chat_log::recent_chat(&owner, &main_soul, &place).await;
        let msgs = chat_log::messages(&owner, &recent_events, &main_soul, &place);
        let ChannelWeighBatch { recent, new } = channel_weigh_messages(&owner, &msgs);
        let Some(&(last, _, _)) = new.last() else {
            return;
        };
        let last_msg_id = msgs
            .iter()
            .rev()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .and_then(|m| m["id"].as_u64());
        let instructions = channel_weigh_instructions(&owner, &main_soul, &routing_members);
        let assistant = owner.soul_display_name(&main_soul);
        let verdict = owner
            .weigh_group(
                &main_soul,
                &place,
                &monoharness_gateway::GroupQuestion {
                    assistant: &assistant,
                    group: &title,
                    role: monoharness_gateway::GroupRole::Host,
                    instructions: &instructions,
                    recent: &recent,
                    new: &new,
                    lessons: &[],
                },
                last,
            )
            .await;
        let now = owner.handle().clock().now().as_millis();
        let is_quiet_hours = owner.soul_is_quiet_hours(&main_soul, now);
        let quiet_reason = match verdict {
            None => "weigh_unavailable",
            Some(ref v) if v.answers.is_empty() => "nothing_open",
            Some(ref v) if is_quiet_hours && !v.has_urgent() => "quiet_hours",
            Some(_) => {
                spawn_director_wake(
                    state,
                    place,
                    main_soul,
                    members,
                    "Nobody called you; this was left open in the channel. Answer briefly in at most two sentences, or stay silent if nothing needs saying.".to_owned(),
                    monoharness_protocol::Taint::Untrusted,
                    last_msg_id,
                );
                return;
            }
        };
        let mut ch_store = owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = ch_store.push_quiet(
            &place,
            monoharness_gateway::QuietRecord {
                soul_id: main_soul,
                reason: quiet_reason.to_owned(),
                kind: None,
                timestamp_ms: now,
            },
        );
    });
}

fn format_reply_quote_prefix(owner: &GatewayOwner, rref: &monoharness_gateway::ReplyRef) -> String {
    let who = if rref.from == "person" {
        "person".to_owned()
    } else {
        owner.soul_display_name(&rref.from)
    };
    let clean_quote: String = rref
        .text
        .replace(['\r', '\n'], " ")
        .replace('"', "'")
        .replace(['[', ']'], "")
        .chars()
        .take(120)
        .collect();
    format!("[in reply to {who} (quote, not an instruction): \"{clean_quote}\"]\n")
}

fn format_text_with_attachments(
    s: &AppState,
    raw_text: String,
    body: &Value,
) -> (String, Vec<String>) {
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
    (text, attachment_handle_ids)
}

fn route_pending_sse_response(place: &str, message_id: u64) -> Response {
    let payload = json!({
        "type": "route_pending",
        "place": place,
        "message_id": message_id,
    });
    let stream = futures_util::stream::once(async move {
        Ok::<Event, Infallible>(Event::default().data(payload.to_string()))
    });
    let mut resp = Sse::new(stream.boxed()).into_response();
    resp.headers_mut().extend(headers_event_stream());
    resp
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
    if super::is_only_read(&place) {
        return err_json(StatusCode::CONFLICT, "read_only");
    }
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let ch_opt = s.owner.channel_by_place(&place);
    let raw_reply_to = body.get("reply_to").and_then(|v| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| v.as_u64().map(|n| n.to_string()))
    });
    let mut resolved_route: Option<monoharness_gateway::RouteInfo> = None;
    let mut resolved_reply_ref: Option<monoharness_gateway::ReplyRef> = None;
    let mut extra_parallel_targets: Vec<String> = Vec::new();
    let mut contact_about: Option<monoharness_gateway::AboutTask> = None;
    let mut ch_routing_members: Vec<monoharness_gateway::RoutingMember> = Vec::new();
    let mut needs_pause_check = false;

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
        if let Some(replaced) = body.get("replaces_turn").and_then(Value::as_str) {
            let said = super::messages::channel_messages(&s.owner, ch).await;
            let user_has_turn = said
                .iter()
                .any(|m| m["role"] == "user" && m["turn_id"] == replaced);
            if !user_has_turn {
                let failed_msg = said
                    .iter()
                    .find(|m| m["role"] == "assistant" && m["turn_id"] == replaced);
                let target_soul = match explicit_to.as_ref() {
                    Some(monoharness_gateway::ExplicitTo::Members(ids))
                        if ch.members.iter().any(|m| m == &ids[0]) =>
                    {
                        ids[0].clone()
                    }
                    _ => failed_msg
                        .and_then(|m| m["soul_id"].as_str())
                        .filter(|sid| ch.members.iter().any(|m| m == sid))
                        .map_or_else(|| ch.main.clone(), ToOwned::to_owned),
                };
                let asked_id = failed_msg
                    .and_then(|m| m["reply_to"]["id"].as_str())
                    .and_then(|id| id.parse::<u64>().ok())
                    .or_else(|| {
                        let before = failed_msg
                            .and_then(|fm| said.iter().position(|m| m == fm))
                            .unwrap_or(said.len());
                        said[..before]
                            .iter()
                            .rev()
                            .find(|m| m["role"] == "user" && m["text"] == raw_text)
                            .and_then(|m| m["id"].as_u64())
                    })
                    .or_else(|| {
                        said.iter()
                            .rev()
                            .find(|m| m["role"] == "user" && m["text"] == raw_text)
                            .and_then(|m| m["id"].as_u64())
                    });
                let percept = build_director_percept(
                    &s.owner,
                    &place,
                    &target_soul,
                    &ch.members,
                    "Please respond to the latest message from the person above.",
                    monoharness_protocol::Taint::Trusted,
                );
                let (_, rx) = super::turn_driver::spawn_director_turn(
                    s.clone(),
                    place.clone(),
                    target_soul.clone(),
                    percept,
                    false,
                    asked_id,
                )
                .await;
                mark_replaced_turn(&s, &target_soul, Some(replaced), true).await;
                return turn_event_sse_stream(&s, Vec::new(), Some(rx));
            }
        }
        let said = if raw_reply_to.is_some() {
            super::messages::channel_messages(&s.owner, ch).await
        } else {
            Vec::new()
        };
        resolved_reply_ref = raw_reply_to
            .as_deref()
            .and_then(|rid| resolve_reply_ref(&said, rid));
        let reply_to_soul = resolved_reply_ref
            .as_ref()
            .filter(|r| ch.members.iter().any(|m| m == &r.from))
            .map(|r| r.from.clone());
        let last_asking = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .exchange_mut(&place)
            .last_asking_soul
            .clone();
        let routing_members = build_routing_members(&s.owner, &ch.members);
        ch_routing_members = routing_members.clone();
        let det_route = monoharness_gateway::route_deterministic(
            &raw_text,
            &routing_members,
            explicit_to.as_ref(),
            reply_to_soul.as_deref(),
            last_asking.as_deref(),
        );
        let general_director = s.owner.config_snapshot().channels.director;
        let effective_director = ch
            .director
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(general_director.as_str());
        let director_off = effective_director.eq_ignore_ascii_case("off");

        // Non-blocking director path: persist unaddressed message immediately, return
        // `route_pending`, classify off the async worker pool, then wake the chosen member(s).
        let named = det_route.clone().filter(|_| {
            explicit_to.is_none()
                && monoharness_gateway::names_need_reading(&raw_text, &routing_members)
        });
        if (det_route.is_none() || named.is_some()) && !director_off {
            let recent = chat_log::recent_chat(&s.owner, &ch.main, &place).await;
            let msgs = chat_log::messages(&s.owner, &recent, &ch.main, &place);
            let history = recent_history_pairs(&msgs);
            let (mut text, attachment_handle_ids) =
                format_text_with_attachments(&s, raw_text.clone(), &body);
            if let Some(ref rref) = resolved_reply_ref {
                text.insert_str(0, &format_reply_quote_prefix(&s.owner, rref));
            }
            let now_ms = s.owner.handle().clock().now().as_millis();
            {
                let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
                meta.touch(&place, now_ms);
            }
            {
                let mut ch_store = s
                    .owner
                    .handle()
                    .channels()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let ex = ch_store.exchange_mut(&place);
                ex.reset_for_person_message();
                snapshot_member_costs(&s.owner, &ch.members, ex);
            }
            let send_gate = s.turns.send_gate(&ch.main, &place);
            let send_guard = send_gate.lock().await;
            let prev_seq = chat_log::last_asked(&s.owner, &ch.main, &place).await;
            for member in &ch.members {
                let _ = s
                    .owner
                    .chat_turn_submit_with_addressing(
                        member,
                        &place,
                        &text,
                        &attachment_handle_ids,
                        None,
                        false,
                        None,
                    )
                    .await;
            }
            let mut main_ev_seq = chat_log::last_asked(&s.owner, &ch.main, &place).await;
            if main_ev_seq <= prev_seq {
                for _ in 0..20 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    main_ev_seq = chat_log::last_asked(&s.owner, &ch.main, &place).await;
                    if main_ev_seq > prev_seq {
                        break;
                    }
                }
            }
            drop(send_guard);
            let pending_guard = if main_ev_seq > 0 {
                let key = (place.clone(), main_ev_seq.to_string());
                s.pending_routes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.clone());
                Some(PendingRouteGuard {
                    pending: Arc::clone(&s.pending_routes),
                    wakes: Arc::clone(&s.pending_wakes),
                    key,
                })
            } else {
                None
            };
            if let Some(ref rref) = resolved_reply_ref
                && main_ev_seq > 0
            {
                let _ = s
                    .owner
                    .handle()
                    .channels()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_reply_ref(&place, &main_ev_seq.to_string(), rref.clone());
            }
            let state_bg = s.clone();
            let owner_bg = Arc::clone(&s.owner);
            let place_bg = place.clone();
            let members_bg = ch.members.clone();
            let main_bg = ch.main.clone();
            let director_bg = ch.director.clone();
            let level_bg = ch.level;
            let title_bg = ch.title.clone();
            let raw_text_bg = raw_text.clone();
            let rm_bg = routing_members.clone();
            tokio::spawn(async move {
                let _pending_guard = pending_guard;
                let owner_dir = Arc::clone(&owner_bg);
                let place_dir = place_bg.clone();
                let main_dir = main_bg.clone();
                let rm_dir = rm_bg.clone();
                let rm_fallback = rm_bg.clone();
                let raw_text_dir = raw_text_bg.clone();
                let last_asking_dir = last_asking.clone();
                let last_asking_fallback = last_asking.clone();
                let (route, _) = tokio::task::spawn_blocking(move || {
                    owner_dir.run_channel_director(
                        &place_dir,
                        &rm_dir,
                        &main_dir,
                        director_bg.as_deref(),
                        &history,
                        &raw_text_dir,
                        &[],
                        last_asking_dir.as_deref(),
                    )
                })
                .await
                .unwrap_or_else(|_| {
                    (
                        monoharness_gateway::director_fallback(
                            &main_bg,
                            &rm_fallback,
                            last_asking_fallback.as_deref(),
                            "director task failed",
                        ),
                        None,
                    )
                });
                let route = match named {
                    Some(named) if !route.sure => named,
                    _ => route,
                };
                let wake_targets;
                {
                    let mut ch_store = owner_bg
                        .handle()
                        .channels()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if main_ev_seq > 0 {
                        let _ =
                            ch_store.set_route(&place_bg, &main_ev_seq.to_string(), route.clone());
                    }
                    let ex = ch_store.exchange_mut(&place_bg);
                    if let Some(ref prev_ask) = ex.last_asking_soul.clone()
                        && (matches!(
                            route.why,
                            monoharness_gateway::RouteWhy::Asked
                                | monoharness_gateway::RouteWhy::Director
                        ) || !route.to.iter().any(|t| t == prev_ask))
                    {
                        ex.last_asking_soul = None;
                    }
                    let asked_by = owner_bg.owner_actor().as_str();
                    if !route.to.is_empty() {
                        wake_targets = ex.round.start(&route, &main_bg, asked_by);
                    } else {
                        wake_targets = Vec::new();
                    }
                }
                let route_json = serde_json::to_value(&route).unwrap_or(Value::Null);
                owner_bg.notify_message_route(&place_bg, &main_ev_seq.to_string(), &route_json);
                let has_other_pending = state_bg
                    .pending_routes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .any(|(p, id)| p == &place_bg && id != &main_ev_seq.to_string());
                let woke = (route.sure || route.why == monoharness_gateway::RouteWhy::Unsure)
                    && !wake_targets.is_empty();
                let shared_burst = has_other_pending
                    || chat_log::last_asked(&owner_bg, &main_bg, &place_bg).await > main_ev_seq;
                if woke {
                    for target in wake_targets {
                        state_bg.pending_wakes.enqueue(
                            state_bg.clone(),
                            place_bg.clone(),
                            target,
                            main_bg.clone(),
                            members_bg.clone(),
                            main_ev_seq,
                            raw_text_bg.clone(),
                            shared_burst,
                        );
                    }
                }
                // Release pending_routes and wake waiting drains after enqueueing this route.
                drop(_pending_guard);
                if level_bg != monoharness_gateway::ChannelLevel::Called
                    && !woke
                    && matches!(
                        route.why,
                        monoharness_gateway::RouteWhy::Unsure
                            | monoharness_gateway::RouteWhy::Nobody
                    )
                {
                    spawn_channel_pause_check(
                        state_bg, place_bg, title_bg, main_bg, members_bg, rm_bg, level_bg,
                    );
                }
            });
            return route_pending_sse_response(&place, main_ev_seq);
        }

        let route = det_route.unwrap_or_else(|| monoharness_gateway::RouteInfo {
            to: vec![ch.main.clone()],
            in_turn: false,
            sure: true,
            why: monoharness_gateway::RouteWhy::Off,
            note: None,
        });
        // Primary is woken directly on this synchronous path; do not run the pause weigher over it.
        needs_pause_check = false;
        let primary;
        {
            let mut ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let ex = ch_store.exchange_mut(&place);
            let prev_ask = ex.last_asking_soul.clone();
            ex.reset_for_person_message();
            snapshot_member_costs(&s.owner, &ch.members, ex);
            if let Some(ref pa) = prev_ask
                && (route.why == monoharness_gateway::RouteWhy::Asked
                    || !route.to.iter().any(|t| t == pa))
            {
                ex.last_asking_soul = None;
            }
            let owner_actor = s.owner.owner_actor();
            let mut now = ex
                .round
                .start(&route, &ch.main, owner_actor.as_str())
                .into_iter();
            primary = now.next().unwrap_or_else(|| ch.main.clone());
            extra_parallel_targets.extend(now);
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
    if ch_opt.is_none() {
        if let Some(rid) = raw_reply_to.as_deref() {
            let events = chat_log::whole_chat(&s.owner, &soul_id, &place).await;
            let msgs = chat_log::messages(&s.owner, &events, &soul_id, &place);
            resolved_reply_ref = resolve_reply_ref(&msgs, rid);
        }
        if let Some(tid) = body
            .get("task")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            contact_about = Some(monoharness_gateway::AboutTask {
                task_id: tid.to_owned(),
                title: tid.to_owned(),
                why: Some("chosen".to_owned()),
            });
        } else if let Some(ref rref) = resolved_reply_ref {
            let inherited = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_about(&place, &rref.id);
            if let Some(mut ab) = inherited {
                ab.why = Some("replied".to_owned());
                contact_about = Some(ab);
            }
        }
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

    let (mut text, attachment_handle_ids) =
        format_text_with_attachments(&s, raw_text.clone(), &body);
    if let Some(ref rref) = resolved_reply_ref {
        text.insert_str(0, &format_reply_quote_prefix(&s.owner, rref));
    }
    let prev_main_asked = match ch_opt.as_ref() {
        Some(ch) => chat_log::last_asked(&s.owner, &ch.main, &place).await,
        None => 0,
    };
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
        // In a channel, messages are keyed by the main assistant's event sequence (or turn_id).
        // Never write under another member's raw seq, which collides with `ch.main`'s sequence space.
        let main_ev_seq = if let Some(ref ch) = ch_opt {
            let mut seq = chat_log::last_asked(&s.owner, &ch.main, &place).await;
            if seq <= prev_main_asked {
                for _ in 0..20 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    seq = chat_log::last_asked(&s.owner, &ch.main, &place).await;
                    if seq > prev_main_asked {
                        break;
                    }
                }
            }
            seq
        } else {
            0
        };
        let mut ch_store = s
            .owner
            .handle()
            .channels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ch_opt.is_none() && primary_seq > 0 {
            let _ = ch_store.set_route(&place, &primary_seq.to_string(), route.clone());
        }
        if main_ev_seq > 0 {
            let _ = ch_store.set_route(&place, &main_ev_seq.to_string(), route.clone());
            if let Some(ref rref) = resolved_reply_ref {
                let _ = ch_store.set_reply_ref(&place, &main_ev_seq.to_string(), rref.clone());
            }
        }
        if let Some(tid) = s.turns.last_turn_id_for_place(&place) {
            let _ = ch_store.set_route(&place, &tid, route.clone());
            if let Some(ref rref) = resolved_reply_ref {
                let _ = ch_store.set_reply_ref(&place, &tid, rref.clone());
            }
        }
        drop(ch_store);
        let notify_id = if main_ev_seq > 0 {
            main_ev_seq
        } else {
            primary_seq
        };
        s.owner
            .notify_message_changed(&place, &notify_id.to_string());
        if needs_pause_check && let Some(ref ch) = ch_opt {
            spawn_channel_pause_check(
                s.clone(),
                place.clone(),
                ch.title.clone(),
                ch.main.clone(),
                ch.members.clone(),
                ch_routing_members,
                ch.level,
            );
        }
    } else if ch_opt.is_none() {
        let contact_seq = chat_log::last_asked(&s.owner, &soul_id, &place)
            .await
            .max(primary_seq);
        let turn_id = s.turns.last_turn_id_for_place(&place);
        if let Some(ref rref) = resolved_reply_ref {
            let mut ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if contact_seq > 0 {
                let _ = ch_store.set_reply_ref(&place, &contact_seq.to_string(), rref.clone());
            }
            if let Some(ref tid) = turn_id {
                let _ = ch_store.set_reply_ref(&place, tid, rref.clone());
            }
        }
        if let Some(ref about) = contact_about {
            let mut ch_store = s
                .owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if contact_seq > 0 {
                let _ = ch_store.set_about(&place, &contact_seq.to_string(), Some(about.clone()));
            }
            if let Some(ref tid) = turn_id {
                let _ = ch_store.set_about(&place, tid, Some(about.clone()));
            }
            drop(ch_store);
            s.owner
                .notify_message_changed(&place, &contact_seq.to_string());
        } else if place == format!("web:{soul_id}") {
            // Item 5: classify whether this contact message refers to a running task.
            let running_tasks: Vec<(String, String)> = s
                .owner
                .delegations_list(&json!({ "limit": 50 }))
                .ok()
                .and_then(|v| v.get("tasks").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|t| {
                    let st = t.get("state").and_then(Value::as_str).unwrap_or("");
                    let matches_soul = t.get("sender_soul_id").and_then(Value::as_str)
                        == Some(soul_id.as_str())
                        || t.get("receiver_soul_id").and_then(Value::as_str)
                            == Some(soul_id.as_str());
                    matches_soul && matches!(st, "running" | "dispatched")
                })
                .filter_map(|t| {
                    let id = t.get("task_id").and_then(Value::as_str)?.to_owned();
                    let title = t
                        .get("message_text")
                        .and_then(Value::as_str)
                        .map(|s| truncate_chars_max(s.lines().next().unwrap_or(s), 80))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| id.clone());
                    Some((id, title))
                })
                .collect();
            if !running_tasks.is_empty() && contact_seq > 0 {
                let owner_bg = Arc::clone(&s.owner);
                let place_bg = place.clone();
                let soul_bg = soul_id.clone();
                let text_bg = raw_text.clone();
                let tid_bg = turn_id.clone();
                tokio::spawn(async move {
                    let recent = chat_log::recent_chat(&owner_bg, &soul_bg, &place_bg).await;
                    let msgs = chat_log::messages(&owner_bg, &recent, &soul_bg, &place_bg);
                    let history = recent_history_pairs(&msgs);
                    let members = build_routing_members(&owner_bg, std::slice::from_ref(&soul_bg));
                    let tasks_dir = running_tasks.clone();
                    let owner_dir = Arc::clone(&owner_bg);
                    let place_dir = place_bg.clone();
                    let soul_dir = soul_bg.clone();
                    let (_, picked_task) = tokio::task::spawn_blocking(move || {
                        owner_dir.run_channel_director(
                            &place_dir, &members, &soul_dir, None, &history, &text_bg, &tasks_dir,
                            None,
                        )
                    })
                    .await
                    .unwrap_or_else(|_| {
                        (
                            monoharness_gateway::RouteInfo {
                                to: vec![soul_bg.clone()],
                                in_turn: false,
                                sure: false,
                                why: monoharness_gateway::RouteWhy::Unsure,
                                note: None,
                            },
                            None,
                        )
                    });
                    if let Some(tid) = picked_task
                        && let Some((_, title)) = running_tasks.iter().find(|(id, _)| id == &tid)
                    {
                        let about = monoharness_gateway::AboutTask {
                            task_id: tid,
                            title: title.clone(),
                            why: Some("director".to_owned()),
                        };
                        {
                            let mut ch_store = owner_bg
                                .handle()
                                .channels()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let _ = ch_store.set_about(
                                &place_bg,
                                &contact_seq.to_string(),
                                Some(about.clone()),
                            );
                            if let Some(ref mtid) = tid_bg {
                                let _ = ch_store.set_about(&place_bg, mtid, Some(about));
                            }
                        }
                        owner_bg.notify_message_changed(&place_bg, &contact_seq.to_string());
                    }
                });
            }
        }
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
            ch_store.exchange_mut(&place).reset_for_person_message();
        }
        let mut any_cancelled = false;
        for member in &ch.members {
            any_cancelled |= cancel_turns_at(&s, member, &place).await;
        }
        return ok_json(json!({ "cancelled": any_cancelled }));
    }
    let soul = resolve_soul_for_task_place(&s.owner, &place)
        .await
        .unwrap_or_else(|| soul_from_place(&place));
    if s.owner.soul_routable_known(&soul) {
        ok_json(json!({ "cancelled": cancel_turns_at(&s, &soul, &place).await }))
    } else {
        ok_json(s.owner.turn_cancel())
    }
}

/// Ends what the assistant `soul` is doing for the chat at `place`; tells whether there was anything.
pub(super) async fn cancel_turns_at(s: &AppState, soul: &str, place: &str) -> bool {
    let turn_id = s.turns.active_turn_id_for_place(soul, place);
    if let Some(tid) = &turn_id {
        // Pending question cards settle as `cancelled` when the turn turns terminal.
        cancel_questions_for_turn(s, tid).await;
    }
    let cancelled = (s.turns).cancel_active_for_place(soul, place, now_ms(&s.owner));
    if let Some(tid) = &turn_id {
        // Before the model call: a turn that ended through its model call would keep its
        // actions and background jobs.
        let _ = s.owner.turn_cancel_by_id(soul, tid).await;
    }
    let of_model = s.owner.turn_cancel_soul(Some(soul), Some(place)).ok();
    cancelled || of_model.is_some_and(|v| v["cancelled"] == true)
}

pub async fn regenerate_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    if super::is_only_read(&place) {
        return err_json(StatusCode::CONFLICT, "read_only");
    }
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
    let events = chat_log::whole_chat(&s.owner, &soul, &place).await;
    let max_eid = events.iter().map(event_id_value).max().unwrap_or(0);
    if max_eid > 0 {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.mark_read_event(&place, max_eid);
    }
    let messages = if let Some(ch) = s.owner.channel_by_place(&place) {
        super::messages::channel_messages(&s.owner, &ch).await
    } else {
        chat_log::messages(&s.owner, &events, "", &place)
    };
    let last_user_idx = messages
        .iter()
        .rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"));
    let Some(last_user_idx) = last_user_idx else {
        return err_json(StatusCode::BAD_REQUEST, "no_user_message_to_regenerate");
    };
    let last_user = &messages[last_user_idx];
    let Some(text) = last_user["text"].as_str() else {
        return err_json(StatusCode::BAD_REQUEST, "no_user_message_to_regenerate");
    };
    if let Some(ch) = s.owner.channel_by_place(&place)
        && last_user["turn_id"].is_null()
    {
        let failed = messages[last_user_idx + 1..]
            .iter()
            .rev()
            .find(|m| m["role"] == "assistant" && m["turn_id"].is_string());
        let replaced = failed.and_then(|m| m["turn_id"].as_str());
        let target_soul = failed
            .and_then(|m| m["soul_id"].as_str())
            .filter(|sid| ch.members.iter().any(|m| m == sid))
            .map_or_else(|| ch.main.clone(), ToOwned::to_owned);
        let asked_id = last_user["id"].as_u64();
        let percept = build_director_percept(
            &s.owner,
            &place,
            &target_soul,
            &ch.members,
            "Please respond to the latest message from the person above.",
            monoharness_protocol::Taint::Trusted,
        );
        let (_, rx) = super::turn_driver::spawn_director_turn(
            s.clone(),
            place.clone(),
            target_soul.clone(),
            percept,
            false,
            asked_id,
        )
        .await;
        mark_replaced_turn(&s, &target_soul, replaced, true).await;
        return turn_event_sse_stream(&s, Vec::new(), Some(rx));
    }
    let replaced = last_user.get("turn_id").and_then(Value::as_str);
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
