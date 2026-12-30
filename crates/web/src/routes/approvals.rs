//! Approval list/resolve and delegation routes.
use super::*;

/// Derives `(soul_id, soul_name)` for a pending approval: the soul encoded in
/// a `web:<soul>:...` place or audience wins, else the default soul. The
/// display name resolves from the soul registry (`souls.list`).
fn approval_soul(owner: &GatewayOwner, places: &[String], audience: &[String]) -> (String, String) {
    let names: BTreeMap<String, String> = owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            Some((
                row.get("soul_id")?.as_str()?.to_owned(),
                row.get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or("soul")
                    .to_owned(),
            ))
        })
        .collect();
    let mut soul_id: Option<String> = places.iter().find_map(|p| {
        p.strip_prefix("web:")
            .map(|rest| rest.split(':').next().unwrap_or(""))
            .filter(|s| !s.is_empty() && names.contains_key(*s))
            .map(ToOwned::to_owned)
    });
    if soul_id.is_none() {
        soul_id = audience
            .iter()
            .find(|a| names.contains_key(a.as_str()))
            .cloned();
    }
    let soul_id = soul_id.unwrap_or_else(|| default_soul_id(owner));
    let soul_name = names
        .get(&soul_id)
        .cloned()
        .unwrap_or_else(|| soul_id.clone());
    (soul_id, soul_name)
}

/// Extracts the agent-written natural-language permission question
/// (`human_prompt`) from a JSON-object action payload, when present.
fn approval_human_prompt(canonical_payload_utf8: &str) -> Option<String> {
    let value: Value = serde_json::from_str(canonical_payload_utf8).ok()?;
    trimmed_str(value.as_object()?, "human_prompt")
}

/// Longest text the owner can pass on with a denial.
const MAX_DENIAL_REASON_CHARS: usize = 4000;

/// The subject and the arguments of a held action as the owner sees them: the argument the
/// manifest names, or the action itself when it is nothing but one text. `None` when the payload
/// is unknown or cannot be shown exactly; such an action must not be allowed.
fn shown_payload(
    payload_utf8: &str,
    subject_name: Option<&str>,
) -> Option<(Option<String>, Value, Option<String>)> {
    if payload_utf8.trim().is_empty() || payload_utf8.contains(char::REPLACEMENT_CHARACTER) {
        return None;
    }
    let mut arguments = serde_json::from_str::<Value>(payload_utf8)
        .unwrap_or_else(|_| Value::String(payload_utf8.to_owned()));
    let mut context = None;
    if let Some(fields) = arguments.as_object_mut() {
        context = monoharness_gateway::plugin_context::take_label(fields);
        // The model's own sentence is not part of what runs.
        fields.remove("human_prompt");
    }
    let subject = match &arguments {
        Value::String(text) => Some(text.as_str()),
        Value::Object(fields) => subject_name
            .and_then(|name| fields.get(name))
            .or_else(|| fields.values().next().filter(|_| fields.len() == 1))
            .and_then(Value::as_str),
        _ => None,
    }
    .filter(|text| !text.trim().is_empty())
    .map(str::to_owned);
    Some((subject, arguments, context))
}

/// Describes a held action from the payload that will run; `None` as in [`shown_payload`].
pub(super) fn approval_request(
    owner: &GatewayOwner,
    capability_id: &str,
    payload_utf8: &str,
) -> Option<ApprovalRequest> {
    let text = owner.handle().router().capability_text(capability_id);
    let (subject, arguments, chosen) = shown_payload(payload_utf8, text.subject.as_deref())?;
    // A plugin is shown by its name, not by its id.
    let subject = subject.map(|id| match text.subject.as_deref() {
        Some("plugin_id") => owner.plugin_name(&id),
        _ => id,
    });
    let text = text.for_call(capability_id, Some(&arguments));
    let (subject, activity) = if capability_id == "system.people_manage"
        && let Some((people_subject, people_activity)) =
            monoharness_gateway::concierge::people_approval_text(owner, &arguments)
    {
        (Some(people_subject), people_activity)
    } else {
        (subject, text.activity)
    };
    let mut arguments = arguments;
    if capability_id == "system.people_manage"
        && let Some(fields) = arguments.as_object_mut()
    {
        fields.remove("app_label");
    }
    let context = chosen.map(ContextText::Chosen).or_else(|| {
        (!text.context_default.is_empty()).then_some(ContextText::Default(text.context_default))
    });
    Some(ApprovalRequest {
        action: ActionText {
            kind: text.kind,
            label: text.label,
            subject,
            activity,
        },
        arguments,
        context,
    })
}

pub(super) async fn all_pending_approvals(
    state: &AppState,
) -> Result<Vec<monoharness_gateway::governance::PendingApprovalEntry>, AdminError> {
    let owner = &state.owner;
    let mut entries = owner.approvals_pending().await?;
    let mut seen: HashSet<String> = entries.iter().map(|e| e.action_id.clone()).collect();
    if let Ok(souls_val) = owner.souls_list()
        && let Some(souls) = souls_val.get("souls").and_then(Value::as_array)
    {
        for item in souls {
            let Some(sid) = item
                .get("soul_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != DEFAULT_SOUL_ID)
            else {
                continue;
            };
            if let Ok(extra) = owner.approvals_pending_for_soul(sid).await {
                for e in extra {
                    if seen.insert(e.action_id.clone()) {
                        entries.push(e);
                    }
                }
            }
        }
    }
    let now_ms = owner.handle().clock().now().as_millis();
    let live_ids: Option<HashSet<String>> = owner
        .handle()
        .live_pending_approval_ids()
        .await
        .map(|ids| ids.into_iter().collect());
    let stale_ids = state
        .stale_approvals
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    entries.retain(|e| {
        if stale_ids.contains(&e.action_id) {
            return false;
        }
        if e.expires_at_ms > 0 && now_ms > e.expires_at_ms {
            return false;
        }
        if let Some(ref live) = live_ids {
            return live.contains(&e.action_id);
        }
        true
    });
    Ok(entries)
}

pub(super) fn parse_approval_decision(body: &Value) -> Result<bool, &'static str> {
    if let Some(v) = body.get("approved").and_then(Value::as_bool) {
        return Ok(v);
    }
    if let Some(v) = body.get("approve").and_then(Value::as_bool) {
        return Ok(v);
    }
    if let Some(dec) = body.get("decision").and_then(Value::as_str) {
        return match dec.trim().to_ascii_lowercase().as_str() {
            "approve" | "approved" | "allow" | "yes" | "true" => Ok(true),
            "deny" | "denied" | "reject" | "rejected" | "no" | "false" => Ok(false),
            _ => Err("invalid_approval_decision"),
        };
    }
    Ok(false)
}

/// Where a request is answered that no turn on a page waits for, such as one of a schedule: words
/// for a chat of a connected app, which nobody can answer there, in the chat with the assistant.
fn own_chat(soul_id: &str, places: &[String]) -> Option<String> {
    places
        .iter()
        .any(|place| monoharness_gateway::concierge::chats::is_connected_app(place))
        .then(|| format!("web:{soul_id}"))
}

pub async fn approvals_list_handler(State(s): State<AppState>) -> Response {
    match all_pending_approvals(&s).await {
        Ok(entries) => {
            let list: Vec<Value> = entries
                .iter()
                .map(|e| {
                    let (soul_id, soul_name) = approval_soul(&s.owner, &e.places, &e.audience);
                    let request =
                        approval_request(&s.owner, &e.capability_id, &e.canonical_payload_utf8);
                    let mut row = json!({
                        "id": e.action_id, "action_id": e.action_id,
                        "capability_id": e.capability_id, "places": e.places,
                        "audience": e.audience, "taint": e.taint,
                        "state_epoch": e.state_epoch, "h_act": e.h_act,
                        "reason_code": e.reason_code, "requester": e.requester,
                        "origin": e.origin, "timestamp_ms": e.timestamp_ms,
                        "expires_at_ms": e.expires_at_ms,
                        "soul_id": soul_id, "soul_name": soul_name,
                        "human_prompt": approval_human_prompt(&e.canonical_payload_utf8),
                        "warning": s.owner.handle().router().approval_warning(&e.action_id),
                        "displayable": request.is_some(),
                        "chat": s.turns.chat_waiting_for(&e.action_id).or_else(|| own_chat(&soul_id, &e.places)),
                    });
                    if let Ok(Value::Object(fields)) = serde_json::to_value(request) {
                        for (key, value) in fields {
                            row[key] = value;
                        }
                    }
                    row
                })
                .collect();
            ok_json(json!({ "approvals": list, "pending": list }))
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn approval_resolve_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let approved = match parse_approval_decision(&body) {
        Ok(v) => v,
        Err(code) => return err_json(StatusCode::BAD_REQUEST, code),
    };
    let entries = match all_pending_approvals(&s).await {
        Ok(v) => v,
        Err(e) => return admin_err(&e),
    };
    let Some(entry) = entries.iter().find(|e| e.action_id == id) else {
        return err_json(StatusCode::NOT_FOUND, "approval_not_found");
    };
    if approved
        && approval_request(
            &s.owner,
            &entry.capability_id,
            &entry.canonical_payload_utf8,
        )
        .is_none()
    {
        return err_json(StatusCode::CONFLICT, "approval_not_displayable");
    }
    let reason = body
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !approved && !text.is_empty())
        .map(|text| {
            text.chars()
                .take(MAX_DENIAL_REASON_CHARS)
                .collect::<String>()
        });
    let h_act = body
        .get("h_act")
        .and_then(Value::as_str)
        .unwrap_or(&entry.h_act)
        .to_owned();
    let state_epoch = body
        .get("state_epoch")
        .and_then(Value::as_u64)
        .unwrap_or(entry.state_epoch);
    let secrets =
        match monoharness_gateway::load_approval_secrets(Some(s.owner.secrets_path()), |k| {
            std::env::var(k).ok()
        }) {
            Ok(v) => v,
            Err(e) => return admin_err(&AdminError::server(e.to_string())),
        };
    let mac_key = monoharness_gateway::resolve_approval_mac_key(&secrets);
    let action_id = monoharness_protocol::ActionId::new(&id);
    let h_act_typed = monoharness_protocol::HAct::new(&h_act);
    let resolved_at_ms = s.owner.handle().clock().now();
    let signature = monoharness_valve::sign_approval_resolution(
        &mac_key,
        &action_id,
        &h_act_typed,
        state_epoch,
        approved,
        resolved_at_ms,
    );
    let mut params = monoharness_protocol::ApprovalResolveParams {
        headers: Waist2Headers::new(format!("web-{}", &crate::auth::random_hex_32()[..16])),
        action_id,
        h_act: h_act_typed,
        state_epoch,
        approved,
        resolver: s.owner.owner_actor().clone(),
        resolved_at_ms,
        signature: Some(signature),
        out_of_band_channel: true,
        reason,
    };
    let (mut soul_id, _) = approval_soul(&s.owner, &entry.places, &entry.audience);
    let mut place = entry
        .places
        .iter()
        .find(|p| p.starts_with("web:"))
        .cloned()
        .unwrap_or_else(|| entry.places.first().cloned().unwrap_or_default());
    let origin = s.turns.pending_origin(&soul_id, "approval", &id);
    if let Some((sid, p, _)) = &origin {
        soul_id.clone_from(sid);
        place.clone_from(p);
    } else if !place.starts_with("web:")
        && let Some((chat, _)) = chat_log::chat_of_action(&s.owner, &soul_id, &id).await
    {
        place = chat;
        if let Some(resolved_soul) = resolve_soul_for_task_place(&s.owner, &place).await {
            soul_id = resolved_soul;
        }
    }
    // Words in place of a press are a message of the chat: it stays there and is answered.
    if params.reason.is_some()
        && let Some(words) = body["reason"].as_str().map(str::trim)
        && let Some((chat, record)) = chat_log::chat_of_action(&s.owner, &soul_id, &id).await
        && (s.owner.turn_submit_answer(words, &chat, &soul_id, record))
            .await
            .is_ok()
    {
        params.reason = None;
    }
    let unsent = params.reason.clone();
    match s.owner.approvals_resolve(params).await {
        Ok(mut v) => {
            let followup_turn_id = origin.map(|(_, _, tid)| tid);
            if let Some(tid) = &followup_turn_id
                && v["applied"].as_bool().unwrap_or(true)
            {
                s.turns
                    .approval_resolved(tid, &id, approved, unsent, now_ms(&s.owner));
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("turn_id".into(), json!(tid));
                    obj.insert("place".into(), json!(place));
                    obj.insert(
                        "stream_url".into(),
                        json!(format!("/api/turns/{tid}/stream")),
                    );
                }
            }
            s.turns.emit_global(json!({
                "type": "approval.resolved",
                "action_id": id,
                "approved": approved,
                "soul_id": soul_id,
                "place": place,
                "turn_id": followup_turn_id,
            }));
            ok_json(v)
        }
        Err(e) => {
            if e.message.contains("unknown_or_settled_action") || e.message.contains("expired_ttl")
            {
                s.stale_approvals
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .insert(id);
                return err_code_json(StatusCode::GONE, "approval_stale", &e.message);
            }
            admin_err(&e)
        }
    }
}

pub async fn delegations_handler(State(s): State<AppState>) -> Response {
    match s.owner.delegations_list(&json!({ "limit": 50 })) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_shows_what_runs_or_cannot_be_shown_at_all() {
        let (subject, arguments, context) = shown_payload(
            r#"{"command":"rm -rf build","human_prompt":"May I clean up?","mono:context":{"place":"p","id":"folder","label":"shop","value":{"secret":1},"set_by":"o"}}"#,
            None,
        )
        .expect("displayable");
        assert_eq!(subject.as_deref(), Some("rm -rf build"));
        assert_eq!(arguments, json!({ "command": "rm -rf build" }));
        assert_eq!(context.as_deref(), Some("shop"));

        // Two texts: only the manifest can say which one the action works on.
        let two = r#"{"path":"a.txt","content":"x"}"#;
        let named = shown_payload(two, Some("path")).expect("displayable");
        assert_eq!(named.0.as_deref(), Some("a.txt"));
        let (subject, arguments, _) = shown_payload(two, None).expect("displayable");
        assert_eq!(subject, None);
        assert_eq!(arguments, json!({ "path": "a.txt", "content": "x" }));

        for unknown in ["", "  ", "{\"command\":\"rm \u{fffd}\"}"] {
            assert_eq!(shown_payload(unknown, None), None, "{unknown:?}");
        }
    }
}
