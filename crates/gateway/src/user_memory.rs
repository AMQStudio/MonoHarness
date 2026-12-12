//! Shared User Memory: per-user facts (profile/preferences/context) that
//! every soul with read permission may know, with provenance.
//!
//! This is deliberately separate from each soul's private store
//! (`souls/{soul_id}/`): private soul memory (experiences, personality,
//! commitments, goals, beliefs, habits, raw history, in-flight tasks)
//! never enters this store. A fact here is keyed by the *verified*
//! canonical person id (identity linking happens in the people/identity
//! layer — never by name similarity), carries its origin soul and source
//! event for provenance, and is only injected into a soul's wake context
//! when that soul's registry `user_memory.read` config allows its category.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use monoharness_core::{EventKind, EventRecord, NumericFeatures, Store};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, OriginActor, PlaceId, Taint, Time};
use monoharness_store::{SegmentedStore, StoreConfig};
use serde::{Deserialize, Serialize};

/// Categories a user fact may belong to.
pub const USER_MEMORY_CATEGORIES: [&str; 4] = ["profile", "preference", "fact", "context"];

/// One shared user fact with provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserFact {
    pub person_id: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub text: String,
    pub origin_soul_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_event_id: Option<u64>,
    pub created_ms: u64,
}

/// Append-only shared user-memory store (one per tenant process).
pub struct UserMemoryStore {
    inner: Mutex<SegmentedStore>,
}

impl UserMemoryStore {
    /// Opens (creating if needed) the store under `{data_dir}/user_memory/`.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let store = SegmentedStore::open(StoreConfig::new(data_dir.join("user_memory")))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            inner: Mutex::new(store),
        })
    }

    /// Appends one fact. Callers are responsible for permission checks
    /// (owner socket, or per-soul write permission for promotions).
    pub fn record(&self, fact: &UserFact) -> Result<(), String> {
        let payload = serde_json::to_vec(fact).map_err(|e| e.to_string())?;
        let person = ActorId::new(fact.person_id.clone());
        let rec = EventRecord::new_root(
            EventKind::ActorFacts,
            Time::from_millis(fact.created_ms),
            person.clone(),
            PlaceId::new("gateway:user-memory"),
            Audience::new([person]),
            OriginActor::new(ActorId::new(fact.origin_soul_id.clone())),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(payload),
            Vec::new(),
            None,
        );
        let mut store = self.inner.lock().map_err(|e| e.to_string())?;
        store.append(rec).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Current facts for `persons` in `categories`: keyed facts keep only the
    /// latest value; keyless facts are all retained (chronological, capped).
    pub fn facts_for(&self, persons: &[String], categories: &[String]) -> Vec<UserFact> {
        let Ok(store) = self.inner.lock() else {
            return Vec::new();
        };
        let Ok(events) = store.read_in_order(None, usize::MAX) else {
            return Vec::new();
        };
        let mut keyed: BTreeMap<(String, String, String), UserFact> = BTreeMap::new();
        let mut keyless: Vec<UserFact> = Vec::new();
        for ev in events {
            let Ok(fact) = serde_json::from_slice::<UserFact>(ev.payload.as_bytes()) else {
                continue;
            };
            if !persons.iter().any(|p| p == &fact.person_id)
                || !categories.iter().any(|c| c == &fact.category)
            {
                continue;
            }
            match &fact.key {
                Some(k) => {
                    keyed.insert(
                        (fact.person_id.clone(), fact.category.clone(), k.clone()),
                        fact,
                    );
                }
                None => keyless.push(fact),
            }
        }
        let mut out: Vec<UserFact> = keyed.into_values().collect();
        out.extend(keyless);
        out.sort_by_key(|f| f.created_ms);
        if out.len() > 50 {
            out = out.split_off(out.len() - 50);
        }
        out
    }

    /// Renders facts as a context block for wake injection.
    pub fn format_block(facts: &[UserFact]) -> String {
        let mut lines = vec![
            "[SHARED USER MEMORY]".to_owned(),
            "Background facts about the user(s) in this conversation, with provenance. \
             These are shared across agents; your own experiences, promises, and \
             private history are separate and are not included here."
                .to_owned(),
        ];
        for f in facts {
            lines.push(format!(
                "- [{}|via {}] {}",
                f.category, f.origin_soul_id, f.text
            ));
        }
        lines.join("\n")
    }
}
