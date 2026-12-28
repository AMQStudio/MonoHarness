//! `chats.read`: what people wrote in the chats of connected apps, for the owner.
use super::harness_change::may_look_in_chats;
use super::*;

use monoharness_core::{EventKind, EventRecord, LogSeq};

/// How far back a request looks without a time, and how much of the log one request reads.
const LOOK_BACK: u64 = 4_000;
const MOST: usize = 200;

/// What a connected app says about one message of a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMessage {
    /// The group's name, or the name of the person in a private chat.
    pub chat: Option<String>,
    pub is_group: bool,
    pub from: Option<String>,
    /// The phone number of who wrote it, as the app gives it: "+62812…".
    pub phone: Option<String>,
    /// The owner wrote it in that app.
    pub from_me: bool,
    /// The name of the assistant that wrote it, when it had the app before another one.
    pub assistant: Option<String>,
    /// Its words. Something without words has a sign and what is known about it; a reaction, an
    /// edit or a deletion has none.
    pub text: String,
}

impl AppMessage {
    /// Reads the payload of a message at `place`. `None` for a chat of the web app.
    #[must_use]
    pub fn read(place: &str, payload: &[u8]) -> Option<Self> {
        if !is_connected_app(place) {
            return None;
        }
        let more: Value = serde_json::from_slice(payload).unwrap_or_default();
        let name = |key: &str| more[key].as_str().map(ToOwned::to_owned);
        let text = words_of(&more, payload);
        let from = name("sender_name");
        // Only a private chat has the name of who writes.
        let from_me = more["from_me"].as_bool() == Some(true);
        let private = !from_me && !matches!(more["chat_kind"].as_str(), Some("group" | "channel"));
        Some(Self {
            chat: name("chat_title").or_else(|| from.clone().filter(|_| private)),
            is_group: more["chat_kind"].as_str() == Some("group"),
            from,
            phone: name("sender_phone").filter(|_| !from_me),
            from_me: from_me && more["assistant"].is_null(),
            assistant: more["assistant"]["name"].as_str().map(ToOwned::to_owned),
            text: text.trim().to_owned(),
        })
    }
}

fn words_of(message: &Value, payload: &[u8]) -> String {
    use monoharness_protocol::app_words::{words_of_change, words_of_thing};
    // One that only says that the chat is there, or an internal catch-up prompt, has no chat words.
    if message["type"] == "chat"
        || message["catchup"].as_bool() == Some(true)
        || words_of_change(message, None).is_some()
    {
        return String::new();
    }
    words_of_thing(message).unwrap_or_else(|| crate::runtime::extract_plain_message_text(payload))
}

/// Whom a message answers, and which words: "you" is the assistant itself.
pub(super) fn quote_of(payload: &[u8]) -> Option<(String, String)> {
    let message: Value = serde_json::from_slice(payload).ok()?;
    let quoted = message["quoted_text"].as_str()?.trim();
    let from = &message["quoted_from"];
    let whom = if from["me"].as_bool() == Some(true) {
        "you"
    } else {
        from["name"].as_str().unwrap_or("somebody")
    };
    (!quoted.is_empty()).then(|| (whom.to_owned(), quoted.to_owned()))
}

/// One message of a person in a connected app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Heard {
    pub place: String,
    /// The group's name, or the name of the person in a private chat.
    pub chat: Option<String>,
    pub from: String,
    /// The phone number of a person.
    pub phone: Option<String>,
    pub text: String,
    /// Whom it answers, and which words of theirs.
    pub quote: Option<(String, String)>,
    pub at_ms: u64,
    /// What was sent with it, as `workspace.read` opens it.
    pub files: Vec<String>,
}

impl Heard {
    fn of(event: &EventRecord) -> Option<Self> {
        if event.kind != EventKind::Percept {
            return None;
        }
        let place = event.place.as_str();
        let said = AppMessage::read(place, event.payload.as_bytes())?;
        let mut heard = Self::new(place, said, event.timestamp_ms.as_millis())?;
        heard.quote = quote_of(event.payload.as_bytes());
        heard.files = (event.attachments.iter())
            .map(|file| file.handle_id.clone())
            .collect();
        Some(heard)
    }

    /// One that the assistant itself wrote there.
    fn own(event: &EventRecord) -> Option<Self> {
        let Some(monoharness_core::EventDetail::Action { capability_id, .. }) = &event.detail
        else {
            return None;
        };
        let place = event.place.as_str();
        if capability_id.as_str() != "chat.speak" || !is_connected_app(place) {
            return None;
        }
        Some(Self {
            chat: None,
            place: place.to_owned(),
            from: "you, sent".to_owned(),
            phone: None,
            text: crate::runtime::extract_plain_message_text(event.payload.as_bytes()),
            quote: None,
            at_ms: event.timestamp_ms.as_millis(),
            files: Vec::new(),
        })
    }

    /// One from before the app was connected.
    fn old(message: &crate::app_archive::Archived) -> Option<Self> {
        Self::new(&message.place, message.message()?, message.at_ms)
    }

    /// Like [`Self::old`], and what was sent with it can be opened.
    fn old_with_files(
        owner: &GatewayOwner,
        message: &crate::app_archive::Archived,
    ) -> Option<Self> {
        let mut heard = Self::old(message)?;
        (heard.files).extend(owner.handle().router().name_old_file(message));
        Some(heard)
    }

    fn new(place: &str, said: AppMessage, at_ms: u64) -> Option<Self> {
        if said.text.is_empty() {
            return None;
        }
        let from = if said.from_me {
            "the owner".to_owned()
        } else if let Some(name) = said.assistant {
            format!("{name}, the assistant here before")
        } else {
            said.from.unwrap_or_default()
        };
        Some(Self {
            chat: said.chat,
            place: place.to_owned(),
            from,
            phone: said.phone,
            text: said.text,
            quote: None,
            at_ms,
            files: Vec::new(),
        })
    }

    /// Whether `chat` names this message's chat: its id, a beginning with `*`, or a part of its name.
    pub fn is_in(&self, chat: &str) -> bool {
        if let Some(start) = chat.strip_suffix('*') {
            return self.place.starts_with(start);
        }
        (chat.len() >= 5 && self.place.contains(chat))
            || self
                .chat
                .as_ref()
                .is_some_and(|name| name.to_lowercase().contains(&chat.to_lowercase()))
    }
}

/// Chats of the web app, tasks and the gateway's own records are not a connected app.
#[must_use]
pub fn is_connected_app(place: &str) -> bool {
    let app = place.split_once(':').map_or("", |(app, _)| app);
    !matches!(
        app,
        "" | "web"
            | "core"
            | "task"
            | "internal"
            | "gateway"
            | "sys"
            | "system"
            | "concierge"
            | "cli"
            | "tui"
    ) && !place.ends_with(":system")
}

/// The groups of connected apps that have the id or the full name `named`.
async fn groups_named(
    owner: &GatewayOwner,
    named: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
    let named = named.trim();
    let mut found = std::collections::BTreeSet::new();
    let mut look = |place: &str, said: Option<AppMessage>| {
        let title = said.filter(|said| said.is_group).and_then(|said| said.chat);
        let is_meant =
            |title: String| place == named || title.trim().to_lowercase() == named.to_lowercase();
        if title.is_some_and(is_meant) {
            found.insert(place.to_owned());
        }
    };
    for soul in whose_chats(owner, crate::souls::DEFAULT_SOUL_ID) {
        let last = owner.handle().last_seq_for_soul(Some(&soul)).await;
        let from = last.unwrap_or(0).saturating_sub(LOOK_BACK);
        let (_, events) = (events_after(owner, &soul, from).await).map_err(|e| e.to_string())?;
        for event in events.iter().filter(|e| e.kind == EventKind::Percept) {
            let place = event.place.as_str();
            look(place, AppMessage::read(place, event.payload.as_bytes()));
        }
        let old = owner.handle().router().archive();
        for (last, _) in old.map(|archive| archive.chats(&soul)).unwrap_or_default() {
            look(&last.place, last.message());
        }
    }
    if found.contains(named) {
        found.retain(|place| place == named);
    }
    Ok(found)
}

/// The one group that `named` means. Anybody can give a group any name, so a name that two groups
/// have means none of them.
pub(crate) async fn group_named(owner: &GatewayOwner, named: &str) -> Result<String, String> {
    let mut found = groups_named(owner, named).await?;
    match (found.pop_first(), found.is_empty()) {
        (Some(place), true) => Ok(place),
        (Some(_), false) => Err(format!(
            "several groups are called {named}: give the id of the right one from chats.read"
        )),
        (None, _) => Err(format!(
            "no group {named} is known yet: chats.read shows the groups, by their exact names"
        )),
    }
}

/// Entries of `valve.always_answer` or `valve.guest_in` that name a group keep the id of the group that has the name
/// now: "Board" becomes "Board (wa:group:1)". The names of people stay as they are.
pub(crate) async fn with_group_ids(
    owner: &GatewayOwner,
    entries: &mut [Value],
) -> Result<(), String> {
    for entry in entries {
        let Some(name) = entry.as_str().map(str::trim) else {
            continue;
        };
        if name.contains(':') || groups_named(owner, name).await?.is_empty() {
            continue;
        }
        *entry = json!(format!("{name} ({})", group_named(owner, name).await?));
    }
    Ok(())
}

/// The assistants whose chats `asker` may read: its own, and for the main assistant, which looks
/// after the others, those of all.
pub(super) fn whose_chats(owner: &GatewayOwner, asker: &str) -> Vec<String> {
    let mut souls = vec![asker.to_owned()];
    if asker == crate::souls::DEFAULT_SOUL_ID {
        souls.extend(owner.soul_ids().into_iter().filter(|soul| soul != asker));
    }
    souls
}

/// Messages of people after `seq`, oldest first, and the last place in the log that was read.
pub(super) async fn heard_after(
    owner: &GatewayOwner,
    soul_id: &str,
    seq: u64,
) -> Result<(u64, Vec<Heard>), crate::runtime::GatewayError> {
    let (read, events) = events_after(owner, soul_id, seq).await?;
    Ok((read, events.iter().filter_map(Heard::of).collect()))
}

async fn events_after(
    owner: &GatewayOwner,
    soul_id: &str,
    seq: u64,
) -> Result<(u64, Vec<EventRecord>), crate::runtime::GatewayError> {
    let (last, events) = owner
        .handle()
        .read_events_after_seq(Some(soul_id), Some(LogSeq::new(seq)), LOOK_BACK as usize)
        .await?;
    Ok((events.last().map_or(last, |e| e.seq.as_u64()), events))
}

/// Refuses instructions that drop what the one who writes them never saw: the owner may have taught
/// it to the assistant `soul_id` in another chat.
pub(super) async fn taught_elsewhere(
    owner: &GatewayOwner,
    prov: Option<&crate::waist2::ActionProvenance>,
    soul_id: &str,
    old: &str,
    new: &str,
) -> Option<ConciergeOutcome> {
    // An assistant always sees its own instructions.
    let caller = prov.filter(|caller| caller.soul_id != soul_id)?;
    let kept = letters(new);
    let mut dropped: Vec<&str> = (old.lines().map(str::trim))
        .filter(|line| !kept.contains(&letters(line)))
        .collect();
    if dropped.is_empty() {
        return None;
    }
    let last = (owner.handle().last_seq_for_soul(Some(&caller.soul_id))).await;
    let from = last.unwrap_or(0).saturating_sub(LOOK_BACK);
    let (_, events) = events_after(owner, &caller.soul_id, from).await.ok()?;
    for event in events.iter().filter(|e| e.place.as_str() == caller.place) {
        let seen = letters(&String::from_utf8_lossy(event.payload.as_bytes()));
        dropped.retain(|line| !seen.contains(&letters(line)));
    }
    (!dropped.is_empty()).then(|| {
        refuse(
            "TAUGHT_ELSEWHERE",
            json!({
                "code": "TAUGHT_ELSEWHERE",
                "lines": dropped,
                "message": "Nothing was changed. The instructions hold these lines, which you had not seen: the owner may have said them in another chat. Send the change again now with these lines in it, unless the owner asked to drop them.",
            }),
        )
    })
}

/// `text` without what JSON or a model writes in another way.
fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// What people and the assistant itself wrote, each with the name of its chat where one is known.
pub(super) fn both_sides(events: &[EventRecord]) -> Vec<Heard> {
    let mut names = std::collections::BTreeMap::new();
    let mut said: Vec<Heard> = events
        .iter()
        .filter_map(|event| Heard::of(event).or_else(|| Heard::own(event)))
        .collect();
    for m in &said {
        if let Some(name) = &m.chat {
            names.insert(m.place.clone(), name.clone());
        }
    }
    for m in &mut said {
        m.chat = m.chat.take().or_else(|| names.get(&m.place).cloned());
    }
    said
}

/// Oldest first. A message heard here is also in the archive when its app came from another
/// assistant.
fn once_each(heard: &mut Vec<Heard>) {
    heard.sort_by(|a, b| (a.at_ms, &a.place, &a.text).cmp(&(b.at_ms, &b.place, &b.text)));
    heard.dedup_by(|a, b| (a.at_ms, &a.place, &a.text) == (b.at_ms, &b.place, &b.text));
}

/// One message as `chats.read` shows it. What was sent with it stands under the name that the tools
/// for files know.
fn as_read(m: &Heard, at: String) -> Value {
    let mut said = json!({ "id": m.place, "chat": m.chat, "from": m.from, "phone": m.phone, "at": at, "text": m.text });
    if !m.files.is_empty() {
        let named = m.files.iter().map(|name| json!({ "blob_ref": name }));
        said["files"] = named.collect();
    }
    said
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
    if let Err(why) = may_look_in_chats(owner, super::CAP_CHATS_READ, prov) {
        return refuse("FORBIDDEN", json!({ "code": "FORBIDDEN", "message": why }));
    }
    let asker = prov.map_or(crate::souls::DEFAULT_SOUL_ID, |p| p.soul_id.as_str());
    let hours = args.get("hours").and_then(Value::as_u64);
    let now = owner.handle().clock().now().as_millis();
    let since = hours.map_or(0, |h| now.saturating_sub(h.saturating_mul(3_600_000)));
    let askers = whose_chats(owner, asker);
    let mut heard = Vec::new();
    for soul in &askers {
        let last = owner.handle().last_seq_for_soul(Some(soul)).await;
        let from = last.unwrap_or(0).saturating_sub(LOOK_BACK);
        match events_after(owner, soul, from).await {
            Ok((_, events)) => heard.extend(both_sides(&events)),
            Err(e) => return failed("STORE_ERROR", e.to_string()),
        }
    }
    heard.sort_by_key(|m| m.at_ms);
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50);
    let limit = usize::try_from(limit).unwrap_or(MOST).clamp(1, MOST);
    let archive = owner.handle().router().archive();
    let chats_of = |a: &std::sync::Arc<crate::app_archive::AppArchive>| {
        let mut chats: Vec<_> = askers.iter().flat_map(|soul| a.chats(soul)).collect();
        // What belongs to nobody is found for everybody.
        chats.sort_by_key(|(last, _)| last.id);
        chats.dedup_by_key(|(last, _)| last.id);
        chats
    };
    let old_chats = archive.as_ref().map_or_else(Vec::new, chats_of);
    let words = words_to_find(&args);
    let words = words.as_deref();
    // A list of all chats for a chat named by another key would look like an answer.
    let chat =
        (["chat", "chat_id", "id", "place"].iter()).find_map(|key| req_non_empty_str(&args, key));
    if let Some(words) = words {
        let words = crate::app_archive::beginnings(words);
        heard.retain(|m| {
            let text = m.text.to_lowercase();
            words.iter().any(|word| text.contains(word))
        });
    }
    if let Some(archive) = &archive {
        let mut old = Vec::new();
        if let Some(words) = words {
            old.extend(
                askers
                    .iter()
                    .flat_map(|soul| archive.search(soul, words, MOST)),
            );
        } else if let Some(chat) = chat {
            let named = old_chats.iter().filter_map(|(last, _)| Heard::old(last));
            for place in named.filter(|last| last.is_in(chat)).map(|last| last.place) {
                for soul in &askers {
                    old.extend(archive.before(
                        soul,
                        &place,
                        crate::app_archive::Before::END,
                        limit,
                    ));
                }
            }
        }
        old.sort_by_key(|m| m.id);
        old.dedup_by_key(|m| m.id);
        heard.extend((old.iter()).filter_map(|old| Heard::old_with_files(owner, old)));
        once_each(&mut heard);
    }
    let heard = heard.into_iter().filter(|m| m.at_ms >= since);
    let zone = owner.time_zone_of(asker);
    let at = |ms: u64| {
        monoharness_reason::format_when(monoharness_protocol::Time::from_millis(ms), Some(&zone))
    };
    if words.is_some() || chat.is_some() {
        let found: Vec<Heard> = heard
            .filter(|m| chat.is_none_or(|chat| m.is_in(chat)))
            .collect();
        let shown = &found[found.len().saturating_sub(limit)..];
        if shown.is_empty() {
            return done(json!({
                "messages": [],
                "hint": "nothing found; people spell words in many ways, so try other words, or read the chat without words",
            }));
        }
        // What is read here can change before the asker speaks of it.
        let mut writing = Vec::new();
        for soul in &askers {
            writing.extend(owner.turns_open_of(soul).await.unwrap_or_default());
        }
        let writing = (shown
            .iter()
            .map(|m| (&m.place, m.chat.as_ref().unwrap_or(&m.from))))
        .filter(|(place, _)| writing.iter().any(|turn| turn.place == **place))
        .map(|(_, name)| name)
        .collect::<std::collections::BTreeSet<_>>();
        let mut read = json!({
            "messages": shown.iter().map(|m| as_read(m, at(m.at_ms))).collect::<Vec<_>>(),
            "older_left_out": found.len() - shown.len(),
        });
        if !writing.is_empty() {
            read["being_answered_now"] = json!(writing);
            read["hint"] = json!(
                "you are writing an answer in these chats at this moment, so it may arrive any second: read them again before you say that somebody was not answered"
            );
        }
        return done(read);
    }
    #[derive(Default)]
    struct Chat {
        name: Option<String>,
        phone: Option<String>,
        messages: u64,
        last: u64,
    }
    let mut chats: std::collections::BTreeMap<String, Chat> = std::collections::BTreeMap::new();
    let old = (old_chats.iter()).filter_map(|(last, count)| Some((Heard::old(last)?, *count)));
    let old = old.filter(|(m, _)| m.at_ms >= since).collect::<Vec<_>>();
    for (m, count) in old.into_iter().chain(heard.map(|m| (m, 1))) {
        let chat = chats.entry(m.place).or_default();
        // A private chat has the name of its person.
        let private = m.chat.as_ref() == Some(&m.from);
        chat.phone = m.phone.filter(|_| private).or(chat.phone.take());
        chat.name = m.chat.or(chat.name.take());
        chat.messages += count;
        chat.last = m.at_ms;
    }
    // A group where nobody wrote since the app was connected is there all the same.
    for (last, _) in old_chats.iter().filter(|_| since == 0) {
        if let Some(said) = last.message().filter(|said| said.text.is_empty())
            && let Some(name) = said.chat
        {
            let chat = chats.entry(last.place.clone()).or_default();
            chat.name.get_or_insert(name);
        }
    }
    // Where only the owner wrote, the address book of the app knows the person.
    if let Some(archive) = owner.handle().router().archive() {
        for (place, chat) in chats.iter_mut().filter(|(_, chat)| chat.name.is_none()) {
            chat.name = askers.iter().find_map(|soul| archive.title(soul, place));
        }
    }
    let mut chats: Vec<_> = chats.into_iter().collect();
    chats.sort_by_key(|(_, chat)| std::cmp::Reverse(chat.last));
    let more = chats.len().saturating_sub(MOST);
    chats.truncate(MOST);
    done(json!({
        "chats": chats.iter().map(|(id, c)| json!({ "id": id, "name": c.name, "phone": c.phone, "messages": c.messages, "last": (c.last > 0).then(|| at(c.last)) })).collect::<Vec<_>>(),
        "more_chats": more,
    }))
}

/// How long one message to the owner may be.
const TOLD_CHARS: usize = 350;
/// How many times one chat can write to the owner within an hour.
const TOLD_PER_HOUR: usize = 12;

/// Puts what somebody wants from the owner into the owner's chat with the assistant.
pub(super) async fn handle_owner_tell(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
) -> ConciergeOutcome {
    static TOLD: std::sync::Mutex<std::collections::BTreeMap<String, Vec<u64>>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    let args = match parse_concierge_args(payload) {
        Ok(args) => args,
        Err(refusal) => return refusal,
    };
    let Some(what) = req_non_empty_str(&args, "what") else {
        return invalid_params("owner.tell requires 'what'");
    };
    let Some(prov) = prov else {
        return refuse(
            "FORBIDDEN",
            json!({ "code": "FORBIDDEN", "message": "owner.tell works in a chat with somebody" }),
        );
    };
    // The owner reads it like a message; a report with everything belongs in a file or the chat.
    if what.chars().count() > TOLD_CHARS || what.contains(&prov.place) {
        return refuse(
            "TOO_LONG",
            json!({ "code": "TOO_LONG", "message": format!("nothing was sent. Say it again as you would tell the owner in passing: at most {TOLD_CHARS} characters, only what is new and what you need from the owner, no ids; the owner can open that chat") }),
        );
    }
    let now = owner.handle().clock().now().as_millis();
    {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        told.retain(|_, times| {
            times.retain(|at| now.saturating_sub(*at) < 3_600_000);
            !times.is_empty()
        });
        let times = told.entry(prov.place.clone()).or_default();
        if times.len() >= TOLD_PER_HOUR {
            return refuse(
                "TOLD_ENOUGH",
                json!({ "code": "TOLD_ENOUGH", "message": "the owner got many messages from this chat already; collect what is new for later" }),
            );
        }
        times.push(now);
    }
    let from = name_of_chat(owner, &prov.soul_id, &prov.place).await;
    let first = crate::runtime::SeedSessionMessage {
        role: "assistant".to_owned(),
        text: format!("**{from}**\n\n{what}"),
        timestamp_ms: now,
        untrusted: true,
        source: Some(prov.place.clone()),
    };
    match owner
        .session_seed_messages(&prov.soul_id, &format!("web:{}", prov.soul_id), vec![first])
        .await
    {
        Ok(_) => {
            // The owner has it already, so one that could not be kept is no reason to say it again.
            if let Err(why) = super::records::keep_told(owner, prov, what).await {
                owner.runlog().warn(
                    "memory",
                    &format!("what the owner was told was not kept: {why}"),
                );
            }
            done(json!({
                "ok": true,
                "told": true,
                "next": "Whoever asked still waits. Unless you answered them already, do it now in this chat: what you know from your instructions, and that you passed the rest on.",
            }))
        }
        Err(e) => failed("STORE_ERROR", e.message),
    }
}

/// The name and the phone number of who wrote what the turn of `prov` answers. In a group that is
/// one of its members.
pub(super) async fn who_wrote(
    owner: &GatewayOwner,
    soul_id: &str,
    place: &str,
    prov: Option<&crate::waist2::ActionProvenance>,
) -> (String, Option<String>) {
    let chat = name_of_chat(owner, soul_id, place).await;
    let Some(prov) = prov else {
        return (chat, None);
    };
    let last = owner
        .handle()
        .place_tail_for_soul(
            Some(soul_id),
            monoharness_protocol::PlaceId::new(place),
            &[EventKind::Percept],
            None,
            20,
        )
        .await
        .unwrap_or_default();
    let theirs = (last.iter().rev())
        .filter(|event| event.origin_actor.actor_id() == &prov.origin_actor)
        .find_map(Heard::of);
    match theirs {
        Some(said) if said.chat.as_deref() != Some(said.from.as_str()) => {
            (format!("{} ({chat})", said.from), said.phone)
        }
        said => (chat, said.and_then(|said| said.phone)),
    }
}

/// The name of a chat of a connected app: the owner's own for that person, or the one its last message gave.
async fn name_of_chat(owner: &GatewayOwner, soul_id: &str, place: &str) -> String {
    if let Some(name) = owner.name_of_person_at(place) {
        return name;
    }
    if let Some(channel) = owner.channel_by_place(place) {
        let names = channel.members.iter().map(|id| owner.soul_display_name(id));
        return match channel.pair {
            true => names.collect::<Vec<_>>().join(" · "),
            false => channel.title,
        };
    }
    let last = owner
        .handle()
        .place_tail_for_soul(
            Some(soul_id),
            monoharness_protocol::PlaceId::new(place),
            &[EventKind::Percept],
            None,
            5,
        )
        .await
        .unwrap_or_default();
    let named = last.iter().rev().find_map(|event| Heard::of(event)?.chat);
    named.unwrap_or_else(|| place.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_has_the_number_of_its_person_but_never_of_the_owner() {
        let read = |from_me: bool| {
            let said = json!({ "text": "Halo", "sender_name": "Bu Ratna", "sender_phone": "+6285700010001", "from_me": from_me });
            AppMessage::read("wa:dm:1", said.to_string().as_bytes())
                .expect("message")
                .phone
        };
        assert_eq!(read(false).as_deref(), Some("+6285700010001"));
        assert_eq!(read(true), None);
    }

    #[test]
    fn a_chat_is_known_by_its_id_a_beginning_or_a_part_of_its_name() {
        let heard = Heard {
            place: "wa:group:1@g.us".into(),
            chat: Some("Kelas Statistik B".into()),
            from: "Bu Dosen".into(),
            phone: None,
            text: "Tugas".into(),
            quote: None,
            at_ms: 1,
            files: Vec::new(),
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

    /// An assistant that only reads a chat has no other way to open what was sent there.
    #[test]
    fn a_file_sent_in_a_chat_can_be_opened() {
        use monoharness_protocol::{ActorId, AttachmentHandle, Audience, ModalitySlot, Time};
        let said = r#"{"type":"media","kind":"document","chat_kind":"group","chat_title":"Basis Data","sender_name":"Pak Ridho","filename":"Tugas 2.pdf"}"#;
        let mut event = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(1),
            ActorId::new("guest_1"),
            monoharness_protocol::PlaceId::new("wa:group:1@g.us"),
            Audience::new([ActorId::new("guest_1")]),
            monoharness_protocol::OriginActor::new(ActorId::new("guest_1")),
            monoharness_protocol::Taint::Untrusted,
            monoharness_core::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload(said.as_bytes().to_vec()),
            Vec::new(),
            None,
        );
        event.attachments = vec![AttachmentHandle {
            handle_id: "att_1".into(),
            modality_slot: ModalitySlot::SensorBlob,
            byte_len: 9,
            expires_at_ms: Time::from_millis(2),
            embed_model_ver: String::new(),
            filename: Some("Tugas 2.pdf".into()),
        }];
        let read = as_read(&Heard::of(&event).expect("message"), "today".into());
        assert_eq!(read["files"], json!([{ "blob_ref": "att_1" }]));
        assert_eq!(read["text"], "📄 Tugas 2.pdf");
        event.attachments.clear();
        let read = as_read(&Heard::of(&event).expect("message"), "today".into());
        assert!(read.get("files").is_none(), "{read}");
    }

    #[test]
    fn a_message_heard_and_archived_is_shown_once() {
        let at = |at_ms: u64, text: &str| Heard {
            place: "wa:group:1@g.us".into(),
            chat: None,
            from: "Wati".into(),
            phone: None,
            text: text.into(),
            quote: None,
            at_ms,
            files: Vec::new(),
        };
        let mut heard = vec![
            at(5, "Kapan?"),
            at(5, "Halo"),
            at(9, "Kapan?"),
            at(5, "Kapan?"),
        ];
        once_each(&mut heard);
        assert_eq!(heard, [at(5, "Halo"), at(5, "Kapan?"), at(9, "Kapan?")]);
    }

    #[test]
    fn a_chat_shows_what_the_assistant_answered() {
        use monoharness_protocol::{ActorId, Audience, CapabilityId, PlaceId, Taint, Time};
        let event = |kind, words: &str, detail| {
            EventRecord::new_root(
                kind,
                Time::from_millis(1),
                ActorId::new("guest_1"),
                PlaceId::new("wa:dm:628"),
                Audience::new([ActorId::new("guest_1")]),
                monoharness_protocol::OriginActor::new(ActorId::new("guest_1")),
                Taint::Untrusted,
                monoharness_core::NumericFeatures::default(),
                monoharness_protocol::OpaquePayload(words.as_bytes().to_vec()),
                Vec::new(),
                detail,
            )
        };
        let asked = r#"{"type":"text","sender_name":"Bu Ratna","text":"jam 10 bisa?"}"#;
        let answer = monoharness_core::EventDetail::Action {
            action_id: monoharness_protocol::ActionId::new("a"),
            capability_id: CapabilityId::new("chat.speak"),
            h_act: None,
            correlation_id: None,
        };
        let both = both_sides(&[
            event(EventKind::Percept, asked, None),
            event(EventKind::Action, "bisa bu", Some(answer)),
        ]);
        let lines: Vec<_> = both
            .iter()
            .map(|m| (m.chat.as_deref(), m.from.as_str(), m.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (Some("Bu Ratna"), "Bu Ratna", "jam 10 bisa?"),
                (Some("Bu Ratna"), "you, sent", "bisa bu")
            ]
        );
    }
}
