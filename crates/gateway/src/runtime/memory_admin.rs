//! Event reads, session seeding, promises, commitments, memory stats, and hard forget.

use super::*;

/// One active promise expectation projected for clients (`promises.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromiseListItem {
    /// Expectation event id as a decimal string.
    pub id: String,
    /// Due time (epoch ms).
    pub due_ms: u64,
    /// Expiry time (epoch ms).
    pub expiry_ms: u64,
    /// Due time reached (stored flag or `now >= due_ms`) while still active.
    pub overdue: bool,
    /// Core already woke this expectation at its due time.
    pub due_woken: bool,
    /// Places the promise is bound to (TUI chats map by `place_id`).
    pub places: Vec<String>,
    /// People the promise involves.
    pub people: Vec<String>,
    /// Expectation condition text (label source; clients truncate).
    pub condition: String,
}

/// Projects active Promise-kind expectations from the book, sorted by due.
#[must_use]
pub fn promise_list_items(book: &ExpectationBook, now_ms: u64) -> Vec<PromiseListItem> {
    let mut items: Vec<PromiseListItem> = book
        .expectations
        .values()
        .filter(|r| r.kind == ExpectKind::Promise && r.is_active())
        .map(|r| PromiseListItem {
            id: r.expectation_id.as_u64().to_string(),
            due_ms: r.due_ms.as_millis(),
            expiry_ms: r.expiry_ms.as_millis(),
            overdue: r.is_overdue || now_ms >= r.due_ms.as_millis(),
            due_woken: r.due_woken,
            places: r.places.iter().map(|p| p.as_str().to_owned()).collect(),
            people: r.people.iter().map(|a| a.as_str().to_owned()).collect(),
            condition: r.condition.clone(),
        })
        .collect();
    items.sort_by_key(|i| i.due_ms);
    items
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitmentListItem {
    pub id: String,
    pub expectation_id: u64,
    pub kind: ExpectKind,
    pub state: monoharness_core::ExpectationLifecycleState,
    pub due_ms: u64,
    pub expiry_ms: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub overdue: bool,
    pub due_woken: bool,
    pub places: Vec<String>,
    pub people: Vec<String>,
    pub condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<monoharness_protocol::RecurrenceSpec>,
}

/// Projects expectations from `book`, optionally filtered by `kind` and active status.
#[must_use]
pub fn commitment_list_items(
    book: &ExpectationBook,
    kind_filter: Option<ExpectKind>,
    include_inactive: bool,
    now_ms: u64,
) -> Vec<CommitmentListItem> {
    let mut items: Vec<CommitmentListItem> = book
        .expectations
        .values()
        .filter(|r| kind_filter.is_none_or(|k| r.kind == k) && (include_inactive || r.is_active()))
        .map(|r| CommitmentListItem {
            id: r.expectation_id.as_u64().to_string(),
            expectation_id: r.expectation_id.as_u64(),
            kind: r.kind,
            state: r.state,
            due_ms: r.due_ms.as_millis(),
            expiry_ms: r.expiry_ms.as_millis(),
            created_at_ms: r.created_at_ms.as_millis(),
            updated_at_ms: r.updated_at_ms.as_millis(),
            overdue: r.is_overdue || (r.is_active() && now_ms >= r.due_ms.as_millis()),
            due_woken: r.due_woken,
            places: r.places.iter().map(|p| p.as_str().to_owned()).collect(),
            people: r.people.iter().map(|a| a.as_str().to_owned()).collect(),
            condition: r.condition.clone(),
            recurrence: r.recurrence.clone(),
        })
        .collect();
    items.sort_by_key(|i| i.due_ms);
    items
}

pub(super) fn handle_commitment_op<S: Store>(
    core: Option<&mut Core<S>>,
    op: CommitmentOp,
    now: Time,
) {
    match op {
        CommitmentOp::List {
            kind,
            include_inactive,
            reply,
        } => {
            let items = core.map_or_else(Vec::new, |c| {
                commitment_list_items(
                    &c.state().expectation_book,
                    kind,
                    include_inactive,
                    now.as_millis(),
                )
            });
            let _ = reply.send(Ok(items));
        }
        CommitmentOp::Open {
            place,
            kind,
            due_ms,
            expiry_ms,
            condition,
            recurrence,
            reply,
        } => {
            let res = core.map_or(Ok(0), |c| {
                open_commitment_on_core(
                    c, place, kind, due_ms, expiry_ms, condition, recurrence, now,
                )
            });
            let _ = reply.send(res);
        }
        CommitmentOp::Update {
            expectation_id,
            to_state,
            condition,
            due_ms,
            expiry_ms,
            reply,
        } => {
            let res = core.map_or(Ok(false), |c| {
                update_commitment_on_core(
                    c,
                    expectation_id,
                    to_state,
                    condition,
                    due_ms,
                    expiry_ms,
                    now,
                )
            });
            let _ = reply.send(res);
        }
        CommitmentOp::IngestLessons { report, reply } => {
            let count = core.map_or(0, |c| {
                let aud = Audience::new([c.state().soul_actor_id.clone()]);
                monoharness_core::ingest_task_report_lessons(c, &report, aud, Taint::Trusted, now)
            });
            let _ = reply.send(Ok(count));
        }
    }
}

/// Real per-soul memory counters read from the soul's live `CoreState` / store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulMemoryStats {
    pub memory_events: usize,
    pub memory_facts: usize,
    pub memory_embeddings: usize,
}

pub(super) fn cold_soul_store_dirs(
    data_root: &std::path::Path,
    souls: &std::collections::BTreeMap<String, Soul>,
) -> Vec<(String, std::path::PathBuf)> {
    if data_root.as_os_str().is_empty() {
        return Vec::new();
    }
    let souls_dir = data_root.join("souls");
    let Ok(entries) = std::fs::read_dir(&souls_dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("hot.db").is_file() {
            continue;
        }
        let sid = entry.file_name().to_string_lossy().into_owned();
        if sid == crate::souls::DEFAULT_SOUL_ID || souls.contains_key(&sid) {
            continue;
        }
        dirs.push((sid, path));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    dirs
}

pub(super) fn list_all_store_actors(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
) -> Result<Vec<ActorId>, GatewayError> {
    let mut set = std::collections::BTreeSet::new();
    for soul in souls.values() {
        for actor in soul
            .core
            .store()
            .store_actors()
            .map_err(GatewayError::from)?
        {
            set.insert(actor);
        }
    }
    for (_sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, souls) {
        let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
        for actor in store.store_actors().map_err(GatewayError::from)? {
            set.insert(actor);
        }
    }
    if let Some(um) = &ctx.user_memory {
        for actor in um.list_actors().map_err(GatewayError::Store)? {
            set.insert(actor);
        }
    }
    Ok(set.into_iter().collect())
}

pub(super) fn core_memory_stats(core: &SoulCore) -> SoulMemoryStats {
    let st = core.state();
    let memory_events = st.memory_entries.values().filter(|m| !m.erased).count();
    let belief_facts = st
        .belief_book
        .beliefs
        .values()
        .filter(|b| !b.erased)
        .count();
    let gist_facts = st
        .memory_entries
        .values()
        .filter(|m| !m.erased && m.is_gist)
        .count();
    let memory_embeddings = st
        .memory_entries
        .values()
        .filter(|m| !m.erased && !m.embeddings.is_empty())
        .count();
    SoulMemoryStats {
        memory_events,
        memory_facts: belief_facts.saturating_add(gist_facts),
        memory_embeddings,
    }
}

pub(super) fn collect_all_souls_memory_stats(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
) -> std::collections::BTreeMap<String, SoulMemoryStats> {
    let mut out = std::collections::BTreeMap::new();
    for (sid, soul) in souls {
        out.insert(sid.clone(), core_memory_stats(&soul.core));
    }
    for (sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, souls) {
        if let Ok(store) = SegmentedStore::open(StoreConfig::new(dir))
            && let Ok(events) = store.inventory_events(None)
        {
            out.insert(
                sid,
                SoulMemoryStats {
                    memory_events: usize::try_from(events).unwrap_or(usize::MAX),
                    memory_facts: 0,
                    memory_embeddings: 0,
                },
            );
        }
    }
    out
}

pub(super) fn inventory_all_stores(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    actors: Option<&[ActorId]>,
) -> Result<u64, GatewayError> {
    let mut total = 0u64;
    for soul in souls.values() {
        let count = soul
            .core
            .store()
            .inventory_events(actors)
            .map_err(GatewayError::from)?;
        total = total.saturating_add(count);
    }
    for (_sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, souls) {
        let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
        total = total.saturating_add(store.inventory_events(actors).map_err(GatewayError::from)?);
    }
    if let Some(um) = &ctx.user_memory {
        total = total.saturating_add(um.inventory_events(actors).map_err(GatewayError::Store)?);
    }
    Ok(total)
}

pub(super) fn hard_forget_all_stores(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    ctx: &mut OwnerTaskContext,
    actors: &[ActorId],
    reason: &str,
) -> Result<monoharness_core::HardForgetReport, GatewayError> {
    let now = ctx.clock.now();
    if actors.is_empty() {
        let epoch = souls
            .get(crate::souls::DEFAULT_SOUL_ID)
            .expect("default soul always present")
            .core
            .state()
            .epoch;
        return Ok(monoharness_core::HardForgetReport {
            epoch,
            erased_event_ids: Vec::new(),
            byte_scan_clean: true,
        });
    }
    let actors_vec = actors.to_vec();
    let reason_owned = reason.to_owned();
    let mut default_epoch = 0u64;
    let mut erased_event_ids = Vec::new();
    let mut byte_scan_clean = true;

    for (sid, soul) in souls.iter_mut() {
        let report = soul
            .core
            .store_mut()
            .hard_forget_actors(actors, reason, now)
            .map_err(GatewayError::from)?;
        soul.core
            .hard_forget(Vec::new(), actors_vec.clone(), reason_owned.clone(), now)
            .map_err(GatewayError::from)?;
        soul.doors.sync_state_epoch(soul.core.state().epoch);
        if sid == crate::souls::DEFAULT_SOUL_ID {
            default_epoch = report.epoch;
        }
        erased_event_ids.extend(report.erased_event_ids);
        byte_scan_clean &= report.byte_scan_clean;
    }

    for (_sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, souls) {
        let mut store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
        let report = store
            .hard_forget_actors(actors, reason, now)
            .map_err(GatewayError::from)?;
        erased_event_ids.extend(report.erased_event_ids);
        byte_scan_clean &= report.byte_scan_clean;
    }

    if let Some(um) = &ctx.user_memory {
        let report = um
            .hard_forget_actors(actors, reason, now)
            .map_err(GatewayError::Store)?;
        erased_event_ids.extend(report.erased_event_ids);
        byte_scan_clean &= report.byte_scan_clean;
    }

    Ok(monoharness_core::HardForgetReport {
        epoch: default_epoch,
        erased_event_ids,
        byte_scan_clean,
    })
}

pub(super) fn read_events_for_soul_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    soul_id: &str,
) -> Result<Vec<EventRecord>, GatewayError> {
    if let Some(soul) = souls.get(soul_id) {
        return soul
            .core
            .store()
            .read_in_order(None, usize::MAX)
            .map_err(GatewayError::from);
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(Vec::new());
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    store
        .read_in_order(None, usize::MAX)
        .map_err(GatewayError::from)
}

pub(super) fn read_events_after_seq_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    soul_id: &str,
    after: Option<monoharness_core::LogSeq>,
    limit: usize,
) -> Result<(u64, Vec<EventRecord>), GatewayError> {
    if let Some(soul) = souls.get(soul_id) {
        let last = soul
            .core
            .store()
            .last_seq()
            .map_err(GatewayError::from)?
            .as_u64();
        let events = soul
            .core
            .store()
            .read_after_seq(after, limit)
            .map_err(GatewayError::from)?;
        return Ok((last, events));
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok((0, Vec::new()));
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok((0, Vec::new()));
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    let last = store.last_seq().map_err(GatewayError::from)?.as_u64();
    let events = store
        .read_after_seq(after, limit)
        .map_err(GatewayError::from)?;
    Ok((last, events))
}

pub(super) fn last_event_at_place_for_soul_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    soul_id: &str,
    place: &PlaceId,
) -> Result<Option<EventRecord>, GatewayError> {
    const PLACE_KINDS: [EventKind; 5] = [
        EventKind::Percept,
        EventKind::Action,
        EventKind::Receipt,
        EventKind::Verdict,
        EventKind::ExpectationOpened,
    ];
    let last = |store: &dyn Store| {
        store
            .read_place_tail(place, &PLACE_KINDS, None, 1)
            .map(|mut rows| rows.pop())
            .map_err(GatewayError::from)
    };
    if let Some(soul) = souls.get(soul_id) {
        return last(soul.core.store());
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(None);
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(None);
    }
    last(&SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?)
}

pub(super) fn last_seq_for_soul_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    soul_id: &str,
) -> Result<u64, GatewayError> {
    if let Some(soul) = souls.get(soul_id) {
        return Ok(soul
            .core
            .store()
            .last_seq()
            .map_err(GatewayError::from)?
            .as_u64());
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(0);
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(0);
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    Ok(store.last_seq().map_err(GatewayError::from)?.as_u64())
}

pub(super) fn get_event_for_soul_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    soul_id: &str,
    id: EventId,
) -> Result<Option<EventRecord>, GatewayError> {
    if let Some(soul) = souls.get(soul_id) {
        return soul.core.store().get(id).map_err(GatewayError::from);
    }
    if soul_id == crate::souls::DEFAULT_SOUL_ID || ctx.soul_data_root.as_os_str().is_empty() {
        return Ok(None);
    }
    let dir = ctx.soul_data_root.join("souls").join(soul_id);
    if !dir.join("hot.db").is_file() {
        return Ok(None);
    }
    let store = SegmentedStore::open(StoreConfig::new(dir)).map_err(GatewayError::from)?;
    store.get(id).map_err(GatewayError::from)
}

pub(super) fn seed_session_messages_on_core<S: Store>(
    core: &mut Core<S>,
    soul_id: &str,
    place: &str,
    owner_actor: &ActorId,
    items: &[SeedSessionMessage],
) -> Result<usize, GatewayError> {
    let audience =
        monoharness_protocol::Audience::new([owner_actor.clone(), ActorId::new(soul_id)]);
    let place_id = PlaceId::new(place);
    let mut written = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        let ts = Time::from_millis(item.timestamp_ms);
        let taint = if item.untrusted {
            Taint::Untrusted
        } else {
            Taint::Trusted
        };
        let is_assistant = item.role.eq_ignore_ascii_case("assistant")
            || item.role.eq_ignore_ascii_case("model")
            || item.role.eq_ignore_ascii_case("bot");
        let rec = if is_assistant {
            let act_id =
                monoharness_protocol::ActionId::new(format!("seed-{idx}-{}", item.timestamp_ms));
            let origin_actor = if item.untrusted {
                ActorId::new(format!(
                    "import:{}",
                    item.source.as_deref().unwrap_or("external")
                ))
            } else {
                ActorId::new(soul_id)
            };
            EventRecord::new_root(
                EventKind::Action,
                ts,
                ActorId::new("soul"),
                place_id.clone(),
                audience.clone(),
                monoharness_protocol::OriginActor::new(origin_actor),
                taint,
                monoharness_core::NumericFeatures::default(),
                monoharness_protocol::OpaquePayload(text.as_bytes().to_vec()),
                Vec::new(),
                Some(monoharness_core::EventDetail::Action {
                    action_id: act_id,
                    capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
                    h_act: None,
                    correlation_id: None,
                }),
            )
        } else {
            let origin_actor = if item.untrusted {
                ActorId::new(format!(
                    "import:{}",
                    item.source.as_deref().unwrap_or("external")
                ))
            } else {
                owner_actor.clone()
            };
            EventRecord::new_root(
                EventKind::Percept,
                ts,
                owner_actor.clone(),
                place_id.clone(),
                audience.clone(),
                monoharness_protocol::OriginActor::new(origin_actor),
                taint,
                monoharness_core::NumericFeatures::default(),
                monoharness_protocol::OpaquePayload(text.as_bytes().to_vec()),
                Vec::new(),
                None,
            )
        };
        core.append_seeded_event(rec)?;
        written += 1;
    }
    Ok(written)
}

pub(super) fn seed_session_messages_inner(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    soul_id: &str,
    place: &str,
    owner_actor: &ActorId,
    items: &[SeedSessionMessage],
) -> Result<usize, GatewayError> {
    match souls.get_mut(soul_id) {
        Some(soul) => {
            seed_session_messages_on_core(&mut soul.core, soul_id, place, owner_actor, items)
        }
        None => Err(GatewayError::Core(format!("unknown soul '{soul_id}'"))),
    }
}

pub(super) fn extract_plain_message_text(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let trimmed = raw.trim();
    if trimmed.starts_with('{')
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        for key in ["text", "content", "body", "caption", "message"] {
            if let Some(s) = v.get(key).and_then(serde_json::Value::as_str)
                && !s.trim().is_empty()
            {
                return s.trim().to_owned();
            }
        }
    }
    trimmed.to_owned()
}

fn snippet_around_query(text: &str, query: &str, max_chars: usize) -> String {
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= max_chars {
        return clean;
    }
    let lowered = clean.to_lowercase();
    let needle = query
        .split_whitespace()
        .map(str::to_lowercase)
        .find(|t| !t.is_empty() && lowered.contains(t));
    let start_char = needle
        .and_then(|n| lowered.find(&n))
        .map(|byte_idx| clean[..byte_idx].chars().count())
        .map_or(0, |hit| hit.saturating_sub(max_chars / 3));
    let end_char = (start_char + max_chars).min(chars.len());
    let adjusted_start = end_char.saturating_sub(max_chars);
    let mut out = String::new();
    if adjusted_start > 0 {
        out.push('…');
    }
    out.extend(&chars[adjusted_start..end_char]);
    if end_char < chars.len() {
        out.push('…');
    }
    out
}

fn is_internal_search_place(place: &str) -> bool {
    place.is_empty()
        || place == "sys"
        || place.starts_with("core:")
        || place.starts_with("task:")
        || place.starts_with("internal:")
}

pub(super) fn search_messages_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    query: &str,
    owner_actor: &ActorId,
    limit: usize,
) -> Result<Vec<crate::runtime::handle::MessageSearchHit>, GatewayError> {
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let per_store_limit = limit.saturating_mul(4).clamp(50, 200);
    let mut hits: Vec<crate::runtime::handle::MessageSearchHit> = Vec::new();
    let mut seen: std::collections::BTreeSet<(String, u64, String, String)> =
        std::collections::BTreeSet::new();

    let mut collect_from_store =
        |soul_id: &str,
         store: &dyn Store,
         erased_check: Option<&std::collections::BTreeMap<EventId, monoharness_core::MemoryEntry>>| {
            let Ok(ids) = store.search_message_ids_by_text(trimmed, per_store_limit) else {
                return;
            };
            for eid in ids {
                let Ok(Some(rec)) = store.get(eid) else {
                    continue;
                };
                if erased_check
                    .and_then(|m| m.get(&rec.id))
                    .is_some_and(|e| e.erased)
                {
                    continue;
                }
                let place = rec.place.as_str();
                if is_internal_search_place(place) {
                    continue;
                }
                if !rec.audience.members.contains(owner_actor) {
                    continue;
                }
                let hit_soul = match rec.kind {
                    EventKind::Percept if rec.actor == *owner_actor => "person".to_owned(),
                    EventKind::Action => match &rec.detail {
                        Some(monoharness_core::EventDetail::Action { capability_id, .. })
                            if capability_id.as_str() == "chat.speak" =>
                        {
                            soul_id.to_owned()
                        }
                        _ => continue,
                    },
                    _ => continue,
                };
                let text = extract_plain_message_text(rec.payload.as_bytes());
                if text.is_empty() {
                    continue;
                }
                let ts = rec.timestamp_ms.as_millis();
                let dedup_key = (place.to_owned(), ts, hit_soul.clone(), text.clone());
                if !seen.insert(dedup_key) {
                    continue;
                }
                hits.push(crate::runtime::handle::MessageSearchHit {
                    place: place.to_owned(),
                    message_id: rec.seq.as_u64(),
                    soul_id: hit_soul,
                    text: snippet_around_query(&text, trimmed, 140),
                    timestamp_ms: ts,
                });
            }
        };

    for (sid, soul) in souls {
        collect_from_store(sid, soul.core.store(), Some(&soul.core.state().memory_entries));
    }
    for (sid, dir) in cold_soul_store_dirs(&ctx.soul_data_root, souls) {
        if let Ok(store) = SegmentedStore::open(StoreConfig::new(dir)) {
            collect_from_store(&sid, &store, None);
        }
    }

    hits.sort_by(|a, b| {
        b.timestamp_ms
            .cmp(&a.timestamp_ms)
            .then_with(|| b.message_id.cmp(&a.message_id))
    });
    hits.truncate(limit.clamp(1, 50));
    Ok(hits)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_channel_link_inner(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    soul_id: &str,
    place: &str,
    owner_actor: &ActorId,
    linked_place: &str,
    linked_title: &str,
    text: &str,
    timestamp_ms: u64,
) -> Result<u64, GatewayError> {
    let soul = souls
        .get_mut(soul_id)
        .ok_or_else(|| GatewayError::Core(format!("unknown soul '{soul_id}'")))?;
    let soul_actor = soul.core.state().soul_actor_id.clone();
    let payload = serde_json::json!({
        "linked_place": linked_place,
        "linked_title": linked_title,
        "text": text,
    })
    .to_string();
    let eid = soul
        .core
        .record_channel_link(
            PlaceId::new(place),
            Audience::new([owner_actor.clone(), soul_actor]),
            &payload,
            Time::from_millis(timestamp_ms),
        )
        .map_err(|e| GatewayError::Core(e.to_string()))?;
    Ok(eid.as_u64())
}

pub(super) fn list_learned_skills_for_soul_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    soul_id: &str,
) -> Result<Vec<crate::skills::LearnedSkillSummary>, GatewayError> {
    match souls.get(soul_id) {
        Some(soul) => Ok(crate::skills::collect_learned_skills(
            &soul.core.state().skill_book,
        )),
        None => Ok(Vec::new()),
    }
}

pub(super) fn list_promises_for_soul_inner(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    soul_id: &str,
) -> Result<Vec<PromiseListItem>, GatewayError> {
    let now_ms = ctx.clock.now().as_millis();
    match souls.get(soul_id) {
        Some(soul) => Ok(promise_list_items(
            &soul.core.state().expectation_book,
            now_ms,
        )),
        None => Ok(Vec::new()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn open_commitment_on_core<S: Store>(
    core: &mut Core<S>,
    place: PlaceId,
    kind: ExpectKind,
    due_ms: Time,
    expiry_ms: Time,
    condition: String,
    recurrence: Option<monoharness_protocol::RecurrenceSpec>,
    now: Time,
) -> Result<u64, GatewayError> {
    let exp_id = EventId::new(core.state().last_seq.as_u64().saturating_add(1).max(1));
    let soul = core.state().soul_actor_id.clone();
    let rec = EventRecord::new_root(
        EventKind::ExpectationOpened,
        now,
        soul.clone(),
        place.clone(),
        Audience::new([soul]),
        OriginActor::new(ActorId::new("core")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(monoharness_core::EventDetail::ExpectationRecordOpened {
            expectation_id: exp_id,
            origin_event_id: exp_id,
            target_event_id: exp_id,
            kind,
            places: vec![place],
            people: Vec::new(),
            domain: None,
            condition,
            condition_embeddings: Vec::new(),
            due_ms,
            expiry_ms,
            recurrence,
            promise_meta: None,
            urgency_weight: 1.0,
            action_id: None,
            capability_id: None,
            channel: None,
            lat_min_ms: 0,
            lat_max_ms: 0,
            delta_pred: None,
            sigma_channel: None,
            correlation_id: None,
            declared_sensor: false,
            act_embeddings: Vec::new(),
            expected_reply_embeddings: Vec::new(),
            is_judged_silence: false,
            silence_propensity: None,
            silence_sender: None,
            stakes: 0.0,
            medium: None,
            about_ids: Vec::new(),
            accept_done_receipt: false,
            expected_latency_ms: 0,
        }),
    );
    core.append_seeded_event(rec)?;
    Ok(exp_id.as_u64())
}

pub(super) fn update_commitment_on_core<S: Store>(
    core: &mut Core<S>,
    expectation_id: EventId,
    to_state: Option<monoharness_core::ExpectationLifecycleState>,
    condition: Option<String>,
    due_ms: Option<Time>,
    expiry_ms: Option<Time>,
    now: Time,
) -> Result<bool, GatewayError> {
    let Some(ex) = core
        .state()
        .expectation_book
        .expectations
        .get(&expectation_id)
        .cloned()
    else {
        return Ok(false);
    };
    let place = ex
        .places
        .first()
        .cloned()
        .unwrap_or_else(|| PlaceId::new("core:commitments"));
    let soul = core.state().soul_actor_id.clone();
    let emit = |core: &mut Core<S>, detail| {
        core.append_seeded_event(EventRecord::new_root(
            EventKind::ExpectationChanged,
            now,
            soul.clone(),
            place.clone(),
            ex.audience.clone(),
            OriginActor::new(ActorId::new("core")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(detail),
        ))
    };
    if condition.is_some() || due_ms.is_some() || expiry_ms.is_some() {
        emit(
            core,
            monoharness_core::EventDetail::ExpectationRevised {
                expectation_id,
                wake_event_id: expectation_id,
                new_version: ex.version.saturating_add(1),
                condition,
                due_ms,
                expiry_ms,
                places: ex.places.clone(),
                people: ex.people.clone(),
                domain: None,
            },
        )?;
    }
    if let Some(to_state) = to_state {
        emit(
            core,
            monoharness_core::EventDetail::ExpectationTransition {
                expectation_id,
                action_id: None,
                h_act: None,
                from_state: Some(ex.state),
                to_state,
            },
        )?;
    }
    Ok(true)
}
