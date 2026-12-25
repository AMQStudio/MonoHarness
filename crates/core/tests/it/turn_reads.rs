//! Row-read bounds and replay equivalence for logical turns on long event logs.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use monoharness_core::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
use monoharness_core::ports::{HardForgetReport, SnapshotCheckpoint, Store, StoreError};
use monoharness_core::{Core, CoreConfig, CoreError, Input, LogSeq, MemStore, NoopDoors};
use monoharness_protocol::{
    ActorId, Audience, BodyId, BodyState, BodyStatus, CURRENT_PROTOCOL_VERSION,
    CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilitySchemaHash, CorrelationId,
    EmbeddingTag, EventId, OpaquePayload, OriginActor, Percept, PlaceId, Taint, Time,
};

use crate::logical_turn::{act, dispatches, done_receipt, t, wake_request};

#[derive(Debug, Default)]
pub(crate) struct ReadCounters {
    pub rows_read: AtomicUsize,
    pub rows_in_order: AtomicUsize,
    pub rows_after_seq: AtomicUsize,
    pub rows_place_tail: AtomicUsize,
    pub rows_get: AtomicUsize,
    pub calls: AtomicUsize,
    pub full_scan_calls: AtomicUsize,
}

impl ReadCounters {
    pub(crate) fn reset(&self) {
        self.rows_read.store(0, Ordering::SeqCst);
        self.rows_in_order.store(0, Ordering::SeqCst);
        self.rows_after_seq.store(0, Ordering::SeqCst);
        self.rows_place_tail.store(0, Ordering::SeqCst);
        self.rows_get.store(0, Ordering::SeqCst);
        self.calls.store(0, Ordering::SeqCst);
        self.full_scan_calls.store(0, Ordering::SeqCst);
    }

    pub(crate) fn breakdown(&self) -> String {
        format!(
            "total={} in_order={} after_seq={} place_tail={} get={} calls={} full_scans={}",
            self.rows_read.load(Ordering::SeqCst),
            self.rows_in_order.load(Ordering::SeqCst),
            self.rows_after_seq.load(Ordering::SeqCst),
            self.rows_place_tail.load(Ordering::SeqCst),
            self.rows_get.load(Ordering::SeqCst),
            self.calls.load(Ordering::SeqCst),
            self.full_scan_calls.load(Ordering::SeqCst),
        )
    }

    pub(crate) fn rows(&self) -> usize {
        self.rows_read.load(Ordering::SeqCst)
    }

    pub(crate) fn full_scans(&self) -> usize {
        self.full_scan_calls.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CountingStore<S> {
    inner: S,
    counters: Arc<ReadCounters>,
}

impl<S> CountingStore<S> {
    pub(crate) fn new(inner: S) -> (Self, Arc<ReadCounters>) {
        let counters = Arc::new(ReadCounters::default());
        (
            Self {
                inner,
                counters: Arc::clone(&counters),
            },
            counters,
        )
    }
}

impl<S: Store> Store for CountingStore<S> {
    fn append(&mut self, record: EventRecord) -> Result<EventId, StoreError> {
        self.inner.append(record)
    }

    fn read_in_order(
        &self,
        after: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        let out = self.inner.read_in_order(after, limit)?;
        self.counters.calls.fetch_add(1, Ordering::SeqCst);
        self.counters
            .rows_read
            .fetch_add(out.len(), Ordering::SeqCst);
        self.counters
            .rows_in_order
            .fetch_add(out.len(), Ordering::SeqCst);
        if limit == usize::MAX {
            self.counters.full_scan_calls.fetch_add(1, Ordering::SeqCst);
        }
        Ok(out)
    }

    fn read_after_seq(
        &self,
        after: Option<LogSeq>,
        limit: usize,
    ) -> Result<Vec<EventRecord>, StoreError> {
        let out = self.inner.read_after_seq(after, limit)?;
        self.counters.calls.fetch_add(1, Ordering::SeqCst);
        self.counters
            .rows_read
            .fetch_add(out.len(), Ordering::SeqCst);
        self.counters
            .rows_after_seq
            .fetch_add(out.len(), Ordering::SeqCst);
        if limit == usize::MAX {
            self.counters.full_scan_calls.fetch_add(1, Ordering::SeqCst);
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
        let out = self.inner.read_place_tail(place, kinds, before, limit)?;
        self.counters.calls.fetch_add(1, Ordering::SeqCst);
        self.counters
            .rows_read
            .fetch_add(out.len(), Ordering::SeqCst);
        self.counters
            .rows_place_tail
            .fetch_add(out.len(), Ordering::SeqCst);
        Ok(out)
    }

    fn last_seq(&self) -> Result<LogSeq, StoreError> {
        self.counters.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.last_seq()
    }

    fn get(&self, id: EventId) -> Result<Option<EventRecord>, StoreError> {
        let out = self.inner.get(id)?;
        self.counters.calls.fetch_add(1, Ordering::SeqCst);
        if out.is_some() {
            self.counters.rows_read.fetch_add(1, Ordering::SeqCst);
            self.counters.rows_get.fetch_add(1, Ordering::SeqCst);
        }
        Ok(out)
    }

    fn snapshot(&mut self, checkpoint: SnapshotCheckpoint) -> Result<(), StoreError> {
        self.inner.snapshot(checkpoint)
    }

    fn latest_checkpoint(&self) -> Result<Option<SnapshotCheckpoint>, StoreError> {
        self.inner.latest_checkpoint()
    }

    fn hard_forget_actors(
        &mut self,
        actors: &[ActorId],
        reason: &str,
        now: Time,
    ) -> Result<HardForgetReport, StoreError> {
        self.inner.hard_forget_actors(actors, reason, now)
    }

    fn store_actors(&self) -> Result<Vec<ActorId>, StoreError> {
        self.inner.store_actors()
    }

    fn inventory_events(&self, actors: Option<&[ActorId]>) -> Result<u64, StoreError> {
        self.inner.inventory_events(actors)
    }

    fn candidates_by_vector(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        self.inner.candidates_by_vector(tag, query_vector, limit)
    }

    fn candidates_by_vector_visible(
        &self,
        tag: &EmbeddingTag,
        query_vector: &[f32],
        limit: usize,
        allowed_ids: Option<&[EventId]>,
    ) -> Result<Vec<(EventId, f32)>, StoreError> {
        self.inner
            .candidates_by_vector_visible(tag, query_vector, limit, allowed_ids)
    }

    fn candidates_by_text(
        &self,
        query_event_id: EventId,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        self.inner.candidates_by_text(query_event_id, limit)
    }

    fn candidates_by_text_partitioned(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<EventId>, StoreError> {
        self.inner
            .candidates_by_text_partitioned(query_event_id, tag, limit)
    }

    fn candidates_by_text_partitioned_scored(
        &self,
        query_event_id: EventId,
        tag: Option<&EmbeddingTag>,
        limit: usize,
    ) -> Result<Vec<(EventId, f64)>, StoreError> {
        self.inner
            .candidates_by_text_partitioned_scored(query_event_id, tag, limit)
    }

    fn release_vector(&mut self, event_id: EventId) -> Result<(), StoreError> {
        self.inner.release_vector(event_id)
    }
}

fn cap_desc(id: &str, communicative: bool) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: format!("capability {id}"),
        places: vec![PlaceId::new("web:soul")],
        flags: CapabilityFlags {
            communicative,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 10,
        capability_schema_hash: CapabilitySchemaHash::new(format!("hash:{id}")),
        sensed_effect: None,
        parameters: None,
    }
}

fn seed_history(store: &mut MemStore, count: usize) -> Result<(), StoreError> {
    let owner = ActorId::new("owner");
    let soul = ActorId::new("soul");
    let audience = Audience::new([owner.clone(), soul.clone()]);
    for i in 0..count {
        let chat = i % 20;
        let place = if chat == 0 {
            PlaceId::new("web:soul")
        } else {
            PlaceId::new(format!("web:chat-{chat}"))
        };
        let is_soul = i % 2 == 1;
        let rec = EventRecord {
            id: EventId::new(0),
            seq: LogSeq::ZERO,
            kind: if is_soul {
                EventKind::Action
            } else {
                EventKind::Percept
            },
            format_version: 1,
            timestamp_ms: t(10 + i as u64),
            actor: if is_soul { soul.clone() } else { owner.clone() },
            place,
            audience: audience.clone(),
            origin_actor: OriginActor::new(if is_soul { soul.clone() } else { owner.clone() }),
            taint: Taint::Trusted,
            caused_by: Vec::new(),
            numeric_features: NumericFeatures::default(),
            payload: OpaquePayload::from_bytes(format!("history message {i}").as_bytes()),
            attachments: Vec::new(),
            detail: if is_soul {
                Some(EventDetail::Action {
                    action_id: monoharness_protocol::ActionId::new(format!("hist-act-{i}")),
                    capability_id: CapabilityId::new("chat.speak"),
                    h_act: None,
                    correlation_id: None,
                })
            } else {
                Some(EventDetail::PerceptMeta {
                    addressees: vec![soul.clone()],
                    named: Vec::new(),
                    reply_to: None,
                    correlation_id: None,
                    embeddings: Vec::new(),
                    is_dyadic_chat: true,
                    answered: 1.0,
                    channel: None,
                    peer_expertise_margin: None,
                    history_start: None,
                })
            },
        };
        store.append(rec)?;
    }
    Ok(())
}

fn measure_two_tool_turn(history_events: usize) -> Result<(usize, usize), CoreError> {
    measure_two_tool_turn_with_cfg(history_events, CoreConfig::default())
}

fn measure_two_tool_turn_with_cfg(
    history_events: usize,
    cfg: CoreConfig,
) -> Result<(usize, usize), CoreError> {
    let mut mem = MemStore::new();
    seed_history(&mut mem, history_events).expect("seed history");
    let (store, counters) = CountingStore::new(mem);
    let mut core = Core::open(store, cfg)?;
    let mut doors = NoopDoors;
    let base_ms = 100_000;
    core.step(
        Input::BodyState(BodyState {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            body_id: BodyId::new("body-web"),
            status: BodyStatus::Ready,
            capabilities: vec![
                cap_desc("chat.speak", true),
                cap_desc("workspace.read", false),
                cap_desc("workspace.list", false),
            ],
            timestamp_ms: t(base_ms),
        }),
        t(base_ms),
        &mut doors,
    )?;

    counters.reset();
    let turn_start = std::time::Instant::now();

    let mut p = Percept::minimal(
        ActorId::new("owner"),
        PlaceId::new("web:soul"),
        Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        t(base_ms + 100),
        OpaquePayload::from_bytes(b"read two files"),
    );
    p.addressees = vec![ActorId::new("soul")];
    p.taint = Taint::Trusted;
    p.correlation_id = Some(CorrelationId::new("turn-bounded-1"));

    let wake1 =
        wake_request(&core.step(Input::Percept(Box::new(p)), t(base_ms + 100), &mut doors)?)
            .expect("initial wake");

    let batch = core.step(
        Input::ModelResult {
            request_id: wake1,
            acts: vec![
                act("workspace.read", br#"{"path":"a.txt"}"#, &[wake1]),
                act("workspace.list", br#"{"path":"."}"#, &[wake1]),
            ],
        },
        t(base_ms + 200),
        &mut doors,
    )?;
    let dispatched = dispatches(&batch);
    assert_eq!(dispatched.len(), 2, "two tools must dispatch");

    let eff_r1 = core.step(
        Input::Receipt(done_receipt(&dispatched[0], Some("alpha"), base_ms + 300)),
        t(base_ms + 300),
        &mut doors,
    )?;
    assert!(wake_request(&eff_r1).is_none(), "second tool still pending");

    let wake2 = wake_request(&core.step(
        Input::Receipt(done_receipt(&dispatched[1], Some("beta"), base_ms + 400)),
        t(base_ms + 400),
        &mut doors,
    )?)
    .expect("both tools settled");

    let final_eff = core.step(
        Input::ModelResult {
            request_id: wake2,
            acts: vec![act("chat.speak", b"done", &[wake2])],
        },
        t(base_ms + 500),
        &mut doors,
    )?;
    let speak = dispatches(&final_eff)
        .into_iter()
        .find(|a| a.capability_id.as_str() == "chat.speak")
        .expect("final speak");
    core.step(
        Input::Receipt(done_receipt(&speak, None, base_ms + 600)),
        t(base_ms + 600),
        &mut doors,
    )?;

    let turn_ms = turn_start.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "history={history_events}: turn_ms={turn_ms:.2} {}",
        counters.breakdown()
    );
    Ok((counters.rows(), counters.full_scans()))
}

#[test]
fn turn_reads_are_bounded() -> Result<(), CoreError> {
    // With a bounded transcript budget exceeded by both histories, reads stay constant
    // across 2k and 10k events (independent of total log length).
    let bounded_cfg = CoreConfig {
        max_context_bytes: 4_096,
        ..CoreConfig::default()
    };
    let (rows_2k, scans_2k) = measure_two_tool_turn_with_cfg(2_000, bounded_cfg.clone())?;
    let (rows_10k, scans_10k) = measure_two_tool_turn_with_cfg(10_000, bounded_cfg)?;
    assert_eq!(scans_2k, 0, "history=2000: expected 0 full scans");
    assert_eq!(scans_10k, 0, "history=10000: expected 0 full scans");
    assert!(
        rows_10k <= rows_2k + 64,
        "reads must stay bounded by transcript budget, independent of log length (2k={rows_2k}, 10k={rows_10k})"
    );
    // Also confirm 0 full scans on the default unbounded config (reads grow only up to budget).
    let (_def_rows, def_scans) = measure_two_tool_turn(10_000)?;
    assert_eq!(def_scans, 0, "default config: expected 0 full scans");
    Ok(())
}

#[test]
#[ignore = "Task 8 probe across 1k, 10k, and 100k events"]
fn turn_reads_probe_100k() -> Result<(), CoreError> {
    for history in [1_000usize, 10_000usize, 100_000usize] {
        let started = std::time::Instant::now();
        let (rows, full_scans) = measure_two_tool_turn(history)?;
        let elapsed_ms = started.elapsed().as_millis();
        eprintln!(
            "PROBE history={history} rows={rows} full_scans={full_scans} total_with_seed_ms={elapsed_ms}"
        );
        assert_eq!(full_scans, 0);
        assert!(rows <= 200);
    }
    Ok(())
}

fn replay_state(store: &MemStore) -> monoharness_core::CoreState {
    let mut state = monoharness_core::CoreState::new();
    for event in store
        .read_in_order(None, usize::MAX)
        .expect("read log for replay")
    {
        state.apply_event(&event);
    }
    state
}

#[allow(clippy::too_many_arguments)]
fn marker_record(
    store: &mut MemStore,
    root_id: EventId,
    turn_id: &str,
    label: &str,
    data: serde_json::Value,
    place: &PlaceId,
    audience: &Audience,
    origin: &OriginActor,
    ms: u64,
) -> EventId {
    let mut payload = data;
    payload["turn_id"] = serde_json::json!(turn_id);
    payload["root_event_id"] = serde_json::json!(root_id.as_u64());
    let rec = EventRecord {
        id: EventId::new(0),
        seq: LogSeq::ZERO,
        kind: EventKind::Verdict,
        format_version: 1,
        timestamp_ms: t(ms),
        actor: ActorId::new("core"),
        place: place.clone(),
        audience: audience.clone(),
        origin_actor: origin.clone(),
        taint: Taint::Trusted,
        caused_by: vec![root_id],
        numeric_features: NumericFeatures::default(),
        payload: OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        attachments: Vec::new(),
        detail: Some(EventDetail::Verdict {
            target_event_id: root_id,
            label: label.to_owned(),
        }),
    };
    store.append(rec).expect("append marker")
}

#[test]
fn open_turns_match_replay() -> Result<(), CoreError> {
    use monoharness_core::rng::SeededRng;

    let owner = ActorId::new("owner");
    let soul = ActorId::new("soul");
    let place = PlaceId::new("web:soul");
    let audience = Audience::new([owner.clone(), soul.clone()]);
    let origin = OriginActor::new(owner.clone());

    for seed in 0u64..40 {
        let mut store = MemStore::new();
        let mut live = Core::open(store.clone(), CoreConfig::default())?;
        let mut rng = SeededRng::for_event(seed, EventId::new(seed + 1));
        let mut roots: Vec<(String, EventId)> = Vec::new();
        let mut next_ms = 100u64;

        let ops = 15 + (rng.next_u64() % 25) as usize;
        for step in 0..ops {
            next_ms += 10;
            let choice = rng.next_u64() % 11;
            let (id, label, data) = if roots.is_empty() || choice == 0 {
                let tid = format!("turn-{seed}-{step}");
                let root_rec = EventRecord::new_root(
                    EventKind::Percept,
                    t(next_ms),
                    owner.clone(),
                    place.clone(),
                    audience.clone(),
                    origin.clone(),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::from_bytes(b"hi"),
                    Vec::new(),
                    Some(EventDetail::PerceptMeta {
                        addressees: vec![soul.clone()],
                        named: Vec::new(),
                        reply_to: None,
                        correlation_id: Some(CorrelationId::new(&tid)),
                        embeddings: Vec::new(),
                        is_dyadic_chat: true,
                        answered: 0.0,
                        channel: None,
                        peer_expertise_margin: None,
                        history_start: None,
                    }),
                );
                let root_id = store.append(root_rec).expect("append root");
                let root_ev = store.get(root_id).expect("get").expect("exists");
                let started_id = marker_record(
                    &mut store,
                    root_id,
                    &tid,
                    "turn.started",
                    serde_json::json!({}),
                    &place,
                    &audience,
                    &origin,
                    next_ms + 1,
                );
                let started_ev = store.get(started_id).expect("get").expect("exists");
                let mut state = live.state().clone();
                state.apply_event(&root_ev);
                state.apply_event(&started_ev);
                let replayed = replay_state(&store);
                assert_eq!(state.turns, replayed.turns, "seed={seed} step={step} start");
                roots.push((tid, root_id));
                live = Core::open(store.clone(), CoreConfig::default())?;
                continue;
            } else {
                let idx = (rng.next_u64() as usize) % roots.len();
                let (tid, root_id) = roots[idx].clone();
                let (label, data) = match choice {
                    1 => (
                        "turn.speech",
                        serde_json::json!({
                            "action_id": format!("sp-{step}"),
                            "speech_role": if step % 2 == 0 { "opening" } else { "final" },
                            "text": format!("say {step}")
                        }),
                    ),
                    2 => (
                        "turn.dispatched",
                        serde_json::json!({ "action_id": format!("act-{step}") }),
                    ),
                    3 => (
                        "turn.waiting_approval",
                        serde_json::json!({ "action_id": format!("act-hold-{step}") }),
                    ),
                    4 => (
                        "turn.settled",
                        serde_json::json!({
                            "action_id": format!("act-{}", step.saturating_sub(1)),
                            "receipt_event_id": step + 100,
                            "outcome": if step % 3 == 0 { "refused" } else { "done" },
                            "refusal": "cap|rule",
                            "explanation": "no"
                        }),
                    ),
                    5 => (
                        "turn.waiting_background",
                        serde_json::json!({
                            "action_id": format!("act-{step}"),
                            "job_id": format!("job-{seed}")
                        }),
                    ),
                    6 => (
                        "turn.background_completed",
                        serde_json::json!({
                            "job_id": format!("job-{seed}"),
                            "result_event_id": step + 200
                        }),
                    ),
                    7 => (
                        "turn.waiting_question",
                        serde_json::json!({ "question_id": format!("q-{step}") }),
                    ),
                    8 => (
                        "turn.question_resolved",
                        serde_json::json!({ "answer_event_id": step + 300 }),
                    ),
                    9 => (
                        "turn.recovery",
                        serde_json::json!({
                            "reason": if step % 2 == 0 { "restart" } else { "no_progress" }
                        }),
                    ),
                    _ => match rng.next_u64() % 4 {
                        0 => ("turn.completed", serde_json::json!({})),
                        1 => ("turn.failed", serde_json::json!({ "reason": "boom" })),
                        2 => ("turn.cancelled", serde_json::json!({})),
                        _ => ("turn.non_progress", serde_json::json!({})),
                    },
                };
                ((tid, root_id), label, data)
            };

            let marker_id = marker_record(
                &mut store, id.1, &id.0, label, data, &place, &audience, &origin, next_ms,
            );
            let marker = store.get(marker_id).expect("get").expect("exists");
            let mut incremental = live.state().clone();
            incremental.apply_event(&marker);
            let replayed = replay_state(&store);
            assert_eq!(
                incremental.turns, replayed.turns,
                "seed={seed} step={step} label={label}"
            );
            for (tid, entry) in &incremental.turns {
                if !entry.open {
                    assert!(
                        entry.progress.terminal,
                        "closed turn {tid} must be terminal"
                    );
                    assert!(entry.progress.speech.is_empty());
                    assert!(entry.progress.actions.is_empty());
                    assert!(entry.progress.speech_actions.is_empty());
                    assert!(entry.progress.settled.is_empty());
                    assert!(entry.progress.jobs.is_empty());
                    assert!(entry.progress.completed_jobs.is_empty());
                    assert!(entry.progress.evidence.is_empty());
                    assert!(entry.progress.refusals.is_empty());
                    assert!(entry.progress.question.is_none());
                    assert!(entry.progress.final_action.is_none());
                }
            }
            live = Core::open(store.clone(), CoreConfig::default())?;
        }
    }

    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.step(
        Input::BodyState(BodyState {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            body_id: BodyId::new("body-web"),
            status: BodyStatus::Ready,
            capabilities: vec![
                cap_desc("chat.speak", true),
                cap_desc("workspace.read", false),
            ],
            timestamp_ms: t(1),
        }),
        t(1),
        &mut doors,
    )?;
    let mut p = Percept::minimal(
        owner,
        place,
        audience,
        t(10),
        OpaquePayload::from_bytes(b"read a file"),
    );
    p.addressees = vec![soul];
    p.taint = Taint::Trusted;
    p.correlation_id = Some(CorrelationId::new("turn-live-replay"));
    let wake1 =
        wake_request(&core.step(Input::Percept(Box::new(p)), t(10), &mut doors)?).expect("wake1");
    let batch = core.step(
        Input::ModelResult {
            request_id: wake1,
            acts: vec![
                act("chat.speak", b"opening", &[wake1]),
                act("workspace.read", br#"{"path":"a.txt"}"#, &[wake1]),
            ],
        },
        t(20),
        &mut doors,
    )?;
    let actions = dispatches(&batch);
    for a in &actions {
        core.step(
            Input::Receipt(done_receipt(a, Some("ok"), 30)),
            t(30),
            &mut doors,
        )?;
    }
    let replayed = replay_state(core.store());
    assert_eq!(core.state().turns, replayed.turns);
    assert_eq!(core.state().pending_approvals, replayed.pending_approvals);
    Ok(())
}
