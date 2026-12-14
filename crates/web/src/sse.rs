//! SSE framing helpers and best-effort event-log text extraction shared by
//! the chat, messages, and global event streams.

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

/// Extracts readable text from a JSON payload value of unknown exact shape:
/// plain string, byte array (UTF-8), `{bytes:[..]}`, or `{text|content}`.
#[must_use]
pub fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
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

/// Decodes a gateway `chat.speak` act payload (string or UTF-8 byte array) to text.
fn speak_text(payload: &Value, place: &str) -> String {
    let text = value_text(payload);
    if text.is_empty() {
        return String::new();
    }
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return text;
    };
    let Some(acts) = root.get("acts").and_then(Value::as_array) else {
        return text;
    };
    let mut parts = Vec::new();
    for act in acts {
        if act.get("capability_id").and_then(Value::as_str) != Some("chat.speak") {
            continue;
        }
        if let Some(places) = act.get("places").and_then(Value::as_array)
            && !places.iter().any(|p| p.as_str() == Some(place))
        {
            continue;
        }
        let t = value_text(act.get("payload").unwrap_or(&Value::Null));
        if !t.is_empty() {
            parts.push(t);
        }
    }
    parts.join("\n\n")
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

/// Maps filtered event entries to the UI message list (`UiMessage` shape).
#[must_use]
pub fn messages_from_events(events: &[Value], place: &str, owner_actor: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for ev in events {
        if event_place(ev) != place {
            continue;
        }
        let text = event_text(ev, place);
        if text.trim().is_empty() {
            continue;
        }
        let kind = event_kind(ev);
        let role = if kind == "percept" || event_actor(ev) == owner_actor {
            "user"
        } else {
            "assistant"
        };
        out.push(json!({
            "id": ev.get("seq").cloned().unwrap_or(Value::Null),
            "role": role,
            "text": text,
            "content": text,
            "kind": kind,
            "place": place,
            "timestamp_ms": event_timestamp_ms(ev),
        }));
    }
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
    fn percept_maps_to_user_message() {
        let ev = json!({"place":"web:soul","kind":"percept","actor":"per_owner","timestamp_ms":5,"payload":"question"});
        let msgs = messages_from_events(&[ev], "web:soul", "per_owner");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["text"], "question");
    }
}
