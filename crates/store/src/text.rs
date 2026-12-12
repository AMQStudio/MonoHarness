//! FTS5 full-text indexing and search with `'secure-delete'=1`.

use std::collections::BTreeSet;

use monoharness_core::StoreError;
use monoharness_protocol::EventId;
use rusqlite::{Connection, params};

use crate::schema::map_sqlite_err;

const MAX_QUERY_TOKENS: usize = 64;

/// Unwraps generic messaging-adapter JSON text envelopes (`{"type":"text","text":...}`
/// or `{"kind":"message"|"edited_message","text":...}`) into clean human text for FTS5 and
/// embedding indexing, preventing wrapper keys (`type`, `text`, `message_id`, `kind`, `chat_id`)
/// from distorting cross-channel retrieval.
#[must_use]
pub fn unwrap_chat_text_envelope_for_indexing(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    let text = obj.get("text")?.as_str()?;

    let is_type_text = obj.get("type").and_then(serde_json::Value::as_str) == Some("text")
        && obj.get("media").is_none();
    let is_kind_msg = matches!(
        obj.get("kind").and_then(serde_json::Value::as_str),
        Some("message" | "edited_message")
    ) && obj.get("attachments").is_none()
        && obj.get("sticker").is_none();

    if !is_type_text && !is_kind_msg {
        return None;
    }

    if let Some(quoted) = obj
        .get("quoted_text")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(format!("{quoted}\n{text}"));
    }
    Some(text.to_owned())
}

/// Converts opaque payload bytes into safe UTF-8 text for FTS5/embedding indexing
/// (unwrapping generic chat JSON text envelopes and stripping NULs).
#[must_use]
pub fn extract_indexable_text(payload: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(payload);
    let cleaned = if lossy.contains('\0') {
        lossy.replace('\0', " ")
    } else {
        lossy.into_owned()
    };
    unwrap_chat_text_envelope_for_indexing(&cleaned).unwrap_or(cleaned)
}

/// Builds a safe double-quoted FTS5 `OR` query string from alphanumeric tokens in `text`.
#[must_use]
pub fn build_fts5_match_query_str(text: &str) -> Option<String> {
    let mut unique = BTreeSet::new();
    let mut terms = Vec::new();
    for token in text.split(|c: char| !c.is_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_lowercase();
        if unique.insert(lower.clone()) {
            let escaped = lower.replace('"', "\"\"");
            terms.push(format!("\"{escaped}\""));
            if terms.len() >= MAX_QUERY_TOKENS {
                break;
            }
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" OR "))
    }
}

/// Builds a safe double-quoted FTS5 `OR` query string from alphanumeric tokens in `payload`
/// (unwrapping generic chat JSON text envelopes first).
#[must_use]
pub fn build_fts5_match_query(payload: &[u8]) -> Option<String> {
    let text = extract_indexable_text(payload);
    build_fts5_match_query_str(&text)
}

/// Inserts an event's text into the named FTS5 virtual table (`hot_fts` or `shard_fts`).
pub fn index_event_text(
    conn: &Connection,
    table: &str,
    event_id: EventId,
    payload: &[u8],
) -> Result<(), StoreError> {
    let text = extract_indexable_text(payload);
    if text.trim().is_empty() {
        return Ok(());
    }
    let sql = format!("INSERT INTO {table} (event_id, body_text) VALUES (?1, ?2)");
    conn.execute(&sql, params![event_id.as_u64() as i64, text])
        .map_err(map_sqlite_err)?;
    Ok(())
}

/// Removes an event's tokens from the named FTS5 virtual table (with `'secure-delete'=1` active).
pub fn delete_event_text(
    conn: &Connection,
    table: &str,
    event_id: EventId,
) -> Result<(), StoreError> {
    let sql = format!("DELETE FROM {table} WHERE CAST(event_id AS INTEGER) = ?1");
    conn.execute(&sql, params![event_id.as_u64() as i64])
        .map_err(map_sqlite_err)?;
    Ok(())
}

/// Queries an FTS5 virtual table returning `(EventId, bm25_score)` ordered best-first (lowest BM25).
pub fn query_fts_table(
    conn: &Connection,
    table: &str,
    fts_query: &str,
    exclude_event_id: EventId,
    limit: usize,
) -> Result<Vec<(EventId, f64)>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT CAST(event_id AS INTEGER) AS eid, bm25({table}) AS score
         FROM {table}
         WHERE {table} MATCH ?1 AND CAST(event_id AS INTEGER) != ?2
         ORDER BY score ASC, eid ASC
         LIMIT ?3"
    );
    let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(
            params![fts_query, exclude_event_id.as_u64() as i64, limit as i64],
            |row| {
                let eid: i64 = row.get(0)?;
                let score: f64 = row.get(1)?;
                Ok((EventId::new(eid as u64), score))
            },
        )
        .map_err(map_sqlite_err)?;

    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(map_sqlite_err)?);
    }
    Ok(out)
}

/// Idempotently cleans legacy JSON-envelope rows in `hot_fts` without modifying `events.raw_bytes`.
///
/// Returns the number of `hot_fts` rows rewritten.
pub fn backfill_json_envelope_hot_fts(conn: &mut Connection) -> Result<usize, StoreError> {
    let to_clean: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare("SELECT CAST(event_id AS INTEGER), body_text FROM hot_fts WHERE body_text LIKE '{%'")
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map([], |row| {
                let eid: i64 = row.get(0)?;
                let body: String = row.get(1)?;
                Ok((eid, body))
            })
            .map_err(map_sqlite_err)?;
        let mut acc = Vec::new();
        for item in rows {
            let (eid, body) = item.map_err(map_sqlite_err)?;
            if let Some(unwrapped) = unwrap_chat_text_envelope_for_indexing(&body) {
                acc.push((eid, unwrapped));
            }
        }
        acc
    };

    if to_clean.is_empty() {
        return Ok(0);
    }

    let tx = conn.transaction().map_err(map_sqlite_err)?;
    let mut cleaned = 0_usize;
    for (eid, unwrapped) in to_clean {
        tx.execute(
            "DELETE FROM hot_fts WHERE CAST(event_id AS INTEGER) = ?1",
            params![eid],
        )
        .map_err(map_sqlite_err)?;
        if !unwrapped.trim().is_empty() {
            tx.execute(
                "INSERT INTO hot_fts (event_id, body_text) VALUES (?1, ?2)",
                params![eid, unwrapped],
            )
            .map_err(map_sqlite_err)?;
        }
        cleaned += 1;
    }
    tx.commit().map_err(map_sqlite_err)?;
    Ok(cleaned)
}

/// Checks whether `'secure-delete'=1` is enabled in the named FTS5 table's `%_config` shadow table.
pub fn is_fts5_secure_delete_enabled(conn: &Connection, table: &str) -> Result<bool, StoreError> {
    let sql = format!("SELECT v FROM {table}_config WHERE k = 'secure-delete'");
    let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
    let mut rows = stmt.query([]).map_err(map_sqlite_err)?;
    if let Some(row) = rows.next().map_err(map_sqlite_err)? {
        let v: i64 = row.get(0).map_err(map_sqlite_err)?;
        return Ok(v == 1);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SegmentedStore, StoreConfig};
    use monoharness_core::{EventKind, EventRecord, NumericFeatures, Store};
    use monoharness_protocol::{ActorId, Audience, OpaquePayload, OriginActor, PlaceId, Taint, Time};

    #[test]
    fn chat_json_envelopes_unwrap_before_fts5_indexing_and_querying() {
        let wa_json = br#"{"type":"text","message_id":"3EB01","text":"kopi tubruk Bandung"}"#;
        assert_eq!(extract_indexable_text(wa_json), "kopi tubruk Bandung");
        let q = build_fts5_match_query(wa_json).expect("query");
        assert!(q.contains("\"kopi\""));
        assert!(q.contains("\"tubruk\""));
        assert!(!q.contains("\"type\""));
        assert!(!q.contains("\"text\""));
        assert!(!q.contains("\"message_id\""));

        let tg_json =
            br#"{"chat_id":42,"kind":"message","quoted_text":"kopi favorit","text":"tubruk ya"}"#;
        assert_eq!(extract_indexable_text(tg_json), "kopi favorit\ntubruk ya");

        let non_chat_json = br#"{"path":"notes.txt","lines":10}"#;
        assert_eq!(
            extract_indexable_text(non_chat_json),
            r#"{"path":"notes.txt","lines":10}"#
        );
    }

    #[test]
    fn open_backfills_legacy_json_envelope_hot_fts_rows_idempotently() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = StoreConfig::new(dir.path());
        let mut store = SegmentedStore::open(cfg.clone()).unwrap();
        let raw_wa = br#"{"type":"text","message_id":"M99","text":"Halo Muqsith"}"#;
        let rec = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(1000),
            ActorId::new("per_owner"),
            PlaceId::new("wa:dm:1"),
            Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
            OriginActor::new(ActorId::new("per_owner")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(raw_wa),
            Vec::new(),
            None,
        );
        let eid = store.append(rec).unwrap();
        drop(store);

        // Simulate a legacy DB whose hot_fts row still holds raw JSON wrapper text.
        {
            let conn = rusqlite::Connection::open(cfg.hot_db_path()).unwrap();
            conn.execute("DELETE FROM hot_fts", []).unwrap();
            conn.execute(
                "INSERT INTO hot_fts (event_id, body_text) VALUES (?1, ?2)",
                params![eid.as_u64() as i64, std::str::from_utf8(raw_wa).unwrap()],
            )
            .unwrap();
        }

        // Re-opening automatically backfills hot_fts without touching raw EventRecord bytes.
        let reopened = SegmentedStore::open(cfg.clone()).unwrap();
        let hits_type = reopened
            .candidates_by_query_text("type message_id", None, 10)
            .unwrap();
        assert!(
            hits_type.is_empty(),
            "legacy JSON keys must be scrubbed from hot_fts"
        );
        let hits_clean = reopened
            .candidates_by_query_text("Muqsith", None, 10)
            .unwrap();
        assert_eq!(hits_clean, vec![eid]);
        let stored = reopened.get(eid).unwrap().expect("raw event intact");
        assert_eq!(stored.payload.as_bytes(), raw_wa);

        // Second reopen is a zero-row no-op (idempotent).
        drop(reopened);
        let mut conn = rusqlite::Connection::open(cfg.hot_db_path()).unwrap();
        assert_eq!(backfill_json_envelope_hot_fts(&mut conn).unwrap(), 0);
    }
}
