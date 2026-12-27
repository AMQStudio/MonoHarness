//! Chats of connected apps on the page: what a message is in its own app (a sticker, a voice
//! message, a place), and what later happened to it (a reaction, an edit, a deletion).

use std::collections::HashMap;

use monoharness_gateway::concierge::chats::{AppMessage, is_connected_app};
use serde_json::{Value, json};

use crate::sse::{detail_field, value_text};

/// What the page needs to draw a message the way its app does. The bytes come as attachments.
const SHOWN: &[&str] = &[
    "type",
    "message_id",
    "kind",
    "mime_type",
    "seconds",
    "filename",
    "is_animated",
    "emoji",
    "latitude",
    "longitude",
    "name",
    "address",
    "display_name",
    "phone",
    "question",
    "options",
    "selected_options",
    "quoted_text",
    "quoted_from",
    "seen_once",
    "mentions",
    "history",
    "from_me",
    "source",
];

/// What people and the assistant did to messages of one chat, by the app's own message ids.
#[derive(Default)]
pub(crate) struct AppChat {
    /// Index of the row on the page by message id.
    rows: HashMap<String, usize>,
    /// Message ids of what the assistant sent, by action id.
    sent: HashMap<String, Vec<String>>,
}

impl AppChat {
    /// Reads which message ids the assistant's words got in the app.
    pub(crate) fn of(events: &[Value], place: &str) -> Option<Self> {
        if !is_connected_app(place) {
            return None;
        }
        let mut chat = Self::default();
        for event in events {
            let Some(action) = detail_field(event, "action_id").and_then(Value::as_str) else {
                continue;
            };
            let sent: Value = detail_field(event, "detail")
                .and_then(Value::as_str)
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default();
            if let Some(pids) = sent["pids"].as_array() {
                let ids = pids.iter().filter_map(Value::as_str).map(str::to_owned);
                chat.sent.insert(action.to_owned(), ids.collect());
            }
        }
        Some(chat)
    }

    /// Remembers which row the words of an action stand in.
    pub(crate) fn said(&mut self, event: &Value, row: usize) {
        let action = detail_field(event, "action_id").and_then(Value::as_str);
        for id in action.and_then(|a| self.sent.get(a)).into_iter().flatten() {
            self.rows.insert(id.clone(), row);
        }
    }

    /// Adds what the app says about a message to its new row.
    pub(crate) fn heard(&mut self, event: &Value, row: usize, message: &mut Value) {
        let native = payload(event);
        if let Some(id) = native["message_id"].as_str() {
            self.rows.insert(id.to_owned(), row);
        }
        let shown: serde_json::Map<String, Value> = SHOWN
            .iter()
            .filter_map(|key| Some(((*key).to_owned(), native.get(*key)?.clone())))
            .filter(|(_, value)| !value.is_null())
            .collect();
        message["app"] = Value::Object(shown);
    }

    /// Applies a reaction, an edit or a deletion to the message it is about. `true` when the event
    /// was one, so it is no message of its own.
    pub(crate) fn changed(&self, event: &Value, by: &str, rows: &mut [Value]) -> bool {
        let change = payload(event);
        let what = change["type"].as_str().unwrap_or_default();
        if !matches!(what, "reaction" | "edit" | "revoke") {
            return false;
        }
        let target = change["target_message_id"].as_str();
        let Some(row) = target
            .and_then(|id| self.rows.get(id))
            .and_then(|at| rows.get_mut(*at))
        else {
            return true;
        };
        match what {
            "reaction" => react(row, by, change["emoji"].as_str().unwrap_or_default()),
            "edit" => {
                let text = change["text"].as_str().unwrap_or_default();
                row["text"] = json!(text);
                row["content"] = json!(text);
                row["edited"] = json!(true);
            }
            _ => row["revoked"] = json!(true),
        }
        true
    }

    /// Whether the page has this message already. One that is asked again after the AI provider was
    /// away stands twice in the log.
    pub(crate) fn has(&self, event: &Value) -> bool {
        let id = payload(event)["message_id"].as_str().map(str::to_owned);
        id.is_some_and(|id| self.rows.contains_key(&id))
    }

    /// Applies the assistant's own reaction.
    pub(crate) fn reacted(&self, event: &Value, by: &str, rows: &mut [Value]) {
        let reaction = payload(event);
        if let Some(row) = reaction["message_id"]
            .as_str()
            .and_then(|id| self.rows.get(id))
            .and_then(|at| rows.get_mut(*at))
        {
            react(row, by, reaction["emoji"].as_str().unwrap_or_default());
        }
    }
}

/// One person has one reaction on a message; an empty one takes it back.
fn react(row: &mut Value, by: &str, emoji: &str) {
    let mut all = row["reactions"].as_array().cloned().unwrap_or_default();
    all.retain(|r| r["from"] != json!(by));
    if !emoji.is_empty() {
        all.push(json!({ "from": by, "emoji": emoji }));
    }
    row["reactions"] = json!(all);
}

fn payload(event: &Value) -> Value {
    event
        .get("payload")
        .and_then(|p| serde_json::from_str(&value_text(p)).ok())
        .unwrap_or_default()
}

/// Who wrote it, for the page; `None` for the owner.
pub(crate) fn sender(said: AppMessage) -> Option<String> {
    let name = said.assistant.or(said.from).or(said.chat);
    (!said.from_me).then(|| name.unwrap_or_default())
}
