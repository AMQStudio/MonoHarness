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

/// The category of what an assistant keeps about somebody it serves (`records.keep`). It is never
/// put into a prompt; only `records.read` shows it.
pub const KEPT_FOR_PEOPLE: &str = "kept";

/// A change of what is kept: the record that goes, and the one that comes.
pub type KeptChange<T> = (Option<u64>, Option<(UserFact, T)>);

/// What came of it: the id of the new record, and what the caller put beside it.
pub type KeptNow<T> = (Option<u64>, Option<T>);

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
        self.record_with_id(fact).map(|_| ())
    }

    /// Appends one fact and returns its persisted event id so callers can attach a
    /// `kept` reference and delete the exact fact later via [`Self::forget_fact`].
    pub fn record_with_id(&self, fact: &UserFact) -> Result<u64, String> {
        let mut store = self.inner.lock().map_err(|e| e.to_string())?;
        Self::record_in(&mut store, fact)
    }

    fn record_in(store: &mut SegmentedStore, fact: &UserFact) -> Result<u64, String> {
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
        let id = store.append(rec).map_err(|e| e.to_string())?;
        Ok(id.as_u64())
    }

    /// What assistants keep about those they serve, each with the id by which it is changed.
    pub fn kept(&self) -> Result<Vec<(u64, UserFact)>, String> {
        let store = self.inner.lock().map_err(|e| e.to_string())?;
        Self::kept_in(&store)
    }

    fn kept_in(store: &SegmentedStore) -> Result<Vec<(u64, UserFact)>, String> {
        let mut facts = Self::active(store)?;
        facts.retain(|(_, fact)| fact.category == KEPT_FOR_PEOPLE);
        Ok(facts)
    }

    /// Changes what is kept. `decide` sees everything that is kept, and nothing else changes it
    /// before the change is written, so two people cannot get what only one can have.
    pub fn change_kept<T, E>(
        &self,
        now_ms: u64,
        decide: impl FnOnce(Vec<(u64, UserFact)>) -> Result<KeptChange<T>, E>,
    ) -> Result<Result<KeptNow<T>, E>, String> {
        let mut store = self.inner.lock().map_err(|e| e.to_string())?;
        let (goes, comes) = match decide(Self::kept_in(&store)?) {
            Ok(change) => change,
            Err(refusal) => return Ok(Err(refusal)),
        };
        // The new one first: a stop in between leaves one too many, never one too few.
        let (id, comes) = match comes {
            Some((fact, more)) => (Some(Self::record_in(&mut store, &fact)?), Some(more)),
            None => (None, None),
        };
        if let Some(goes) = goes {
            Self::forget_in(&mut store, goes, now_ms)?;
        }
        Ok(Ok((id, comes)))
    }

    /// Appends a deletion tombstone for a previously recorded fact id. Returns `Ok(true)` if
    /// an active fact with that id existed and was deleted, `Ok(false)` otherwise.
    pub fn forget_fact(&self, fact_id: u64, now_ms: u64) -> Result<bool, String> {
        let mut store = self.inner.lock().map_err(|e| e.to_string())?;
        Self::forget_in(&mut store, fact_id, now_ms)
    }

    fn forget_in(store: &mut SegmentedStore, fact_id: u64, now_ms: u64) -> Result<bool, String> {
        let events = store
            .read_in_order(None, usize::MAX)
            .map_err(|e| e.to_string())?;
        let mut target_actor: Option<ActorId> = None;
        let mut already_deleted = false;
        for ev in &events {
            if ev.kind != EventKind::ActorFacts {
                continue;
            }
            if ev.id.as_u64() == fact_id
                && serde_json::from_slice::<UserFact>(ev.payload.as_bytes()).is_ok()
            {
                target_actor = Some(ev.actor.clone());
            } else if let Ok(v) = serde_json::from_slice::<serde_json::Value>(ev.payload.as_bytes())
                && v.get("deleted_fact_id").and_then(serde_json::Value::as_u64) == Some(fact_id)
            {
                already_deleted = true;
            }
        }
        let Some(person) = target_actor else {
            return Ok(false);
        };
        if already_deleted {
            return Ok(false);
        }
        let payload = serde_json::to_vec(&serde_json::json!({ "deleted_fact_id": fact_id }))
            .map_err(|e| e.to_string())?;
        let rec = EventRecord::new_root(
            EventKind::ActorFacts,
            Time::from_millis(now_ms),
            person.clone(),
            PlaceId::new("gateway:user-memory"),
            Audience::new([person]),
            OriginActor::new(ActorId::new("owner")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(payload),
            Vec::new(),
            None,
        );
        store.append(rec).map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Current facts for `persons` in `categories`: keyed facts keep only the
    /// latest value; keyless facts are all retained (chronological, capped).
    pub fn facts_for(&self, persons: &[String], categories: &[String]) -> Vec<UserFact> {
        self.collect_facts(Some(persons), Some(categories), Some(50))
    }

    /// All current facts, optionally filtered by `person_id` and `categories`.
    pub fn all_facts(
        &self,
        person_id: Option<&str>,
        categories: Option<&[String]>,
    ) -> Vec<UserFact> {
        let persons_owned: Option<Vec<String>> = person_id.map(|p| vec![p.to_owned()]);
        self.collect_facts(persons_owned.as_deref(), categories, None)
    }

    /// Every fact that was not deleted, in the order in which it was recorded, with its id.
    fn active(store: &SegmentedStore) -> Result<Vec<(u64, UserFact)>, String> {
        let events = store
            .read_in_order(None, usize::MAX)
            .map_err(|e| e.to_string())?;
        let facts = || (events.iter()).filter(|ev| ev.kind == EventKind::ActorFacts);
        let deleted: std::collections::BTreeSet<u64> = facts()
            .filter_map(|ev| {
                let change: serde_json::Value =
                    serde_json::from_slice(ev.payload.as_bytes()).ok()?;
                change.get("deleted_fact_id")?.as_u64()
            })
            .collect();
        Ok(facts()
            .filter(|ev| !deleted.contains(&ev.id.as_u64()))
            .filter_map(|ev| {
                let fact = serde_json::from_slice(ev.payload.as_bytes()).ok()?;
                Some((ev.id.as_u64(), fact))
            })
            .collect())
    }

    /// Every `KEPT_FOR_PEOPLE` fact that was deleted (cancelled), with its id and cancellation timestamp.
    pub fn cancelled_kept(&self) -> Result<Vec<(u64, UserFact, u64)>, String> {
        let store = self.inner.lock().map_err(|_| "lock poisoned".to_owned())?;
        let events = store
            .read_in_order(None, usize::MAX)
            .map_err(|e| e.to_string())?;
        let facts = || (events.iter()).filter(|ev| ev.kind == EventKind::ActorFacts);
        let mut deleted_at: BTreeMap<u64, u64> = BTreeMap::new();
        for ev in facts() {
            if let Ok(change) = serde_json::from_slice::<serde_json::Value>(ev.payload.as_bytes())
                && let Some(id) = change.get("deleted_fact_id").and_then(serde_json::Value::as_u64)
            {
                deleted_at.entry(id).or_insert(ev.timestamp_ms.as_millis());
            }
        }
        Ok(facts()
            .filter_map(|ev| {
                let cancelled_ms = *deleted_at.get(&ev.id.as_u64())?;
                let fact: UserFact = serde_json::from_slice(ev.payload.as_bytes()).ok()?;
                (fact.category == KEPT_FOR_PEOPLE && !fact.text.contains('\0'))
                    .then_some((ev.id.as_u64(), fact, cancelled_ms))
            })
            .collect())
    }

    fn collect_facts(
        &self,
        persons: Option<&[String]>,
        categories: Option<&[String]>,
        cap: Option<usize>,
    ) -> Vec<UserFact> {
        let Ok(store) = self.inner.lock() else {
            return Vec::new();
        };
        let Ok(active) = Self::active(&store) else {
            return Vec::new();
        };
        let mut keyed: BTreeMap<(String, String, String), UserFact> = BTreeMap::new();
        let mut keyless: Vec<UserFact> = Vec::new();
        for (_, fact) in active {
            // Up to v0.1.0-rc.3 how much an assistant is trusted was kept here too, as bytes.
            if fact.text.contains('\0') {
                continue;
            }
            if let Some(p) = persons
                && !p.iter().any(|id| id == &fact.person_id)
            {
                continue;
            }
            if let Some(c) = categories
                && !c.iter().any(|cat| cat == &fact.category)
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
        if let Some(limit) = cap
            && out.len() > limit
        {
            out = out.split_off(out.len() - limit);
        }
        out
    }

    /// Distinct actor ids present in the shared user-memory store.
    pub fn list_actors(&self) -> Result<Vec<ActorId>, String> {
        let store = self.inner.lock().map_err(|e| e.to_string())?;
        store.store_actors().map_err(|e| e.to_string())
    }

    /// Erasable-event count for `actors` (`None` = all) in the shared user-memory store.
    pub fn inventory_events(&self, actors: Option<&[ActorId]>) -> Result<u64, String> {
        let store = self.inner.lock().map_err(|e| e.to_string())?;
        store.inventory_events(actors).map_err(|e| e.to_string())
    }

    /// Atomically erases all shared user-memory facts matching `actors`, appends a
    /// `HardForget` tombstone, rewrites segments/snapshots, and verifies zero raw byte residue.
    pub fn hard_forget_actors(
        &self,
        actors: &[ActorId],
        reason: &str,
        now: Time,
    ) -> Result<monoharness_core::HardForgetReport, String> {
        if actors.is_empty() {
            return Ok(monoharness_core::HardForgetReport {
                epoch: 0,
                erased_event_ids: Vec::new(),
                byte_scan_clean: true,
            });
        }
        let mut store = self.inner.lock().map_err(|e| e.to_string())?;
        store
            .hard_forget_actors(actors, reason, now)
            .map_err(|e| e.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Many ask for the same at once: one gets it, and the others see that it is gone.
    #[test]
    fn what_only_one_can_have_goes_to_one_of_many_who_ask_at_once() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let store = UserMemoryStore::open(dir.path()).expect("open user memory");
        let start = std::sync::Barrier::new(8);
        let ask = &|who: usize| {
            start.wait();
            let asked = store.change_kept(1, |there| {
                if !there.is_empty() {
                    return Err(());
                }
                let fact = UserFact {
                    person_id: format!("guest-{who}"),
                    category: KEPT_FOR_PEOPLE.to_owned(),
                    key: None,
                    text: "16:00".to_owned(),
                    origin_soul_id: "bot".to_owned(),
                    source_event_id: None,
                    created_ms: 1,
                };
                Ok((None, Some((fact, ()))))
            });
            asked.expect("the store works").is_ok()
        };
        let got = std::thread::scope(|scope| {
            let asks: Vec<_> = (0..8).map(|who| scope.spawn(move || ask(who))).collect();
            let answers = asks.into_iter().map(|ask| ask.join().expect("no panic"));
            answers.filter(|got| *got).count()
        });
        assert_eq!(got, 1);
        drop(store);
        let again = UserMemoryStore::open(dir.path()).expect("open again");
        assert_eq!(again.kept().expect("kept").len(), 1, "also after a restart");
    }

    #[test]
    fn hard_forget_scrubs_person_facts_with_zero_residue_and_preserves_others() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let store = UserMemoryStore::open(dir.path()).expect("open user memory");
        store
            .record(&UserFact {
                person_id: "per_alice".to_owned(),
                category: "fact".to_owned(),
                key: Some("secret_tag".to_owned()),
                text: "ALICE_PRIVATE_SENSITIVE_STRING_9981".to_owned(),
                origin_soul_id: "bot-a".to_owned(),
                source_event_id: Some(7),
                created_ms: 1_000,
            })
            .expect("record alice");
        store
            .record(&UserFact {
                person_id: "per_bob".to_owned(),
                category: "preference".to_owned(),
                key: None,
                text: "BOB_SURVIVING_FACT_1122".to_owned(),
                origin_soul_id: "soul".to_owned(),
                source_event_id: None,
                created_ms: 1_001,
            })
            .expect("record bob");

        let actors = store.list_actors().expect("list actors");
        assert!(actors.contains(&ActorId::new("per_alice")));
        assert!(actors.contains(&ActorId::new("per_bob")));
        assert_eq!(
            store
                .inventory_events(Some(&[ActorId::new("per_alice")]))
                .expect("inv alice"),
            1
        );

        let report = store
            .hard_forget_actors(
                &[ActorId::new("per_alice")],
                "memory_reset:person",
                Time::from_millis(2_000),
            )
            .expect("hard forget alice");
        assert!(report.byte_scan_clean, "byte scan must be clean");
        assert_eq!(report.erased_event_ids.len(), 1);
        assert!(
            store
                .facts_for(&["per_alice".to_owned()], &["fact".to_owned()])
                .is_empty()
        );
        let bob_facts = store.facts_for(&["per_bob".to_owned()], &["preference".to_owned()]);
        assert_eq!(bob_facts.len(), 1);
        assert_eq!(bob_facts[0].text, "BOB_SURVIVING_FACT_1122");

        // Verify raw disk files under {data_dir}/user_memory contain zero residue of Alice's fact.
        let um_dir = dir.path().join("user_memory");
        let hits = monoharness_store::raw_byte_scan_dir(
            &um_dir,
            &[b"ALICE_PRIVATE_SENSITIVE_STRING_9981"],
        )
        .expect("byte scan");
        assert!(hits.is_empty(), "raw disk residue found: {hits:?}");

        // Reopen from disk and confirm Alice's fact never resurrects.
        drop(store);
        let reopened = UserMemoryStore::open(dir.path()).expect("reopen");
        assert!(reopened.all_facts(Some("per_alice"), None).is_empty());
        assert_eq!(reopened.all_facts(Some("per_bob"), None).len(), 1);
    }
}
