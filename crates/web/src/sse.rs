//! SSE framing helpers and best-effort event-log text extraction shared by
//! the chat, messages, and global event streams.

use monoharness_gateway::concierge::chats::AppMessage;
use std::collections::{HashMap, HashSet};

use axum::response::sse::Event;
use serde_json::{Value, json};

/// Builds one `data: <json>` SSE event with the named event type, ensuring `"type"` is present in JSON objects.
pub fn sse_event(kind: &str, data: &Value) -> Event {
    let payload = match data {
        Value::Object(map) if !map.contains_key("type") => {
            let mut m = map.clone();
            m.insert("type".to_owned(), Value::String(kind.to_owned()));
            Value::Object(m)
        }
        _ => data.clone(),
    };
    Event::default().event(kind).data(payload.to_string())
}

/// Builds the SSE frame for one turn envelope: `event:` is the envelope type and `id:` carries
/// the durable `seq` (also set on `resync`, whose `seq` is a valid cursor). Ephemeral
/// `part.delta` / `turn.activity` frames get no `id:` so the client cursor always names a
/// durable event.
pub fn sse_envelope(env: &crate::turn_fold::TurnEnvelope) -> Event {
    let data = serde_json::to_string(env).unwrap_or_else(|_| "{}".to_owned());
    let event = Event::default().event(env.ev.type_name()).data(data);
    if env.ev.is_durable() || matches!(env.ev, crate::turn_fold::TurnEv::Resync { .. }) {
        event.id(env.seq.to_string())
    } else {
        event
    }
}

/// Decodes an event payload or tool argument/result value: if it is a raw
/// JSON array of `u8` bytes (or `{ "bytes": [u8] }`), converts it to UTF-8 text
/// and parses embedded JSON objects/arrays cleanly instead of leaking numeric byte arrays.
#[must_use]
pub fn decode_payload_value(v: Value) -> Value {
    match &v {
        Value::Array(items) if !items.is_empty() => {
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                let Some(b) = item.as_u64().and_then(|n| u8::try_from(n).ok()) else {
                    return v;
                };
                bytes.push(b);
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let trimmed = text.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                && matches!(parsed, Value::Object(_) | Value::Array(_))
            {
                return parsed;
            }
            Value::String(text)
        }
        Value::Object(map) if map.len() == 1 && map.contains_key("bytes") => {
            let Some(inner) = map.get("bytes").cloned() else {
                return v;
            };
            decode_payload_value(inner)
        }
        _ => v,
    }
}

/// Extracts readable text from a JSON payload value of unknown exact shape:
/// plain string, byte array (UTF-8), `{bytes:[..]}`, or `{text|content}`.
#[must_use]
pub fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => {
            let bytes: Vec<u8> = items
                .iter()
                .filter_map(Value::as_u64)
                .filter_map(|n| u8::try_from(n).ok())
                .collect();
            if bytes.is_empty() {
                String::new()
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            }
        }
        Value::Object(map) => {
            for key in ["text", "content", "message", "payload"] {
                if let Some(inner) = map.get(key) {
                    let t = value_text(inner);
                    if !t.is_empty() {
                        return t;
                    }
                }
            }
            if let Some(bytes) = map.get("bytes") {
                return value_text(bytes);
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn matching_json_object_end(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn looks_like_tool_result_object(obj: &serde_json::Map<String, Value>) -> bool {
    let has_exit = obj.contains_key("exit_code");
    let has_stream = obj.contains_key("stdout") || obj.contains_key("stderr");
    let has_command = obj.contains_key("command");
    (has_exit && (has_stream || has_command || obj.contains_key("cwd")))
        || (has_command && has_stream)
        || (obj.contains_key("capability_id")
            && (has_exit || has_stream || obj.contains_key("result") || obj.contains_key("output")))
}

fn strip_tool_result_json_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        if text.as_bytes()[i] == b'{'
            && let Some(end) = matching_json_object_end(text, i)
            && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text[i..=end])
            && looks_like_tool_result_object(&obj)
        {
            i = end + 1;
            while i < text.len() && text.as_bytes()[i].is_ascii_whitespace() {
                i += 1;
            }
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_url_prefix(text: &mut String, prefix: &str, replacement: &str) {
    while let Some(idx) = text.find(prefix) {
        let rest = &text[idx..];
        let end_rel = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ',' | ';')
            })
            .unwrap_or(rest.len());
        text.replace_range(idx..idx + end_rel, replacement);
    }
}

/// Targeted sanitizer for assistant speech: strips raw tool-result JSON blocks
/// (e.g. command/exit_code/stdout dumps) and redacts internal
/// loopback service URLs and XML namespace URLs. Normal prose, code, and
/// user-requested JSON are left untouched.
#[must_use]
pub fn sanitize_assistant_speech(text: &str) -> String {
    let stripped = strip_tool_result_json_blocks(text);
    let mut out = stripped;
    for prefix in [
        "http://127.0.0.1",
        "https://127.0.0.1",
        "http://localhost",
        "https://localhost",
        "http://[::1]",
        "https://[::1]",
    ] {
        redact_url_prefix(&mut out, prefix, "[internal service]");
    }
    for prefix in [
        "http://schemas.openxmlformats.org",
        "https://schemas.openxmlformats.org",
        "http://schemas.microsoft.com",
        "https://schemas.microsoft.com",
        "http://www.w3.org/",
        "https://www.w3.org/",
    ] {
        redact_url_prefix(&mut out, prefix, "[xml namespace]");
    }
    while let Some(idx) = out.find("schemas.openxmlformats.org") {
        out.replace_range(
            idx..idx + "schemas.openxmlformats.org".len(),
            "[xml namespace]",
        );
    }
    // Collapse runs of 3+ blank lines left behind by stripped blocks.
    let mut collapsed = String::with_capacity(out.len());
    let mut blank_run = 0usize;
    for line in out.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                collapsed.push('\n');
            }
        } else {
            blank_run = 0;
            collapsed.push_str(line);
            collapsed.push('\n');
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() && !out.trim().is_empty() {
        out.trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Decodes gateway `chat.speak` act payloads (string or UTF-8 byte array)
/// to texts. With `place = Some`, only acts addressed to that place count;
/// with `None`, every speak act counts (used for acts in a turn whose
/// recorded place is the trigger place, whatever the model addressed).
fn speak_texts(payload: &Value, place: Option<&str>) -> Vec<String> {
    let text = value_text(payload);
    if text.is_empty() {
        return Vec::new();
    }
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        let sanitized = sanitize_assistant_speech(&text);
        return if sanitized.is_empty() {
            Vec::new()
        } else {
            vec![sanitized]
        };
    };
    let Some(acts) = root.get("acts").and_then(Value::as_array) else {
        return vec![text];
    };
    let mut parts = Vec::new();
    for act in acts {
        if act.get("capability_id").and_then(Value::as_str) != Some("chat.speak") {
            continue;
        }
        if let Some(place) = place
            && let Some(places) = act.get("places").and_then(Value::as_array)
            && !places.iter().any(|p| p.as_str() == Some(place))
        {
            continue;
        }
        let t = value_text(act.get("payload").unwrap_or(&Value::Null));
        if !t.is_empty() {
            let sanitized = sanitize_assistant_speech(&t);
            if !sanitized.is_empty() {
                parts.push(sanitized);
            }
        }
    }
    parts
}

/// Speak-act payloads of a ThoughtBatch JSON payload (any addressed
/// place). Plain-text payloads (e.g. a think record's thought text) are
/// not speech and yield nothing.
fn batch_speak_texts(payload: &Value) -> Vec<String> {
    let text = value_text(payload);
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(acts) = root.get("acts").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for act in acts {
        if act.get("capability_id").and_then(Value::as_str) != Some("chat.speak") {
            continue;
        }
        let t = value_text(act.get("payload").unwrap_or(&Value::Null));
        if !t.is_empty() {
            let sanitized = sanitize_assistant_speech(&t);
            if !sanitized.is_empty() {
                parts.push(sanitized);
            }
        }
    }
    parts
}

fn speak_text(payload: &Value, place: &str) -> String {
    speak_texts(payload, Some(place)).join("\n\n")
}

/// Best-effort spoken/user text of one event-log entry at `place`.
#[must_use]
pub fn event_text(ev: &Value, place: &str) -> String {
    if let Some(payload) = ev.get("payload") {
        let t = speak_text(payload, place);
        if !t.is_empty() {
            return t;
        }
    }
    if let Some(detail) = ev.get("detail") {
        let t = value_text(detail);
        if !t.is_empty() {
            return t;
        }
    }
    String::new()
}

#[must_use]
pub fn event_place(ev: &Value) -> String {
    match ev.get("place") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => value_text(other),
        None => String::new(),
    }
}

#[must_use]
pub fn event_actor(ev: &Value) -> String {
    match ev.get("actor") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => value_text(other),
        None => String::new(),
    }
}

#[must_use]
pub fn event_kind(ev: &Value) -> String {
    match ev.get("kind") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(map)) => map.keys().next().cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

#[must_use]
pub fn event_timestamp_ms(ev: &Value) -> u64 {
    match ev.get("timestamp_ms") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::Object(map)) => map.get("ms").and_then(Value::as_u64).unwrap_or(0),
        _ => 0,
    }
}

#[must_use]
pub fn event_audience(ev: &Value) -> Vec<String> {
    ev.get("audience")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(value_text).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

/// Numeric event id (`0` when absent).
#[must_use]
pub fn event_id_value(ev: &Value) -> u64 {
    ev.get("id").and_then(Value::as_u64).unwrap_or(0)
}

/// `caused_by` ancestor ids of one event (empty when absent).
#[must_use]
pub fn event_caused_by(ev: &Value) -> Vec<u64> {
    ev.get("caused_by")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

/// One field of the typed `detail` object, flat (`detail_kind` tagged) or
/// nested under its variant name.
#[must_use]
pub fn detail_field<'a>(ev: &'a Value, key: &str) -> Option<&'a Value> {
    let detail = ev.get("detail")?;
    if let Some(v) = detail.get(key) {
        return Some(v);
    }
    let Value::Object(map) = detail else {
        return None;
    };
    map.values().find_map(|inner| inner.get(key))
}

/// Whether `ev` is a dispatched `chat.speak` action.
#[must_use]
pub fn is_speak_action(ev: &Value) -> bool {
    if event_kind(ev) != "action" {
        return false;
    }
    match detail_field(ev, "capability_id") {
        Some(v) => value_text(v) == "chat.speak",
        None => ev
            .get("payload")
            .is_some_and(|payload| !speak_texts(payload, None).is_empty()),
    }
}

/// Spoken text of one dispatched speak action (plain payload text, a
/// `{text}` envelope, or a ThoughtBatch carrying the act).
#[must_use]
pub fn action_text(ev: &Value) -> String {
    let Some(payload) = ev.get("payload") else {
        return String::new();
    };
    let raw = value_text(payload);
    if raw.trim().is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
        if v.get("acts").is_some() {
            let joined = speak_texts(payload, None).join("\n\n");
            if !joined.is_empty() {
                return joined;
            }
        }
        if v.is_object() {
            let extracted = value_text(&v);
            if !extracted.is_empty() {
                return sanitize_assistant_speech(&extracted);
            }
        }
    }
    sanitize_assistant_speech(&raw)
}

fn normalize_dedup_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn is_near_duplicate_paragraph(a: &str, b: &str) -> bool {
    let at = a.trim();
    let bt = b.trim();
    if at.is_empty() || bt.is_empty() {
        return false;
    }
    if at == bt {
        return true;
    }
    let wa = normalize_dedup_words(at);
    let wb = normalize_dedup_words(bt);
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    if wa == wb {
        return true;
    }
    if wa.len() < 4 || wb.len() < 4 {
        return false;
    }
    let set_a: HashSet<&str> = wa.iter().map(String::as_str).collect();
    let set_b: HashSet<&str> = wb.iter().map(String::as_str).collect();
    let inter = set_a.intersection(&set_b).count();
    let union = set_a.union(&set_b).count();
    union > 0 && (inter * 100) / union >= 65
}

/// Returns true if `candidate` duplicates or nearly duplicates any paragraph
/// in `existing` (used to prevent ×8–×13 repeated preambles across wakes/retries).
pub(crate) fn is_near_duplicate_text(existing: &str, candidate: &str) -> bool {
    let ct = candidate.trim();
    if ct.is_empty() {
        return false;
    }
    if existing.trim() == ct {
        return true;
    }
    existing
        .split("\n\n")
        .any(|para| is_near_duplicate_paragraph(para, ct))
}

fn push_unique_dedup(texts: &mut Vec<String>, text: String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if texts
        .iter()
        .any(|existing| is_near_duplicate_text(existing, trimmed))
    {
        return;
    }
    texts.push(text);
}

fn thought_ids_with_tool_actions(
    events: &[Value],
    kind_by_id: &HashMap<u64, String>,
) -> HashSet<u64> {
    let mut out = HashSet::new();
    for ev in events {
        if !event_kind(ev).eq_ignore_ascii_case("action") {
            continue;
        }
        let cap = detail_field(ev, "capability_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if cap.is_empty() || cap == "chat.speak" || cap == "working_memory.update" {
            continue;
        }
        for cid in event_caused_by(ev) {
            if kind_by_id.get(&cid).is_some_and(|k| k == "thought") {
                out.insert(cid);
                break;
            }
        }
    }
    out
}

fn direct_parent_thought_id(ev: &Value, kind_by_id: &HashMap<u64, String>) -> Option<u64> {
    event_caused_by(ev)
        .into_iter()
        .find(|cid| kind_by_id.get(cid).is_some_and(|k| k == "thought"))
}

/// Whether `ev`'s `caused_by` ancestor chain (resolved against `by_id`,
/// which may span the full log) reaches any id in `targets`.
fn ancestors_reach(ev: &Value, by_id: &HashMap<u64, &Value>, targets: &HashSet<u64>) -> bool {
    let mut visited: HashSet<u64> = HashSet::new();
    let mut queue: Vec<u64> = event_caused_by(ev);
    while let Some(id) = queue.pop() {
        if targets.contains(&id) {
            return true;
        }
        if !visited.insert(id) {
            continue;
        }
        if let Some(source) = by_id.get(&id) {
            queue.extend(event_caused_by(source));
        }
    }
    false
}

/// Assistant reply texts belonging to one turn at `place`: only events at
/// index `>= start` in `all` (the turn's window) may contribute, and a
/// dispatched `chat.speak` action counts only when its `caused_by` chain
/// reaches a percept/thought trigger recorded inside that same window at
/// `place` — so a late reply to an earlier turn that lands in this window
/// (its chain leads to a pre-window percept) can never be misattributed
/// to this turn. Actions with no `caused_by` at all still count when
/// recorded at `place` inside the window. Falls back to speak acts inside
/// thought records at `place` within the window. Failure/receipt/withheld
/// records are never speech.
#[must_use]
pub fn turn_reply_texts_in_window(all: &[Value], start: usize, place: &str) -> Vec<String> {
    let start = start.min(all.len());
    let window = &all[start..];
    let triggers: HashSet<u64> = window
        .iter()
        .filter(|ev| {
            event_place(ev) == place && matches!(event_kind(ev).as_str(), "percept" | "thought")
        })
        .map(event_id_value)
        .filter(|id| *id != 0)
        .collect();
    // Full-log index so ancestor chains crossing the window boundary
    // resolve (and are then judged against the window-local triggers).
    let by_id: HashMap<u64, &Value> = all.iter().map(|e| (event_id_value(e), e)).collect();
    let kind_by_id: HashMap<u64, String> = all
        .iter()
        .filter_map(|e| {
            let id = event_id_value(e);
            (id != 0).then(|| (id, event_kind(e)))
        })
        .collect();
    let tool_thoughts = thought_ids_with_tool_actions(window, &kind_by_id);
    let mut first_pre_tool_thought: Option<u64> = None;
    let mut texts = Vec::new();
    for ev in window {
        if !is_speak_action(ev) {
            continue;
        }
        let belongs = ancestors_reach(ev, &by_id, &triggers)
            || (event_caused_by(ev).is_empty() && event_place(ev) == place);
        if belongs {
            if let Some(tid) = direct_parent_thought_id(ev, &kind_by_id)
                && tool_thoughts.contains(&tid)
            {
                if let Some(prev_tid) = first_pre_tool_thought
                    && prev_tid != tid
                {
                    continue;
                }
                first_pre_tool_thought.get_or_insert(tid);
            }
            push_unique_dedup(&mut texts, action_text(ev));
        }
    }
    if texts.is_empty() {
        for ev in window {
            if event_kind(ev) == "thought"
                && event_place(ev) == place
                && let Some(payload) = ev.get("payload")
            {
                for text in batch_speak_texts(payload) {
                    push_unique_dedup(&mut texts, text);
                }
            }
        }
    }
    texts
}

/// Assistant reply texts of one turn at `place` from its event window,
/// where the whole slice is the window (history resolution). See
/// [`turn_reply_texts_in_window`] for the strict turn correlation rule.
#[must_use]
pub fn turn_reply_texts(events: &[Value], place: &str) -> Vec<String> {
    turn_reply_texts_in_window(events, 0, place)
}

/// Maps filtered event entries to the UI message list (`UiMessage` shape).
#[must_use]
fn quoted_attr(line: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=\"");
    let start = line.find(&prefix)? + prefix.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn mime_kind(mime: &str) -> &'static str {
    if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("audio/") {
        "audio"
    } else if mime.starts_with("video/") {
        "video"
    } else {
        "file"
    }
}

fn encode_handle_uri(handle: &str) -> String {
    handle.replace('%', "%25").replace(':', "%3A")
}

/// Text and attachments of the message `ev`, as the person sees them.
/// The assistant that asks in `ev`: its question comes in the name of the owner's system.
pub(crate) fn asker<'a>(ev: &'a Value, place: &str, owner_actor: &str) -> Option<&'a str> {
    ev["origin_actor"]
        .as_str()
        .filter(|origin| monoharness_gateway::is_pair_place(place) && *origin != owner_actor)
}

/// A message that somebody wrote in a connected app.
pub(crate) fn app_message(ev: &Value, place: &str) -> Option<AppMessage> {
    AppMessage::read(place, value_text(ev.get("payload")?).as_bytes())
}

pub(crate) fn user_message(ev: &Value, place: &str) -> (String, Vec<Value>) {
    if let Some(said) = app_message(ev, place) {
        return extract_user_attachments_and_clean_text(&said.text, ev.get("attachments"));
    }
    // Never pass a person's own message through `sanitize_assistant_speech`.
    let raw = ev
        .get("payload")
        .map(value_text)
        .unwrap_or_default();
    extract_user_attachments_and_clean_text(&raw, ev.get("attachments"))
}

fn extract_user_attachments_and_clean_text(
    raw: &str,
    ev_attachments: Option<&Value>,
) -> (String, Vec<Value>) {
    let mut visible_lines: Vec<&str> = Vec::new();
    let mut atts: Vec<Value> = Vec::new();
    let mut seen_handles: std::collections::HashSet<String> = std::collections::HashSet::new();

    if let Some(arr) = ev_attachments.and_then(Value::as_array) {
        for a in arr {
            if let Some(hid) = a.get("handle_id").and_then(Value::as_str)
                && seen_handles.insert(hid.to_owned())
            {
                let fname = a
                    .get("filename")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let kind = match a.get("modality_slot").and_then(Value::as_str) {
                    Some("image") => "image",
                    Some("audio_voice") => "audio",
                    Some("video") => "video",
                    _ => "file",
                };
                let mut entry = json!({
                    "handle": hid,
                    "handle_id": hid,
                    "kind": kind,
                    "url": format!("/api/attachments/{}", encode_handle_uri(hid)),
                });
                if let Some(name) = fname {
                    entry["filename"] = json!(name);
                }
                if let Some(sz) = a.get("byte_len") {
                    entry["size_bytes"] = sz.clone();
                }
                atts.push(entry);
            }
        }
    }

    for line in raw.lines() {
        let trimmed = line.trim();
        if (trimmed.starts_with("[in reply to ")
            || trimmed.starts_with(monoharness_gateway::PEER_NOTE_PREFIX))
            && trimmed.ends_with(']')
        {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("[attachment:")
            && let Some(inner) = rest.strip_suffix(']')
        {
            let hid = inner.split_whitespace().next().unwrap_or("").trim();
            if !hid.is_empty() {
                let fname = quoted_attr(inner, "filename");
                let mime = quoted_attr(inner, "mime");
                if seen_handles.insert(hid.to_owned()) {
                    let kind = mime.as_deref().map(mime_kind).unwrap_or("file");
                    let mut entry = json!({
                        "handle": hid,
                        "handle_id": hid,
                        "kind": kind,
                        "url": format!("/api/attachments/{}", encode_handle_uri(hid)),
                    });
                    if let Some(f) = fname {
                        entry["filename"] = json!(f);
                    }
                    if let Some(m) = mime {
                        entry["mime_type"] = json!(m);
                    }
                    atts.push(entry);
                } else if let Some(existing) = atts.iter_mut().find(|x| x["handle"] == hid) {
                    if existing.get("filename").is_none()
                        && let Some(f) = fname
                    {
                        existing["filename"] = json!(f);
                    }
                    if existing.get("mime_type").is_none()
                        && let Some(m) = mime
                    {
                        existing["kind"] = json!(mime_kind(&m));
                        existing["mime_type"] = json!(m);
                    }
                }
                continue;
            }
        } else if let Some(rest) = trimmed.strip_prefix("[staged_workspace_file:")
            && let Some(inner) = rest.strip_suffix(']')
        {
            let fname = quoted_attr(inner, "filename");
            let mime = quoted_attr(inner, "mime");
            let path = quoted_attr(inner, "path");
            let hid = quoted_attr(inner, "handle");
            if let Some(ref h) = hid
                && seen_handles.insert(h.clone())
            {
                let kind = mime.as_deref().map(mime_kind).unwrap_or("file");
                let mut entry = json!({
                    "handle": h,
                    "handle_id": h,
                    "kind": kind,
                    "url": format!("/api/attachments/{}", encode_handle_uri(h)),
                });
                if let Some(f) = fname {
                    entry["filename"] = json!(f);
                }
                if let Some(m) = mime {
                    entry["mime_type"] = json!(m);
                }
                if let Some(p) = path {
                    entry["path"] = json!(p);
                }
                atts.push(entry);
            } else if hid.is_none()
                && let Some(f) = fname
            {
                let kind = mime.as_deref().map(mime_kind).unwrap_or("file");
                let mut entry = json!({ "filename": f, "kind": kind });
                if let Some(m) = mime {
                    entry["mime_type"] = json!(m);
                }
                if let Some(p) = path {
                    entry["path"] = json!(p);
                }
                atts.push(entry);
            }
            continue;
        }
        visible_lines.push(line);
    }

    (visible_lines.join("\n").trim().to_owned(), atts)
}

fn parse_media_receipt_attachments(ev: &Value) -> Option<Vec<Value>> {
    if event_kind(ev) != "receipt" {
        return None;
    }
    let cap_id = detail_field(ev, "capability_id").and_then(Value::as_str)?;
    if cap_id != "chat.send_media" {
        return None;
    }
    let outcome = detail_field(ev, "outcome").and_then(Value::as_str)?;
    if !outcome.eq_ignore_ascii_case("done") && !outcome.eq_ignore_ascii_case("ok") {
        return None;
    }
    let raw = detail_field(ev, "detail")
        .or_else(|| ev.get("payload"))
        .map(value_text)?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let arr = parsed.get("attachments").and_then(Value::as_array)?.clone();
    (!arr.is_empty()).then_some(arr)
}

/// Resolves the trigger percept id for one event by walking its `caused_by`
/// ancestor chain (history grouping): consecutive assistant speaks
/// sharing this id belong to the same turn and render as one message.
fn trigger_percept_id(ev: &Value, by_id: &HashMap<u64, &Value>) -> Option<u64> {
    let mut visited: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<u64> = event_caused_by(ev).into_iter().collect();
    while let Some(id) = queue.pop_front() {
        if id == 0 || !visited.insert(id) {
            continue;
        }
        let Some(source) = by_id.get(&id) else {
            continue;
        };
        if event_kind(source) == "percept" {
            return Some(id);
        }
        queue.extend(event_caused_by(source));
    }
    None
}

/// The view recorded for a turn that a regenerated one replaces.
pub(crate) fn replaced_turn_view() -> Value {
    json!({ "replaced": true })
}

/// Payload of a `turn.*` marker, and the client view when it carries one.
fn turn_marker_data(marker: &Value) -> (Value, Value) {
    let mut data = decode_payload_value(marker["payload"].clone());
    if let Some(raw) = data.as_str() {
        data = serde_json::from_str(raw).unwrap_or_default();
    }
    let view = data["view"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    (data, view)
}

/// Removes the messages that joined `turn_id`: the frames of the turn show them in their place.
pub(crate) fn drop_joined_messages(messages: &mut Vec<Value>, turn_id: &str) {
    messages.retain(|m| m["joined"] != true || m["turn_id"] != turn_id);
}

/// Index of the person message that `turn_id` answers, matching `turn_id` first and falling back
/// to `asked_id` for director-woken turns whose visible user message carries no `turn_id`.
pub(crate) fn asked_message_index(
    messages: &[Value],
    turn_id: &str,
    asked_id: Option<u64>,
) -> Option<usize> {
    messages
        .iter()
        .rposition(|m| m["role"] == "user" && m["turn_id"] == turn_id)
        .or_else(|| {
            let id = asked_id?;
            let id_str = id.to_string();
            messages.iter().rposition(|m| {
                m["role"] == "user"
                    && (m["id"].as_u64() == Some(id) || m["id"].as_str() == Some(id_str.as_str()))
            })
        })
}

/// When people wrote something else while the turn of the question at `asked` waited, its answer is news:
/// it goes to the end of the chat, with the question quoted. Returns whether it does.
pub(crate) fn quote_when_late(
    messages: &[Value],
    asked: usize,
    turn_id: &str,
    answer: &mut Value,
    at_ms: &Value,
) -> bool {
    quote_when_late_until(messages, asked, turn_id, answer, at_ms, None)
}

/// Same rule as [`quote_when_late`], optionally ignoring user messages sent after `until_ms` so a
/// message written after an already-finished director-woken turn never marks it late.
pub(crate) fn quote_when_late_until(
    messages: &[Value],
    asked: usize,
    turn_id: &str,
    answer: &mut Value,
    at_ms: &Value,
    until_ms: Option<u64>,
) -> bool {
    let late = messages[asked + 1..].iter().any(|m| {
        m["role"] == "user"
            && m["turn_id"] != turn_id
            && until_ms.is_none_or(|until| m["timestamp_ms"].as_u64().is_some_and(|ts| ts <= until))
    });
    if late {
        let question = &messages[asked];
        let id = question["id"]
            .as_str()
            .map_or_else(|| question["id"].to_string(), ToOwned::to_owned);
        let text: String = question["text"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        if question["schedule"].is_null() {
            answer["reply_to"] = json!({ "id": id, "from": "person", "text": text });
        }
        answer["timestamp_ms"] = at_ms.clone();
    }
    late
}

/// Re-applies [`quote_when_late_until`] after channel messages from multiple member logs are
/// sorted by `(timestamp_ms, id)`, then strips the internal `asked_id` helper field.
/// Finished late answers stay at their own finish time (after what was said before they
/// finished, before what was written after); only unfinished late answers move to the end.
pub(crate) fn place_late_channel_answers(messages: &mut Vec<Value>) {
    let mut unfinished_late: Vec<Value> = Vec::new();
    let mut finished_late: Vec<Value> = Vec::new();
    let mut idx = 0;
    while idx < messages.len() {
        let Some(asked_id) = messages[idx]["asked_id"].as_u64() else {
            idx += 1;
            continue;
        };
        let turn_id = messages[idx]["turn_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let has_finished = messages[idx]["meta"]["finished_at"].is_string();
        let until_ms = has_finished
            .then(|| messages[idx]["timestamp_ms"].as_u64())
            .flatten();
        let already_quoted = !messages[idx]["reply_to"].is_null();
        let late = if already_quoted {
            false
        } else if let Some(asked) = asked_message_index(messages, &turn_id, Some(asked_id)) {
            let at_ms = messages[idx]["timestamp_ms"].clone();
            let mut candidate = messages[idx].clone();
            let is_late = quote_when_late_until(
                messages,
                asked,
                &turn_id,
                &mut candidate,
                &at_ms,
                until_ms,
            );
            if is_late {
                messages[idx] = candidate;
            }
            is_late
        } else {
            false
        };
        if let Some(obj) = messages[idx].as_object_mut() {
            obj.remove("asked_id");
        }
        if late && !has_finished {
            unfinished_late.push(messages.remove(idx));
        } else if late && has_finished {
            finished_late.push(messages.remove(idx));
        } else {
            idx += 1;
        }
    }
    for msg in finished_late {
        let at_ms = msg["timestamp_ms"].as_u64();
        let insert_at = at_ms.map_or(messages.len(), |ts| {
            messages
                .iter()
                .rposition(|m| m["timestamp_ms"].as_u64().is_some_and(|mts| mts <= ts))
                .map_or(0, |i| i + 1)
        });
        messages.insert(insert_at, msg);
    }
    messages.extend(unfinished_late);
}

/// Puts the view of an ended turn on that turn's one assistant message, which is created with
/// `id` after the user's message when the turn ended before it said anything.
pub(crate) fn show_ended_turn(
    out: &mut Vec<Value>,
    turn_id: &str,
    view: &Value,
    id: &Value,
    place: &str,
    soul_id: &str,
) {
    let Some(events) = view["events"].as_array() else {
        return;
    };
    drop_joined_messages(out, turn_id);
    let of_turn = |m: &Value, role: &str| m["role"] == role && m["turn_id"] == turn_id;
    let asked_id = view["asked_id"].as_u64();
    let asked = asked_message_index(out, turn_id, asked_id);
    let answer = out.iter().position(|m| of_turn(m, "assistant"));
    let text = events
        .iter()
        .map(|e| &e["ev"]["part"])
        .filter(|p| p["kind"] == "speech" && p["incomplete_reason"] != "retried")
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let has_error = events.iter().any(|e| e["ev"].get("error").is_some());
    // Director-woken turns have no visible user message with `turn_id` because the wake percept
    // is hidden. Keep failed or spoken ones; drop silent ones.
    if asked.is_none()
        && answer.is_none()
        && (!monoharness_gateway::is_group_place(place) || (!has_error && text.is_empty()))
    {
        return;
    }
    let mut message = answer.map_or_else(
        || {
            let mut msg = json!({
                "id": id,
                "role": "assistant",
                "text": text,
                "content": text,
                "kind": "action",
                "place": place,
                "turn_id": turn_id,
                "timestamp_ms": view["finished_at_ms"],
            });
            if !soul_id.is_empty() {
                msg["soul_id"] = json!(soul_id);
            }
            msg
        },
        |at| out[at].clone(),
    );
    message["events"] = json!(events);
    let mut meta = json!({});
    for (key, at) in [
        ("started_at", "started_at_ms"),
        ("finished_at", "finished_at_ms"),
    ] {
        if let Some(ms) = view[at].as_u64() {
            meta[key] = json!(crate::routes::iso_from_ms(ms));
        }
    }
    if let (Some(from), Some(to)) = (
        view["started_at_ms"].as_u64(),
        view["finished_at_ms"].as_u64(),
    ) {
        meta["duration_ms"] = json!(to.saturating_sub(from));
    }
    if let Some(error) = events.iter().rev().find_map(|e| e["ev"].get("error")) {
        meta["error"] = error.clone();
    }
    message["meta"] = meta;
    if let Some(asked_id) = asked_id {
        message["asked_id"] = json!(asked_id);
    }
    let finished_ms = view["finished_at_ms"].as_u64();
    let late = asked.is_some_and(|asked| {
        if view["waited"] == true {
            quote_when_late(out, asked, turn_id, &mut message, &view["finished_at_ms"])
        } else if asked_id.is_some() {
            quote_when_late_until(
                out,
                asked,
                turn_id,
                &mut message,
                &view["finished_at_ms"],
                finished_ms,
            )
        } else {
            false
        }
    });
    out.retain(|m| !of_turn(m, "assistant"));
    let at = if late {
        match finished_ms {
            Some(ms) => out
                .iter()
                .rposition(|m| m["timestamp_ms"].as_u64().is_some_and(|ts| ts <= ms))
                .map_or(out.len(), |i| i + 1),
            None => out.len(),
        }
    } else if let Some(at) = answer {
        at.min(out.len())
    } else if let Some(asked) = asked {
        asked + 1
    } else {
        let started_ms = view["started_at_ms"].as_u64().unwrap_or(u64::MAX);
        out.iter()
            .rposition(|m| m["timestamp_ms"].as_u64().is_some_and(|ts| ts <= started_ms))
            .map_or(out.len(), |i| i + 1)
    };
    out.insert(at, message);
}

pub fn messages_from_events(events: &[Value], place: &str, owner_actor: &str) -> Vec<Value> {
    messages_from_events_for_soul(events, place, owner_actor, "")
}

pub fn messages_from_events_for_soul(
    events: &[Value],
    place: &str,
    owner_actor: &str,
    viewing_soul_id: &str,
) -> Vec<Value> {
    // id -> (place, kind), for resolving a speak/send_media action recorded at a
    // model-addressed place (often the prompt-example `cli:terminal`)
    // back to the conversation that triggered it via `caused_by`.
    let index: HashMap<u64, (String, String)> = events
        .iter()
        .map(|ev| (event_id_value(ev), (event_place(ev), event_kind(ev))))
        .collect();
    let by_id: HashMap<u64, &Value> = events.iter().map(|ev| (event_id_value(ev), ev)).collect();
    let kind_by_id: HashMap<u64, String> =
        index.iter().map(|(&id, (_, k))| (id, k.clone())).collect();
    let tool_thoughts = thought_ids_with_tool_actions(events, &kind_by_id);
    // Trigger percept of the currently open
    // assistant message, the last speak segment appended to it (for
    // identical-consecutive-segment dedup inside a group), and the thought id
    // of the first pre-tool preamble kept for this trigger group.
    let mut group_trigger: Option<u64> = None;
    let mut last_speak_segment: Option<String> = None;
    let mut group_preamble_thought: Option<u64> = None;
    let media_by_action: HashMap<String, Vec<Value>> = events
        .iter()
        .filter_map(|ev| {
            let aid = detail_field(ev, "action_id")
                .and_then(Value::as_str)?
                .to_owned();
            let items = parse_media_receipt_attachments(ev)?;
            Some((aid, items))
        })
        .collect();
    let mut seen_turns = HashSet::new();
    let mut event_turns = HashMap::new();
    let mut replaced_turns = HashSet::new();
    let mut joined = HashSet::new();
    for marker in events
        .iter()
        .filter(|e| event_kind(e) == "verdict" && event_place(e) == place)
    {
        let Some(label) = detail_field(marker, "label").and_then(Value::as_str) else {
            continue;
        };
        if !label.starts_with("turn.") {
            continue;
        }
        let Some(target) = detail_field(marker, "target_event_id").and_then(Value::as_u64) else {
            continue;
        };
        let (data, view) = turn_marker_data(marker);
        if let Some(id) = data["turn_id"].as_str() {
            if view == replaced_turn_view() {
                replaced_turns.insert(id.to_owned());
            }
            event_turns.insert(target, id.to_owned());
            if label == "turn.input" {
                joined.insert(target);
            }
        }
    }
    let mut out: Vec<Value> = Vec::new();
    let mut app = crate::app_chat::AppChat::of(events, place);
    for ev in events {
        let mut kind = event_kind(ev);
        if kind == "verdict"
            && event_place(ev) == place
            && detail_field(ev, "label").and_then(Value::as_str) == Some("turn.view")
        {
            let (data, view) = turn_marker_data(ev);
            if let Some(id) = data["turn_id"].as_str() {
                show_ended_turn(&mut out, id, &view, &ev["seq"], place, viewing_soul_id);
            }
            (group_trigger, last_speak_segment, group_preamble_thought) = (None, None, None);
            continue;
        }
        if kind == "verdict"
            && event_place(ev) == place
            && detail_field(ev, "label").and_then(Value::as_str) == Some("channel.link")
        {
            let eid = event_id_value(ev);
            let data = ev
                .get("payload")
                .map(value_text)
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or(Value::Null);
            let linked_place = data
                .get("linked_place")
                .and_then(Value::as_str)
                .unwrap_or("");
            let linked_title = data
                .get("linked_title")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = data.get("text").and_then(Value::as_str).unwrap_or("");
            let actor = if !viewing_soul_id.is_empty() {
                viewing_soul_id.to_owned()
            } else {
                event_actor(ev)
            };
            out.push(json!({
                "id": format!("ch-link-{eid}"),
                "role": "system",
                "soul_id": actor,
                "kind": "channel_link",
                "text": text,
                "content": text,
                "linked_place": linked_place,
                "linked_title": linked_title,
                "place": place,
                "timestamp_ms": event_timestamp_ms(ev),
            }));
            continue;
        }
        let turn_id = event_turns
            .get(&event_id_value(ev))
            .map(String::as_str)
            .or_else(|| {
                detail_field(ev, "correlation_id")
                    .and_then(Value::as_str)
                    .filter(|id| id.starts_with("turn-"))
            });
        let is_joined = joined.contains(&event_id_value(ev));
        let (text, role, attachments, trigger, msg_soul_id) = if kind == "percept" {
            if event_place(ev) != place {
                continue;
            }
            let asker = asker(ev, place, owner_actor);
            let actor = asker.map_or_else(|| event_actor(ev), ToOwned::to_owned);
            if actor == "director" {
                continue;
            }
            let is_peer = !actor.is_empty()
                && actor != owner_actor
                && (actor == viewing_soul_id || monoharness_gateway::is_group_place(place));
            if !is_peer && turn_id.is_some_and(|id| !seen_turns.insert(id)) && !is_joined {
                continue;
            }
            if let Some(chat) = &app {
                let by = app_message(ev, place).and_then(crate::app_chat::sender);
                if chat.changed(ev, &by.unwrap_or_default(), &mut out) || chat.has(ev) {
                    continue;
                }
            }
            let (clean_text, atts) = user_message(ev, place);
            if clean_text.trim().is_empty() && atts.is_empty() {
                continue;
            }
            if is_peer {
                if asker.is_some() && event_actor(ev) == owner_actor {
                    // Stands in no other log, unlike the copy of what a member said.
                    kind = "question".to_owned();
                }
                (clean_text, "assistant".to_owned(), atts, None, actor)
            } else {
                (
                    clean_text,
                    "user".to_owned(),
                    atts,
                    None,
                    "person".to_owned(),
                )
            }
        } else if kind == "action"
            && detail_field(ev, "capability_id").and_then(Value::as_str) == Some("chat.send_media")
        {
            let triggered_place = event_caused_by(ev).iter().find_map(|cid| {
                let (p, k) = index.get(cid)?;
                (k == "percept" || k == "thought").then(|| p.clone())
            });
            let effective_place = triggered_place.unwrap_or_else(|| event_place(ev));
            if effective_place != place {
                continue;
            }
            let Some(aid) = detail_field(ev, "action_id").and_then(Value::as_str) else {
                continue;
            };
            let Some(items) = media_by_action.get(aid) else {
                continue;
            };
            if let Some(last) = out.last_mut()
                && last.get("role").and_then(Value::as_str) == Some("assistant")
            {
                let mut merged = last
                    .get("media")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                merged.extend(items.iter().cloned());
                last["media"] = Value::Array(merged.clone());
                last["attachments"] = Value::Array(merged);
                continue;
            }
            let caption = items
                .iter()
                .filter_map(|m| m.get("caption").and_then(Value::as_str))
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or("")
                .to_owned();
            let media_soul = if !viewing_soul_id.is_empty() {
                viewing_soul_id.to_owned()
            } else {
                event_actor(ev)
            };
            let mut msg = json!({
                "id": ev.get("seq").cloned().unwrap_or(Value::Null),
                "role": "assistant",
                "soul_id": media_soul,
                "text": caption,
                "content": caption,
                "kind": kind,
                "place": place,
                "timestamp_ms": event_timestamp_ms(ev),
                "media": items,
                "attachments": items,
            });
            if let Some(id) = turn_id {
                msg["turn_id"] = json!(id);
            }
            if let Some(obj) = msg.as_object_mut() {
                obj.entry("media").or_insert_with(|| json!([]));
            }
            group_trigger = trigger_percept_id(ev, &by_id);
            last_speak_segment = None;
            group_preamble_thought = None;
            out.push(msg);
            continue;
        } else if kind == "action"
            && detail_field(ev, "capability_id").and_then(Value::as_str) == Some("chat.react")
        {
            if let Some(chat) = &app
                && event_place(ev) == place
            {
                chat.reacted(ev, viewing_soul_id, &mut out);
            }
            continue;
        } else if kind == "action" && is_speak_action(ev) {
            let triggered_place = event_caused_by(ev).iter().find_map(|cid| {
                let (p, k) = index.get(cid)?;
                (k == "percept" || k == "thought").then(|| p.clone())
            });
            let effective_place = triggered_place.unwrap_or_else(|| event_place(ev));
            if effective_place != place {
                continue;
            }
            let text = action_text(ev);
            if text.trim().is_empty() {
                continue;
            }
            let role = if event_actor(ev) == owner_actor {
                "user"
            } else {
                "assistant"
            };
            let trigger = trigger_percept_id(ev, &by_id);
            let msg_soul = if role == "user" {
                "person".to_owned()
            } else if !viewing_soul_id.is_empty() {
                viewing_soul_id.to_owned()
            } else {
                event_actor(ev)
            };
            (text, role.to_owned(), Vec::new(), trigger, msg_soul)
        } else {
            // Thoughts (internal batch), failures, receipts, verdicts and
            // other records are not chat messages; a dispatched speak
            // action above carries the visible reply exactly once.
            continue;
        };
        if role == "assistant"
            && out.last().is_some_and(|prev: &Value| {
                prev.get("role").and_then(Value::as_str) == Some("assistant")
                    && prev["soul_id"] == json!(msg_soul_id)
                    && prev.get("text").and_then(Value::as_str).map(str::trim) == Some(text.trim())
            })
        {
            continue;
        }
        // Group consecutive assistant speaks caused by the same
        // trigger percept into ONE message (id/timestamp from the first
        // speak; texts joined blank-line separated). Identical consecutive
        // segments inside a group are dropped, preserving the dedup above.
        let parent_thought = direct_parent_thought_id(ev, &kind_by_id);
        let is_pre_tool_preamble = parent_thought.is_some_and(|tid| tool_thoughts.contains(&tid));
        if role == "assistant"
            && trigger.is_some()
            && group_trigger == trigger
            && out
                .last()
                .is_some_and(|prev| prev.get("role").and_then(Value::as_str) == Some("assistant"))
        {
            if is_pre_tool_preamble
                && let Some(tid) = parent_thought
                && let Some(prev_tid) = group_preamble_thought
                && prev_tid != tid
            {
                continue;
            }
            let existing = out
                .last()
                .and_then(|last| last.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if last_speak_segment.as_deref() == Some(text.trim())
                || is_near_duplicate_text(&existing, &text)
            {
                continue;
            }
            let segment = text.trim().to_owned();
            if let Some(chat) = &mut app {
                chat.said(ev, out.len() - 1);
            }
            if let Some(last) = out.last_mut() {
                let merged = if existing.trim().is_empty() {
                    text.clone()
                } else {
                    format!("{existing}\n\n{text}")
                };
                last["text"] = json!(merged);
                last["content"] = json!(merged);
            }
            if is_pre_tool_preamble && let Some(tid) = parent_thought {
                group_preamble_thought.get_or_insert(tid);
            }
            last_speak_segment = Some(segment);
            continue;
        }
        let segment = text.trim().to_owned();
        let mut msg = json!({
            "id": ev.get("seq").cloned().unwrap_or(Value::Null),
            "role": role,
            "soul_id": msg_soul_id,
            "text": text,
            "content": text,
            "kind": kind,
            "place": place,
            "timestamp_ms": event_timestamp_ms(ev),
        });
        if let Some(chat) = &mut app {
            if role == "assistant" {
                chat.said(ev, out.len());
            } else {
                chat.heard(ev, out.len(), &mut msg);
                if let Some(name) = app_message(ev, place).and_then(crate::app_chat::sender) {
                    msg["sender"] = json!(name);
                }
            }
        }
        if let Some(id) = turn_id {
            msg["turn_id"] = json!(id);
        }
        if is_joined {
            msg["joined"] = json!(true);
        }
        // What the assistant passes on for somebody leads back to the chat it comes from.
        if let Some(chat) = (ev["origin_actor"].as_str()).and_then(|a| a.strip_prefix("import:")) {
            msg["asked_in"] = json!(chat);
        }
        if !attachments.is_empty() {
            msg["attachments"] = Value::Array(attachments);
        }
        if role == "user"
            && let Some((name, _)) = monoharness_gateway::fired_schedule(&segment)
        {
            msg["schedule"] = json!(name);
        }
        if role == "assistant" {
            group_trigger = trigger;
            last_speak_segment = Some(segment);
            group_preamble_thought = if is_pre_tool_preamble {
                parent_thought
            } else {
                None
            };
        } else {
            group_trigger = None;
            last_speak_segment = None;
            group_preamble_thought = None;
        }
        out.push(msg);
    }
    out.retain(|m| {
        m["turn_id"]
            .as_str()
            .is_none_or(|id| !replaced_turns.contains(id))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_array_payload_decodes() {
        let v = json!({"bytes": [104, 105]});
        assert_eq!(value_text(&v), "hi");
    }

    #[test]
    fn speak_act_extracts_for_place() {
        let payload = json!(
            "{\"acts\":[{\"capability_id\":\"chat.speak\",\"places\":[\"web:soul\"],\"payload\":\"hello web\"}]}"
        );
        let ev = json!({"place": "web:soul", "kind": "action", "payload": payload});
        assert_eq!(event_text(&ev, "web:soul"), "hello web");
        assert_eq!(event_text(&ev, "other"), "");
    }

    #[test]
    fn a_connected_app_shows_its_messages_with_what_happened_to_them() {
        let place = "wa:dm:628111@s.whatsapp.net";
        let heard = |seq: u64, payload: Value| {
            json!({"seq": seq, "place": place, "kind": "percept", "actor": "guest_1",
                "timestamp_ms": seq, "payload": payload.to_string()})
        };
        let events = [
            heard(
                1,
                json!({"type": "text", "message_id": "A", "sender_name": "Ratna", "text": "jam 10"}),
            ),
            heard(
                2,
                json!({"type": "sticker", "message_id": "B", "sender_name": "Ratna", "emoji": "😀"}),
            ),
            heard(
                3,
                json!({"type": "text", "message_id": "C", "from_me": true, "text": "siap"}),
            ),
            heard(
                4,
                json!({"type": "edit", "target_message_id": "A", "sender_name": "Ratna", "text": "jam 11"}),
            ),
            heard(
                5,
                json!({"type": "reaction", "target_message_id": "C", "sender_name": "Ratna", "emoji": "👍"}),
            ),
            heard(
                6,
                json!({"type": "revoke", "target_message_id": "B", "sender_name": "Ratna"}),
            ),
        ];
        let rows = messages_from_events(&events, place, "per_owner");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["sender"], "Ratna");
        assert_eq!(
            (&rows[0]["text"], &rows[0]["edited"]),
            (&json!("jam 11"), &json!(true))
        );
        assert_eq!(
            (&rows[1]["app"]["type"], &rows[1]["revoked"]),
            (&json!("sticker"), &json!(true))
        );
        assert!(rows[2].get("sender").is_none());
        assert_eq!(
            rows[2]["reactions"],
            json!([{"from": "Ratna", "emoji": "👍"}])
        );
    }

    #[test]
    fn percept_maps_to_user_message() {
        let ev = json!({"place":"web:soul","kind":"percept","actor":"per_owner","timestamp_ms":5,"payload":"question"});
        let msgs = messages_from_events(&[ev], "web:soul", "per_owner");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["text"], "question");
    }

    #[test]
    fn a_question_that_was_passed_on_names_the_chat_it_comes_from() {
        let told = |from: &str| {
            json!({"id": 1, "place": "web:soul", "kind": "action", "origin_actor": from, "payload": "Is it halal?",
                "detail": {"detail_kind": "action", "capability_id": "chat.speak"}})
        };
        let asked_in = |from| {
            let said = messages_from_events(&[told(from)], "web:soul", "per_owner");
            said[0]["asked_in"].clone()
        };
        assert_eq!(asked_in("import:wa:dm:1"), "wa:dm:1");
        assert_eq!(asked_in("soul"), Value::Null);
    }

    #[test]
    fn misaddressed_action_resolves_to_trigger_place() {
        // Model addressed cli:terminal (prompt example) on a web:soul turn:
        // the action record sits at cli:terminal but caused_by leads to the
        // web:soul percept, so the reply belongs to web:soul.
        let percept = json!({"id": 10, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "hi"});
        let thought = json!({"id": 11, "place": "web:soul", "kind": "thought", "caused_by": [10], "payload": "{\"acts\":[{\"capability_id\":\"chat.speak\",\"places\":[\"cli:terminal\"],\"payload\":\"hello web\"}]}"});
        let action = json!({"id": 12, "place": "cli:terminal", "kind": "action", "actor": "soul", "caused_by": [11, 10], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "hello web"});
        let events = vec![percept, thought, action];
        assert_eq!(
            turn_reply_texts(&events, "web:soul"),
            vec!["hello web".to_owned()]
        );
        let msgs = messages_from_events(&events, "web:soul", "per_owner");
        let assistant: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(assistant.len(), 1);
        assert_eq!(assistant[0]["text"], "hello web");
        assert!(messages_from_events(&events, "cli:terminal", "per_owner").is_empty());
    }

    #[test]
    fn late_previous_turn_reply_never_leaks_into_next_turn_window() {
        // Turn 1's percept/thought sit before the window; its speak action
        // lands inside turn 2's window (recorded at the same place) but its
        // caused_by chain leads to the pre-window turn-1 trigger only.
        let t1_percept =
            json!({"id": 1, "place": "web:soul", "kind": "percept", "payload": "ask one"});
        let t1_thought = json!({"id": 2, "place": "web:soul", "kind": "thought", "caused_by": [1]});
        let late = json!({"id": 3, "place": "web:soul", "kind": "action", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "answer one"});
        let t2_percept =
            json!({"id": 4, "place": "web:soul", "kind": "percept", "payload": "ask two"});
        let t2_thought = json!({"id": 5, "place": "web:soul", "kind": "thought", "caused_by": [4]});
        let own = json!({"id": 6, "place": "cli:terminal", "kind": "action", "caused_by": [5], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "answer two"});
        let all = vec![t1_percept, t1_thought, late, t2_percept, t2_thought, own];
        // Window starts at turn 2's percept (index 3): only answer two counts,
        // even though answer one's action is inside the window at web:soul.
        assert_eq!(
            turn_reply_texts_in_window(&all, 3, "web:soul"),
            vec!["answer two".to_owned()]
        );
        // Before turn 2's own reply lands, the window yields nothing.
        assert!(turn_reply_texts_in_window(&all[..5], 3, "web:soul").is_empty());
    }

    #[test]
    fn real_recorded_multi_step_speak_action_recognized() {
        // Shape captured from a prod tenant SSE stream: byte-array payloads,
        // percept -> thought -> action causal chain at a session place.
        let percept = json!({
            "id": 547, "seq": 547, "kind": "percept", "place": "web:soul:f673cbc3",
            "actor": "per_owner", "caused_by": [],
            "payload": [83, 97, 121, 32, 111, 110, 108, 121, 58, 32, 112, 111, 110, 103, 51]
        });
        let thought = json!({
            "id": 552, "seq": 552, "kind": "thought", "place": "web:soul:f673cbc3",
            "actor": "soul", "caused_by": [547], "payload": []
        });
        let action = json!({
            "id": 553, "seq": 553, "kind": "action", "place": "web:soul:f673cbc3",
            "actor": "soul", "caused_by": [552, 547],
            "detail": {"detail_kind": "action", "action_id": "act-26", "capability_id": "chat.speak", "h_act": null, "correlation_id": null},
            "payload": [112, 111, 110, 103, 51]
        });
        let all = vec![percept, thought, action];
        assert_eq!(
            turn_reply_texts_in_window(&all, 0, "web:soul:f673cbc3"),
            vec!["pong3".to_owned()]
        );
        let msgs = messages_from_events(&all, "web:soul:f673cbc3", "per_owner");
        let assistant: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(assistant.len(), 1);
        assert_eq!(assistant[0]["text"], "pong3");
    }

    #[test]
    fn failure_event_is_never_speech() {
        let failure = json!({"id": 20, "place": "web:soul", "kind": "failure", "detail": {"detail_kind": "failure", "component": "model", "detail": "HTTP 429"}, "payload": "model call failed"});
        assert!(turn_reply_texts(std::slice::from_ref(&failure), "web:soul").is_empty());
        assert!(messages_from_events(&[failure], "web:soul", "per_owner").is_empty());
    }

    #[test]
    fn numeric_boolean_and_json_speak_replies_are_preserved() {
        for reply in [
            "4",
            "424242",
            "3.14",
            "true",
            "false",
            "null",
            "[1, 2]",
            "{\"answer\":42}",
        ] {
            let percept = json!({"id": 100, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "q"});
            let thought =
                json!({"id": 101, "place": "web:soul", "kind": "thought", "caused_by": [100]});
            let action = json!({
                "id": 102,
                "seq": 102,
                "place": "web:soul",
                "kind": "action",
                "actor": "soul",
                "caused_by": [101, 100],
                "detail": {"detail_kind": "action", "capability_id": "chat.speak"},
                "payload": reply,
            });
            let events = vec![percept, thought, action];
            assert_eq!(
                turn_reply_texts_in_window(&events, 0, "web:soul"),
                vec![reply.to_owned()],
                "SSE reply dropped for payload: {reply}"
            );
            let msgs = messages_from_events(&events, "web:soul", "per_owner");
            let assistant: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
            assert_eq!(assistant.len(), 1, "history dropped for payload: {reply}");
            assert_eq!(assistant[0]["text"], reply);
        }
    }

    #[test]
    fn duplicate_identical_speak_events_coalesce_to_single_assistant_message() {
        let p = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "hi"});
        let t =
            json!({"id": 2, "seq": 2, "place": "web:soul", "kind": "thought", "caused_by": [1]});
        let a1 = json!({"id": 3, "seq": 3, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Identical reply"});
        let a2 = json!({"id": 4, "seq": 4, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Identical reply\n"});
        let msgs = messages_from_events(&[p, t, a1, a2], "web:soul", "per_owner");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["text"], "Identical reply");
    }

    #[test]
    fn multi_speak_one_turn_groups_into_single_assistant_message() {
        let percept = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "make a bot"});
        let thought = json!({"id": 2, "seq": 2, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [1]});
        let speak1 = json!({"id": 3, "seq": 3, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Siap, saya buatkan.", "timestamp_ms": 100});
        let speak2 = json!({"id": 4, "seq": 4, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Bot RisetBot sudah jadi.", "timestamp_ms": 200});
        let msgs =
            messages_from_events(&[percept, thought, speak1, speak2], "web:soul", "per_owner");
        let assistants: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(
            assistants.len(),
            1,
            "one turn must render as one assistant message: {msgs:?}"
        );
        assert_eq!(
            assistants[0]["text"],
            "Siap, saya buatkan.\n\nBot RisetBot sudah jadi."
        );
        assert_eq!(
            assistants[0]["id"], 3,
            "grouped message keeps first speak id"
        );
        assert_eq!(
            assistants[0]["timestamp_ms"], 100,
            "grouped message keeps first speak timestamp"
        );
    }

    #[test]
    fn speaks_from_two_turns_stay_two_assistant_messages() {
        let p1 = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "first"});
        let t1 = json!({"id": 2, "seq": 2, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [1]});
        let a1 = json!({"id": 3, "seq": 3, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "answer one"});
        let p2 = json!({"id": 4, "seq": 4, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "second"});
        let t2 = json!({"id": 5, "seq": 5, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [4]});
        let a2 = json!({"id": 6, "seq": 6, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [5, 4], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "answer two"});
        let msgs = messages_from_events(&[p1, t1, a1, p2, t2, a2], "web:soul", "per_owner");
        let assistants: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(
            assistants.len(),
            2,
            "two turns must stay two messages: {msgs:?}"
        );
        assert_eq!(assistants[0]["text"], "answer one");
        assert_eq!(assistants[1]["text"], "answer two");
    }

    #[test]
    fn send_media_merges_onto_grouped_assistant_message() {
        let percept = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "make the report"});
        let thought = json!({"id": 2, "seq": 2, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [1]});
        let speak1 = json!({"id": 3, "seq": 3, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Siap, saya buatkan laporan."});
        let speak2 = json!({"id": 4, "seq": 4, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Laporan selesai."});
        let media_action = json!({"id": 5, "seq": 5, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "action_id": "act-media-1", "capability_id": "chat.send_media"}, "payload": "{}"});
        let media_receipt = json!({"id": 6, "seq": 6, "place": "web:soul", "kind": "receipt", "actor": "soul", "detail": {"detail_kind": "receipt", "action_id": "act-media-1", "capability_id": "chat.send_media", "outcome": "done", "detail": "{\"attachments\":[{\"path\":\"laporan.docx\",\"filename\":\"laporan.docx\"}]}"}});
        let msgs = messages_from_events(
            &[
                percept,
                thought,
                speak1,
                speak2,
                media_action,
                media_receipt,
            ],
            "web:soul",
            "per_owner",
        );
        let assistants: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(
            assistants.len(),
            1,
            "media must merge onto the grouped message: {msgs:?}"
        );
        assert_eq!(
            assistants[0]["text"],
            "Siap, saya buatkan laporan.\n\nLaporan selesai."
        );
        let media = assistants[0]["media"].as_array().expect("media array");
        assert_eq!(media.len(), 1);
        assert_eq!(media[0]["path"], "laporan.docx");
    }

    #[test]
    fn a_stored_turn_shows_as_one_message_even_when_it_said_nothing() {
        let view = json!({"started_at_ms": 1000, "finished_at_ms": 4000, "events": [
            {"v": 2, "turn_id": "turn-1", "seq": 2, "ts": 1, "ev": {"type": "part.upsert", "part": {"id": "speech:partial", "kind": "speech", "text": "half a sen", "status": "incomplete", "incomplete_reason": "cancelled"}}},
            {"v": 2, "turn_id": "turn-1", "seq": 3, "ts": 1, "ev": {"type": "turn.status", "status": "interrupted"}},
        ]});
        let percept = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "report", "detail": {"detail_kind": "percept_meta", "correlation_id": "turn-1"}});
        let speak = |id: u64, text: &str| json!({"id": id, "seq": id, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [id + 100], "detail": {"detail_kind": "action", "capability_id": "chat.speak", "correlation_id": "turn-1"}, "payload": text});
        let marker = json!({"id": 9, "seq": 9, "place": "web:soul", "kind": "verdict", "detail": {"detail_kind": "verdict", "label": "turn.view", "target_event_id": 1}, "payload": json!({"turn_id": "turn-1", "root_event_id": 1, "view": view.to_string()}).to_string()});
        let next = json!({"id": 10, "seq": 10, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "next", "detail": {"detail_kind": "percept_meta", "correlation_id": "turn-2"}});

        for (spoken, text) in [
            (vec![], "half a sen"),
            (vec![speak(3, "first"), speak(4, "second")], "first"),
        ] {
            let mut events = vec![percept.clone()];
            events.extend(spoken);
            events.extend([marker.clone(), next.clone()]);
            let msgs = messages_from_events(&events, "web:soul", "per_owner");
            let roles: Vec<_> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
            assert_eq!(roles, ["user", "assistant", "user"], "{msgs:?}");
            assert_eq!(msgs[1]["text"], text);
            assert_eq!(msgs[1]["events"], view["events"]);
            assert_eq!(msgs[1]["meta"]["duration_ms"], 3000);
            assert!(msgs[1]["meta"].get("error").is_none());
        }
        // A regenerated reply took its place, whichever of the two records came first.
        let mut replaced = marker.clone();
        replaced["payload"] = json!(json!({"turn_id": "turn-1", "root_event_id": 1, "view": replaced_turn_view().to_string()}).to_string());
        for markers in [[&marker, &replaced], [&replaced, &marker]] {
            let events = [&percept, markers[0], markers[1], &next].map(Clone::clone);
            let msgs = messages_from_events(&events, "web:soul", "per_owner");
            assert_eq!(msgs.len(), 1, "{msgs:?}");
            assert_eq!(msgs[0]["text"], "next");
        }
        // Without its question (the chat was cleared) the stored turn stays out of the history.
        assert!(messages_from_events(&[marker], "web:soul", "per_owner").is_empty());
    }

    #[test]
    fn decode_payload_value_converts_byte_arrays_and_preserves_json_objects() {
        let ascii_json = json!([
            123, 34, 99, 111, 109, 109, 97, 110, 100, 34, 58, 34, 108, 115, 34, 125
        ]);
        assert_eq!(decode_payload_value(ascii_json), json!({ "command": "ls" }));

        let plain_bytes = json!({ "bytes": [97, 117, 116, 111, 95, 114, 101, 99, 97, 108, 108] });
        assert_eq!(decode_payload_value(plain_bytes), json!("auto_recall"));

        // Non-byte numeric arrays (e.g. genuine numeric array `[1, 300]`) stay intact.
        assert_eq!(decode_payload_value(json!([1, 300])), json!([1, 300]));
    }

    #[test]
    fn repeated_multi_wake_tool_preambles_collapse_to_one_preamble_plus_final_answer() {
        let p = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "build research bot"});
        let t1 = json!({"id": 2, "seq": 2, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [1]});
        let s1 = json!({"id": 3, "seq": 3, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Sebentar, saya cek proyek dulu."});
        let tool1 = json!({"id": 4, "seq": 4, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [2, 1], "detail": {"detail_kind": "action", "action_id": "a1", "capability_id": "workspace.list_dir"}, "payload": "{}"});
        let t2 = json!({"id": 5, "seq": 5, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [4, 1]});
        let s2 = json!({"id": 6, "seq": 6, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [5, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Baik, saya jalankan script sekarang."});
        let tool2 = json!({"id": 7, "seq": 7, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [5, 1], "detail": {"detail_kind": "action", "action_id": "a2", "capability_id": "workspace.run"}, "payload": "{}"});
        let t3 = json!({"id": 8, "seq": 8, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [7, 1]});
        let s3 = json!({"id": 9, "seq": 9, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [8, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Saya simpan hasilnya sebagai artifact."});
        let tool3 = json!({"id": 10, "seq": 10, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [8, 1], "detail": {"detail_kind": "action", "action_id": "a3", "capability_id": "artifact.write"}, "payload": "{}"});
        let t4 = json!({"id": 11, "seq": 11, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [10, 1]});
        let s_final = json!({"id": 12, "seq": 12, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [11, 1], "detail": {"detail_kind": "action", "capability_id": "chat.speak"}, "payload": "Selesai! Laporan riset telah dibuat."});
        let events = vec![p, t1, s1, tool1, t2, s2, tool2, t3, s3, tool3, t4, s_final];

        let replies = turn_reply_texts_in_window(&events, 0, "web:soul");
        assert_eq!(
            replies,
            vec![
                "Sebentar, saya cek proyek dulu.".to_owned(),
                "Selesai! Laporan riset telah dibuat.".to_owned()
            ]
        );

        let msgs = messages_from_events(&events, "web:soul", "per_owner");
        let assistants: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(assistants.len(), 1);
        assert_eq!(
            assistants[0]["text"],
            "Sebentar, saya cek proyek dulu.\n\nSelesai! Laporan riset telah dibuat."
        );
    }

    #[test]
    fn logical_turn_history_keeps_one_user_and_one_assistant_with_turn_id() {
        let percept = json!({"id": 1, "seq": 1, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "buat laporan"});
        let started = json!({"id": 2, "seq": 2, "place": "web:soul", "kind": "verdict", "detail": {"detail_kind": "verdict", "label": "turn.started", "target_event_id": 1}, "payload": "{\"turn_id\":\"turn-1\",\"root_event_id\":1}"});
        let thought = json!({"id": 3, "seq": 3, "place": "web:soul", "kind": "thought", "actor": "soul", "caused_by": [1]});
        let opening = json!({"id": 4, "seq": 4, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [3, 1], "detail": {"detail_kind": "action", "action_id": "act-1", "capability_id": "chat.speak", "correlation_id": "turn-1"}, "payload": "Saya buat dulu."});
        let opening_marker = json!({"id": 5, "seq": 5, "place": "web:soul", "kind": "verdict", "detail": {"detail_kind": "verdict", "label": "turn.speech", "target_event_id": 4}, "payload": "{\"turn_id\":\"turn-1\",\"action_id\":\"act-1\",\"speech_role\":\"opening\",\"text\":\"Saya buat dulu.\"}"});
        let tool = json!({"id": 6, "seq": 6, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [3, 1], "detail": {"detail_kind": "action", "action_id": "act-2", "capability_id": "workspace.run", "correlation_id": "turn-1"}, "payload": "{}"});
        let final_speak = json!({"id": 7, "seq": 7, "place": "web:soul", "kind": "action", "actor": "soul", "caused_by": [6, 1], "detail": {"detail_kind": "action", "action_id": "act-3", "capability_id": "chat.speak", "correlation_id": "turn-1"}, "payload": "Laporan selesai."});
        let final_marker = json!({"id": 8, "seq": 8, "place": "web:soul", "kind": "verdict", "detail": {"detail_kind": "verdict", "label": "turn.speech", "target_event_id": 7}, "payload": "{\"turn_id\":\"turn-1\",\"action_id\":\"act-3\",\"speech_role\":\"final\",\"text\":\"Laporan selesai.\"}"});
        // Question-answer continuation percept reuses the same turn correlation id.
        let continuation = json!({"id": 9, "seq": 9, "place": "web:soul", "kind": "percept", "actor": "per_owner", "payload": "User has answered your question", "detail": {"detail_kind": "percept_meta", "correlation_id": "turn-1"}});
        let events = vec![
            percept,
            started,
            thought,
            opening,
            opening_marker,
            tool,
            final_speak,
            final_marker,
            continuation,
        ];
        let msgs = messages_from_events(&events, "web:soul", "per_owner");
        let users: Vec<_> = msgs.iter().filter(|m| m["role"] == "user").collect();
        let assistants: Vec<_> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(
            users.len(),
            1,
            "continuation percept must not add a user bubble: {msgs:?}"
        );
        assert_eq!(users[0]["turn_id"], "turn-1");
        assert_eq!(
            assistants.len(),
            1,
            "one assistant message per logical turn: {msgs:?}"
        );
        assert_eq!(assistants[0]["turn_id"], "turn-1");
        assert_eq!(assistants[0]["text"], "Saya buat dulu.\n\nLaporan selesai.");
    }
}

#[cfg(test)]
mod sanitize_tests {
    use super::*;

    #[test]
    fn sanitize_assistant_speech_strips_tool_json_and_internal_urls_only() {
        let leaked = "Hasil verifikasi:\n{\"command\":\"python3 -c 'print(1)'\",\"exit_code\":0,\"stdout\":\"ok\",\"stderr\":\"\",\"cwd\":\"/workspace/per_owner\"}\n\nJawaban akhir: **selesai**.";
        let clean = sanitize_assistant_speech(leaked);
        assert!(!clean.contains("exit_code"), "{clean}");
        assert!(!clean.contains("\"command\""), "{clean}");
        assert!(clean.contains("Jawaban akhir: **selesai**."), "{clean}");

        let urls = "Relay http://127.0.0.1:4319/api/relay/chat/completions gagal; xmlns http://schemas.openxmlformats.org/spreadsheetml/2006/main dan schemas.openxmlformats.org.";
        let clean = sanitize_assistant_speech(urls);
        assert!(!clean.contains("127.0.0.1"), "{clean}");
        assert!(!clean.contains("schemas.openxmlformats.org"), "{clean}");
        assert!(clean.contains("[internal service]"), "{clean}");
        assert!(clean.contains("[xml namespace]"), "{clean}");

        // Legitimate code/JSON answers are preserved.
        let code = "Contoh payload: {\"name\":\"Mono\",\"enabled\":true}";
        assert_eq!(sanitize_assistant_speech(code), code);
        let normal = "Selesai dan terverifikasi.";
        assert_eq!(sanitize_assistant_speech(normal), normal);
    }

    #[test]
    fn user_message_preserves_local_url_as_typed() {
        let ev = json!({
            "kind": "percept",
            "payload": "Baca stok kue di http://127.0.0.1:4622/stok.",
        });
        let (text, _) = user_message(&ev, "web:soul");
        assert_eq!(text, "Baca stok kue di http://127.0.0.1:4622/stok.");
        // Assistant speech with the same URL is still redacted.
        let asst = sanitize_assistant_speech("Membuka http://127.0.0.1:4622/stok.");
        assert!(asst.contains("[internal service]"), "{asst}");
    }
}

#[cfg(test)]
mod late_channel_answer_tests {
    use super::*;

    #[test]
    fn finished_late_channel_answers_stay_at_finish_time_before_newer_questions() {
        let mut messages = vec![
            json!({ "id": 1, "role": "user", "text": "Old question", "timestamp_ms": 1_000 }),
            json!({ "id": 2, "role": "assistant", "soul_id": "soul", "text": "Quick answer", "timestamp_ms": 1_200, "turn_id": "t-quick", "asked_id": 1, "meta": { "finished_at": "1970-01-01T00:00:01.200Z" } }),
            json!({ "id": 3, "role": "user", "text": "New question 1", "timestamp_ms": 2_000 }),
            json!({ "id": 4, "role": "assistant", "soul_id": "bot-2", "text": "Still running", "timestamp_ms": 2_200, "turn_id": "t-run", "asked_id": 1, "meta": {} }),
            json!({ "id": 5, "role": "assistant", "soul_id": "soul", "text": "Slow answer 1", "timestamp_ms": 2_500, "turn_id": "t-slow1", "asked_id": 1, "meta": { "finished_at": "1970-01-01T00:00:02.500Z" } }),
            json!({ "id": 6, "role": "assistant", "soul_id": "bot-2", "text": "Slow answer 2", "timestamp_ms": 2_800, "turn_id": "t-slow2", "asked_id": 1, "meta": { "finished_at": "1970-01-01T00:00:02.800Z" } }),
            json!({ "id": 7, "role": "user", "text": "New question 2", "timestamp_ms": 3_000 }),
            json!({ "id": 8, "role": "assistant", "soul_id": "soul", "text": "New answer 2", "timestamp_ms": 3_500, "turn_id": "t-new2", "asked_id": 7, "meta": { "finished_at": "1970-01-01T00:00:03.500Z" } }),
        ];
        place_late_channel_answers(&mut messages);
        let ids: Vec<u64> = messages.iter().map(|m| m["id"].as_u64().unwrap()).collect();
        assert_eq!(
            ids,
            vec![1, 2, 3, 5, 6, 7, 8, 4],
            "finished late answers stay at finish time; only unfinished stays at end: {messages:?}"
        );
        assert_eq!(messages[3]["reply_to"]["id"], "1");
        assert_eq!(messages[4]["reply_to"]["id"], "1");
        assert_eq!(messages[7]["reply_to"]["id"], "1");
        assert!(messages[1]["reply_to"].is_null());
        assert!(messages.iter().all(|m| m["asked_id"].is_null()));
    }

    #[test]
    fn show_ended_turn_places_finished_late_answer_at_finish_time_not_end() {
        let mut out = vec![
            json!({ "id": 1, "role": "user", "text": "Old question", "timestamp_ms": 1_000, "turn_id": "t-old" }),
            json!({ "id": 2, "role": "user", "text": "New question 1", "timestamp_ms": 2_000, "turn_id": "t-new1" }),
            json!({ "id": 3, "role": "assistant", "soul_id": "bot-2", "text": "Slow answer", "timestamp_ms": 2_400, "turn_id": "t-old" }),
            json!({ "id": 4, "role": "user", "text": "New question 2", "timestamp_ms": 3_000, "turn_id": "t-new2" }),
            json!({ "id": 5, "role": "assistant", "soul_id": "soul", "text": "New answer 2", "timestamp_ms": 3_500, "turn_id": "t-new2" }),
        ];
        let view = json!({
            "status": "completed",
            "started_at_ms": 1_100,
            "finished_at_ms": 2_500,
            "waited": true,
            "events": [
                { "ev": { "type": "part.upsert", "part": { "id": "speech:1", "kind": "speech", "text": "Slow answer" } } }
            ]
        });
        show_ended_turn(&mut out, "t-old", &view, &json!(6), "web:ch-1", "bot-2");
        let ids: Vec<u64> = out.iter().map(|m| m["id"].as_u64().unwrap()).collect();
        assert_eq!(
            ids,
            vec![1, 2, 3, 4, 5],
            "finished late answer must sit between New question 1 and New question 2: {out:?}"
        );
        assert_eq!(out[2]["reply_to"]["id"], "1");
        assert_eq!(out[2]["timestamp_ms"], 2_500);
    }

    #[test]
    fn finished_late_answer_repositioned_if_out_of_order_in_input() {
        let mut messages = vec![
            json!({ "id": 1, "role": "user", "text": "Old question", "timestamp_ms": 1_000 }),
            json!({ "id": 2, "role": "user", "text": "New question 1", "timestamp_ms": 2_000 }),
            json!({ "id": 3, "role": "user", "text": "New question 2", "timestamp_ms": 3_000 }),
            json!({ "id": 4, "role": "assistant", "soul_id": "soul", "text": "New answer 2", "timestamp_ms": 3_500 }),
            json!({ "id": 5, "role": "assistant", "soul_id": "bot-2", "text": "Slow answer", "timestamp_ms": 2_500, "turn_id": "t-slow", "asked_id": 1, "meta": { "finished_at": "1970-01-01T00:00:02.500Z" } }),
        ];
        place_late_channel_answers(&mut messages);
        let ids: Vec<u64> = messages.iter().map(|m| m["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, vec![1, 2, 5, 3, 4], "{messages:?}");
        assert_eq!(messages[2]["reply_to"]["id"], "1");
    }
}
