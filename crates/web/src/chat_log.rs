//! Reads chats out of the event logs. A chat goes on for ever, so nothing here reads a whole log
//! for one message: a chat is read in pages from its end, and the list of chats is kept up to date
//! with the events that are new.

use monoharness_gateway::app_archive::{AppArchive, Archived, Before};
use std::collections::{BTreeMap, HashSet};

use monoharness_core::{EventDetail, EventKind, EventRecord};
use monoharness_gateway::{AdminError, ChannelRecord, GatewayOwner};
use serde_json::{Value, json};

use crate::artifacts::SessionsMeta;
use crate::routes::{event_timestamp_ms, is_internal_place};
use crate::sse::{
    asker, detail_field, event_actor, event_audience, event_id_value, event_kind, event_place,
    messages_from_events_for_soul, user_message, value_text,
};

/// The events that say what was written, done and answered in a chat.
const CHAT_KINDS: [EventKind; 5] = [
    EventKind::Percept,
    EventKind::Thought,
    EventKind::Action,
    EventKind::Receipt,
    EventKind::Verdict,
];
/// Events read at once for a page. It grows when a single answer has more.
const PAGE_EVENTS: usize = 600;
/// Events read to know what the talk is about.
const RECENT_EVENTS: usize = 1_500;
/// Events read at once to bring the list of chats up to date.
const INDEX_EVENTS: usize = 2_000;
/// Members of a channel write down the same message within this time.
const COPIES_WITHIN_MS: u64 = 1_000;

fn values(events: &[EventRecord]) -> Vec<Value> {
    events
        .iter()
        .filter_map(|event| serde_json::to_value(event).ok())
        .collect()
}

/// One stretch of a chat in the log of one assistant.
struct LogPage {
    events: Vec<Value>,
    /// Where the stretch before this one ends; `None` at the beginning of the chat.
    older: Option<u64>,
}

/// The stretch of the chat that ends before `before` (`None`: now). It begins with a message that
/// starts a turn, so no answer is cut, or else at the time `since`.
async fn log_page(
    owner: &GatewayOwner,
    soul_id: &str,
    place: &str,
    before: Option<u64>,
    since: Option<u64>,
) -> Result<LogPage, AdminError> {
    let mut limit = PAGE_EVENTS;
    loop {
        let mut events = owner
            .place_events(soul_id, place, &CHAT_KINDS, before, limit)
            .await?;
        let whole = events.len() < limit;
        let start = match since {
            Some(since) => {
                let late = events
                    .iter()
                    .position(|e| e.timestamp_ms.as_millis() >= since);
                let first = late.unwrap_or(events.len());
                (whole || first > 0).then_some(first)
            }
            None if whole => Some(0),
            None => first_turn(&events),
        };
        let Some(start) = start else {
            limit *= 4;
            continue;
        };
        let older = match events.get(start) {
            _ if whole && start == 0 => None,
            Some(first) => Some(first.seq.as_u64()),
            None => events.last().map(|last| last.seq.as_u64() + 1),
        };
        return Ok(LogPage {
            events: values(&events.split_off(start)),
            older,
        });
    }
}

/// The first message that starts a turn, and does not join one that is running.
fn first_turn(events: &[EventRecord]) -> Option<usize> {
    let joined: HashSet<_> = events
        .iter()
        .filter_map(|event| match &event.detail {
            Some(EventDetail::Verdict {
                target_event_id,
                label,
            }) if label == "turn.input" => Some(*target_event_id),
            _ => None,
        })
        .collect();
    events
        .iter()
        .position(|event| event.kind == EventKind::Percept && !joined.contains(&event.id))
}

/// One page of a chat, from the logs of everyone who is in it.
pub(crate) struct ChatPage {
    /// Each member with what its log has of this page.
    pub logs: Vec<(String, Vec<Value>)>,
    /// The time from which on the page tells everything; 0 at the beginning of the chat.
    pub from_ms: u64,
    /// The time at which the next page begins; `None` for the last page.
    pub until_ms: Option<u64>,
    /// What to ask for to get the page before this one.
    pub older: Option<String>,
}

/// How many old messages of a connected app one page has.
const ARCHIVE_PAGE: usize = 60;
/// Begins a cursor that goes on in the archive: `archive~<time>~<number>`.
const IN_ARCHIVE: &str = "archive~";

/// The page of a connected app's old messages that ends at `cursor`.
async fn archive_page(owner: &GatewayOwner, soul_id: &str, place: &str, end: Before) -> ChatPage {
    let archive = owner.handle().router().archive();
    let mut found = archive.map_or_else(Vec::new, |a| a.before(soul_id, place, end, ARCHIVE_PAGE));
    let oldest = found.first().filter(|_| found.len() == ARCHIVE_PAGE);
    let older = oldest.map(|m| (m.at_ms, m.id));
    // An assistant that takes an app over has what it heard itself also in the archive.
    let heard = owner.place_events(soul_id, place, &[EventKind::Percept], None, RECENT_EVENTS);
    let heard: HashSet<_> = (heard.await.unwrap_or_default().iter())
        .map(|e| (e.timestamp_ms.as_millis(), e.payload.as_bytes().to_vec()))
        .collect();
    let until_ms = found.last().map_or(0, |m| m.at_ms + 1);
    found.retain(|m| {
        !heard.contains(&(m.at_ms, m.payload.as_bytes().to_vec())) && !m.is_said_by(soul_id)
    });
    ChatPage {
        from_ms: older.map_or(0, |(at_ms, _)| at_ms),
        until_ms: Some(until_ms),
        older: older.map(|(at_ms, id)| format!("{IN_ARCHIVE}{at_ms}~{id}")),
        logs: vec![(
            soul_id.to_owned(),
            found
                .into_iter()
                .map(|m| {
                    json!({ "seq": format!("archive-{}", m.id), "place": m.place, "kind": "percept",
                        "actor": "archive", "timestamp_ms": m.at_ms, "payload": m.payload })
                })
                .collect(),
        )],
    }
}

/// A page of the chat of `members`, the first of whom sets where it begins. `cursor` is what the
/// page after it gave as `older`: the time it begins, and where to go on in each log.
pub(crate) async fn chat_page(
    owner: &GatewayOwner,
    members: &[&str],
    place: &str,
    cursor: Option<&str>,
) -> Result<ChatPage, AdminError> {
    let mut page = read_page(owner, members, place, cursor).await?;
    if monoharness_gateway::concierge::chats::is_connected_app(place)
        && let Some(archive) = owner.handle().router().archive()
    {
        for (soul, events) in &mut page.logs {
            let known = Known {
                archive: &archive,
                soul,
                place,
            };
            for event in events {
                name_people(&known, event);
            }
        }
    }
    Ok(page)
}

/// The people that the assistant `soul` knows at `place`.
struct Known<'a> {
    archive: &'a AppArchive,
    soul: &'a str,
    place: &'a str,
}

impl Known<'_> {
    fn with_names(&self, text: &str) -> Option<(String, Vec<Value>)> {
        self.archive.with_names(self.soul, self.place, text)
    }

    /// What the writer of a message is called. A name without a letter gets the number beside it.
    fn writer(&self, said: &Value) -> Option<String> {
        let phone = said["sender_phone"].as_str();
        if let Some(person) = phone.and_then(|p| self.archive.person(self.soul, self.place, p))
            && person.in_book
            && !person.me
        {
            return Some(person.name);
        }
        match (said["sender_name"].as_str(), phone) {
            (Some(name), Some(phone)) if !name.contains(char::is_alphanumeric) => {
                Some(format!("{name} {phone}"))
            }
            (name, phone) => name.or(phone).map(ToOwned::to_owned),
        }
    }
}

/// Shows who wrote, who is mentioned and who is answered by the names of the address book.
fn name_people(known: &Known<'_>, event: &mut Value) {
    let Some(payload) = event.get("payload").map(crate::sse::value_text) else {
        return;
    };
    let Ok(mut said) = serde_json::from_str::<Value>(&payload) else {
        return;
    };
    if !said.is_object() {
        return;
    }
    if let Some(name) = known.writer(&said) {
        said["sender_name"] = json!(name);
    }
    if let Some((text, mentions)) = said["text"].as_str().and_then(|t| known.with_names(t)) {
        said["text"] = json!(text);
        said["mentions"] = json!(mentions);
    }
    if let Some((text, _)) = (said["quoted_text"].as_str()).and_then(|t| known.with_names(t)) {
        said["quoted_text"] = json!(text);
    }
    if said["quoted_text"].is_string() && said["quoted_from"].is_null() {
        let answered = (said["reply_to_message_id"].as_str())
            .and_then(|id| known.archive.message(known.soul, known.place, id))
            .and_then(|old| serde_json::from_str::<Value>(&old.payload).ok());
        if let Some(answered) = answered
            && let Some(name) = known.writer(&answered)
        {
            said["quoted_from"] = json!({ "name": name, "me": answered["from_me"] == true });
        }
    }
    event["payload"] = json!(said.to_string());
}

async fn read_page(
    owner: &GatewayOwner,
    members: &[&str],
    place: &str,
    cursor: Option<&str>,
) -> Result<ChatPage, AdminError> {
    let reader = members.first().copied().unwrap_or_default();
    if let Some(end) = cursor.and_then(|cursor| cursor.strip_prefix(IN_ARCHIVE)) {
        let (at_ms, id) = end.split_once('~').unwrap_or((end, "0"));
        let end = Before {
            at_ms: at_ms.parse().unwrap_or(0),
            id: id.parse().unwrap_or(0),
        };
        return Ok(archive_page(owner, reader, place, end).await);
    }
    let (until_ms, asked) = match cursor.and_then(|cursor| cursor.split_once('~')) {
        None => (None, members.iter().map(|m| (*m, None)).collect::<Vec<_>>()),
        Some((until, logs)) => {
            let logs = logs.split(',').filter_map(|part| {
                let (member, seq) = part.rsplit_once(':')?;
                let member = members.iter().find(|known| **known == member)?;
                Some((*member, Some(seq.parse().ok()?)))
            });
            (until.parse().ok(), logs.collect())
        }
    };
    let mut since = None;
    let mut older = Vec::new();
    let mut logs = Vec::with_capacity(asked.len());
    for (member, before) in asked {
        let page = log_page(owner, member, place, before, since).await?;
        if since.is_none() {
            let begins = page.events.first().map(event_timestamp_ms);
            since = begins.map(|at| at.saturating_sub(COPIES_WITHIN_MS));
        }
        older.extend(page.older.map(|seq| format!("{member}:{seq}")));
        logs.push((member.to_owned(), page.events));
    }
    let in_archive = older.is_empty()
        && (owner.handle().router().archive()).is_some_and(|a| a.has(reader, place));
    if in_archive && logs.iter().all(|(_, events)| events.is_empty()) {
        // Nobody wrote there since the app was connected: the last page is an old one.
        return Ok(ChatPage {
            until_ms,
            ..archive_page(owner, reader, place, Before::END).await
        });
    }
    let from_ms = since.filter(|_| !older.is_empty()).unwrap_or(0);
    if in_archive {
        return Ok(ChatPage {
            logs,
            from_ms,
            until_ms,
            older: Some(format!("{IN_ARCHIVE}{}~{}", i64::MAX, i64::MAX)),
        });
    }
    Ok(ChatPage {
        logs,
        from_ms,
        until_ms,
        older: (!older.is_empty()).then(|| format!("{from_ms}~{}", older.join(","))),
    })
}

/// The members of a channel, the main one first.
pub(crate) fn members_of(ch: &ChannelRecord) -> Vec<&str> {
    let others = ch.members.iter().filter(|member| **member != ch.main);
    std::iter::once(&ch.main)
        .filter(|main| ch.members.contains(main))
        .chain(others)
        .map(String::as_str)
        .collect()
}

/// Everything of the chat in the log of `soul_id`. For what a person asks for now and then.
pub(crate) async fn whole_chat(owner: &GatewayOwner, soul_id: &str, place: &str) -> Vec<Value> {
    chat_tail(owner, soul_id, place, usize::MAX).await
}

/// The last part of the chat in the log of `soul_id`.
pub(crate) async fn recent_chat(owner: &GatewayOwner, soul_id: &str, place: &str) -> Vec<Value> {
    chat_tail(owner, soul_id, place, RECENT_EVENTS).await
}

async fn chat_tail(owner: &GatewayOwner, soul_id: &str, place: &str, limit: usize) -> Vec<Value> {
    let events = owner.place_events(soul_id, place, &CHAT_KINDS, None, limit);
    values(&events.await.unwrap_or_default())
}

/// The messages in `events` as `soul_id` has them.
pub(crate) fn messages(
    owner: &GatewayOwner,
    events: &[Value],
    soul_id: &str,
    place: &str,
) -> Vec<Value> {
    messages_from_events_for_soul(events, place, owner.owner_actor().as_str(), soul_id)
}

/// The web chat in which the action `action_id` was made, and the number of its record there. Reads
/// the log of `soul_id` from its end.
pub(crate) async fn chat_of_action(
    owner: &GatewayOwner,
    soul_id: &str,
    action_id: &str,
) -> Option<(String, u64)> {
    let all = owner.events_since_soul(0, Some(soul_id)).await.ok()?;
    all["events"].as_array()?.iter().rev().find_map(|ev| {
        let place = event_place(ev);
        let made_here = matches!(event_kind(ev).as_str(), "receipt" | "action")
            && detail_field(ev, "action_id").and_then(Value::as_str) == Some(action_id);
        let made_here = made_here && place.starts_with("web:");
        made_here.then(|| (place, crate::sse::event_id_value(ev)))
    })
}

/// When something was last said in the chat, as far as the log of `soul_id` knows. What an assistant
/// thinks about an old chat later does not count.
pub(crate) async fn last_at(
    owner: &GatewayOwner,
    soul_id: &str,
    place: &str,
) -> Option<monoharness_protocol::Time> {
    let said = [EventKind::Percept, EventKind::Action];
    let last = owner.place_events(soul_id, place, &said, None, 1);
    last.await.ok()?.last().map(|event| event.timestamp_ms)
}

/// The number of the last message that the person wrote in the chat, or 0.
pub(crate) async fn last_asked(owner: &GatewayOwner, soul_id: &str, place: &str) -> u64 {
    let mut limit = 20;
    loop {
        let said = owner
            .place_events(soul_id, place, &[EventKind::Percept], None, limit)
            .await
            .unwrap_or_default();
        let of_person = said.iter().rev().find(|e| e.actor == *owner.owner_actor());
        if of_person.is_some() || said.len() < limit {
            return of_person.map_or(0, |e| e.seq.as_u64());
        }
        limit *= 8;
    }
}

/// What the list of chats shows for one chat.
#[derive(Clone, Default)]
pub(crate) struct ChatState {
    pub last_activity_ms: u64,
    pub last_message: Option<Value>,
    /// The name that a connected app gives the chat.
    pub title: Option<String>,
    /// Whether the assistant hears what is said there.
    pub heard: bool,
    in_scheduled_turn: bool,
    /// Each thing the assistant said: the number, and whether a schedule made it speak.
    spoken: Vec<(u64, bool)>,
}

impl ChatState {
    /// A chat of a connected app of which only old messages are known.
    pub fn of_archive(last: &Archived) -> Option<Self> {
        let said = last.message()?;
        let from = if said.from_me {
            "person".to_owned()
        } else {
            (said.assistant.clone().or_else(|| said.from.clone())).unwrap_or_default()
        };
        Some(Self {
            last_activity_ms: last.at_ms,
            last_message: (!said.text.is_empty())
                .then(|| json!({ "text": crate::routes::sessions::plain_line(&said.text), "from": from, "timestamp_ms": last.at_ms })),
            title: said.chat,
            ..Self::default()
        })
    }

    fn since_read(&self, meta: &SessionsMeta, place: &str, scheduled: bool) -> usize {
        let read = meta.read_event_id(place);
        self.spoken
            .iter()
            .filter(|(id, by_schedule)| *id > read && *by_schedule == scheduled)
            .count()
    }

    pub fn unread(&self, meta: &SessionsMeta, place: &str) -> usize {
        self.since_read(meta, place, false)
    }

    pub fn has_promise_alert(&self, meta: &SessionsMeta, place: &str) -> bool {
        self.since_read(meta, place, true) > 0
    }
}

#[derive(Default)]
struct SoulChats {
    /// The last event that is counted in.
    seq: u64,
    places: BTreeMap<String, ChatState>,
}

/// The chats of every assistant, kept up to date from what is new in their logs.
#[derive(Default)]
pub(crate) struct ChatIndex {
    /// The erasures that were done when the logs were read.
    forgets: u64,
    souls: BTreeMap<String, SoulChats>,
}

impl ChatIndex {
    pub fn drop_soul(&mut self, soul_id: &str) {
        self.souls.remove(soul_id);
    }

    /// The chats of `soul_id` by place.
    pub async fn chats(
        &mut self,
        owner: &GatewayOwner,
        soul_id: &str,
    ) -> BTreeMap<String, ChatState> {
        let forgets = owner.handle().forgets();
        if self.forgets != forgets {
            self.forgets = forgets;
            self.souls.clear();
        }
        let person = owner.owner_actor().as_str();
        let known = self.souls.entry(soul_id.to_owned()).or_default();
        while let Ok(new) = owner
            .events_since_seq(known.seq, INDEX_EVENTS, Some(soul_id))
            .await
        {
            let events = new["events"].as_array().map_or(&[][..], Vec::as_slice);
            for event in events {
                note(&mut known.places, event, soul_id, person);
                known.seq = known.seq.max(event["seq"].as_u64().unwrap_or(0));
            }
            if events.len() < INDEX_EVENTS {
                break;
            }
        }
        known.places.clone()
    }
}

/// Counts one event into the state of its chat.
fn note(places: &mut BTreeMap<String, ChatState>, ev: &Value, soul_id: &str, person: &str) {
    let place = event_place(ev);
    if place.is_empty() || is_internal_place(&place) {
        return;
    }
    let kind = event_kind(ev);
    let percept_actor = (kind == "percept")
        .then(|| asker(ev, &place, person).map_or_else(|| event_actor(ev), ToOwned::to_owned));
    if percept_actor.as_deref() == Some("director") {
        return;
    }
    let ts = event_timestamp_ms(ev);
    let chat = places.entry(place.clone()).or_default();
    chat.last_activity_ms = chat.last_activity_ms.max(ts);
    chat.heard = chat.heard || event_audience(ev).iter().any(|actor| actor == soul_id);
    let (from, text) = match kind.as_str() {
        "percept" => {
            let actor = percept_actor.unwrap_or_default();
            let txt = ev.get("payload").map_or_else(String::new, value_text);
            chat.in_scheduled_turn = monoharness_gateway::fired_schedule(&txt).is_some();
            if chat.in_scheduled_turn {
                return;
            }
            let by_person = actor.is_empty() || actor == person;
            if let Some(title) = crate::sse::app_message(ev, &place).and_then(|said| said.chat) {
                chat.title = Some(title);
            }
            let from = if by_person {
                "person".to_owned()
            } else {
                actor
            };
            (from, user_message(ev, &place).0)
        }
        "action"
            if detail_field(ev, "capability_id").and_then(Value::as_str) == Some("chat.speak") =>
        {
            let scheduled = chat.in_scheduled_turn;
            chat.spoken.push((event_id_value(ev), scheduled));
            (soul_id.to_owned(), crate::sse::action_text(ev))
        }
        _ => return,
    };
    let plain = crate::routes::sessions::plain_line(&text);
    if !plain.is_empty() {
        chat.last_message = Some(json!({ "text": plain, "from": from, "timestamp_ms": ts }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_schedule_said_rings_and_what_was_answered_counts_as_unread() {
        let said = |id: u64, text: &str| {
            json!({ "id": id, "place": "web:soul", "kind": "action", "payload": text,
                "detail": { "detail_kind": "action", "capability_id": "chat.speak" } })
        };
        let asked = |id: u64, text: &str| json!({ "id": id, "place": "web:soul", "kind": "percept", "payload": text });
        let mut places = BTreeMap::new();
        for event in [
            asked(1, "hi"),
            said(2, "normal reply"),
            asked(3, "[Scheduled: Morning brief] run"),
        ] {
            note(&mut places, &event, "soul", "person");
        }
        let last = places["web:soul"].last_message.clone().unwrap();
        assert_eq!(
            last["text"], "normal reply",
            "the schedule itself is no message"
        );
        let reply = said(4, "scheduled reply");
        note(&mut places, &reply, "soul", "person");
        let chat = &places["web:soul"];
        assert_eq!(
            chat.last_message.as_ref().unwrap()["text"],
            "scheduled reply"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut meta = SessionsMeta::open(dir.path());
        meta.mark_read_event("web:soul", 1);
        assert_eq!(chat.unread(&meta, "web:soul"), 1);
        assert!(chat.has_promise_alert(&meta, "web:soul"));
        meta.mark_read_event("web:soul", 4);
        assert_eq!(chat.unread(&meta, "web:soul"), 0);
        assert!(!chat.has_promise_alert(&meta, "web:soul"));
    }

    #[test]
    fn director_wake_percept_never_becomes_sidebar_preview() {
        let mut places = BTreeMap::new();
        let owner_msg = json!({
            "id": 1,
            "place": "web:ch-1",
            "kind": "percept",
            "actor": "per_owner",
            "payload": "Berapa harga tiket?",
            "timestamp_ms": 100
        });
        let wake = json!({
            "id": 2,
            "place": "web:ch-1",
            "kind": "percept",
            "actor": "director",
            "origin_actor": "per_owner",
            "payload": "Please respond to the latest message from the person above.",
            "timestamp_ms": 200
        });
        note(&mut places, &owner_msg, "soul", "per_owner");
        note(&mut places, &wake, "soul", "per_owner");
        let chat = places.get("web:ch-1").expect("chat");
        assert_eq!(
            chat.last_message.as_ref().and_then(|m| m["text"].as_str()),
            Some("Berapa harga tiket?")
        );
        assert_eq!(chat.last_activity_ms, 100);
    }
}
