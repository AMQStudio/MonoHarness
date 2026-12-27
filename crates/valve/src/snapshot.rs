//! Pure `(log_seq, t_now)` snapshot state evaluated deterministically by `Valve`.

use std::collections::{BTreeMap, BTreeSet};

use monoharness_core::{EventKind, EventRecord, LogSeq};
use monoharness_protocol::{
    ActionId, ActorId, Audience, CapabilityDescriptor, CapabilityId, DeclassToken, EventId,
    OriginActor, OwnerSigned, PendingApproval, PlaceId, Taint, Time,
};
use serde::{Deserialize, Serialize};

/// Verified place-level room presence attested by a body (`room_presence_ttl_s = 300 s`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttestedPlacePresence {
    pub actor: ActorId,
    pub place: PlaceId,
    pub attested_at: Time,
}

/// Per-wake / per-action scheduling metadata used by budget and monitor guards (`R-46`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WakeDispatchHint {
    pub is_single_shot_promise: bool,
    pub is_recurrence_monitor: bool,
    pub is_proactive_notification: bool,
    pub chain_wakes: u32,
}

/// Request payload for the fourth door (`memory-write`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryWriteRequest {
    pub writer: ActorId,
    pub origin_actor: OriginActor,
    pub taint: Taint,
    pub is_procedure: bool,
    pub owner_signed: bool,
    pub places: Vec<PlaceId>,
    pub audience: Audience,
    pub target_event_id: Option<EventId>,
}

/// A message to a place other than the conversation it comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeaksElsewhere {
    pub action_id: ActionId,
    /// Who reads the destination; `None` when nobody knows.
    pub readers: Option<Audience>,
}

/// A look into one of the owner's things that the owner allows somebody else: this tool with
/// these values, and no others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub tool: String,
    pub with: BTreeMap<String, String>,
    /// The assistant that has the thing; without it, the one that answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
}

/// Values a shared call may have besides those the owner named: where to read on, and the words
/// that would ask for permission.
const FREE_VALUES: &[&str] = &["offset", "limit", "human_prompt"];

impl Share {
    /// Whether `payload` for `tool` is exactly this look.
    #[must_use]
    pub fn covers(&self, tool: &str, payload: &[u8]) -> bool {
        let Ok(serde_json::Value::Object(asked)) = serde_json::from_slice(payload) else {
            return false;
        };
        self.tool == tool
            && (self.with.iter())
                .all(|(key, value)| asked.get(key).and_then(|v| v.as_str()) == Some(value))
            && (asked.keys())
                .all(|key| self.with.contains_key(key) || FREE_VALUES.contains(&key.as_str()))
    }
}

/// The entry of [`ValveSnapshot::limited`] that counts for everybody.
pub const EVERYBODY: &str = "everybody";

/// Pure, replayable `(log_seq, t_now)` snapshot of facts consumed by `Valve`.
///
/// No ambient clock, network, or LLM state is ever consulted outside this snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValveSnapshot {
    pub log_seq: LogSeq,
    pub t_now: Time,
    pub state_epoch: u64,
    pub owner_actor_id: Option<ActorId>,
    pub known_actors: BTreeSet<ActorId>,
    /// People who may only talk and look at what the owner shows them, with what that is.
    #[serde(default)]
    pub limited: BTreeMap<ActorId, Vec<Share>>,
    /// Unregistered senders seen in the event log (guests); rebuilt by replay, never kept only
    /// in process memory.
    #[serde(default)]
    pub guest_actors: BTreeSet<ActorId>,
    pub capabilities: BTreeMap<CapabilityId, CapabilityDescriptor>,
    pub place_presences: Vec<AttestedPlacePresence>,
    pub item_audiences: BTreeMap<EventId, Audience>,
    pub logged_declass_tokens: Vec<OwnerSigned<DeclassToken>>,
    pub daily_tokens_used: u64,
    pub proactive_sent_today: u32,
    pub current_wake_hint: WakeDispatchHint,
    pub action_hints: BTreeMap<ActionId, WakeDispatchHint>,
    pub chain_wake_counts: BTreeMap<EventId, u32>,
    pub pending_approvals: BTreeMap<ActionId, PendingApproval>,
    pub turn_taint: Taint,
    pub quiet_hours_active: bool,

    // Risk, cross-audience, and quiet-hours timezone facts
    pub active_context_audience: Option<Audience>,
    /// The action that speaks outside its own conversation, set right before it is judged.
    #[serde(default)]
    pub speaks_elsewhere: Option<SpeaksElsewhere>,
    /// The network action that goes only to addresses a person or an earlier result named, set
    /// right before it is judged.
    #[serde(default)]
    pub to_known_address: Option<ActionId>,
    /// The action of a turn that trusted words started, set right before it is judged.
    #[serde(default)]
    pub trusted_start: Option<ActionId>,
    /// The action that was chosen before the last words in its turn were read, set right before it
    /// is judged.
    #[serde(default)]
    pub unread_message: Option<ActionId>,
    /// Assistant's configured IANA timezone used for quiet hours and digest slots.
    #[serde(default = "default_utc_tz")]
    pub assistant_timezone: String,
    pub recipient_timezones: BTreeMap<ActorId, String>,

    /// The assistant whose actions are judged.
    #[serde(default = "default_assistant")]
    pub assistant: ActorId,
    // Automated peer loop brake & A2A hop tracking (synced from CoreState)
    pub automated_actors: BTreeSet<ActorId>,
    pub consecutive_automated_turns_by_place: BTreeMap<PlaceId, u32>,
    pub current_a2a_hop: Option<u8>,
    pub action_a2a_hops: BTreeMap<ActionId, u8>,
}

fn default_assistant() -> ActorId {
    ActorId::new("soul")
}

fn default_utc_tz() -> String {
    "UTC".to_owned()
}

impl Default for ValveSnapshot {
    fn default() -> Self {
        Self::new(LogSeq::new(0), Time::from_millis(0))
    }
}

impl ValveSnapshot {
    /// What the owner shows `actor`, who is not the owner.
    pub fn shown_to(&self, actor: &ActorId) -> impl Iterator<Item = &Share> {
        let own = self.limited.get(actor);
        let all = self.limited.get(&ActorId::new(EVERYBODY));
        own.into_iter().chain(all).flatten()
    }

    /// Creates an empty deterministic snapshot at `(log_seq, t_now)`.
    #[must_use]
    pub fn new(log_seq: LogSeq, t_now: Time) -> Self {
        Self {
            log_seq,
            t_now,
            state_epoch: 0,
            owner_actor_id: None,
            known_actors: BTreeSet::new(),
            limited: BTreeMap::new(),
            guest_actors: BTreeSet::new(),
            capabilities: BTreeMap::new(),
            place_presences: Vec::new(),
            item_audiences: BTreeMap::new(),
            logged_declass_tokens: Vec::new(),
            daily_tokens_used: 0,
            proactive_sent_today: 0,
            current_wake_hint: WakeDispatchHint::default(),
            action_hints: BTreeMap::new(),
            chain_wake_counts: BTreeMap::new(),
            pending_approvals: BTreeMap::new(),
            turn_taint: Taint::Trusted,
            quiet_hours_active: false,
            active_context_audience: None,
            speaks_elsewhere: None,
            to_known_address: None,
            trusted_start: None,
            unread_message: None,
            assistant_timezone: default_utc_tz(),
            recipient_timezones: BTreeMap::new(),
            assistant: default_assistant(),
            automated_actors: BTreeSet::new(),
            consecutive_automated_turns_by_place: BTreeMap::new(),
            current_a2a_hop: None,
            action_a2a_hops: BTreeMap::new(),
        }
    }

    /// Returns `true` if `actor` is the configured owner.
    #[must_use]
    pub fn is_owner(&self, actor: &ActorId) -> bool {
        self.owner_actor_id
            .as_ref()
            .is_some_and(|owner| owner == actor)
    }

    /// Registers a verified [`CapabilityDescriptor`] in the snapshot.
    pub fn register_capability(&mut self, desc: CapabilityDescriptor) {
        self.capabilities.insert(desc.id.clone(), desc);
    }

    /// Registers an item's [`Audience`] for Absolute Line 2 enforcement.
    pub fn register_item_audience(&mut self, event_id: EventId, audience: Audience) {
        self.item_audiences.insert(event_id, audience);
    }

    /// Rebuilds `guest_actors` from the event log: every sender of a recorded percept that is
    /// neither the owner, a registered person, the soul, nor an automated peer.
    pub fn replay_guests_from_events(&mut self, events: &[EventRecord], soul_actor_id: &ActorId) {
        for rec in events {
            if rec.kind == EventKind::Percept
                && &rec.actor != soul_actor_id
                && !self.is_owner(&rec.actor)
                && !self.known_actors.contains(&rec.actor)
                && !self.automated_actors.contains(&rec.actor)
            {
                self.guest_actors.insert(rec.actor.clone());
            }
        }
    }

    /// Synchronizes automated peer loop state directly from Core's projection.
    pub fn sync_peer_loop_state(
        &mut self,
        assistant: ActorId,
        automated_actors: BTreeSet<ActorId>,
        consecutive_by_place: BTreeMap<PlaceId, u32>,
    ) {
        self.assistant = assistant;
        self.automated_actors = automated_actors;
        self.consecutive_automated_turns_by_place = consecutive_by_place;
    }
}
