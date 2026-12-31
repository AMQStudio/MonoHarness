//! Gateway-owned channel and pair records (`<data_dir>/channels.json`).
//!
//! A channel holds one or more assistants at place `web:ch-<id>`. A pair is a channel record
//! with `pair: true` and exactly two sorted members at place `web:pair-<a>+<b>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const CHANNELS_FILENAME: &str = "channels.json";
pub const CHANNEL_PLACE_PREFIX: &str = "web:ch-";
pub const PAIR_PLACE_PREFIX: &str = "web:pair-";

static CHANNEL_COUNTER: AtomicU64 = AtomicU64::new(1);

pub use crate::channel_routing::ChannelLevel;

/// One persisted channel or assistant pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRecord {
    pub id: String,
    pub place: String,
    pub title: String,
    pub members: Vec<String>,
    pub main: String,
    #[serde(default)]
    pub pair: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default)]
    pub level: ChannelLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub director: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_ms: Option<u64>,
    pub created_at_ms: u64,
}

/// Partial update applied to an existing channel.
#[derive(Debug, Clone, Default)]
pub struct ChannelPatch {
    pub title: Option<String>,
    pub members: Option<Vec<String>>,
    pub main: Option<String>,
    /// `Some(None)` clears the folder; `Some(Some(v))` sets it.
    pub folder: Option<Option<String>>,
    pub level: Option<ChannelLevel>,
    /// `Some(None)` clears the director override; `Some(Some(v))` sets it.
    pub director: Option<Option<String>>,
    /// `Some(None)` resets the pause timer to default (`20_000` ms); `Some(Some(ms))` sets it.
    pub pause_ms: Option<Option<u64>>,
}

/// Errors produced by [`ChannelStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelError {
    NotFound,
    NoMembers,
    InvalidMain,
    ReadOnly,
    Io(String),
}

impl ChannelError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "channel_not_found",
            Self::NoMembers => "no_members",
            Self::InvalidMain => "invalid_main",
            Self::ReadOnly => "read_only",
            Self::Io(_) => "io_error",
        }
    }
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "channel store io error: {msg}"),
            other => f.write_str(other.code()),
        }
    }
}

impl std::error::Error for ChannelError {}

#[must_use]
pub fn channel_place(id: &str) -> String {
    format!("{CHANNEL_PLACE_PREFIX}{id}")
}

#[must_use]
pub fn pair_id(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    format!("pair-{x}+{y}")
}

#[must_use]
pub fn pair_place(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    format!("{PAIR_PLACE_PREFIX}{x}+{y}")
}

#[must_use]
pub fn is_channel_place(place: &str) -> bool {
    place.starts_with(CHANNEL_PLACE_PREFIX)
}

#[must_use]
pub fn is_pair_place(place: &str) -> bool {
    place.starts_with(PAIR_PLACE_PREFIX)
}

#[must_use]
pub fn is_group_place(place: &str) -> bool {
    is_channel_place(place) || is_pair_place(place)
}

#[must_use]
pub fn channel_id_from_place_or_id(raw: &str) -> &str {
    raw.strip_prefix(CHANNEL_PLACE_PREFIX)
        .or_else(|| raw.strip_prefix("web:"))
        .unwrap_or(raw)
}

fn dedup_members(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    for m in raw {
        let s = m.trim();
        if !s.is_empty() && !out.iter().any(|x: &String| x == s) {
            out.push(s.to_owned());
        }
    }
    out
}

fn next_channel_id(now_ms: u64) -> String {
    let seq = CHANNEL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut buf = Vec::with_capacity(24);
    buf.extend_from_slice(&now_ms.to_le_bytes());
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(&std::process::id().to_le_bytes());
    let hash = monoharness_core::blake3::hash(&buf);
    let mut hex = String::with_capacity(8);
    for b in &hash[..4] {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// Record of one inter-assistant call shown inside the person's conversation (`contract.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskedItem {
    pub pair_place: String,
    pub to: String,
    pub message_ids: Vec<serde_json::Value>,
    pub reused: bool,
    pub cost_usd: f64,
    pub state: String,
    /// Nobody waits for it: the harness tells the one who asked when it is over.
    #[serde(default)]
    pub handed: bool,
    /// The turn it belongs to; its answer carries the note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub at_ms: u64,
}

/// One proposed configuration/management change awaiting owner action (`contract.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalItem {
    pub proposal_id: String,
    pub place: String,
    pub soul_id: String,
    pub title: String,
    pub risk: crate::action_registry::ActionRisk,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consequence: Option<String>,
    pub rows: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<serde_json::Value>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_changes: Vec<crate::action_registry::PendingChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo_records: Vec<crate::action_registry::UndoRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The turn it belongs to; its answer carries the note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub at_ms: u64,
}

impl ProposalItem {
    /// Whether everything that this change did can be taken back.
    #[must_use]
    pub fn undoable(&self) -> bool {
        self.state == "applied" && self.undo_records.len() == self.rows.len()
    }
}

/// Memory entry kept because of a message (`DELETE /api/messages/{id}/kept` takes it back).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptItem {
    pub id: String,
    pub text: String,
}

/// Reaction attached to a message instead of an empty "ok" reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactItem {
    pub emoji: String,
    pub soul_id: String,
}

/// Reason recorded when an assistant stayed silent in a channel (`GET /api/places/{place}/quiet`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietRecord {
    pub soul_id: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub timestamp_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ChannelsFile {
    #[serde(default)]
    channels: BTreeMap<String, ChannelRecord>,
    #[serde(default)]
    meta: crate::channel_routing::MessageMetaMap,
    #[serde(default)]
    retracted_turns: std::collections::BTreeSet<String>,
    #[serde(default)]
    asked_by_place: BTreeMap<String, Vec<AskedItem>>,
    #[serde(default)]
    asked_task_index: BTreeMap<String, (String, usize)>,
    #[serde(default)]
    reacts_by_message: BTreeMap<String, ReactItem>,
    #[serde(default)]
    proposals: BTreeMap<String, ProposalItem>,
    #[serde(default)]
    kept_by_message: BTreeMap<String, KeptItem>,
    #[serde(default)]
    quiet_by_place: BTreeMap<String, Vec<QuietRecord>>,
    #[serde(default)]
    prefs: BTreeMap<String, serde_json::Value>,
}

/// Atomic JSON-backed store for channels and assistant pairs.
#[derive(Debug, Default)]
pub struct ChannelStore {
    path: Option<PathBuf>,
    channels: BTreeMap<String, ChannelRecord>,
    meta: crate::channel_routing::MessageMetaMap,
    retracted_turns: std::collections::BTreeSet<String>,
    asked_by_place: BTreeMap<String, Vec<AskedItem>>,
    asked_task_index: BTreeMap<String, (String, usize)>,
    reacts_by_message: BTreeMap<String, ReactItem>,
    proposals: BTreeMap<String, ProposalItem>,
    kept_by_message: BTreeMap<String, KeptItem>,
    quiet_by_place: BTreeMap<String, Vec<QuietRecord>>,
    exchanges: BTreeMap<String, crate::channel_routing::ChannelExchangeState>,
    prefs: BTreeMap<String, serde_json::Value>,
}

impl ChannelStore {
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join(CHANNELS_FILENAME);
        let parsed = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<ChannelsFile>(&raw).ok())
            .unwrap_or_default();
        Self {
            path: if data_dir.as_os_str().is_empty() {
                None
            } else {
                Some(path)
            },
            channels: parsed.channels,
            meta: parsed.meta,
            retracted_turns: parsed.retracted_turns,
            asked_by_place: parsed.asked_by_place,
            asked_task_index: parsed.asked_task_index,
            reacts_by_message: parsed.reacts_by_message,
            proposals: parsed.proposals,
            kept_by_message: parsed.kept_by_message,
            quiet_by_place: parsed.quiet_by_place,
            exchanges: BTreeMap::new(),
            prefs: parsed.prefs,
        }
    }

    fn save(&self) -> Result<(), ChannelError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ChannelError::Io(e.to_string()))?;
        }
        let payload = serde_json::to_vec_pretty(&ChannelsFile {
            channels: self.channels.clone(),
            meta: self.meta_clone(),
            retracted_turns: self.retracted_turns.clone(),
            asked_by_place: self.asked_by_place.clone(),
            asked_task_index: self.asked_task_index.clone(),
            reacts_by_message: self.reacts_by_message.clone(),
            proposals: self.proposals.clone(),
            kept_by_message: self.kept_by_message.clone(),
            quiet_by_place: self.quiet_by_place.clone(),
            prefs: self.prefs.clone(),
        })
        .map_err(|e| ChannelError::Io(e.to_string()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, payload).map_err(|e| ChannelError::Io(e.to_string()))?;
        std::fs::rename(&tmp, path).map_err(|e| ChannelError::Io(e.to_string()))?;
        Ok(())
    }

    fn meta_clone(&self) -> crate::channel_routing::MessageMetaMap {
        crate::channel_routing::MessageMetaMap {
            routes: self.meta.routes.clone(),
            abouts: self.meta.abouts.clone(),
            reply_refs: self.meta.reply_refs.clone(),
        }
    }

    pub fn set_reply_ref(
        &mut self,
        place: &str,
        msg_id: &str,
        reply: crate::channel_routing::ReplyRef,
    ) -> Result<(), ChannelError> {
        self.meta.set_reply_ref(place, msg_id, reply);
        self.save()
    }

    #[must_use]
    pub fn get_reply_ref(
        &self,
        place: &str,
        msg_id: &str,
    ) -> Option<crate::channel_routing::ReplyRef> {
        self.meta.get_reply_ref(place, msg_id).cloned()
    }

    #[must_use]
    pub fn pause_ms_for(&self, place: &str, fallback_ms: u64) -> u64 {
        self.channels
            .values()
            .find(|r| r.place == place)
            .and_then(|r| r.pause_ms)
            .filter(|&ms| ms > 0)
            .unwrap_or(if fallback_ms > 0 { fallback_ms } else { 20_000 })
    }

    pub fn set_route(
        &mut self,
        place: &str,
        msg_id: &str,
        route: crate::channel_routing::RouteInfo,
    ) -> Result<(), ChannelError> {
        self.meta.set_route(place, msg_id, route);
        self.save()
    }

    #[must_use]
    pub fn get_route(
        &self,
        place: &str,
        msg_id: &str,
    ) -> Option<crate::channel_routing::RouteInfo> {
        self.meta.get_route(place, msg_id).cloned()
    }

    /// Finds `place` for a message id across routes or abouts.
    #[must_use]
    pub fn find_place_by_msg_id(&self, msg_id: &str) -> Option<String> {
        let suffix = format!("\0{msg_id}");
        self.meta
            .routes
            .keys()
            .chain(self.meta.abouts.keys())
            .find(|k| k.ends_with(&suffix))
            .map(|k| k[..k.len() - suffix.len()].to_owned())
    }

    pub fn set_about(
        &mut self,
        place: &str,
        msg_id: &str,
        about: Option<crate::channel_routing::AboutTask>,
    ) -> Result<(), ChannelError> {
        self.meta.set_about(place, msg_id, about);
        self.save()
    }

    #[must_use]
    pub fn get_about(
        &self,
        place: &str,
        msg_id: &str,
    ) -> Option<crate::channel_routing::AboutTask> {
        self.meta.get_about(place, msg_id).cloned()
    }

    pub fn retract_turn(&mut self, turn_id: &str) -> Result<(), ChannelError> {
        self.retracted_turns.insert(turn_id.to_owned());
        self.save()
    }

    #[must_use]
    pub fn is_turn_retracted(&self, turn_id: &str) -> bool {
        self.retracted_turns.contains(turn_id)
    }

    pub fn exchange_mut(
        &mut self,
        place: &str,
    ) -> &mut crate::channel_routing::ChannelExchangeState {
        self.exchanges.entry(place.to_owned()).or_default()
    }

    pub fn push_asked(
        &mut self,
        place: &str,
        task_id: Option<&str>,
        item: AskedItem,
    ) -> Result<(), ChannelError> {
        let list = self.asked_by_place.entry(place.to_owned()).or_default();
        let idx = list.len();
        list.push(item);
        if let Some(tid) = task_id.filter(|s| !s.is_empty()) {
            self.asked_task_index
                .insert(tid.to_owned(), (place.to_owned(), idx));
        }
        self.save()
    }

    /// The one who asked no longer waits for the answer; see [`AskedItem::handed`].
    pub fn hand_asked_over(&mut self, task_id: &str) -> Result<(), ChannelError> {
        if let Some((place, idx)) = self.asked_task_index.get(task_id).cloned()
            && let Some(item) = self
                .asked_by_place
                .get_mut(&place)
                .and_then(|list| list.get_mut(idx))
        {
            item.handed = true;
            self.save()?;
        }
        Ok(())
    }

    /// Updates an `AskedItem` when its delegation settles; returns its `source_place`.
    pub fn update_asked_by_task(
        &mut self,
        task_id: &str,
        state: &str,
        message_ids: Vec<serde_json::Value>,
        cost_usd: f64,
    ) -> Result<Option<String>, ChannelError> {
        let Some((place, idx)) = self.asked_task_index.get(task_id).cloned() else {
            return Ok(None);
        };
        if let Some(item) = self
            .asked_by_place
            .get_mut(&place)
            .and_then(|list| list.get_mut(idx))
        {
            item.state = state.to_owned();
            if !message_ids.is_empty() {
                item.message_ids = message_ids;
            }
            item.cost_usd = cost_usd;
            self.save()?;
            return Ok(Some(place));
        }
        Ok(None)
    }

    pub fn set_react(
        &mut self,
        place: &str,
        message_id: &str,
        react: ReactItem,
    ) -> Result<(), ChannelError> {
        self.reacts_by_message
            .insert(format!("{place}\0{message_id}"), react);
        self.save()
    }

    #[must_use]
    pub fn get_react(&self, place: &str, message_id: &str) -> Option<ReactItem> {
        self.reacts_by_message
            .get(&format!("{place}\0{message_id}"))
            .cloned()
    }

    #[must_use]
    pub fn asked_for_place(&self, place: &str) -> Vec<AskedItem> {
        self.asked_by_place.get(place).cloned().unwrap_or_default()
    }

    #[must_use]
    pub fn get_asked_by_task(&self, task_id: &str) -> Option<AskedItem> {
        let (place, idx) = self.asked_task_index.get(task_id)?;
        self.asked_by_place.get(place)?.get(*idx).cloned()
    }

    #[must_use]
    pub fn has_asked_in_turn(&self, place: &str, turn_id: &str) -> bool {
        self.asked_by_place
            .get(place)
            .is_some_and(|list| list.iter().any(|item| item.turn_id.as_deref() == Some(turn_id)))
    }

    /// Persists a proposal. Non-`Light` or secret-bearing proposals ALWAYS start as `"open"`
    /// regardless of approval mode.
    pub fn put_proposal(&mut self, mut item: ProposalItem) -> Result<ProposalItem, ChannelError> {
        if item.risk != crate::action_registry::ActionRisk::Light || item.secret.is_some() {
            item.state = "open".to_owned();
        } else if item.state.is_empty() {
            item.state = "applied".to_owned();
        }
        let out = item.clone();
        self.proposals.insert(item.proposal_id.clone(), item);
        self.save()?;
        Ok(out)
    }

    /// Closes the open cards of the same chat for which `newer` leaves nothing to do, and returns
    /// their ids.
    pub fn close_replaced(&mut self, newer: &ProposalItem) -> Result<Vec<String>, ChannelError> {
        let mut closed = Vec::new();
        for old in self.proposals.values_mut() {
            let replaced = old.state == "open"
                && old.place == newer.place
                && old.proposal_id != newer.proposal_id
                && !old.pending_changes.is_empty()
                && (old.pending_changes.iter())
                    .all(|old| newer.pending_changes.iter().any(|new| new.replaces(old)));
            if replaced {
                old.state = "replaced".to_owned();
                closed.push(old.proposal_id.clone());
            }
        }
        if !closed.is_empty() {
            self.save()?;
        }
        Ok(closed)
    }

    pub fn update_proposal<F>(
        &mut self,
        proposal_id: &str,
        f: F,
    ) -> Result<ProposalItem, ChannelError>
    where
        F: FnOnce(&mut ProposalItem),
    {
        let p = self
            .proposals
            .get_mut(proposal_id)
            .ok_or(ChannelError::NotFound)?;
        f(p);
        let out = p.clone();
        self.save()?;
        Ok(out)
    }

    pub fn set_pref(&mut self, key: &str, val: serde_json::Value) -> Result<(), ChannelError> {
        self.prefs.insert(key.to_owned(), val);
        self.save()
    }

    #[must_use]
    pub fn get_pref(&self, key: &str) -> Option<serde_json::Value> {
        self.prefs.get(key).cloned()
    }

    #[must_use]
    pub fn get_proposal(&self, proposal_id: &str) -> Option<ProposalItem> {
        self.proposals.get(proposal_id).cloned()
    }

    pub fn set_proposal_state(
        &mut self,
        proposal_id: &str,
        state: &str,
    ) -> Result<ProposalItem, ChannelError> {
        let p = self
            .proposals
            .get_mut(proposal_id)
            .ok_or(ChannelError::NotFound)?;
        p.state = state.to_owned();
        let out = p.clone();
        self.save()?;
        Ok(out)
    }

    #[must_use]
    pub fn proposals_for_place(&self, place: &str) -> Vec<ProposalItem> {
        self.proposals
            .values()
            .filter(|p| p.place == place)
            .cloned()
            .collect()
    }

    pub fn set_kept(&mut self, message_id: &str, item: KeptItem) -> Result<(), ChannelError> {
        self.kept_by_message.insert(message_id.to_owned(), item);
        self.save()
    }

    pub fn remove_kept(&mut self, message_id: &str) -> Result<Option<KeptItem>, ChannelError> {
        let removed = self.kept_by_message.remove(message_id);
        if removed.is_some() {
            self.save()?;
        }
        Ok(removed)
    }

    #[must_use]
    pub fn get_kept(&self, message_id: &str) -> Option<KeptItem> {
        self.kept_by_message.get(message_id).cloned()
    }

    pub fn push_quiet(&mut self, place: &str, rec: QuietRecord) -> Result<(), ChannelError> {
        let list = self.quiet_by_place.entry(place.to_owned()).or_default();
        list.push(rec);
        if list.len() > 200 {
            let drain = list.len() - 200;
            list.drain(..drain);
        }
        self.save()
    }

    #[must_use]
    pub fn quiet_for_place(&self, place: &str) -> Vec<QuietRecord> {
        self.quiet_by_place.get(place).cloned().unwrap_or_default()
    }

    #[must_use]
    pub fn list(&self) -> Vec<ChannelRecord> {
        self.channels.values().cloned().collect()
    }

    #[must_use]
    pub fn get(&self, id_or_place: &str) -> Option<ChannelRecord> {
        if let Some(rec) = self.channels.get(id_or_place) {
            return Some(rec.clone());
        }
        let id = channel_id_from_place_or_id(id_or_place);
        if let Some(rec) = self.channels.get(id) {
            return Some(rec.clone());
        }
        self.channels
            .values()
            .find(|r| r.place == id_or_place)
            .cloned()
    }

    #[must_use]
    pub fn get_by_place(&self, place: &str) -> Option<ChannelRecord> {
        self.channels.values().find(|r| r.place == place).cloned()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        title: &str,
        raw_members: &[String],
        main: Option<&str>,
        folder: Option<String>,
        level: ChannelLevel,
        director: Option<String>,
        now_ms: u64,
    ) -> Result<ChannelRecord, ChannelError> {
        let members = dedup_members(raw_members);
        if members.is_empty() {
            return Err(ChannelError::NoMembers);
        }
        let main = match main.map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) => {
                if !members.iter().any(|x| x == m) {
                    return Err(ChannelError::InvalidMain);
                }
                m.to_owned()
            }
            None => members[0].clone(),
        };
        let mut id = next_channel_id(now_ms);
        while self.channels.contains_key(&id) {
            id = next_channel_id(now_ms.wrapping_add(1));
        }
        let clean_title = title.trim();
        let final_title = if clean_title.is_empty() {
            "Channel".to_owned()
        } else {
            clean_title.to_owned()
        };
        let rec = ChannelRecord {
            place: channel_place(&id),
            id: id.clone(),
            title: final_title,
            members,
            main,
            pair: false,
            folder: folder
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            level,
            director: director
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            pause_ms: None,
            created_at_ms: now_ms,
        };
        self.channels.insert(id, rec.clone());
        self.save()?;
        Ok(rec)
    }

    /// Returns the existing pair record for `(a, b)` or creates it atomically.
    pub fn ensure_pair(
        &mut self,
        a: &str,
        b: &str,
        title: String,
        now_ms: u64,
    ) -> Result<ChannelRecord, ChannelError> {
        let id = pair_id(a, b);
        if let Some(existing) = self.channels.get(&id) {
            return Ok(existing.clone());
        }
        let (x, y) = if a <= b { (a, b) } else { (b, a) };
        let rec = ChannelRecord {
            id: id.clone(),
            place: pair_place(x, y),
            title,
            members: vec![x.to_owned(), y.to_owned()],
            main: x.to_owned(),
            pair: true,
            folder: None,
            level: ChannelLevel::Called,
            director: None,
            pause_ms: None,
            created_at_ms: now_ms,
        };
        self.channels.insert(id, rec.clone());
        self.save()?;
        Ok(rec)
    }

    pub fn update(
        &mut self,
        id_or_place: &str,
        patch: ChannelPatch,
    ) -> Result<ChannelRecord, ChannelError> {
        let key = self.get(id_or_place).ok_or(ChannelError::NotFound)?.id;
        let rec = self.channels.get_mut(&key).ok_or(ChannelError::NotFound)?;
        if rec.pair {
            return Err(ChannelError::ReadOnly);
        }
        if let Some(title) = patch.title {
            let clean = title.trim();
            if !clean.is_empty() {
                rec.title = clean.to_owned();
            }
        }
        if let Some(raw_members) = patch.members {
            let members = dedup_members(&raw_members);
            if members.is_empty() {
                return Err(ChannelError::NoMembers);
            }
            rec.members = members;
        }
        if let Some(main) = patch.main {
            let m = main.trim();
            if !rec.members.iter().any(|x| x == m) {
                return Err(ChannelError::InvalidMain);
            }
            rec.main = m.to_owned();
        } else if !rec.members.iter().any(|x| x == &rec.main) {
            rec.main = rec.members[0].clone();
        }
        if let Some(folder) = patch.folder {
            rec.folder = folder
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        if let Some(level) = patch.level {
            rec.level = level;
        }
        if let Some(director) = patch.director {
            rec.director = director
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        if let Some(pause_ms) = patch.pause_ms {
            rec.pause_ms = pause_ms.filter(|&ms| ms > 0);
        }
        let out = rec.clone();
        self.save()?;
        Ok(out)
    }

    pub fn delete(&mut self, id_or_place: &str) -> Result<ChannelRecord, ChannelError> {
        let key = self.get(id_or_place).ok_or(ChannelError::NotFound)?.id;
        let rec = self.channels.get(&key).ok_or(ChannelError::NotFound)?;
        if rec.pair {
            return Err(ChannelError::ReadOnly);
        }
        let removed = self.channels.remove(&key).ok_or(ChannelError::NotFound)?;
        self.save()?;
        Ok(removed)
    }

    /// Removes `soul_id` from every channel and pair; deletes empty channels and affected pairs.
    /// Returns true when any record changed.
    pub fn remove_member(&mut self, soul_id: &str) -> Result<bool, ChannelError> {
        let mut changed = false;
        let mut to_remove = Vec::new();
        for (id, rec) in &mut self.channels {
            if !rec.members.iter().any(|m| m == soul_id) {
                continue;
            }
            changed = true;
            if rec.pair {
                to_remove.push(id.clone());
                continue;
            }
            rec.members.retain(|m| m != soul_id);
            if rec.members.is_empty() {
                to_remove.push(id.clone());
            } else if rec.main == soul_id {
                rec.main = rec.members[0].clone();
            }
        }
        for id in to_remove {
            self.channels.remove(&id);
        }
        if changed {
            self.save()?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn channel_store_crud_pair_and_member_removal() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut store = ChannelStore::open(dir.path());
        assert_eq!(
            store
                .create("Empty", &[], None, None, ChannelLevel::Called, None, 10)
                .unwrap_err(),
            ChannelError::NoMembers
        );
        let ch = store
            .create(
                "Launch",
                &["default".into(), "writer".into()],
                Some("writer"),
                Some("Work".into()),
                ChannelLevel::Called,
                Some("auto".into()),
                100,
            )
            .unwrap();
        assert!(ch.place.starts_with(CHANNEL_PLACE_PREFIX));
        assert_eq!(ch.main, "writer");

        let pair = store
            .ensure_pair("writer", "default", "Mono & Writer".into(), 120)
            .unwrap();
        assert_eq!(pair.place, "web:pair-default+writer");
        assert!(pair.pair);
        assert_eq!(store.delete(&pair.id).unwrap_err(), ChannelError::ReadOnly);

        // Reload from disk preserves records.
        let mut reopened = ChannelStore::open(dir.path());
        assert_eq!(reopened.list().len(), 2);
        // Deleting main member promotes first remaining and removes pair.
        assert!(reopened.remove_member("writer").unwrap());
        let updated = reopened.get(&ch.id).unwrap();
        assert_eq!(updated.members, vec!["default"]);
        assert_eq!(updated.main, "default");
        assert!(reopened.get(&pair.id).is_none());
        // Deleting last member removes the channel.
        assert!(reopened.remove_member("default").unwrap());
        assert!(reopened.list().is_empty());
    }

    #[test]
    fn a_newer_change_of_the_same_thing_closes_the_older_card() {
        let card = |n: u32, id: &str, input: serde_json::Value| ProposalItem {
            proposal_id: format!("prop-{n}"),
            place: "web:soul".to_owned(),
            soul_id: "soul".to_owned(),
            title: id.to_owned(),
            risk: crate::action_registry::ActionRisk::Normal,
            consequence: None,
            rows: Vec::new(),
            secret: None,
            state: "open".to_owned(),
            pending_changes: vec![crate::action_registry::PendingChange {
                id: id.to_owned(),
                input,
                from: serde_json::Value::Null,
                to: serde_json::Value::Null,
            }],
            undo_records: Vec::new(),
            error: None,
            turn_id: None,
            at_ms: 0,
        };
        let text = |soul: &str, text: &str| json!({ "soul_id": soul, "instructions": text });
        let config = |patch: serde_json::Value| json!({ "plugin_id": "x", "patch": patch });
        let person = |name: &str| json!({ "name": name, "may": "ask" });
        for (id, older, newer, closed) in [
            ("soul.character", text("mia", "a"), text("mia", "b"), true),
            ("soul.character", text("mia", "a"), text("leo", "b"), false),
            (
                "plugin.config",
                config(json!({ "a": 1 })),
                config(json!({ "a": 2, "b": 1 })),
                true,
            ),
            (
                "plugin.config",
                config(json!({ "a": 1 })),
                config(json!({ "b": 1 })),
                false,
            ),
            ("people.allow", person("Wati"), person("Joko"), false),
            (
                "soul.create",
                json!({ "display_name": "Mia" }),
                json!({ "display_name": "Leo" }),
                false,
            ),
        ] {
            let dir = tempfile::tempdir().expect("folder");
            let mut store = ChannelStore::open(dir.path());
            store.put_proposal(card(1, id, older)).expect("older");
            let newer = store.put_proposal(card(2, id, newer)).expect("newer");
            let ids = store.close_replaced(&newer).expect("close");
            assert_eq!(ids == ["prop-1"], closed, "{id}");
            let open = store.proposals_for_place("web:soul");
            let open = open.iter().filter(|card| card.state == "open").count();
            assert_eq!(open, if closed { 1 } else { 2 }, "{id}");
        }
    }
}
