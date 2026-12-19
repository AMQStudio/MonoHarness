//! Question and interaction routes: listing, answering and dismissing the Ask cards a turn parks on.
use super::*;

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
    let mut question = if sess.prompt.trim().is_empty() {
        header.clone()
    } else {
        sess.prompt.clone()
    };
    let mut custom = true;
    let options = match &sess.kind {
        InteractionKind::Form { fields } => {
            if let Some(field) = fields.iter().find(|f| !f.options.is_empty()) {
                field.options.iter().cloned().map(plain_option).collect()
            } else {
                Vec::new()
            }
        }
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
    Some(TurnQuestionItem {
        id: sess.id.clone(),
        header,
        question,
        options,
        multiple: false,
        custom,
        answered,
        dismissed,
        answers: None,
    })
}

pub async fn questions_list_handler(State(s): State<AppState>) -> Response {
    let mut items: Vec<TurnQuestionItem> = s
        .questions
        .list()
        .into_iter()
        .filter(|q| !q.answered && !q.dismissed)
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
    s: &AppState,
    resolved: &crate::working_context::ResolvedQuestionRecord,
) -> Result<(), AdminError> {
    if resolved.had_waiter || !s.turns.contains_running(&resolved.turn_id) {
        return Ok(());
    }
    s.turns
        .publish(&resolved.turn_id, waiting_model_phase(), now_ms(&s.owner));
    s.owner
        .chat_turn_submit_with_id(
            &resolved.soul_id,
            &resolved.place,
            &resolved.continuation_text,
            &[],
            &resolved.turn_id,
        )
        .await?;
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
    if let Some(resolved) = s.questions.reply(&id, answers.clone()) {
        let now = now_ms(&s.owner);
        if let Some(sess) = s.owner.interactions().get(&id)
            && sess.state.is_open()
            && let Some(updated) = s.owner.interactions().complete(
                &id,
                "Question answered",
                Some(json!({ "answers": answers.clone() })),
                now,
            )
        {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "interaction": updated,
            }));
        }
        s.turns.publish(
            &resolved.turn_id,
            TurnEvent::QuestionResolved {
                id: resolved.item.id.clone(),
                dismissed: false,
                answers: resolved.item.answers.clone(),
            },
            now_ms(&s.owner),
        );
        if let Err(err) = resume_question(&s, &resolved).await {
            return admin_err(&err);
        }
        return ok_json(json!({
            "ok": true,
            "id": resolved.item.id,
            "answered": true,
            "answers": resolved.item.answers,
            "turn_id": resolved.turn_id,
            "place": resolved.place,
            "stream_url": format!("/api/turns/{}/stream", resolved.turn_id),
        }));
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
            let soul_id = sess
                .soul_id
                .clone()
                .unwrap_or_else(|| DEFAULT_SOUL_ID.to_owned());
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
                        answers: Some(answers.clone()),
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
    if let Some(resolved) = s.questions.dismiss(&id) {
        let now = now_ms(&s.owner);
        if let Some(sess) = s.owner.interactions().get(&id)
            && sess.state.is_open()
            && let Some(updated) = s.owner.interactions().cancel(&id, now)
        {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "cancelled": true,
                "interaction": updated,
            }));
        }
        s.turns.publish(
            &resolved.turn_id,
            TurnEvent::QuestionResolved {
                id: resolved.item.id.clone(),
                dismissed: true,
                answers: Some(Vec::new()),
            },
            now_ms(&s.owner),
        );
        if let Err(err) = resume_question(&s, &resolved).await {
            return admin_err(&err);
        }
        return ok_json(json!({
            "ok": true,
            "id": resolved.item.id,
            "dismissed": true,
            "turn_id": resolved.turn_id,
            "place": resolved.place,
            "stream_url": format!("/api/turns/{}/stream", resolved.turn_id),
        }));
    }
    if let Some(sess) = s.owner.interactions().get(&id) {
        let soul_id = sess
            .soul_id
            .clone()
            .unwrap_or_else(|| DEFAULT_SOUL_ID.to_owned());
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
