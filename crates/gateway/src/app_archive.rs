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
    /// The assistant whose own plugin received it; empty when the plugin serves everybody.
    pub soul: String,
    pub place: String,
    pub at_ms: u64,
    pub payload: String,
}

impl Archived {
    #[must_use]
    pub fn message(&self) -> Option<AppMessage> {
        AppMessage::read(&self.place, self.payload.as_bytes())
    }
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
        self.db.lock_unpoisoned("app archive").execute(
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
        let payload = String::from_utf8_lossy(payload);
        let native: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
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

    /// Up to `limit` messages of `place` written before `before`, oldest first.
    pub fn before(&self, soul: &str, place: &str, before: Before, limit: usize) -> Vec<Archived> {
        let mut found = self.read(
            &format!(
                "SELECT {COLUMNS} FROM messages m
                 WHERE m.soul IN ('', ?1) AND m.place = ?2 AND m.message_id != ''
                   AND (m.at_ms, m.id) < (?3, ?4)
                 ORDER BY m.at_ms DESC, m.id DESC LIMIT ?5"
            ),
            params![soul, place, before.at_ms, before.id, count(limit)],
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
                 WHERE w.text MATCH ?1 AND m.soul IN ('', ?2)
                 ORDER BY bm25(words), m.at_ms DESC LIMIT ?3"
            ),
            params![query, soul, count(limit)],
        )
    }

    /// What `place` is called in its latest message that names it.
    pub fn title(&self, soul: &str, place: &str) -> Option<String> {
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
                 FROM messages m WHERE m.soul IN ('', ?1) GROUP BY m.place ORDER BY 4 DESC",
            )?;
            let rows = asked.query_map([soul], |row| {
                Ok((archived(row)?, row.get::<_, i64>(5)?.unsigned_abs()))
            })?;
            rows.collect()
        };
        read().unwrap_or_default()
    }

    /// Whether a chat has anything here.
    pub fn has(&self, soul: &str, place: &str) -> bool {
        self.db
            .lock_unpoisoned("app archive")
            .query_row(
                "SELECT 1 FROM messages WHERE soul IN ('', ?1) AND place = ?2 LIMIT 1",
                [soul, place],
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

        let given = archive.give("", "mia", "wa:dm:").expect("given");
        assert_eq!((given, archive.has("soul", ratna)), (5, false));
        assert!(archive.has("mia", ratna) && archive.has("soul", "wa:group:1@g.us"));
    }
}
