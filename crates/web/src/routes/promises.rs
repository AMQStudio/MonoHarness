//! Promise and scheduled-job routes: what the soul has promised and when it will act.
use super::*;

/// Projects promises and schedules directly from the core `ExpectationBook`
/// (governance `promises.list` + `list_schedules`), with no raw event-log rescan
/// and no separate schedule file store.
async fn merged_promises(
    state: &AppState,
    soul_id: Option<&str>,
    include_internal: bool,
) -> Vec<Value> {
    let params = match soul_id {
        Some(sid) => json!({ "soul_id": sid }),
        None => json!({}),
    };
    let mut merged: Vec<Value> = Vec::new();
    if let Ok(v) =
        monoharness_gateway::governance::governance_call(&state.owner, "promises.list", &params)
            .await
        && let Some(rows) = v.get("promises").and_then(Value::as_array)
    {
        for row in rows {
            let mut row = row.clone();
            if let Some(obj) = row.as_object_mut() {
                let kind_str = obj.get("kind").and_then(Value::as_str).unwrap_or("");
                let raw_cond = obj
                    .get("text")
                    .or_else(|| obj.get("condition"))
                    .map_or_else(String::new, value_text);
                let clean_opt = clean_promise_condition(&raw_cond);
                let internal_kind = matches!(
                    kind_str.trim().to_ascii_lowercase().as_str(),
                    "effect" | "response" | "wait"
                );
                if !include_internal && (internal_kind || clean_opt.is_none()) {
                    continue;
                }
                let text = clean_opt.unwrap_or_else(|| raw_cond.trim().to_owned());
                if text.is_empty() {
                    continue;
                }
                if raw_cond.starts_with("digest:") {
                    let reason = raw_cond.trim_start_matches("digest:");
                    let label = match reason {
                        "daily_cap_reached" => "Held message (daily limit)",
                        "quiet_hours_digest" => "Held message (quiet hours)",
                        _ => "Held message (scheduled digest)",
                    };
                    obj.insert("kind".to_owned(), json!("digest"));
                    obj.insert("status".to_owned(), json!("held"));
                    obj.insert("text".to_owned(), json!(label));
                    obj.insert("condition".to_owned(), json!(label));
                } else {
                    obj.insert("text".to_owned(), json!(text));
                    obj.insert("condition".to_owned(), json!(text));
                    obj.entry("status".to_owned())
                        .or_insert_with(|| json!("open"));
                }
            }
            merged.push(row);
        }
    }
    let now = now_ms(&state.owner);
    let known_all: HashSet<String> = merged
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    for sched in monoharness_gateway::list_schedules(&state.owner, soul_id).await {
        if let Some(formatted) = format_schedule_promise_item(&sched, now) {
            let id = formatted.get("id").and_then(Value::as_str).unwrap_or("");
            if !known_all.contains(id) {
                merged.push(formatted);
            }
        }
    }
    merged
}

/// Filters out raw internal `{"effect":...,"response":...}` expectation fragments
/// that are not user-facing promises, while extracting human `condition`/`text`/`label` if present.
fn value_is_truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => false,
    }
}

pub(super) fn clean_promise_condition(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "effect" | "response" | "wait") {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        for key in ["condition", "text", "label", "title", "prompt"] {
            if let Some(s) = map
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
        if map.contains_key("effect") || map.contains_key("response") {
            return None;
        }
    }
    Some(trimmed.to_owned())
}

pub(super) fn format_schedule_promise_item(sched: &Value, now_ms: u64) -> Option<Value> {
    let id = sched.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let label = sched
        .get("label")
        .or_else(|| sched.get("title"))
        .or_else(|| sched.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let prompt = sched.get("prompt").and_then(Value::as_str).unwrap_or(label);
    let place = sched
        .get("place")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let soul_id = sched
        .get("soul_id")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_SOUL_ID);
    let next_due_ms = sched
        .get("next_due_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let status = sched
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("active");
    let cron = sched.get("cron").cloned().unwrap_or(Value::Null);
    let last_run_ms = sched.get("last_run_ms").cloned().unwrap_or(Value::Null);
    Some(json!({
        "id": id,
        "label": label,
        "title": label,
        "text": label,
        "condition": label,
        "prompt": prompt,
        "place": place,
        "places": if place.is_empty() { vec![] } else { vec![place] },
        "soul_id": soul_id,
        "due_ms": next_due_ms,
        "next_due_ms": next_due_ms,
        "cron": cron,
        "status": status,
        "last_run_ms": last_run_ms,
        "overdue": status == "active" && next_due_ms > 0 && now_ms >= next_due_ms,
        "kind": "schedule",
        "source": "schedule",
    }))
}

pub async fn promises_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let include_internal = q.get("include_internal").is_some_and(value_is_truthy);
    let soul_filter = soul_id.as_deref().filter(|sid| *sid != DEFAULT_SOUL_ID);
    let promises = merged_promises(&s, soul_filter, include_internal).await;
    ok_json(json!({
        "promises": promises,
        "expectations": promises,
        "reminders": promises,
    }))
}

pub async fn jobs_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let include_internal = q.get("include_internal").is_some_and(value_is_truthy);
    let soul_filter = soul_id.as_deref().filter(|sid| *sid != DEFAULT_SOUL_ID);
    let jobs = merged_promises(&s, soul_filter, include_internal).await;
    let schedules = monoharness_gateway::list_schedules(&s.owner, soul_id.as_deref()).await;
    ok_json(json!({ "jobs": jobs, "reminders": jobs, "schedules": schedules }))
}

pub async fn schedules_handler(State(s): State<AppState>) -> Response {
    ok_json(json!({ "schedules": monoharness_gateway::list_schedules(&s.owner, None).await }))
}

/// Body: `{action: "pause" | "resume"}` or `{action: "update", label, prompt, cron | run_at_ms}`.
pub async fn schedule_change_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !matches!(body["action"].as_str(), Some("pause" | "resume" | "update")) {
        return err_code_json(StatusCode::BAD_REQUEST, "INVALID_ACTION", "unknown action");
    }
    change(&s, id, body).await
}

pub async fn schedule_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    change(&s, id, json!({ "action": "delete" })).await
}

async fn change(s: &AppState, id: String, mut args: Value) -> Response {
    args["schedule_id"] = json!(id);
    match monoharness_gateway::change_schedule(&s.owner, &args).await {
        Ok(done) => ok_json(done),
        Err(error) => {
            let code = error["code"].as_str().unwrap_or("STORE_ERROR");
            let status = match code {
                "SCHEDULE_NOT_FOUND" => StatusCode::NOT_FOUND,
                "STORE_ERROR" => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::BAD_REQUEST,
            };
            err_code_json(status, code, error["message"].as_str().unwrap_or(code))
        }
    }
}
