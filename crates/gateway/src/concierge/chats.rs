//! `chats.read`: what people wrote in the chats of connected apps, for the owner.
use super::harness_change::is_owner_trusted;
use super::*;

use monoharness_core::{EventKind, EventRecord, LogSeq};

/// How far back a request looks without a time, and how much of the log one request reads.
const LOOK_BACK: u64 = 4_000;
const MOST: usize = 200;

/// One message of a person in a connected app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Heard {
    pub place: String,
    /// The group's name, or the name of the person in a private chat.
    pub chat: Option<String>,
    pub from: String,
    pub text: String,
    pub at_ms: u64,
}

impl Heard {
    fn of(event: &EventRecord) -> Option<Self> {
        if event.kind != EventKind::Percept || !is_connected_app(event.place.as_str()) {
            return None;
        }
        let text = crate::runtime::extract_plain_message_text(event.payload.as_bytes());
        let more: Value = serde_json::from_slice(event.payload.as_bytes()).unwrap_or_default();
        let name = |key: &str| more[key].as_str().map(ToOwned::to_owned);
        let sender = name("sender_name");
        let text = match more["type"].as_str() {
            Some("reaction") => return None,
            Some("media") => format!(
                "[{}] {}",
                more["kind"].as_str().unwrap_or("file"),
                more["caption"].as_str().unwrap_or_default()
            ),
            _ => text,
        };
        Some(Self {
            chat: name("chat_title").or_else(|| sender.clone()),
            place: event.place.as_str().to_owned(),
            from: sender.unwrap_or_else(|| event.actor.as_str().to_owned()),
            text,
            at_ms: event.timestamp_ms.as_millis(),
        })
    }

    /// Whether `chat` names this message's chat: its id, a beginning with `*`, or a part of its name.
    pub fn is_in(&self, chat: &str) -> bool {
        if let Some(start) = chat.strip_suffix('*') {
            return self.place.starts_with(start);
        }
        self.place == chat
            || self
                .chat
                .as_ref()
                .is_some_and(|name| name.to_lowercase().contains(&chat.to_lowercase()))
    }
}

/// Chats of the web app, tasks and the gateway's own records are not a connected app.
fn is_connected_app(place: &str) -> bool {
    let app = place.split_once(':').map_or("", |(app, _)| app);
    !matches!(
        app,
        "" | "web" | "core" | "task" | "internal" | "gateway" | "sys" | "concierge" | "cli"
    ) && !place.ends_with(":system")
}

/// Messages of people after `seq`, oldest first, and the last place in the log that was read.
pub(super) async fn heard_after(
    owner: &GatewayOwner,
    soul_id: &str,
    seq: u64,
) -> Result<(u64, Vec<Heard>), crate::runtime::GatewayError> {
    let (last, events) = owner
        .handle()
        .read_events_after_seq(Some(soul_id), Some(LogSeq::new(seq)), LOOK_BACK as usize)
        .await?;
    let read = events.last().map_or(last, |e| e.seq.as_u64());
    Ok((read, events.iter().filter_map(Heard::of).collect()))
}

pub(super) async fn handle_chats_read(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
) -> ConciergeOutcome {
    let args = match parse_optional_json_object(payload) {
        Ok(args) => args,
        Err(why) => return invalid_params(&why),
    };
    if let Err(why) = is_owner_trusted(owner, super::CAP_CHATS_READ, prov) {
        return refuse("FORBIDDEN", json!({ "code": "FORBIDDEN", "message": why }));
    }
    let asker = prov.map_or(crate::souls::DEFAULT_SOUL_ID, |p| p.soul_id.as_str());
    let hours = args.get("hours").and_then(Value::as_u64);
    let now = owner.handle().clock().now().as_millis();
    let since = hours.map_or(0, |h| now.saturating_sub(h.saturating_mul(3_600_000)));
    let last = owner.handle().last_seq_for_soul(Some(asker)).await;
    let from = last.unwrap_or(0).saturating_sub(LOOK_BACK);
    let heard = match heard_after(owner, asker, from).await {
        Ok((_, heard)) => heard,
        Err(e) => return failed("STORE_ERROR", e.to_string()),
    };
    let heard = heard.into_iter().filter(|m| m.at_ms >= since);
    let at = |ms: u64| {
        monoharness_reason::format_absolute_utc(monoharness_protocol::Time::from_millis(ms))
    };
    if let Some(chat) = req_non_empty_str(&args, "chat") {
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50);
        let limit = usize::try_from(limit).unwrap_or(MOST).clamp(1, MOST);
        let of_chat: Vec<Heard> = heard.filter(|m| m.is_in(chat)).collect();
        let shown = &of_chat[of_chat.len().saturating_sub(limit)..];
        return done(json!({
            "messages": shown.iter().map(|m| json!({ "chat": m.chat, "from": m.from, "at": at(m.at_ms), "text": m.text })).collect::<Vec<_>>(),
            "older_left_out": of_chat.len() - shown.len(),
        }));
    }
    let mut chats: std::collections::BTreeMap<String, (Option<String>, u64, u64)> =
        std::collections::BTreeMap::new();
    for m in heard {
        let chat = chats.entry(m.place).or_default();
        *chat = (m.chat.or(chat.0.take()), chat.1 + 1, m.at_ms);
    }
    done(json!({
        "chats": chats.iter().map(|(id, (name, count, last))| json!({ "id": id, "name": name, "messages": count, "last": at(*last) })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_is_known_by_its_id_a_beginning_or_a_part_of_its_name() {
        let heard = Heard {
            place: "wa:group:1@g.us".into(),
            chat: Some("Kelas Statistik B".into()),
            from: "Bu Dosen".into(),
            text: "Tugas".into(),
            at_ms: 1,
        };
        for chat in ["wa:group:1@g.us", "wa:*", "statistik"] {
            assert!(heard.is_in(chat), "{chat}");
        }
        for chat in ["wa:group:2@g.us", "tg:*", "Kelas A"] {
            assert!(!heard.is_in(chat), "{chat}");
        }
        assert!(is_connected_app("tg:dm:42"));
        assert!(!is_connected_app("web:soul"));
        assert!(!is_connected_app("wa:system"));
    }
}
