//! Synchronous sans-IO ports (`Store`, `Doors`) connecting Core to the outer Gateway.

use core::fmt;

use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, EmbeddingTag, EventId, Percept, PlaceId, TaggedEmbedding,
    Time, VisibleScope,
};
use serde::{Deserialize, Serialize};

use crate::context::{
    ContextSections, DroppedContextItem, ValveSelfSnapshot, compute_static_prefix_digest,
};
use crate::event::{EventFormatError, EventKind, EventRecord, LogSeq};

/// Errors returned by a [`Store`] implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    AppendFailed(String),
    NotFound(EventId),
    EventFormat(EventFormatError),
    SnapshotCorrupted { snapshot_id: String, detail: String },
    Backend(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AppendFailed(reason) => write!(f, "store append failed: {reason}"),
            Self::NotFound(id) => write!(f, "event {id} not found"),
            Self::EventFormat(err) => write!(f, "{err}"),
            Self::SnapshotCorrupted {
                snapshot_id,
                detail,
            } => write!(f, "snapshot '{snapshot_id}' corrupted: {detail}"),
            Self::Backend(reason) => write!(f, "store backend error: {reason}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<EventFormatError> for StoreError {
    fn from(err: EventFormatError) -> Self {
        Self::EventFormat(err)
    }
}

/// Checksummed state snapshot persisted through [`Store::snapshot`] and loaded by [`Store::latest_checkpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotCheckpoint {
    /// Opaque snapshot identifier included in checksum mismatch diagnostics.
    pub snapshot_id: String,
    /// Monotonic log position covered by this snapshot; events with `seq > cursor` form the replay tail.
    pub cursor: LogSeq,
    /// Two-Epoch Replay epoch counter (`0` prior to any `hard_forget`).
    pub epoch: u64,
    /// Serialized snapshot payload bytes.
    pub bytes: Vec<u8>,
    /// Standard BLAKE3-256 checksum over `bytes`.
    pub blake3: [u8; 32],
}

/// Purpose of a model invocation requested by Core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPurpose {
    Reason,
    Classify,
    Consolidate,
}

/// Bounded context plan passed through `Doors::context` and emitted on `Effect::Model`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ContextPlan {
    pub trigger_event_id: Option<EventId>,
    pub place: Option<PlaceId>,
    pub visible_scope: Option<VisibleScope>,
    pub items: Vec<EventId>,
    #[serde(default)]
    pub sections: ContextSections,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_items: Vec<DroppedContextItem>,
    #[serde(default)]
    pub static_prefix_digest: [u8; 32],
    /// Optional opaque `ValveSelfSnapshot` attached by `Doors::context` (`7.6`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valve_self_snapshot: Option<ValveSelfSnapshot>,
    /// The turn was addressed to the soul, so what it says needs no speaking bar.
    #[serde(default)]
    pub turn_allocated: bool,
}

impl ContextPlan {
    /// Recomputes `static_prefix_digest` over Slot 0, static core capabilities, optional
    /// `CoreSelfSnapshot`, and optional `ValveSelfSnapshot`.
    pub fn refresh_static_prefix_digest(&mut self) {
        self.static_prefix_digest =
            compute_static_prefix_digest(&self.sections, self.valve_self_snapshot.as_ref());
    }
}

/// Synchronous persistence and candidate-retrieval port implemented outside Core.
/// Summary of a store-level physical `hard_forget` scrub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardForgetReport {
    pub epoch: u64,
    pub erased_event_ids: Vec<EventId>,
    pub byte_scan_clean: bool,
}

pub trait Store {
    /// Appends an event record durably before Core processes or acts on it.
    ///
    /// Implementations MUST assign a strictly monotonic [`LogSeq`] on append.
    fn append(&mut self, record: EventRecord) -> Result<EventId, StoreError>;

    /// Reads recorded events in monotonic [`LogSeq`] order after `after` (or from the start if `None`).
    fn read_in_order(
        &self,
        after: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError>;

    /// Reads recorded events in monotonic [`LogSeq`] order strictly after `after` (or from start if `None`).
    fn read_after_seq(
        &self,
        after: Option<LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError>;

    /// Reads up to `limit` events recorded at `place` with `kind` in `kinds` and
    /// `seq < before` (or from the end if `None`), returned in ascending [`LogSeq`] order.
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
        let mut matches: Vec<EventRecord> = self
            .read_after_seq(None, usize::MAX)?
            .into_iter()
            .filter(|rec| {
                &rec.place == place
                    && kinds.contains(&rec.kind)
                    && before.is_none_or(|b| rec.seq < b)
            })
            .collect();
        let start = matches.len().saturating_sub(limit);
        matches.drain(0..start);
        Ok(matches)
    }

    /// Returns the last assigned [`LogSeq`] in the store, or [`LogSeq::ZERO`] if empty.
    fn last_seq(&self) -> Result<LogSeq, StoreError> {
        Ok(self
            .read_after_seq(None, usize::MAX)?
            .last()
            .map_or(LogSeq::ZERO, |r| r.seq))
    }

    /// Fetches a single event record by id (upcasting older supported formats in memory).
    fn get(&self, id: EventId) -> Result<Option<EventRecord>, StoreError>;

    /// Persists a `blake3`-checksummed state snapshot at `checkpoint.cursor`.
    fn snapshot(&mut self, checkpoint: SnapshotCheckpoint) -> Result<(), StoreError>;

    /// Loads the latest persisted snapshot checkpoint, if any exists.
    fn latest_checkpoint(&self) -> Result<Option<SnapshotCheckpoint>, StoreError>;

    /// Physical erasure of all events matching `actors` (durable stores
    /// override; the default refuses so in-memory/test stores fail closed).
    fn hard_forget_actors(
        &mut self,
        _actors: &[ActorId],
        _reason: &str,
        _now: Time,
    ) -> Result<HardForgetReport, StoreError> {
        Err(StoreError::Backend(
            "store does not support hard_forget".to_owned(),
        ))
    }

    /// Distinct actor ids appearing as event actor or origin actor.
    /// Default computes from the full log; durable stores override.
    fn store_actors(&self) -> Result<Vec<ActorId>, StoreError> {
        let mut actors = std::collections::BTreeSet::new();
        for record in self.read_in_order(None, usize::MAX)? {
            actors.insert(record.actor.clone());
            actors.insert(record.origin_actor.actor_id().clone());
        }
        Ok(actors.into_iter().collect())
    }

    /// Erasable-event count for `actors` (`None` = all actors), using the
    /// same matching and ConfigLoaded-protection rules as physical
    /// erasure. Default computes from the full log; durable stores override.
    fn inventory_events(&self, actors: Option<&[ActorId]>) -> Result<u64, StoreError> {
        let set: Option<std::collections::BTreeSet<ActorId>> =
            actors.map(|a| a.iter().cloned().collect());
        let mut count = 0u64;
        for record in self.read_in_order(None, usize::MAX)? {
            if record.kind == crate::event::EventKind::ConfigLoaded {
                continue;
            }
            let matched = match &set {
                None => true,
                Some(set) => {
                    set.contains(&record.actor) || set.contains(record.origin_actor.actor_id())
                }
            };
            if matched {
                count += 1;
            }
        }
        Ok(count)
    }
    /// Returns candidate event ids ranked by vector similarity within the matching embedding tag.
    fn candidates_by_vector(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<(EventId, f32)>, StoreError>;

    /// Returns candidate event ids ranked by vector similarity within `tag`, filtered to
    /// `allowed_ids` (`live ∩ visible`) during traversal where supported.
    ///
    /// When `allowed_ids` is `None`, all live entries are eligible. When `Some(ids)` is supplied
    /// (preferably sorted ascending by [`EventId`]), only event ids present in `ids` may be returned.
    fn candidates_by_vector_visible(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
        allowed_ids: Option<&[EventId]>,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        let Some(allowed) = allowed_ids else {
            return self.candidates_by_vector(tag, query_vector, limit);
        };
        if allowed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let hits = self.candidates_by_vector(tag, query_vector, limit)?;
        if allowed.is_sorted() {
            Ok(hits
                .into_iter()
                .filter(|(eid, _)| allowed.binary_search(eid).is_ok())
                .collect())
        } else {
            let set: std::collections::BTreeSet<EventId> = allowed.iter().copied().collect();
            Ok(hits
                .into_iter()
                .filter(|(eid, _)| set.contains(eid))
                .collect())
        }
    }

    /// Returns candidate event ids matching the text of the event identified by `query_event_id`.
    fn candidates_by_text(
        &self,
        query_event_id: EventId,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError>;

    /// Returns candidate event ids matching the text of `query_event_id`, partitioned by `tag`
    /// where the store reports embedding partition tags (`5.4`).
    fn candidates_by_text_partitioned(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        let _ = tag;
        self.candidates_by_text(query_event_id, limit)
    }

    /// Returns ranked `(EventId, bm25_score)` text candidates matching `query_event_id`,
    /// partitioned by `tag` and ordered best-first (lower/more-negative score is stronger).
    fn candidates_by_text_partitioned_scored(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        let hits = self.candidates_by_text_partitioned(query_event_id, tag, limit)?;
        let len = hits.len();
        Ok(hits
            .into_iter()
            .enumerate()
            .map(|(idx, id)| (id, -((len.saturating_sub(idx)) as f64)))
            .collect())
    }

    /// Returns ranked `(EventId, bm25_score)` candidate pairs matching an explicit query string,
    /// ordered best-first (lower/more-negative score is stronger in FTS5 BM25), strictly
    /// filtered by `VisibleScope` in Core.
    fn candidates_by_query_text(
        &self,
        _query_text: &str,
        _exclude_event_id: Option<EventId>,
        _limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        Ok(Vec::new())
    }

    /// Returns candidate message (`percept` and `action`) event ids matching `query_text`
    /// ordered newest-first across hot storage and archived shards.
    fn search_message_ids_by_text(
        &self,
        _query_text: &str,
        _limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        Ok(Vec::new())
    }

    /// Indexes a tagged embedding vector for `event_id` (e.g. consolidated gist centroids).
    fn index_vector(
        &mut self,
        _event_id: EventId,
        _embedding: TaggedEmbedding,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    /// Releases stored vectors associated with `event_id` (e.g. Petrov fade or `hard_forget`).
    fn release_vector(&mut self, event_id: EventId) -> Result<(), StoreError>;

    /// Flushes and checkpoints any underlying write-ahead log on clean shutdown.
    fn checkpoint_wal(&mut self) -> Result<(), StoreError> {
        Ok(())
    }
}

impl<T: Store + ?Sized> Store for Box<T> {
    fn append(&mut self, record: EventRecord) -> Result<EventId, StoreError> {
        (**self).append(record)
    }
    fn read_in_order(
        &self,
        after: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        (**self).read_in_order(after, limit)
    }
    fn read_after_seq(
        &self,
        after: Option<LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        (**self).read_after_seq(after, limit)
    }
    fn read_place_tail(
        &self,
        place: &PlaceId,
        kinds: &[EventKind],
        before: Option<LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        (**self).read_place_tail(place, kinds, before, limit)
    }
    fn last_seq(&self) -> Result<LogSeq, StoreError> {
        (**self).last_seq()
    }
    fn get(&self, id: EventId) -> Result<Option<EventRecord>, StoreError> {
        (**self).get(id)
    }
    fn snapshot(&mut self, checkpoint: SnapshotCheckpoint) -> Result<(), StoreError> {
        (**self).snapshot(checkpoint)
    }
    fn latest_checkpoint(&self) -> Result<Option<SnapshotCheckpoint>, StoreError> {
        (**self).latest_checkpoint()
    }
    fn hard_forget_actors(
        &mut self,
        actors: &[ActorId],
        reason: &str,
        now: Time,
    ) -> Result<HardForgetReport, StoreError> {
        (**self).hard_forget_actors(actors, reason, now)
    }
    fn store_actors(&self) -> Result<Vec<ActorId>, StoreError> {
        (**self).store_actors()
    }
    fn inventory_events(&self, actors: Option<&[ActorId]>) -> Result<u64, StoreError> {
        (**self).inventory_events(actors)
    }
    fn candidates_by_vector(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        (**self).candidates_by_vector(tag, query_vector, limit)
    }
    fn candidates_by_vector_visible(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
        allowed_ids: Option<&[EventId]>,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        (**self).candidates_by_vector_visible(tag, query_vector, limit, allowed_ids)
    }
    fn candidates_by_text(
        &self,
        query_event_id: EventId,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        (**self).candidates_by_text(query_event_id, limit)
    }
    fn candidates_by_text_partitioned(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        (**self).candidates_by_text_partitioned(query_event_id, tag, limit)
    }
    fn candidates_by_text_partitioned_scored(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        (**self).candidates_by_text_partitioned_scored(query_event_id, tag, limit)
    }
    fn candidates_by_query_text(
        &self,
        query_text: &str,
        exclude_event_id: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        (**self).candidates_by_query_text(query_text, exclude_event_id, limit)
    }
    fn search_message_ids_by_text(
        &self,
        query_text: &str,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        (**self).search_message_ids_by_text(query_text, limit)
    }
    fn index_vector(
        &mut self,
        event_id: EventId,
        embedding: TaggedEmbedding,
    ) -> Result<(), StoreError> {
        (**self).index_vector(event_id, embedding)
    }
    fn release_vector(&mut self, event_id: EventId) -> Result<(), StoreError> {
        (**self).release_vector(event_id)
    }
    fn checkpoint_wal(&mut self) -> Result<(), StoreError> {
        (**self).checkpoint_wal()
    }
}

/// The rule by which a call goes back to the model because its arguments do not fit the tool. Unlike
/// after any other refusal, the model is to put it right and call again.
pub const CALL_ARGUMENTS: &str = "call.arguments";

/// Decision returned by one of the three Gateway doors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DoorDecision {
    Allow,
    Strip {
        removed_ids: Vec<EventId>,
        rule: String,
    },
    Hold {
        rule: String,
        reason: String,
    },
    Refuse {
        rule: String,
        reason: String,
    },
}

/// Three synchronous policy/plugin hook points invoked during a Core turn.
pub trait Doors {
    /// Step 3: inbound percept inspection.
    fn inbound(&mut self, percept: &mut Percept) -> DoorDecision;

    /// Step 6: assembled context inspection before model invocation.
    fn context(&mut self, plan: &mut ContextPlan) -> DoorDecision;

    /// Step 7: outbound action inspection before dispatch.
    fn action(&mut self, action: &mut Action) -> DoorDecision;

    /// Tells the action door, right before it judges `action_id`, that somebody wrote in its turn
    /// after the model was asked, so the model has not read those words yet. Default: ignored.
    fn observe_unread_message(&mut self, _action_id: &ActionId) {}

    /// Tells the action door, right before it judges `action_id`, that the message leaves the
    /// conversation it came from: `readers` are the people known to read the destination, `None`
    /// when nobody knows who reads it. Not called for a reply in the same conversation.
    /// Default: ignored.
    fn observe_destination(&mut self, _action_id: &ActionId, _readers: Option<Audience>) {}

    /// Tells the action door, right before it judges `action_id`, that this network action goes only
    /// to addresses a person or an earlier result named, so its address carries nothing out.
    /// Default: ignored.
    fn observe_known_address(&mut self, _action_id: &ActionId) {}

    /// Tells the action door, right before it judges `action_id`, that trusted words started the
    /// work it belongs to, also when an assistant passed them on. Default: ignored.
    fn observe_trusted_start(&mut self, _action_id: &ActionId) {}

    /// Tells the action door, right before it judges `action_id`, which conversation the action
    /// came from; `None` when that is unknown. Default: ignored.
    fn observe_conversation(&mut self, _action_id: &ActionId, _place: Option<&PlaceId>) {}

    /// Feeds authoritative `(event id, audience)` facts for the items of a plan that is about to
    /// pass the context door. Events appended earlier in the same Core step (for example a tool
    /// receipt that triggers a follow-up wake) are otherwise unknown to a door that only learns
    /// audiences after the step completes. Default: ignored.
    fn observe_item_audiences(&mut self, _items: &[(EventId, Audience)]) {}
}

/// Default permissive no-op [`Doors`] implementation (Core runs autonomously with no valve).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopDoors;

impl Doors for NoopDoors {
    fn inbound(&mut self, _percept: &mut Percept) -> DoorDecision {
        DoorDecision::Allow
    }

    fn context(&mut self, _plan: &mut ContextPlan) -> DoorDecision {
        DoorDecision::Allow
    }

    fn action(&mut self, _action: &mut Action) -> DoorDecision {
        DoorDecision::Allow
    }
}
