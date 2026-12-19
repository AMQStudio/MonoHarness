//! Promise and scheduled-job routes: what the soul has promised and when it will act.
use super::*;

/// Epoch-ms value of a detail field (`due_ms`): a bare number or a
/// `{ "ms": n }` time object.
fn time_field_ms(ev: &Value, key: &str) -> u64 {
    detail_field(ev, key).map_or(0, |v| {
        v.as_u64()
            .or_else(|| v.get("ms").and_then(Value::as_u64))
            .unwrap_or(0)
    })
}

/// An expectation id as text: numbers verbatim, anything else through `value_text`.
fn id_text(v: &Value) -> String {
    match v {
        Value::Number(_) => v.to_string(),
        _ => value_text(v),
    }
}

/// Promise/reminder items derived from the event log: `ExpectKind::Promise`
/// expectation records (`expectation_record_opened`, or legacy
/// `expectation_opened` carrying `promise_meta`). The governance
/// `promises.list` projection reads the live expectation book, which
/// routinely returns `[]` for web-recorded promises whose expectation
/// events are in the log but not (or no longer) in that book snapshot —
/// so the WebUI endpoint merges both sources, governance first.
pub(super) fn promises_from_events(
    events: &[Value],
    soul_id: Option<&str>,
    now_ms: u64,
) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    for ev in events {
        let kind = event_kind(ev);
        if kind == "expectation_changed" || kind == "expectation_revised" {
            let target_id = detail_field(ev, "expectation_id").map_or_else(String::new, id_text);
            if let Some(&idx) = index_by_id.get(&target_id)
                && let Some(obj) = items.get_mut(idx).and_then(Value::as_object_mut)
            {
                let next_state = detail_field(ev, "new_state")
                    .or_else(|| detail_field(ev, "state"))
                    .or_else(|| detail_field(ev, "status"))
                    .map_or_else(String::new, value_text)
                    .to_ascii_lowercase();
                if !next_state.is_empty() {
                    let mapped = match next_state.as_str() {
                        "kept" | "completed" => "kept",
                        "cancelled" | "canceled" => "cancelled",
                        "expired" => "expired",
                        "failed" | "missed" => "failed",
                        _ => "open",
                    };
                    obj.insert("status".to_owned(), json!(mapped));
                }
                if let Some(cond) = detail_field(ev, "condition")
                    .map(value_text)
                    .filter(|s| !s.is_empty())
                {
                    obj.insert("condition".to_owned(), json!(cond));
                    obj.insert("text".to_owned(), json!(cond));
                }
                let due_ms = time_field_ms(ev, "due_ms");
                if due_ms > 0 {
                    obj.insert("due_ms".to_owned(), json!(due_ms));
                    obj.insert("overdue".to_owned(), json!(now_ms >= due_ms));
                }
                let exp_ms = time_field_ms(ev, "expiry_ms");
                if exp_ms > 0 {
                    obj.insert("expiry_ms".to_owned(), json!(exp_ms));
                }
            }
            continue;
        }
        if kind != "expectation_record_opened" && kind != "expectation_opened" {
            continue;
        }
        let kind_text = detail_field(ev, "kind").map_or_else(String::new, value_text);
        if kind_text != "promise" && detail_field(ev, "promise_meta").is_none() {
            continue;
        }
        let id = detail_field(ev, "expectation_id")
            .map_or_else(|| event_id_value(ev).to_string(), id_text);
        if id.is_empty() || id == "0" {
            continue;
        }
        let places: Vec<String> = detail_field(ev, "places")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(value_text).filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        if let Some(sid) = soul_id
            && !places.is_empty()
            && !places
                .iter()
                .any(|p| p == sid || p.starts_with(&format!("web:{sid}")))
            && !event_audience(ev).iter().any(|a| a == sid)
        {
            continue;
        }
        let condition = detail_field(ev, "condition").map_or_else(String::new, value_text);
        let condition = if condition.is_empty() {
            ev.get("payload").map_or_else(String::new, value_text)
        } else {
            condition
        };
        let Some(condition) = clean_promise_condition(&condition) else {
            continue;
        };
        let people: Vec<String> = detail_field(ev, "people")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(value_text).filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        let due_ms = time_field_ms(ev, "due_ms");
        let item = json!({
            "id": id.clone(),
            "text": condition,
            "condition": condition,
            "status": "open",
            "due_ms": due_ms,
            "expiry_ms": time_field_ms(ev, "expiry_ms"),
            "overdue": due_ms > 0 && now_ms >= due_ms,
            "due_woken": false,
            "places": if places.is_empty() {
                let place = event_place(ev);
                if place.is_empty() { vec![] } else { vec![place] }
            } else {
                places
            },
            "people": people,
            "kind": "promise",
            "source": "event_log",
        });
        // A later revision/re-opening of the same expectation wins.
        match index_by_id.get(&id) {
            Some(&idx) => items[idx] = item,
            None => {
                index_by_id.insert(id, items.len());
                items.push(item);
            }
        }
    }
    items
}

/// Merged promises response: governance `promises.list` items first, then
/// event-log-derived promises not already present (deduped by id).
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
                obj.insert("text".to_owned(), json!(text));
                obj.insert("condition".to_owned(), json!(text));
                obj.entry("status".to_owned())
                    .or_insert_with(|| json!("open"));
            }
            merged.push(row);
        }
    }
    let known: HashSet<String> = merged
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    let events = all_events(&state.owner).await.unwrap_or_default();
    for item in promises_from_events(&events, soul_id, now_ms(&state.owner)) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("");
        if !known.contains(id) {
            merged.push(item);
        }
    }
    let now = now_ms(&state.owner);
    let known_all: HashSet<String> = merged
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    for sched in monoharness_gateway::list_persisted_schedules(&state.data_dir, soul_id) {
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
    let schedules = monoharness_gateway::list_persisted_schedules(&s.data_dir, soul_id.as_deref());
    ok_json(json!({ "jobs": jobs, "reminders": jobs, "schedules": schedules }))
}
