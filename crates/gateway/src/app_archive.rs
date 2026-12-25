//! What was written in connected apps before they were connected. It stays out of the
//! conversation log, so no assistant carries it along; an assistant finds it by searching, and
//! the page shows it above the first message of a chat.

use std::path::Path;
use std::sync::Mutex;

use monoharness_protocol::{Percept, Time};
use rusqlite::{Connection, OptionalExtension as _, Row, params};

use crate::concierge::chats::AppMessage;
use crate::sync_util::UnpoisonedMutexExt as _;

/// The archive of every connected app, `app_archive.db` in the data folder.
#[derive(Debug)]
pub struct AppArchive {
    db: Mutex<Connection>,
}

/// One archived message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
    pub id: i64,
    /// The assistant whose app received it; empty for the main one.
    pub soul: String,
    pub place: String,
    pub at_ms: u64,
    pub payload: String,
}

impl Archived {
    /// Whether `soul` wrote it itself, so that its own log has it.
    #[must_use]
    pub fn is_said_by(&self, soul: &str) -> bool {
        serde_json::from_str::<serde_json::Value>(&self.payload)
            .is_ok_and(|said| said["assistant"]["id"].as_str() == Some(soul))
    }

    #[must_use]
    pub fn message(&self) -> Option<AppMessage> {
        AppMessage::read(&self.place, self.payload.as_bytes())
    }
}

/// Somebody who writes in a connected app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// It is the account that is linked.
    pub me: bool,
    /// The name is from the address book of the owner.
    pub in_book: bool,
}

/// What an assistant wrote in connected apps and that arrived there: place, message and time. Kept
/// for the assistant that takes the app over.
#[must_use]
pub(crate) fn answers_of(
    log: &[monoharness_core::EventRecord],
    soul: &str,
    name: &str,
) -> Vec<(String, String, Time)> {
    use monoharness_core::{EventDetail, EventKind};
    use monoharness_protocol::ReceiptOutcome;
    let arrived: std::collections::BTreeSet<_> = (log.iter())
        .filter_map(|event| match &event.detail {
            Some(EventDetail::Receipt {
                outcome: ReceiptOutcome::Done,
                action_id,
                ..
            }) => Some(action_id),
            _ => None,
        })
        .collect();
    let answers = log.iter().filter_map(|event| {
        let Some(EventDetail::Action {
            capability_id,
            action_id,
            ..
        }) = &event.detail
        else {
            return None;
        };
        let place = event.place.as_str();
        let is_answer = event.kind == EventKind::Action
            && capability_id.as_str() == "chat.speak"
            && crate::concierge::chats::is_connected_app(place)
            && arrived.contains(action_id);
        is_answer.then(|| {
            let said = serde_json::json!({
                "type": "text",
                "message_id": format!("said-{soul}-{}", event.seq.as_u64()),
                "from_me": true,
                "assistant": { "id": soul, "name": name },
                "text": crate::runtime::extract_plain_message_text(event.payload.as_bytes()),
            });
            (place.to_owned(), said.to_string(), event.timestamp_ms)
        })
    });
    answers.collect()
}

/// How the archive names `soul`: the main assistant, whose apps have no holder, is empty there.
fn holder_name(soul: &str) -> &str {
    if soul == crate::souls::DEFAULT_SOUL_ID {
        ""
    } else {
        soul
    }
}

/// The app that `place` belongs to: `wa` for `wa:dm:62…`.
fn app_of(place: &str) -> &str {
    place.split(':').next().unwrap_or_default()
}

const COLUMNS: &str = "m.id, m.soul, m.place, m.at_ms, m.payload";

impl AppArchive {
    /// Opens the archive, making it when there is none.
    ///
    /// # Errors
    /// When the file cannot be opened or written.
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS messages (
                 id INTEGER PRIMARY KEY,
                 soul TEXT NOT NULL,
                 place TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 at_ms INTEGER NOT NULL,
                 payload TEXT NOT NULL,
                 UNIQUE (soul, place, message_id)
             );
             CREATE INDEX IF NOT EXISTS by_time ON messages (place, at_ms);
             CREATE INDEX IF NOT EXISTS by_phone
                 ON messages (CASE WHEN json_valid(payload) THEN json_extract(payload, '$.sender_phone') END);
             CREATE TABLE IF NOT EXISTS people (
                 soul TEXT NOT NULL,
                 place TEXT NOT NULL,
                 name TEXT NOT NULL,
                 PRIMARY KEY (soul, place)
             );
             CREATE TABLE IF NOT EXISTS accounts (
                 soul TEXT NOT NULL,
                 app TEXT NOT NULL,
                 account TEXT NOT NULL,
                 name TEXT,
                 phone TEXT,
                 is_own INTEGER NOT NULL,
                 in_book INTEGER NOT NULL,
                 PRIMARY KEY (soul, app, account)
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(text, tokenize = 'unicode61');",
        )?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// Keeps a message; one that is there already stays as it is.
    ///
    /// # Errors
    /// When the archive cannot be written.
    pub fn keep(&self, soul: &str, percept: &Percept, written: Time) -> rusqlite::Result<()> {
        self.keep_message(
            soul,
            percept.place.as_str(),
            percept.payload.as_bytes(),
            written,
        )
    }

    /// Gives the chats of one app, whose ids begin with `prefix`, to another assistant.
    ///
    /// # Errors
    /// When the archive cannot be written.
    pub fn give(&self, from: &str, to: &str, prefix: &str) -> rusqlite::Result<usize> {
        let (from, to) = (holder_name(from), holder_name(to));
        let db = self.db.lock_unpoisoned("app archive");
        db.execute(
            "UPDATE OR REPLACE people SET soul = ?2
             WHERE soul = ?1 AND substr(place, 1, length(?3)) = ?3",
            [from, to, prefix],
        )?;
        db.execute(
            "UPDATE OR REPLACE accounts SET soul = ?2 WHERE soul = ?1 AND app = ?3",
            [from, to, app_of(prefix)],
        )?;
        db.execute(
            "UPDATE OR IGNORE messages SET soul = ?2
             WHERE soul = ?1 AND substr(place, 1, length(?3)) = ?3",
            [from, to, prefix],
        )
    }

    /// Keeps what was written at `place`, as its app told it.
    ///
    /// # Errors
    /// When the archive cannot be written.
    pub fn keep_message(
        &self,
        soul: &str,
        place: &str,
        payload: &[u8],
        written: Time,
    ) -> rusqlite::Result<()> {
        let soul = holder_name(soul);
        let payload = String::from_utf8_lossy(payload);
        let mut native: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
        if native["type"] == "person" {
            return self.know_person(soul, place, &native);
        }
        let members = (native["type"] == "chat").then(|| native["members"].take());
        if let Some(members) = members.as_ref().and_then(serde_json::Value::as_array) {
            self.know_members(soul, place, members)?;
        }
        let at = i64::try_from(written.as_millis()).unwrap_or(i64::MAX);
        // One that only says that the chat is there has no number, and is no message to show.
        let message_id = match native["message_id"].as_str() {
            _ if native["type"] == "chat" => String::new(),
            Some(id) => id.to_owned(),
            None => at.to_string(),
        };
        let mut db = self.db.lock_unpoisoned("app archive");
        let step = db.transaction()?;
        let added = step.execute(
            "INSERT OR IGNORE INTO messages (soul, place, message_id, at_ms, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![soul, place, message_id, at, payload],
        )?;
        if added == 1 {
            let said = AppMessage::read(place, payload.as_bytes());
            let text = said.map_or_else(String::new, |m| {
                [m.chat, m.from, Some(m.text)]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            step.execute(
                "INSERT INTO words (rowid, text) VALUES (?1, ?2)",
                params![step.last_insert_rowid(), text],
            )?;
        }
        step.commit()
    }

    /// Remembers who the members of a group are, for those that the address book does not have.
    fn know_members(
        &self,
        soul: &str,
        place: &str,
        members: &[serde_json::Value],
    ) -> rusqlite::Result<()> {
        let mut db = self.db.lock_unpoisoned("app archive");
        let step = db.transaction()?;
        for member in members {
            let accounts = member["accounts"].as_array().into_iter().flatten();
            for account in accounts.filter_map(serde_json::Value::as_str) {
                step.execute(
                    "INSERT INTO accounts (soul, app, account, name, phone, is_own, in_book)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, 0)
                     ON CONFLICT (soul, app, account) DO UPDATE
                     SET name = coalesce(excluded.name, name), phone = excluded.phone
                     WHERE in_book = 0",
                    params![
                        soul,
                        app_of(place),
                        account,
                        member["name"].as_str(),
                        member["phone"].as_str()
                    ],
                )?;
            }
        }
        step.commit()
    }

    /// Calls somebody what the owner calls them in the address book of the app, also in what they
    /// wrote before.
    fn know_person(
        &self,
        soul: &str,
        place: &str,
        person: &serde_json::Value,
    ) -> rusqlite::Result<()> {
        let Some(name) = person["sender_name"].as_str().filter(|n| !n.is_empty()) else {
            return Ok(());
        };
        let is_own = person["me"] == true;
        let mut db = self.db.lock_unpoisoned("app archive");
        let step = db.transaction()?;
        let accounts = person["accounts"].as_array().into_iter().flatten();
        for account in accounts.filter_map(serde_json::Value::as_str) {
            step.execute(
                "INSERT OR REPLACE INTO accounts (soul, app, account, name, phone, is_own, in_book)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                params![
                    soul,
                    app_of(place),
                    account,
                    name,
                    person["sender_phone"].as_str(),
                    is_own
                ],
            )?;
        }
        if is_own {
            return step.commit();
        }
        step.execute(
            "INSERT OR REPLACE INTO people (soul, place, name) VALUES (?1, ?2, ?3)",
            [soul, place, name],
        )?;
        if let Some(phone) = person["sender_phone"].as_str() {
            const THEIRS: &str = "soul = ?1
                 AND CASE WHEN json_valid(payload) THEN json_extract(payload, '$.sender_phone') END = ?2
                 AND json_extract(payload, '$.from_me') IS NOT 1
                 AND json_extract(payload, '$.sender_name') IS NOT ?3";
            step.execute(
                &format!(
                    "UPDATE words SET text = ?3 || ' ' || text
                     WHERE rowid IN (SELECT id FROM messages WHERE {THEIRS})"
                ),
                [soul, phone, name],
            )?;
            step.execute(
                &format!(
                    "UPDATE messages SET payload = json_set(payload, '$.sender_name', ?3)
                     WHERE {THEIRS}"
                ),
                [soul, phone, name],
            )?;
        }
        step.commit()
    }

    /// Who has an account in the app of `place`, as `soul` knows them: called as in the address book, or as they call themselves in what they
    /// wrote, or by their number.
    pub fn person(&self, soul: &str, place: &str, account: &str) -> Option<Person> {
        let db = self.db.lock_unpoisoned("app archive");
        db.query_row(
            "SELECT coalesce(name,
                 (SELECT json_extract(payload, '$.sender_name') FROM messages
                  WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.sender_phone') END = phone
                    AND messages.soul = ?1
                    AND json_extract(payload, '$.sender_name') IS NOT NULL
                    AND json_extract(payload, '$.from_me') IS NOT 1
                  LIMIT 1),
                 phone), is_own, in_book
             FROM accounts WHERE soul = ?1 AND app = ?2 AND account = ?3",
            [
                holder_name(soul),
                app_of(place),
                account.trim_start_matches('+'),
            ],
            |row| {
                Ok(row.get::<_, Option<String>>(0)?.map(|name| Person {
                    name,
                    me: row.get(1).unwrap_or_default(),
                    in_book: row.get(2).unwrap_or_default(),
                }))
            },
        )
        .optional()
        .unwrap_or_default()
        .flatten()
    }

    /// `text` with names in place of the accounts that it mentions, and whom it mentions. `None`
    /// when there is nothing to change.
    pub fn with_names(
        &self,
        soul: &str,
        place: &str,
        text: &str,
    ) -> Option<(String, Vec<serde_json::Value>)> {
        let (mut out, mut mentions) = (String::new(), Vec::new());
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('@') {
            out.push_str(before);
            out.push('@');
            let end = after
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            let (account, more) = after.split_at(end);
            if let Some(Person { name, me, .. }) = self.person(soul, place, account) {
                out.push_str(&name);
                mentions.push(serde_json::json!({ "name": name, "me": me }));
            } else {
                out.push_str(account);
            }
            rest = more;
        }
        out.push_str(rest);
        (!mentions.is_empty()).then_some((out, mentions))
    }

    /// Up to `limit` messages of `place` written before `before`, oldest first.
    pub fn before(&self, soul: &str, place: &str, before: Before, limit: usize) -> Vec<Archived> {
        let mut found = self.read(
            &format!(
                "SELECT {COLUMNS} FROM messages m
                 WHERE m.soul = ?1 AND m.place = ?2 AND m.message_id != ''
                   AND (m.at_ms, m.id) < (?3, ?4)
                 ORDER BY m.at_ms DESC, m.id DESC LIMIT ?5"
            ),
            params![
                holder_name(soul),
                place,
                before.at_ms,
                before.id,
                count(limit)
            ],
        );
        found.reverse();
        found
    }

    /// Messages with any of `words`, the best matches first.
    pub fn search(&self, soul: &str, words: &str, limit: usize) -> Vec<Archived> {
        let beginnings = beginnings(words);
        if beginnings.is_empty() {
            return Vec::new();
        }
        let query: Vec<_> = beginnings.iter().map(|b| format!("\"{b}\"*")).collect();
        let query = query.join(" OR ");
        self.read(
            &format!(
                "SELECT {COLUMNS} FROM words w JOIN messages m ON m.id = w.rowid
                 WHERE w.text MATCH ?1 AND m.soul = ?2
                 ORDER BY bm25(words), m.at_ms DESC LIMIT ?3"
            ),
            params![query, holder_name(soul), count(limit)],
        )
    }

    /// What `place` is called: the name of its person in the address book, or the one in its latest
    /// message that has one.
    pub fn title(&self, soul: &str, place: &str) -> Option<String> {
        let known = (self.db.lock_unpoisoned("app archive"))
            .query_row(
                "SELECT name FROM people WHERE soul = ?1 AND place = ?2",
                [holder_name(soul), place],
                |row| row.get(0),
            )
            .optional()
            .unwrap_or_default();
        if known.is_some() {
            return known;
        }
        let recent = self.before(soul, place, Before::END, 200);
        recent.iter().rev().find_map(|m| m.message()?.chat)
    }

    /// The last message of every chat with how many there are, the newest chat first.
    pub fn chats(&self, soul: &str) -> Vec<(Archived, u64)> {
        let db = self.db.lock_unpoisoned("app archive");
        let read = || -> rusqlite::Result<Vec<(Archived, u64)>> {
            // With one max(), SQLite takes the other columns from the row that has it.
            let mut asked = db.prepare_cached(
                "SELECT m.id, m.soul, m.place, max(m.at_ms), m.payload, sum(m.message_id != '')
                 FROM messages m WHERE m.soul = ?1 GROUP BY m.place ORDER BY 4 DESC",
            )?;
            let rows = asked.query_map([holder_name(soul)], |row| {
                Ok((archived(row)?, row.get::<_, i64>(5)?.unsigned_abs()))
            })?;
            rows.collect()
        };
        read().unwrap_or_default()
    }

    /// One message by the id that its app gave it.
    pub fn message(&self, soul: &str, place: &str, message_id: &str) -> Option<Archived> {
        let sql = format!(
            "SELECT {COLUMNS} FROM messages m WHERE m.soul = ?1 AND m.place = ?2 AND m.message_id = ?3"
        );
        self.read(&sql, [holder_name(soul), place, message_id])
            .pop()
    }

    /// The message that was written at the place of `message` after it.
    pub fn next(&self, message: &Archived) -> Option<Archived> {
        let sql = format!(
            "SELECT {COLUMNS} FROM messages m
             WHERE m.soul = ?4 AND m.place = ?1 AND m.message_id != '' AND (m.at_ms, m.id) > (?2, ?3)
               AND CASE WHEN json_valid(payload) THEN json_extract(payload, '$.message_id') END IS NOT NULL
             ORDER BY m.at_ms, m.id LIMIT 1"
        );
        let at = i64::try_from(message.at_ms).unwrap_or(i64::MAX);
        self.read(&sql, params![message.place, at, message.id, message.soul])
            .pop()
    }

    /// The assistant that has the old messages of `place`; empty for the main one.
    pub fn holder(&self, place: &str) -> Option<String> {
        let db = self.db.lock_unpoisoned("app archive");
        db.query_row(
            "SELECT soul FROM messages WHERE place = ?1 ORDER BY at_ms DESC, id DESC LIMIT 1",
            [place],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or_default()
    }

    /// Whether a chat has anything here.
    pub fn has(&self, soul: &str, place: &str) -> bool {
        self.db
            .lock_unpoisoned("app archive")
            .query_row(
                "SELECT 1 FROM messages WHERE soul = ?1 AND place = ?2 LIMIT 1",
                [holder_name(soul), place],
                |_| Ok(()),
            )
            .optional()
            .is_ok_and(|found| found.is_some())
    }

    fn read(&self, sql: &str, with: impl rusqlite::Params) -> Vec<Archived> {
        let db = self.db.lock_unpoisoned("app archive");
        let read = || -> rusqlite::Result<Vec<Archived>> {
            db.prepare_cached(sql)?.query_map(with, archived)?.collect()
        };
        read().unwrap_or_default()
    }
}

/// The beginnings of `words` to look for: endings differ (`kamarnya` for `kamar`), so a long word
/// gives up its last letters.
#[must_use]
pub fn beginnings(words: &str) -> Vec<String> {
    let words = words.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .take(20)
        .map(|word| {
            let length = word.chars().count();
            let kept = if length > 6 { length - 3 } else { length };
            word.to_lowercase().chars().take(kept).collect()
        })
        .collect()
}

/// Where a page of a chat ends; the message itself is not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Before {
    pub at_ms: i64,
    pub id: i64,
}

impl Before {
    pub const END: Self = Self {
        at_ms: i64::MAX,
        id: i64::MAX,
    };
}

fn count(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

fn archived(row: &Row<'_>) -> rusqlite::Result<Archived> {
    Ok(Archived {
        id: row.get(0)?,
        soul: row.get(1)?,
        place: row.get(2)?,
        at_ms: row.get::<_, i64>(3)?.unsigned_abs(),
        payload: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{ActorId, Audience, OpaquePayload, PlaceId};

    #[test]
    fn old_messages_are_kept_once_paged_and_found() {
        let dir = tempfile::tempdir().expect("folder");
        let archive = AppArchive::open(&dir.path().join("a.db")).expect("archive");
        let ratna = "wa:dm:628111@s.whatsapp.net";
        let keep = |place: &str, id: &str, at: u64, text: &str| {
            let payload = serde_json::json!({"type": "text", "message_id": id, "sender_name": "Ratna", "text": text, "history": true});
            let percept = Percept::minimal(
                ActorId::new("guest_1"),
                PlaceId::new(place),
                Audience::new([ActorId::new("guest_1")]),
                Time::from_millis(at),
                OpaquePayload(payload.to_string().into_bytes()),
            );
            archive
                .keep("", &percept, Time::from_millis(at))
                .expect("kept");
        };
        for n in 1..=5_u64 {
            keep(ratna, &format!("m{n}"), n * 10, &format!("pesan {n}"));
        }
        keep(ratna, "m3", 30, "pesan 3");
        keep("wa:group:1@g.us", "g1", 99, "freon habis");

        let text = |found: &[Archived]| -> Vec<String> {
            found.iter().map(|m| m.message().unwrap().text).collect()
        };
        let last = archive.before("soul", ratna, Before::END, 2);
        assert_eq!(text(&last), ["pesan 4", "pesan 5"]);
        let next = Before {
            at_ms: 40,
            id: last[0].id,
        };
        assert_eq!(text(&archive.before("soul", ratna, next, 9)).len(), 3);
        assert_eq!(text(&archive.search("soul", "freon", 5)), ["freon habis"]);
        assert_eq!(archive.search("soul", "freonnya merk", 5).len(), 1);
        let chats = archive.chats("soul");
        assert_eq!((chats.len(), chats[1].1, chats[1].0.at_ms), (2, 5, 50));
        assert!(archive.has("soul", ratna) && !archive.has("soul", "wa:dm:0"));

        let quiet = serde_json::json!({"type": "chat", "chat_kind": "group", "chat_title": "Pengurus", "text": "", "history": true});
        let (place, quiet) = ("wa:group:2@g.us", quiet.to_string());
        for _ in 0..2 {
            (archive.keep_message("", place, quiet.as_bytes(), Time::from_millis(7)))
                .expect("kept");
        }
        assert!(archive.before("soul", place, Before::END, 9).is_empty());
        let chats = archive.chats("soul");
        assert_eq!((chats.len(), chats[2].1), (3, 0), "there, with no message");
        let said = chats[2].0.message().expect("a chat of an app");
        assert_eq!(
            (said.chat.as_deref(), said.text.as_str()),
            (Some("Pengurus"), "")
        );

        let plain = "no JSON at all".as_bytes();
        (archive.keep_message("", "wa:group:1@g.us", plain, Time::from_millis(98))).expect("kept");
        // The address book of the app names people, also in what they wrote before.
        let person = serde_json::json!({"type": "person", "sender_name": "Bu Ratna Dewi", "sender_phone": "+628111", "accounts": ["73041086251252"], "history": true});
        let silent = "wa:dm:628222@s.whatsapp.net";
        let said = serde_json::json!({"type": "text", "message_id": "g2", "sender_name": "🦈", "sender_phone": "+628111", "text": "siap"});
        for (at_place, payload) in [("wa:group:1@g.us", &said), (silent, &person)] {
            (archive.keep_message(
                "",
                at_place,
                payload.to_string().as_bytes(),
                Time::from_millis(100),
            ))
            .expect("kept");
        }
        let last = archive.before("soul", "wa:group:1@g.us", Before::END, 1);
        let from = last[0].message().expect("a message").from;
        assert_eq!(from.as_deref(), Some("Bu Ratna Dewi"));
        assert_eq!(archive.search("soul", "dewi", 5).len(), 1);
        assert_eq!(
            archive.title("soul", silent).as_deref(),
            Some("Bu Ratna Dewi")
        );
        assert!(!archive.has("soul", silent), "a name is no chat");
        let (text, mentions) = archive
            .with_names("soul", "wa:group:1@g.us", "halo @73041086251252, a@b.c")
            .expect("named");
        assert_eq!(text, "halo @Bu Ratna Dewi, a@b.c");
        assert_eq!(mentions[0]["me"], false);
        assert_eq!(
            archive.with_names("soul", "wa:group:1@g.us", "harga @50000000"),
            None
        );
        let group = serde_json::json!({"type": "chat", "chat_title": "Arisan", "text": "", "members": [
            {"accounts": ["9757", "62822"], "name": null, "phone": "+62822"},
            {"accounts": ["73041086251252"], "name": "Lain", "phone": "+628111"},
        ]});
        let at = Time::from_millis(1);
        (archive.keep_message("", "wa:group:9@g.us", group.to_string().as_bytes(), at))
            .expect("kept");
        assert_eq!(
            archive
                .with_names("soul", "wa:group:1@g.us", "@9757")
                .expect("named")
                .0,
            "@+62822"
        );
        let named = archive
            .person("soul", "wa:group:1@g.us", "73041086251252")
            .expect("known");
        assert_eq!(
            (named.name.as_str(), named.in_book),
            ("Bu Ratna Dewi", true)
        );

        let given = archive.give("", "mia", "wa:dm:").expect("given");
        assert_eq!((given, archive.has("soul", ratna)), (5, false));
        assert_eq!(archive.holder(ratna).as_deref(), Some("mia"));
        assert_eq!(archive.holder("wa:group:1@g.us").as_deref(), Some(""));
        assert_eq!(archive.holder("wa:dm:0"), None);
        assert!(archive.has("mia", ratna) && archive.has("soul", "wa:group:1@g.us"));

        // No assistant reads the chats or knows the people of another one, the main one included.
        let group = "wa:group:1@g.us";
        assert!(!archive.has("mia", group) && !archive.has("budi", ratna));
        assert!(archive.before("mia", group, Before::END, 9).is_empty());
        assert!(archive.search("mia", "freon", 5).is_empty());
        assert!(archive.message("mia", group, "g1").is_none());
        assert!(archive.message("soul", group, "g1").is_some());
        assert!((archive.chats("mia").iter()).all(|(last, _)| last.place == ratna));
        assert_eq!(archive.person("soul", group, "73041086251252"), None);
        assert_eq!(archive.person("budi", group, "73041086251252"), None);
        assert_eq!(archive.person("mia", "tg:dm:1", "73041086251252"), None);
        let theirs = archive.person("mia", ratna, "73041086251252");
        assert_eq!(theirs.expect("came along").name, "Bu Ratna Dewi");
    }
}
