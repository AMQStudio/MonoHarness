//! Owns the durable event log, FTS5 text index, vector indices, snapshots and `hard_forget`.
//! May call `core`, `protocol`. Invariant: data is versioned, upcast when read, never rewritten.

#![forbid(unsafe_code)]

use core::fmt;
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Mutex, RwLock};

use monoharness_core::{
    EventKind, EventRecord, HardForgetReport, LogSeq, SnapshotCheckpoint, Store, StoreError,
};
use monoharness_protocol::{
    ActorId, Audience, EmbeddingTag, EventId, OriginActor, PlaceId, TaggedEmbedding, Taint, Time,
};
use rusqlite::Connection;

pub mod forget;
pub mod log;
pub mod prior_file;
pub mod schema;
pub mod shards;
pub mod snapshots;
pub mod text;
pub mod vectors;

pub use forget::{ByteScanHit, ForgetReport, ForgetSelector, raw_byte_scan_dir};
pub use prior_file::{
    ConfigLoadError, LoadedCoreConfig, compute_config_digest, default_loaded_core_config,
    load_core_config_file, load_core_config_from_str, load_core_config_or_default,
};
pub use schema::{
    HOT_DB_FILENAME, SHARDS_DIR_NAME, SNAPSHOTS_DIR_NAME, STORE_SCHEMA_VERSION, StoreConfig,
    SynchronousMode,
};
pub use shards::ShardInfo;
pub use vectors::{
    BruteForceFlatIndex, DEFAULT_FADE_THRESHOLD, FadeCandidate, FadeReport, IdBitmap, VectorIndex,
    select_faded_events,
};

use crate::schema::{configure_hot_connection, init_hot_schema, map_io_err, map_sqlite_err};

/// Durable segmented storage implementing [`monoharness_core::Store`] over WAL-mode `hot.db`,
/// read-only sealed temporal shards, per-shard FTS5, pluggable [`VectorIndex`], and
/// `blake3`-checksummed `postcard` snapshots.
pub struct SegmentedStore {
    config: StoreConfig,
    hot_conn: Mutex<Connection>,
    vectors: RwLock<Box<dyn VectorIndex>>,
}

impl fmt::Debug for SegmentedStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SegmentedStore")
            .field("root_dir", &self.config.root_dir)
            .field("synchronous", &self.config.synchronous)
            .finish()
    }
}

impl SegmentedStore {
    /// Opens or initializes a segmented store at `config.root_dir`.
    pub fn open(config: StoreConfig) -> Result<Self, StoreError> {
        fs::create_dir_all(&config.root_dir).map_err(|e| map_io_err("create store root dir", e))?;
        fs::create_dir_all(config.shards_dir()).map_err(|e| map_io_err("create shards dir", e))?;
        fs::create_dir_all(config.snapshots_dir())
            .map_err(|e| map_io_err("create snapshots dir", e))?;

        let mut conn = Connection::open(config.hot_db_path()).map_err(map_sqlite_err)?;
        configure_hot_connection(&conn, config.synchronous)?;
        init_hot_schema(&conn)?;

        let mut vec_index: Box<dyn VectorIndex> = Box::new(BruteForceFlatIndex::new());
        let live_vectors = log::load_all_live_vectors(&conn)?;
        for (eid, tag, values) in live_vectors {
            vec_index.insert(&tag, eid, &values)?;
        }
        let existing_shards = shards::list_shards(&conn)?;
        let _ = log::backfill_missing_hot_vectors(
            &mut conn,
            &existing_shards,
            &config.shards_dir(),
            vec_index.as_mut(),
        )?;
        let _ = text::backfill_json_envelope_hot_fts(&mut conn)?;

        Ok(Self {
            config,
            hot_conn: Mutex::new(conn),
            vectors: RwLock::new(vec_index),
        })
    }

    /// Opens an existing store to read its events. Nothing is written, not even when it is closed, and
    /// vectors are not loaded, so this costs the same for a long history as for a short one.
    pub fn open_to_read(config: StoreConfig) -> Result<Self, StoreError> {
        let conn = schema::open_read_only(&config.hot_db_path())?;
        Ok(Self {
            config,
            hot_conn: Mutex::new(conn),
            vectors: RwLock::new(Box::new(BruteForceFlatIndex::new())),
        })
    }

    /// Returns the store configuration.
    #[must_use]
    pub fn config(&self) -> &StoreConfig {
        &self.config
    }

    /// Indexes a tagged embedding vector for `event_id` in both `hot.db` and the active [`VectorIndex`].
    pub fn insert_vector(
        &mut self,
        event_id: EventId,
        embedding: TaggedEmbedding,
    ) -> Result<(), StoreError> {
        {
            let mut vecs = self.vectors.write().expect("vector index lock poisoned");
            vecs.insert(&embedding.tag, event_id, &embedding.values)?;
        }
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        log::upsert_hot_vector(conn, event_id, &embedding.tag, &embedding.values)?;
        Ok(())
    }

    /// Searches `tag` using traversal-time `live ∩ visible` bitmap filtering (`R-33`, `R-40`).
    pub fn candidates_by_vector_filtered(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
        live_visible: &IdBitmap,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        let vecs = self.vectors.read().expect("vector index lock poisoned");
        vecs.search(tag, query_vector, limit, live_visible)
    }

    /// Seals all `hot.db` events with `seq <= through_seq` into a new read-only temporal shard.
    pub fn seal_through_seq(
        &mut self,
        through_seq: LogSeq,
        now_ms: Time,
    ) -> Result<Option<ShardInfo>, StoreError> {
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        shards::seal_through_seq(conn, &self.config.shards_dir(), through_seq, now_ms)
    }

    /// Lists all sealed temporal shards in ascending `LogSeq` order.
    pub fn list_shards(&self) -> Result<Vec<ShardInfo>, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        shards::list_shards(&conn)
    }

    /// Atomically executes `hard_forget` across SQLite, FTS5, sealed shards, `VectorIndex`,
    /// attachment references, and `Two-Epoch Replay` snapshots, verifying zero raw byte residue.
    pub fn hard_forget(&mut self, selector: &ForgetSelector) -> Result<ForgetReport, StoreError> {
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        let vecs = self.vectors.get_mut().expect("vector index lock poisoned");
        forget::execute_hard_forget(&self.config.root_dir, conn, vecs.as_mut(), selector)
    }

    /// Distinct actor ids present in the log (hot DB + sealed shards).
    pub fn list_actors(&self) -> Result<Vec<ActorId>, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        forget::list_store_actors(&conn, &self.config.shards_dir())
    }

    /// Erasable-event count for an actor selector (same matching rules
    /// as `hard_forget`), across hot DB and sealed shards.
    pub fn inventory_actor_events(&self, actors: &[ActorId]) -> Result<u64, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        let set: std::collections::BTreeSet<ActorId> = actors.iter().cloned().collect();
        forget::inventory_actor_events(&conn, &self.config.shards_dir(), &set)
    }

    /// Total erasable-event count across all actors.
    pub fn inventory_total_events(&self) -> Result<u64, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        forget::inventory_total_events(&conn, &self.config.shards_dir())
    }

    /// Evaluates Petrov base-level activation `B < fade_threshold` on `candidates` and releases
    /// faded vectors while keeping all events intact in the log.
    pub fn fade_vectors(
        &mut self,
        candidates: &[FadeCandidate],
        now_ms: Time,
        decay_d: f64,
        fade_threshold: f64,
    ) -> Result<FadeReport, StoreError> {
        let to_release = select_faded_events(candidates, now_ms, decay_d, fade_threshold);
        if !to_release.is_empty() {
            {
                let mut vecs = self.vectors.write().expect("vector index lock poisoned");
                for &eid in &to_release {
                    let _ = vecs.remove_event(eid)?;
                }
            }
            let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
            for &eid in &to_release {
                log::mark_hot_vectors_faded(conn, eid)?;
            }
        }
        Ok(FadeReport {
            evaluated: candidates.len(),
            released_event_ids: to_release,
        })
    }

    /// Inserts raw pre-encoded event bytes verbatim into `hot.db` (for upcasting / future-version tests).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_raw_record_bytes(
        &mut self,
        id: EventId,
        kind: EventKind,
        format_version: u16,
        timestamp_ms: Time,
        actor: &ActorId,
        place: &PlaceId,
        audience: &Audience,
        origin_actor: &OriginActor,
        taint: Taint,
        raw_bytes: Vec<u8>,
    ) -> Result<LogSeq, StoreError> {
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        log::insert_raw_hot_bytes(
            conn,
            id,
            kind,
            format_version,
            timestamp_ms,
            actor,
            place,
            audience,
            origin_actor,
            taint,
            raw_bytes,
        )
    }

    /// Returns raw stored bytes at `seq` in `hot.db` without decoding or rewriting.
    pub fn raw_bytes_at(&self, seq: LogSeq) -> Result<Option<Vec<u8>>, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        log::raw_bytes_at_hot(&conn, seq)
    }

    /// Returns the current `Two-Epoch Replay` epoch stored in `hot.db`.
    pub fn current_epoch(&self) -> Result<u64, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        log::read_meta_u64(&conn, "epoch")
    }

    /// Checkpoints and truncates `hot.db-wal`.
    pub fn checkpoint_wal(&mut self) -> Result<(), StoreError> {
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(map_sqlite_err)
    }

    /// Runs a read-only inspection closure against `hot.db` (for diagnostics and tests).
    pub fn with_hot_connection<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        f(&conn)
    }
}

impl Store for SegmentedStore {
    fn append(&mut self, record: EventRecord) -> Result<EventId, StoreError> {
        let attached_embeddings = record.attached_embeddings().to_vec();
        for emb in &attached_embeddings {
            vectors::validate_vector(&emb.tag, &emb.values)?;
        }
        let shards_dir = self.config.shards_dir();
        let stored = {
            let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
            let existing_shards = shards::list_shards(conn)?;
            log::append_hot_record(conn, record, |id| {
                shards::shards_contain_event_id(&existing_shards, &shards_dir, id)
            })?
        };
        if !attached_embeddings.is_empty() {
            let mut vecs = self.vectors.write().expect("vector index lock poisoned");
            for emb in &attached_embeddings {
                vecs.insert(&emb.tag, stored.id, &emb.values)?;
            }
        }
        Ok(stored.id)
    }

    fn read_in_order(
        &self,
        after: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        let after_seq = match after {
            Some(id) => {
                let seq = {
                    let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
                    if let Some(hot_seq) = log::get_hot_seq_for_id(&conn, id)? {
                        Some(hot_seq)
                    } else {
                        let existing_shards = shards::list_shards(&conn)?;
                        shards::get_shard_seq_for_id(
                            &existing_shards,
                            &self.config.shards_dir(),
                            id,
                        )?
                    }
                };
                let Some(found_seq) = seq else {
                    return Err(StoreError::NotFound(id));
                };
                Some(found_seq)
            }
            None => None,
        };
        self.read_after_seq(after_seq, limit)
    }

    fn read_after_seq(
        &self,
        after: Option<LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let (existing_shards, hot_rows) = {
            let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
            let existing_shards = shards::list_shards(&conn)?;
            let hot_rows = log::read_hot_after_seq(&conn, after, limit)?;
            (existing_shards, hot_rows)
        };

        let shards_dir = self.config.shards_dir();
        let mut combined: Vec<EventRecord> = Vec::new();
        for shard in &existing_shards {
            if after.is_some_and(|a| shard.max_seq <= a) {
                continue;
            }
            let remaining = limit.saturating_sub(combined.len());
            if remaining == 0 && hot_rows.first().is_none_or(|h| shard.min_seq > h.seq) {
                break;
            }
            let take_limit = if remaining == 0 { limit } else { remaining };
            let mut shard_rows =
                shards::read_shard_after_seq(shard, &shards_dir, after, take_limit)?;
            combined.append(&mut shard_rows);
        }

        combined.extend(hot_rows);
        combined.sort_by_key(|r| r.seq);
        combined.truncate(limit);
        Ok(combined)
    }

    fn read_place_tail(
        &self,
        place: &PlaceId,
        kinds: &[EventKind],
        before: Option<LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        if limit == 0 || kinds.is_empty() {
            return Ok(Vec::new());
        }
        let (existing_shards, hot_rows) = {
            let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
            let existing_shards = shards::list_shards(&conn)?;
            let hot_rows = log::read_hot_place_tail(&conn, place, kinds, before, limit)?;
            (existing_shards, hot_rows)
        };
        if hot_rows.len() >= limit || existing_shards.is_empty() {
            return Ok(hot_rows);
        }
        let shards_dir = self.config.shards_dir();
        let mut remaining = limit.saturating_sub(hot_rows.len());
        let mut shard_chunks: Vec<Vec<EventRecord>> = Vec::new();
        for shard in existing_shards.iter().rev() {
            if remaining == 0 {
                break;
            }
            if before.is_some_and(|b| shard.min_seq >= b) {
                continue;
            }
            let rows =
                shards::read_shard_place_tail(shard, &shards_dir, place, kinds, before, remaining)?;
            remaining = remaining.saturating_sub(rows.len());
            if !rows.is_empty() {
                shard_chunks.push(rows);
            }
        }
        let mut combined = Vec::with_capacity(limit);
        for mut chunk in shard_chunks.into_iter().rev() {
            combined.append(&mut chunk);
        }
        combined.extend(hot_rows);
        combined.sort_by_key(|r| r.seq);
        let start = combined.len().saturating_sub(limit);
        if start > 0 {
            combined.drain(0..start);
        }
        Ok(combined)
    }

    fn last_seq(&self) -> Result<LogSeq, StoreError> {
        let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
        let hot = log::hot_last_seq(&conn)?;
        if hot > LogSeq::ZERO {
            return Ok(hot);
        }
        let existing_shards = shards::list_shards(&conn)?;
        Ok(existing_shards.last().map_or(LogSeq::ZERO, |s| s.max_seq))
    }

    fn get(&self, id: EventId) -> Result<Option<EventRecord>, StoreError> {
        let existing_shards = {
            let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
            if let Some(rec) = log::get_hot_event(&conn, id)? {
                return Ok(Some(rec));
            }
            shards::list_shards(&conn)?
        };
        shards::get_from_shards(&existing_shards, &self.config.shards_dir(), id)
    }

    fn snapshot(&mut self, checkpoint: SnapshotCheckpoint) -> Result<(), StoreError> {
        let snapshots_dir = self.config.snapshots_dir();
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        let snapshot_gen = log::read_meta_u64(conn, "snapshot_gen")?.saturating_add(1);
        snapshots::write_snapshot_atomic(&snapshots_dir, snapshot_gen, &checkpoint)?;
        log::write_meta_u64(conn, "snapshot_gen", snapshot_gen)?;
        Ok(())
    }

    fn latest_checkpoint(&self) -> Result<Option<SnapshotCheckpoint>, StoreError> {
        snapshots::read_latest_snapshot(&self.config.snapshots_dir())
    }

    fn hard_forget_actors(
        &mut self,
        actors: &[ActorId],
        reason: &str,
        now: Time,
    ) -> Result<HardForgetReport, StoreError> {
        let selector = ForgetSelector {
            event_ids: Vec::new(),
            actor_ids: actors.to_vec(),
            reason: reason.to_owned(),
            now_ms: now,
            record_tombstone: true,
        };
        let report = SegmentedStore::hard_forget(self, &selector)?;
        Ok(HardForgetReport {
            epoch: report.epoch,
            erased_event_ids: report.erased_event_ids,
            byte_scan_clean: report.byte_scan_clean,
        })
    }

    fn store_actors(&self) -> Result<Vec<ActorId>, StoreError> {
        SegmentedStore::list_actors(self)
    }

    fn inventory_events(&self, actors: Option<&[ActorId]>) -> Result<u64, StoreError> {
        match actors {
            Some(actors) => SegmentedStore::inventory_actor_events(self, actors),
            None => SegmentedStore::inventory_total_events(self),
        }
    }
    fn candidates_by_vector(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        let live_only = IdBitmap::allow_all();
        self.candidates_by_vector_filtered(tag, query_vector, limit, &live_only)
    }

    fn candidates_by_vector_visible(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
        allowed_ids: Option<&[EventId]>,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        let live_visible = match allowed_ids {
            Some(ids) => IdBitmap::from_ids(ids.iter().copied()),
            None => IdBitmap::allow_all(),
        };
        self.candidates_by_vector_filtered(tag, query_vector, limit, &live_visible)
    }

    fn candidates_by_text(
        &self,
        query_event_id: EventId,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        let hits = self.candidates_by_text_partitioned_scored(query_event_id, None, limit)?;
        Ok(hits.into_iter().map(|(id, _)| id).collect())
    }

    fn candidates_by_text_partitioned_scored(
        &self,
        query_event_id: EventId,
        _tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(query_record) = self.get(query_event_id)? else {
            return Err(StoreError::NotFound(query_event_id));
        };
        let query_text = text::extract_indexable_text(query_record.payload.as_bytes());
        self.candidates_by_query_text(&query_text, Some(query_event_id), limit)
    }

    fn candidates_by_query_text(
        &self,
        query_text: &str,
        exclude_event_id: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(fts_query) = text::build_fts5_match_query_str(query_text) else {
            return Ok(Vec::new());
        };
        let exclude = exclude_event_id.unwrap_or(EventId::new(0));

        let (existing_shards, mut scored) = {
            let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
            let existing_shards = shards::list_shards(&conn)?;
            let hot_hits = text::query_fts_table(&conn, "hot_fts", &fts_query, exclude, limit)?;
            (existing_shards, hot_hits)
        };

        let shards_dir = self.config.shards_dir();
        for shard in &existing_shards {
            let shard_conn = shards::open_verified_readonly_shard(shard, &shards_dir)?;
            let shard_hits =
                text::query_fts_table(&shard_conn, "shard_fts", &fts_query, exclude, limit)?;
            scored.extend(shard_hits);
        }

        // Best BM25 match is most negative; deduplicate keeping best score per EventId.
        let mut best_by_id: BTreeMap<EventId, f64> = BTreeMap::new();
        for (eid, score) in scored {
            best_by_id
                .entry(eid)
                .and_modify(|prev| {
                    if score < *prev {
                        *prev = score;
                    }
                })
                .or_insert(score);
        }

        let mut ranked: Vec<(EventId, f64)> = best_by_id.into_iter().collect();
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        Ok(ranked.into_iter().take(limit).collect())
    }

    fn search_message_ids_by_text(
        &self,
        query_text: &str,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(fts_query) = text::build_fts5_match_query_str(query_text) else {
            return Ok(Vec::new());
        };
        let (existing_shards, mut hits) = {
            let conn = self.hot_conn.lock().expect("hot_conn mutex poisoned");
            let existing_shards = shards::list_shards(&conn)?;
            let hot_hits = text::query_fts_messages_newest(&conn, "hot_fts", &fts_query, limit)?;
            (existing_shards, hot_hits)
        };
        let shards_dir = self.config.shards_dir();
        for shard in &existing_shards {
            let shard_conn = shards::open_verified_readonly_shard(shard, &shards_dir)?;
            let shard_hits =
                text::query_fts_messages_newest(&shard_conn, "shard_fts", &fts_query, limit)?;
            hits.extend(shard_hits);
        }
        let mut best_by_id: BTreeMap<EventId, u64> = BTreeMap::new();
        for (eid, ts) in hits {
            best_by_id
                .entry(eid)
                .and_modify(|prev| {
                    if ts > *prev {
                        *prev = ts;
                    }
                })
                .or_insert(ts);
        }
        let mut ranked: Vec<(EventId, u64)> = best_by_id.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        Ok(ranked.into_iter().take(limit).map(|(eid, _)| eid).collect())
    }

    fn index_vector(
        &mut self,
        event_id: EventId,
        embedding: TaggedEmbedding,
    ) -> Result<(), StoreError> {
        self.insert_vector(event_id, embedding)
    }

    fn release_vector(&mut self, event_id: EventId) -> Result<(), StoreError> {
        {
            let mut vecs = self.vectors.write().expect("vector index lock poisoned");
            let _ = vecs.remove_event(event_id)?;
        }
        let conn = self.hot_conn.get_mut().expect("hot_conn mutex poisoned");
        log::delete_hot_vectors_for_event(conn, event_id)?;
        Ok(())
    }

    fn checkpoint_wal(&mut self) -> Result<(), StoreError> {
        SegmentedStore::checkpoint_wal(self)
    }
}
