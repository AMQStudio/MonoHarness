//! Deterministic in-memory [`Store`] implementation for unit tests and simulations.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};

use monoharness_protocol::{ActorId, EmbeddingTag, EventId, PlaceId, TaggedEmbedding, Time};

use crate::event::{EventDetail, EventKind, EventRecord, LogSeq};
use crate::ports::{HardForgetReport, SnapshotCheckpoint, Store, StoreError};
use crate::recall::format_indexed_event_text;

/// Deterministic, ordered in-memory [`Store`] storing raw encoded event bytes keyed by [`LogSeq`].
#[derive(Debug, Clone, Default)]
pub struct MemStore {
    raw_logs: BTreeMap<LogSeq, Vec<u8>>,
    id_to_seq: BTreeMap<EventId, LogSeq>,
    place_seqs: BTreeMap<PlaceId, BTreeSet<LogSeq>>,
    vectors: BTreeMap<EventId, Vec<TaggedEmbedding>>,
    snapshots: Vec<SnapshotCheckpoint>,
    next_id: u64,
    next_seq: u64,
    fail_next_append: Option<String>,
    fail_next_append_kind: Option<(EventKind, String)>,
    forget_epoch: u64,
}

impl MemStore {
    /// Creates an empty `MemStore` starting at event id `1` and log sequence `1`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            raw_logs: BTreeMap::new(),
            id_to_seq: BTreeMap::new(),
            place_seqs: BTreeMap::new(),
            vectors: BTreeMap::new(),
            snapshots: Vec::new(),
            next_id: 1,
            next_seq: 1,
            fail_next_append: None,
            fail_next_append_kind: None,
            forget_epoch: 0,
        }
    }

    /// Indexes a tagged embedding vector for `event_id` (upserting by tag).
    pub fn insert_vector(&mut self, event_id: EventId, embedding: TaggedEmbedding) {
        let entries = self.vectors.entry(event_id).or_default();
        if let Some(existing) = entries.iter_mut().find(|e| e.tag == embedding.tag) {
            *existing = embedding;
        } else {
            entries.push(embedding);
        }
    }

    /// Configures the next `append` call to fail with `reason` (consumed once).
    pub fn fail_next_append(&mut self, reason: impl Into<String>) {
        self.fail_next_append = Some(reason.into());
    }

    /// Configures the next `append` call matching `kind` to fail with `reason` (consumed once).
    pub fn fail_next_append_for_kind(&mut self, kind: EventKind, reason: impl Into<String>) {
        self.fail_next_append_kind = Some((kind, reason.into()));
    }

    /// Inserts raw encoded record bytes directly (for legacy upcasting and future-version tests).
    pub fn insert_raw_record_bytes(&mut self, id: EventId, raw_bytes: Vec<u8>) -> LogSeq {
        let seq = LogSeq::new(self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        if id.as_u64() >= self.next_id {
            self.next_id = id.as_u64().saturating_add(1);
        }
        self.raw_logs.insert(seq, raw_bytes);
        self.id_to_seq.insert(id, seq);
        if let Ok(rec) = EventRecord::decode_and_upcast(self.raw_logs.get(&seq).expect("inserted"))
        {
            self.place_seqs.entry(rec.place).or_default().insert(seq);
        }
        seq
    }

    /// Returns the raw stored bytes at `seq` without decoding or modifying them.
    #[must_use]
    pub fn raw_bytes_at(&self, seq: LogSeq) -> Option<&[u8]> {
        self.raw_logs.get(&seq).map(Vec::as_slice)
    }

    /// Corrupts one byte of the latest stored snapshot payload (for checksum-mismatch tests).
    pub fn corrupt_latest_snapshot_byte(&mut self, index: usize) -> bool {
        let Some(latest) = self.snapshots.last_mut() else {
            return false;
        };
        if latest.bytes.is_empty() {
            latest.bytes.push(0xFF);
        } else {
            let idx = index % latest.bytes.len();
            latest.bytes[idx] ^= 0x5A;
        }
        true
    }

    /// Returns the total number of stored events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.raw_logs.len()
    }

    /// Returns `true` if no events are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.raw_logs.is_empty()
    }

    fn decode_at(&self, seq: LogSeq, raw: &[u8]) -> Result<EventRecord, StoreError> {
        let mut rec = EventRecord::decode_and_upcast(raw)?;
        if rec.seq == LogSeq::ZERO {
            rec.seq = seq;
        }
        Ok(rec)
    }
}

impl Store for MemStore {
    fn hard_forget_actors(
        &mut self,
        actors: &[ActorId],
        _reason: &str,
        _now: Time,
    ) -> Result<HardForgetReport, StoreError> {
        let set: BTreeSet<ActorId> = actors.iter().cloned().collect();
        let mut erased = Vec::new();
        for seq in self.raw_logs.keys().copied().collect::<Vec<_>>() {
            let Some(raw) = self.raw_logs.get(&seq) else {
                continue;
            };
            let rec = self.decode_at(seq, raw)?;
            if rec.kind == EventKind::ConfigLoaded {
                continue;
            }
            if set.contains(&rec.actor) || set.contains(rec.origin_actor.actor_id()) {
                erased.push(rec.id);
            }
        }
        for id in &erased {
            if let Some(seq) = self.id_to_seq.remove(id)
                && let Some(raw) = self.raw_logs.remove(&seq)
                && let Ok(rec) = self.decode_at(seq, &raw)
                && let Some(seqs) = self.place_seqs.get_mut(&rec.place)
            {
                seqs.remove(&seq);
            }
            self.vectors.remove(id);
        }
        self.forget_epoch += 1;
        Ok(HardForgetReport {
            epoch: self.forget_epoch,
            erased_event_ids: erased,
            byte_scan_clean: true,
        })
    }

    fn append(&mut self, mut record: EventRecord) -> Result<EventId, StoreError> {
        if let Some(reason) = self.fail_next_append.take() {
            return Err(StoreError::AppendFailed(reason));
        }
        if let Some((fail_kind, _)) = &self.fail_next_append_kind
            && *fail_kind == record.kind
        {
            let (_, reason) = self.fail_next_append_kind.take().expect("checked");
            return Err(StoreError::AppendFailed(reason));
        }

        let assigned_id = if record.id.as_u64() == 0 {
            let id = EventId::new(self.next_id);
            self.next_id = self.next_id.saturating_add(1);
            record.id = id;
            id
        } else {
            if self.id_to_seq.contains_key(&record.id) {
                return Err(StoreError::AppendFailed(format!(
                    "duplicate event id {}",
                    record.id
                )));
            }
            if record.id.as_u64() >= self.next_id {
                self.next_id = record.id.as_u64().saturating_add(1);
            }
            record.id
        };

        let assigned_seq = LogSeq::new(self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        record.seq = assigned_seq;
        record.format_version = record.kind.current_version();

        let attached_embeddings = record.attached_embeddings().to_vec();
        let encoded = record.encode_bytes();
        self.raw_logs.insert(assigned_seq, encoded);
        self.id_to_seq.insert(assigned_id, assigned_seq);
        self.place_seqs
            .entry(record.place)
            .or_default()
            .insert(assigned_seq);
        for emb in attached_embeddings {
            self.insert_vector(assigned_id, emb);
        }
        Ok(assigned_id)
    }

    fn read_in_order(
        &self,
        after: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        let after_seq = match after {
            Some(id) => {
                let Some(&seq) = self.id_to_seq.get(&id) else {
                    return Err(StoreError::NotFound(id));
                };
                Some(seq)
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
        let mut out = Vec::new();
        let iter: Box<dyn Iterator<Item = (&LogSeq, &Vec<u8>)>> = match after {
            Some(cursor) => Box::new(self.raw_logs.range((Excluded(cursor), Unbounded))),
            None => Box::new(self.raw_logs.iter()),
        };
        for (&seq, raw) in iter.take(limit) {
            out.push(self.decode_at(seq, raw)?);
        }
        Ok(out)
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
        let Some(seqs) = self.place_seqs.get(place) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let iter: Box<dyn Iterator<Item = &LogSeq>> = match before {
            Some(cursor) => Box::new(seqs.range((Unbounded, Excluded(cursor))).rev()),
            None => Box::new(seqs.iter().rev()),
        };
        for &seq in iter {
            if out.len() >= limit {
                break;
            }
            let Some(raw) = self.raw_logs.get(&seq) else {
                continue;
            };
            let rec = self.decode_at(seq, raw)?;
            if kinds.contains(&rec.kind) {
                out.push(rec);
            }
        }
        out.reverse();
        Ok(out)
    }

    fn last_seq(&self) -> Result<LogSeq, StoreError> {
        Ok(self
            .raw_logs
            .last_key_value()
            .map_or(LogSeq::ZERO, |(k, _)| *k))
    }

    fn get(&self, id: EventId) -> Result<Option<EventRecord>, StoreError> {
        let Some(&seq) = self.id_to_seq.get(&id) else {
            return Ok(None);
        };
        let Some(raw) = self.raw_logs.get(&seq) else {
            return Ok(None);
        };
        Ok(Some(self.decode_at(seq, raw)?))
    }

    fn snapshot(&mut self, checkpoint: SnapshotCheckpoint) -> Result<(), StoreError> {
        self.snapshots.push(checkpoint);
        Ok(())
    }

    fn latest_checkpoint(&self) -> Result<Option<SnapshotCheckpoint>, StoreError> {
        Ok(self.snapshots.last().cloned())
    }

    fn candidates_by_vector(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        self.candidates_by_vector_visible(tag, query_vector, limit, None)
    }

    fn candidates_by_vector_visible(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
        allowed_ids: Option<&[EventId]>,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        if limit == 0 || query_vector.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(allowed) = allowed_ids
            && allowed.is_empty()
        {
            return Ok(Vec::new());
        }
        let unsorted_set: Option<BTreeSet<EventId>> = allowed_ids
            .filter(|ids| !ids.is_sorted())
            .map(|ids| ids.iter().copied().collect());
        let is_allowed = |eid: EventId| -> bool {
            let Some(allowed) = allowed_ids else {
                return true;
            };
            if let Some(ref set) = unsorted_set {
                set.contains(&eid)
            } else {
                allowed.binary_search(&eid).is_ok()
            }
        };

        let mut hits: Vec<(EventId, f32)> = Vec::new();
        for (&event_id, embeddings) in &self.vectors {
            if !is_allowed(event_id) {
                continue;
            }
            let mut best: Option<f32> = None;
            for emb in embeddings {
                if &emb.tag == tag && emb.values.len() == query_vector.len() {
                    let sim = cosine_similarity(query_vector, &emb.values);
                    best = Some(best.map_or(sim, |prev| prev.max(sim)));
                }
            }
            if let Some(score) = best {
                hits.push((event_id, score));
            }
        }
        hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        hits.truncate(limit);
        Ok(hits)
    }

    fn candidates_by_text(
        &self,
        query_event_id: EventId,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        self.candidates_by_text_partitioned(query_event_id, None, limit)
    }

    fn candidates_by_query_text(
        &self,
        query_text: &str,
        exclude_event_id: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        self.search_bm25_in_memory(query_text, exclude_event_id, None, limit)
    }

    fn candidates_by_text_partitioned(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        let hits = self.candidates_by_text_partitioned_scored(query_event_id, tag, limit)?;
        Ok(hits.into_iter().map(|(id, _)| id).collect())
    }

    fn candidates_by_text_partitioned_scored(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(query_record) = self.get(query_event_id)? else {
            return Err(StoreError::NotFound(query_event_id));
        };
        let query_text = String::from_utf8_lossy(query_record.payload.as_bytes());
        self.search_bm25_in_memory(&query_text, Some(query_event_id), tag, limit)
    }

    fn index_vector(
        &mut self,
        event_id: EventId,
        embedding: TaggedEmbedding,
    ) -> Result<(), StoreError> {
        self.insert_vector(event_id, embedding);
        Ok(())
    }

    fn release_vector(&mut self, event_id: EventId) -> Result<(), StoreError> {
        self.vectors.remove(&event_id);
        Ok(())
    }
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom == 0.0 {
        0.0
    } else {
        (dot / denom) as f32
    }
}

impl MemStore {
    fn search_bm25_in_memory(
        &self,
        query_text: &str,
        exclude_event_id: Option<EventId>,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let query_terms = tokenize_query_terms(query_text);
        if query_terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut docs: Vec<(EventId, BTreeMap<String, usize>, usize)> = Vec::new();
        let mut total_len = 0_usize;
        let mut df: BTreeMap<String, usize> = BTreeMap::new();

        for (&seq, raw) in &self.raw_logs {
            let record = self.decode_at(seq, raw)?;
            if exclude_event_id == Some(record.id) {
                continue;
            }
            if let Some(req_tag) = tag {
                let mut reported_tags: Vec<&EmbeddingTag> = Vec::new();
                if let Some(embs) = self.vectors.get(&record.id) {
                    for emb in embs {
                        reported_tags.push(&emb.tag);
                    }
                }
                if let Some(EventDetail::PerceptMeta { embeddings, .. }) = &record.detail {
                    for emb in embeddings {
                        reported_tags.push(&emb.tag);
                    }
                }
                if !reported_tags.is_empty() && !reported_tags.into_iter().any(|t| t == req_tag) {
                    continue;
                }
            }
            let body = String::from_utf8_lossy(record.payload.as_bytes());
            let indexed =
                format_indexed_event_text(record.timestamp_ms, record.actor.as_str(), &body);
            if indexed.is_empty() {
                continue;
            }
            let mut tf: BTreeMap<String, usize> = BTreeMap::new();
            let mut doc_len = 0_usize;
            for tok in indexed.split(|c: char| !c.is_alphanumeric()) {
                if tok.is_empty() {
                    continue;
                }
                doc_len += 1;
                let lower = tok.to_lowercase();
                if query_terms.contains(&lower) {
                    *tf.entry(lower).or_insert(0) += 1;
                }
            }
            total_len += doc_len;
            for term in tf.keys() {
                *df.entry(term.clone()).or_insert(0) += 1;
            }
            if !tf.is_empty() {
                docs.push((record.id, tf, doc_len));
            }
        }

        if docs.is_empty() {
            return Ok(Vec::new());
        }
        let n_docs = self.raw_logs.len().max(docs.len()) as f64;
        let avgdl = (total_len as f64 / docs.len() as f64).max(1.0);
        const K1: f64 = 1.2;
        const B: f64 = 0.75;

        let mut scored: Vec<(EventId, f64)> = Vec::with_capacity(docs.len());
        for (eid, tf, doc_len) in docs {
            let mut bm25 = 0.0_f64;
            for term in &query_terms {
                let Some(&f) = tf.get(term) else {
                    continue;
                };
                let n_q = df.get(term).copied().unwrap_or(0) as f64;
                let idf = ((n_docs - n_q + 0.5) / (n_q + 0.5) + 1.0).ln();
                let f_f64 = f as f64;
                let denom = f_f64 + K1 * (1.0 - B + B * (doc_len as f64 / avgdl));
                bm25 += idf * (f_f64 * (K1 + 1.0)) / denom;
            }
            if bm25 > 0.0 {
                // Negate so more-negative is stronger, matching SQLite FTS5 `bm25()` ordering.
                scored.push((eid, -bm25));
            }
        }
        scored.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        scored.truncate(limit);
        Ok(scored)
    }
}

fn tokenize_query_terms(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(str::to_lowercase)
        .collect()
}
