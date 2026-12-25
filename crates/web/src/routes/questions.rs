//! Question and interaction routes: listing, answering and dismissing Ask cards
//! backed by the core `ExpectationBook` (`ExpectKind::Response`).
use super::*;

use crate::working_context::{
    BookQuestionRecord, ResolvedQuestionRecord, decode_question_condition,
    encode_question_condition,
};
use monoharness_core::ExpectationLifecycleState;
use monoharness_protocol::{EventId, ExpectKind, PlaceId, Time};

const QUESTION_DUE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const QUESTION_EXPIRY_MS: u64 = 365 * 24 * 60 * 60 * 1000;

/// What the chat, its log and the assistant get instead of a secret that was typed.
const SECRET_SAVED: &str = "The secret is saved. Its value is hidden from you.";

/// The answer of a phone or a website to the card that connects it.
const CONNECTED: &str = "connected";

fn soul_opt(soul_id: &str) -> Option<&str> {
    (soul_id != DEFAULT_SOUL_ID && !soul_id.trim().is_empty()).then_some(soul_id)
}

fn known_soul_ids(owner: &GatewayOwner) -> Vec<String> {
    let mut ids = vec![DEFAULT_SOUL_ID.to_owned()];
    if let Some(rows) = owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
    {
        for sid in rows
            .iter()
            .filter_map(|r| r.get("soul_id").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
        {
            if !ids.iter().any(|e| e == sid) {
                ids.push(sid.to_owned());
            }
        }
    }
    ids
}

/// Persists a structured user question as a core `ExpectationBook` `ExpectKind::Response` record.
pub(super) async fn open_question_in_book(
    owner: &GatewayOwner,
    soul_id: &str,
    place: &str,
    turn_id: &str,
    item: &TurnQuestionItem,
) -> Option<u64> {
    let now = now_ms(owner);
    let rec = BookQuestionRecord {
        soul_id: soul_id.to_owned(),
        place: place.to_owned(),
        turn_id: turn_id.to_owned(),
        item: item.clone(),
    };
    owner
        .handle()
        .open_commitment(
            soul_opt(soul_id),
            PlaceId::new(place),
            ExpectKind::Response,
            Time::from_millis(now.saturating_add(QUESTION_DUE_MS)),
            Time::from_millis(now.saturating_add(QUESTION_EXPIRY_MS)),
            encode_question_condition(&rec),
            None,
        )
        .await
        .ok()
        .filter(|id| *id > 0)
}

/// Lists question records projected from the core `ExpectationBook` across all souls.
pub(super) async fn list_questions_from_book(
    owner: &GatewayOwner,
    include_settled: bool,
) -> Vec<(u64, BookQuestionRecord)> {
    let mut out = Vec::new();
    for sid in known_soul_ids(owner) {
        for item in owner
            .handle()
            .list_commitments(soul_opt(&sid), Some(ExpectKind::Response), include_settled)
            .await
            .unwrap_or_default()
        {
            let Some(rec) = decode_question_condition(&item.condition) else {
                continue;
            };
            if !include_settled && (rec.item.answered || rec.item.dismissed) {
                continue;
            }
            if !out.iter().any(|(eid, _)| *eid == item.expectation_id) {
                out.push((item.expectation_id, rec));
            }
        }
    }
    out
}

/// Finds a question in the core `ExpectationBook` by expectation id or embedded `item.id`.
pub(super) async fn find_question_in_book(
    owner: &GatewayOwner,
    id: &str,
) -> Option<(u64, BookQuestionRecord)> {
    list_questions_from_book(owner, true)
        .await
        .into_iter()
        .find(|(eid, rec)| eid.to_string() == id || rec.item.id == id)
}

/// Settles an open book question record and fires its live turn waker if one exists.
pub(super) async fn settle_question_in_book(
    owner: &GatewayOwner,
    exp_id: u64,
    mut rec: BookQuestionRecord,
    answers: Vec<String>,
    dismissed: bool,
) -> Option<ResolvedQuestionRecord> {
    if rec.item.answered || rec.item.dismissed {
        return None;
    }
    let (to_state, continuation_text) = if dismissed {
        rec.item.dismissed = true;
        rec.item.answers = Some(Vec::new());
        (
            ExpectationLifecycleState::Cancelled,
            format!(
                "User dismissed your question \"{}\". Proceed carefully or ask differently if needed.",
                rec.item.question
            ),
        )
    } else {
        rec.item.answered = true;
        rec.item.answers = Some(answers.clone());
        let joined = if answers.is_empty() {
            "Unanswered".to_owned()
        } else {
            answers.join(", ")
        };
        let connected = rec.item.connects.as_deref().filter(|_| joined == CONNECTED);
        (
            ExpectationLifecycleState::Kept,
            connected.map(|plugin| {
                format!("{plugin} is connected now. {} Go on with what the person asked for.", owner.who_is_answered())
            }).unwrap_or_else(|| format!(
                "User has answered your question \"{}\": \"{}\". You can now continue with the user's answer in mind.",
                rec.item.question, joined
            )),
        )
    };
    let ok = owner
        .handle()
        .update_commitment(
            soul_opt(&rec.soul_id),
            EventId::new(exp_id),
            Some(to_state),
            Some(encode_question_condition(&rec)),
            None,
            None,
        )
        .await
        .unwrap_or(false);
    if !ok {
        return None;
    }
    Some(ResolvedQuestionRecord {
        expectation_id: exp_id,
        soul_id: rec.soul_id,
        place: rec.place,
        turn_id: rec.turn_id,
        item: rec.item,
        continuation_text,
    })
}

/// Closes an open question everywhere: in the book, on its card and in the turn that shows it.
/// `None` when it was closed before.
pub(super) async fn close_question(
    owner: &Arc<GatewayOwner>,
    turns: &Arc<ActiveTurnRegistry>,
    exp_id: u64,
    rec: BookQuestionRecord,
    answers: Vec<String>,
    dismissed: bool,
) -> Option<ResolvedQuestionRecord> {
    let resolved = settle_question_in_book(owner, exp_id, rec, answers.clone(), dismissed).await?;
    let now = now_ms(owner);
    if owner
        .interactions()
        .get(&resolved.item.id)
        .is_some_and(|x| x.state.is_open())
    {
        let updated = if dismissed {
            owner.interactions().cancel(&resolved.item.id, now)
        } else {
            owner.interactions().complete(
                &resolved.item.id,
                "Question answered",
                Some(json!({ "answers": answers })),
                now,
            )
        };
        if let Some(ix) = updated {
            turns.emit_global(json!({ "type": "interaction_resolved", "id": resolved.item.id, "cancelled": dismissed, "interaction": ix }));
        }
    }
    turns.publish(
        &resolved.turn_id,
        TurnEvent::QuestionResolved {
            id: resolved.item.id.clone(),
            dismissed,
            answers: resolved.item.answers.clone(),
        },
        now,
    );
    Some(resolved)
}

/// Closes a question that was answered or skipped on its card, and lets its turn go on.
async fn finish_book_question(
    s: &AppState,
    exp_id: u64,
    rec: BookQuestionRecord,
    answers: Vec<String>,
    dismissed: bool,
) -> Response {
    let Some(resolved) = close_question(&s.owner, &s.turns, exp_id, rec, answers, dismissed).await
    else {
        return err_json(StatusCode::CONFLICT, "question_already_resolved");
    };
    if let Err(err) = resume_question(&s.owner, &s.turns, &resolved, !dismissed).await {
        return admin_err(&err);
    }
    let key = if dismissed { "dismissed" } else { "answered" };
    ok_json(
        json!({ "ok": true, "id": resolved.item.id, "expectation_id": resolved.expectation_id, key: true, "answers": resolved.item.answers, "turn_id": resolved.turn_id, "place": resolved.place, "stream_url": format!("/api/turns/{}/stream", resolved.turn_id) }),
    )
}

/// Follows a card that a phone or a website answers, and tells the assistant how it ended.
pub(super) fn follow_connection(
    owner: Arc<GatewayOwner>,
    turns: Arc<ActiveTurnRegistry>,
    interaction: String,
) {
    tokio::spawn(async move {
        let answer = loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            match owner.interactions().get(&interaction).map(|i| i.state) {
                // A code that ran out is asked for again on the card.
                Some(
                    InteractionState::Pending
                    | InteractionState::Active
                    | InteractionState::Failed { .. },
                ) => {}
                Some(InteractionState::Completed { .. }) => break CONNECTED.to_owned(),
                Some(InteractionState::Cancelled) | None => return,
            }
        };
        let open = list_questions_from_book(&owner, false).await;
        let Some((exp_id, rec)) = open.into_iter().find(|(_, r)| r.item.id == interaction) else {
            return;
        };
        if let Some(resolved) =
            close_question(&owner, &turns, exp_id, rec, vec![answer], false).await
        {
            let _ = resume_question(&owner, &turns, &resolved, true).await;
        }
    });
}

/// Marks every open book question belonging to `turn_id` dismissed (user Stop / regenerate).
pub(super) async fn cancel_questions_for_turn(s: &AppState, turn_id: &str) {
    for (exp_id, rec) in list_questions_from_book(&s.owner, false).await {
        if rec.turn_id == turn_id {
            let _ = settle_question_in_book(&s.owner, exp_id, rec, Vec::new(), true).await;
        }
    }
}

/// An answer option with no description.
fn plain_option(label: String) -> QuestionOption {
    QuestionOption {
        label,
        description: String::new(),
    }
}

pub(super) fn interaction_to_turn_question(sess: &InteractionSession) -> Option<TurnQuestionItem> {
    let header = if sess.title.trim().is_empty() {
        "Interactive Input".to_owned()
    } else {
        sess.title.clone()
    };
    let mut question = if sess.prompt.trim().is_empty() && sess.plugin_id.is_none() {
        header.clone()
    } else {
        sess.prompt.clone()
    };
    // It changes while it is open (a new code every few seconds), so the card reads it live.
    let live = matches!(
        &sess.kind,
        InteractionKind::QrOrCode { .. }
            | InteractionKind::OAuthLink { .. }
            | InteractionKind::LiveStatus {
                can_confirm: false,
                ..
            }
    ) && sess.plugin_id.is_some();
    let mut custom = !live;
    let options = match &sess.kind {
        InteractionKind::Form { fields } => match fields.as_slice() {
            [only] if !only.options.is_empty() => {
                if sess.prompt.trim().is_empty() {
                    question = only.label.clone();
                }
                only.options.iter().cloned().map(plain_option).collect()
            }
            _ => {
                custom = fields.is_empty();
                Vec::new()
            }
        },
        InteractionKind::LiveStatus { can_confirm, .. } => {
            if *can_confirm {
                vec![plain_option("Confirm".to_owned())]
            } else {
                Vec::new()
            }
        }
        InteractionKind::SecretInput { key, help_url, .. } => {
            if let Some(url) = help_url.as_deref().filter(|s| !s.trim().is_empty()) {
                question = format!("{question} ({key} — {url})");
            }
            Vec::new()
        }
        InteractionKind::QrOrCode { .. } | InteractionKind::OAuthLink { .. } if live => Vec::new(),
        InteractionKind::QrOrCode { code, .. } => {
            custom = false;
            if let Some(c) = code.as_deref().filter(|s| !s.trim().is_empty()) {
                question = format!("{question} (Code: {c})");
            }
            Vec::new()
        }
        InteractionKind::OAuthLink { url, code } => {
            custom = false;
            if let Some(c) = code.as_deref().filter(|s| !s.trim().is_empty()) {
                question = format!("{question} — {url} (Code: {c})");
            } else {
                question = format!("{question} — {url}");
            }
            Vec::new()
        }
    };
    let answered = !sess.state.is_open() && !matches!(sess.state, InteractionState::Cancelled);
    let dismissed = matches!(sess.state, InteractionState::Cancelled);
    let fields = match &sess.kind {
        InteractionKind::Form { fields } if options.is_empty() => fields.clone(),
        _ => Vec::new(),
    };
    Some(TurnQuestionItem {
        id: sess.id.clone(),
        header,
        question,
        options,
        fields,
        multiple: false,
        custom,
        secret: matches!(sess.kind, InteractionKind::SecretInput { .. }),
        connects: live.then(|| sess.plugin_id.clone()).flatten(),
        answered,
        dismissed,
        answers: None,
    })
}

pub async fn questions_list_handler(State(s): State<AppState>) -> Response {
    let mut items: Vec<TurnQuestionItem> = list_questions_from_book(&s.owner, false)
        .await
        .into_iter()
        .map(|(_, rec)| rec.item)
        .collect();
    for sess in s.owner.interactions().list() {
        if sess.state.is_open()
            && !items.iter().any(|q| q.id == sess.id)
            && let Some(q) = interaction_to_turn_question(&sess)
        {
            items.push(q);
        }
    }
    ok_json(json!({ "questions": items }))
}

pub async fn interactions_list_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.interactions_list())
}

pub async fn interactions_submit_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(mut body): Json<Value>,
) -> Response {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("id".to_owned(), Value::String(id.clone()));
    } else {
        body = json!({ "id": id });
    }
    match s.owner.interactions_submit(&body).await {
        Ok(res) => {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }));
            ok_json(res)
        }
        Err(e) => admin_err(&e),
    }
}

/// `POST /api/interactions/{id}/again` with `{"params": {...}}`: a new code, or one for the value
/// that the person gave.
pub async fn interactions_again_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let params = body["params"].as_object().cloned().unwrap_or_default();
    let now = now_ms(&s.owner);
    match s.owner.interactions().run_again(&id, &params, now) {
        Some(session) => ok_json(json!({ "ok": true, "interaction": session })),
        None => err_json(StatusCode::CONFLICT, "interaction_closed"),
    }
}

pub async fn interactions_cancel_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match s.owner.interactions_cancel(&id) {
        Ok(res) => {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "cancelled": true,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }));
            ok_json(res)
        }
        Err(e) => admin_err(&e),
    }
}

/// The phase a resumed turn shows while it waits for the model again.
fn waiting_model_phase() -> TurnEvent {
    TurnEvent::Phase {
        phase: "waiting_model".into(),
        tool_name: None,
        attempt: None,
        detail: None,
    }
}

async fn resume_question(
    owner: &Arc<GatewayOwner>,
    turns: &Arc<ActiveTurnRegistry>,
    resolved: &ResolvedQuestionRecord,
    start_if_stopped: bool,
) -> Result<(), AdminError> {
    if turns.contains_running(&resolved.turn_id) {
        turns.publish(&resolved.turn_id, waiting_model_phase(), now_ms(owner));
        owner
            .chat_turn_submit_with_id(
                &resolved.soul_id,
                &resolved.place,
                &resolved.continuation_text,
                &[],
                &resolved.turn_id,
            )
            .await?;
        return Ok(());
    }
    // After a restart, the waiting turn is gone: start a normal turn with the answer.
    if start_if_stopped {
        let owner = Arc::clone(owner);
        let soul_id = resolved.soul_id.clone();
        let place = resolved.place.clone();
        let continuation = resolved.continuation_text.clone();
        tokio::spawn(async move {
            if soul_id == DEFAULT_SOUL_ID {
                let _ = owner
                    .turn_submit(&continuation, None, Some(&place), None)
                    .await;
            } else {
                let _ = owner
                    .turn_submit_to_soul(&continuation, None, Some(&place), None, &soul_id)
                    .await;
            }
        });
    }
    Ok(())
}

pub async fn question_reply_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let answers: Vec<String> = body
        .get("answers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_else(|| {
            body.get("answer")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|v| vec![v.to_owned()])
                .unwrap_or_default()
        });
    if answers.is_empty() || answers.iter().any(|a| a.len() > 16_384) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_answer");
    }
    if let Some((exp_id, rec)) = find_question_in_book(&s.owner, &id).await {
        if rec.item.answered || rec.item.dismissed {
            return err_json(StatusCode::CONFLICT, "question_already_resolved");
        }
        if !rec.item.secret {
            return finish_book_question(&s, exp_id, rec, answers, false).await;
        }
        // The card knows where the secret belongs. Without it the secret has no place to go.
        if s.owner.interactions().get(&id).is_none() {
            return err_json(StatusCode::CONFLICT, "secret_request_ended");
        }
        let saved = json!({ "id": id, "value": answers.join(", ") });
        if let Err(e) = s.owner.interactions_submit(&saved).await {
            return admin_err(&e);
        }
        return finish_book_question(&s, exp_id, rec, vec![SECRET_SAVED.to_owned()], false).await;
    }

    let Some(sess) = s.owner.interactions().get(&id) else {
        return err_json(StatusCode::NOT_FOUND, "question_not_found");
    };
    let is_secret = matches!(sess.kind, InteractionKind::SecretInput { .. });
    let joined = answers.join(", ");
    let submit_params = match &sess.kind {
        InteractionKind::SecretInput { .. } => json!({ "id": id, "value": joined }),
        InteractionKind::Form { fields } => {
            if let Some(values_obj) = body.get("values").filter(|v| v.is_object()) {
                json!({ "id": id, "values": values_obj })
            } else if let Some(field) = fields
                .iter()
                .find(|f| !f.options.is_empty())
                .or_else(|| fields.first())
            {
                json!({ "id": id, "values": { field.key.clone(): joined } })
            } else {
                json!({ "id": id, "values": { "answers": answers } })
            }
        }
        InteractionKind::LiveStatus { .. } => {
            let confirmed = !answers.iter().any(|a| {
                a.eq_ignore_ascii_case("cancel")
                    || a.eq_ignore_ascii_case("no")
                    || a.eq_ignore_ascii_case("false")
            });
            json!({ "id": id, "confirmed": confirmed })
        }
        InteractionKind::QrOrCode { .. } | InteractionKind::OAuthLink { .. } => {
            return err_json(
                StatusCode::BAD_REQUEST,
                "interaction_requires_completion_or_cancel",
            );
        }
    };
    match s.owner.interactions_submit(&submit_params).await {
        Ok(res) => {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }));
            let soul_id = DEFAULT_SOUL_ID.to_owned();
            let place = body
                .get("place")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if soul_id == DEFAULT_SOUL_ID {
                        "web:mono".to_owned()
                    } else {
                        format!("web:{soul_id}")
                    }
                });
            let continuation = if is_secret {
                "User has securely stored the requested secret via interactive prompt. Continue with the pending setup or verification."
                    .to_owned()
            } else {
                format!(
                    "User submitted interactive prompt \"{}\": {}. Continue with this response.",
                    sess.title, joined
                )
            };
            // Same-turn resume when the interaction card belongs to a parked logical turn.
            if let Some((origin_soul, origin_place, origin_turn)) = s
                .turns
                .pending_origin(&soul_id, "question", &id)
                .or_else(|| s.turns.pending_origin_any_soul("question", &id))
            {
                s.turns.publish(
                    &origin_turn,
                    TurnEvent::QuestionResolved {
                        id: id.clone(),
                        dismissed: false,
                        answers: Some(if is_secret {
                            vec![SECRET_SAVED.to_owned()]
                        } else {
                            answers.clone()
                        }),
                    },
                    now_ms(&s.owner),
                );
                s.turns
                    .publish(&origin_turn, waiting_model_phase(), now_ms(&s.owner));
                if let Err(err) = s
                    .owner
                    .chat_turn_submit_with_id(
                        &origin_soul,
                        &origin_place,
                        &continuation,
                        &[],
                        &origin_turn,
                    )
                    .await
                {
                    return admin_err(&err);
                }
                return ok_json(json!({
                    "ok": true,
                    "id": id,
                    "answered": true,
                    "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
                    "turn_id": origin_turn,
                    "place": origin_place,
                    "stream_url": format!("/api/turns/{}/stream", origin_turn),
                }));
            }
            let owner = Arc::clone(&s.owner);
            tokio::spawn(async move {
                if soul_id == DEFAULT_SOUL_ID {
                    let _ = owner
                        .turn_submit(&continuation, None, Some(&place), None)
                        .await;
                } else {
                    let _ = owner
                        .turn_submit_to_soul(&continuation, None, Some(&place), None, &soul_id)
                        .await;
                }
            });
            ok_json(json!({
                "ok": true,
                "id": id,
                "answered": true,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }))
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn question_dismiss_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if let Some((exp_id, rec)) = find_question_in_book(&s.owner, &id).await {
        return finish_book_question(&s, exp_id, rec, Vec::new(), true).await;
    }
    if let Some(sess) = s.owner.interactions().get(&id) {
        let soul_id = DEFAULT_SOUL_ID.to_owned();
        let origin = s
            .turns
            .pending_origin(&soul_id, "question", &id)
            .or_else(|| s.turns.pending_origin_any_soul("question", &id));
        return match s.owner.interactions_cancel(&id) {
            Ok(res) => {
                s.turns.emit_global(json!({
                    "type": "interaction_resolved",
                    "id": id,
                    "cancelled": true,
                    "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
                }));
                if let Some((origin_soul, origin_place, origin_turn)) = origin {
                    let continuation = format!(
                        "User dismissed your question \"{}\". Proceed carefully or ask differently if needed.",
                        sess.title
                    );
                    s.turns.publish(
                        &origin_turn,
                        TurnEvent::QuestionResolved {
                            id: id.clone(),
                            dismissed: true,
                            answers: Some(Vec::new()),
                        },
                        now_ms(&s.owner),
                    );
                    s.turns
                        .publish(&origin_turn, waiting_model_phase(), now_ms(&s.owner));
                    if let Err(err) = s
                        .owner
                        .chat_turn_submit_with_id(
                            &origin_soul,
                            &origin_place,
                            &continuation,
                            &[],
                            &origin_turn,
                        )
                        .await
                    {
                        return admin_err(&err);
                    }
                    return ok_json(json!({
                        "ok": true,
                        "id": id,
                        "dismissed": true,
                        "turn_id": origin_turn,
                        "place": origin_place,
                        "stream_url": format!("/api/turns/{}/stream", origin_turn),
                    }));
                }
                ok_json(json!({
                    "ok": true,
                    "id": id,
                    "dismissed": true,
                }))
            }
            Err(e) => admin_err(&e),
        };
    }
    err_json(StatusCode::NOT_FOUND, "question_not_found")
}
