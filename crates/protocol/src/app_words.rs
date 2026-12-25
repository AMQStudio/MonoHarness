//! Messages of connected apps that are not plain words, said in words.

use serde_json::Value;

/// What a message without plain words says: a sign and what is known about it, such as
/// `📷 the unit upstairs`. `None` for plain words.
#[must_use]
pub fn words_of_thing(message: &Value) -> Option<String> {
    let field = |key: &str| message[key].as_str().unwrap_or_default();
    let length = message["seconds"]
        .as_u64()
        .map_or_else(String::new, |s| format!("{}:{:02}", s / 60, s % 60));
    let parts = match field("type") {
        "media" => match field("kind") {
            "image" | "gif" => ["📷", "", field("caption")],
            "video" => ["🎬", length.as_str(), field("caption")],
            "voice" | "audio" => ["🎤", length.as_str(), field("caption")],
            _ => ["📄", field("filename"), field("caption")],
        },
        "sticker" => ["[sticker]", field("emoji"), ""],
        "location" => ["📍", field("name"), field("address")],
        "contact" => ["👤", field("display_name"), field("phone")],
        "poll_create" => ["📊", field("question"), ""],
        _ => return None,
    };
    let known = parts.into_iter().filter(|part| !part.is_empty());
    Some(known.collect::<Vec<_>>().join(" "))
}

/// What a message does to an earlier one, whose words are `earlier` when they are known.
/// `None` for a message of its own.
#[must_use]
pub fn words_of_change(message: &Value, earlier: Option<&str>) -> Option<String> {
    let field = |key: &str| message[key].as_str().unwrap_or_default();
    let which = earlier.map_or_else(
        || "an earlier message".to_owned(),
        |words| format!("\"{}\"", words.chars().take(200).collect::<String>()),
    );
    Some(match field("type") {
        "edit" => format!("[changed {which}; it now says] {}", field("text")),
        "revoke" => format!("[took back {which}; it no longer counts]"),
        "reaction" if message["removed"] == true => {
            format!("[took back a reaction to {which}]")
        }
        "reaction" => format!("[reacted {} to {which}]", field("emoji")),
        "poll_vote" => {
            let chosen = message["selected_options"].as_array().into_iter().flatten();
            let chosen: Vec<_> = chosen.filter_map(Value::as_str).collect();
            format!("[voted in {which}] {}", chosen.join(", "))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn things_and_changes_are_said_in_words() {
        let photo = json!({ "type": "media", "kind": "image", "caption": "yang ini" });
        assert_eq!(words_of_thing(&photo).as_deref(), Some("📷 yang ini"));
        assert_eq!(
            words_of_thing(&json!({ "type": "text", "text": "a" })),
            None
        );

        let edit = json!({ "type": "edit", "text": "jam 11 ya" });
        assert_eq!(
            words_of_change(&edit, Some("jam 10 ya")).as_deref(),
            Some("[changed \"jam 10 ya\"; it now says] jam 11 ya")
        );
        let gone = json!({ "type": "revoke" });
        assert_eq!(
            words_of_change(&gone, None).as_deref(),
            Some("[took back an earlier message; it no longer counts]")
        );
        assert_eq!(words_of_change(&photo, None), None);
    }
}
