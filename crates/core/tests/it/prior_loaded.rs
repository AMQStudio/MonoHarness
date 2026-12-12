use monoharness_core::{
    Core, CoreConfig, DecisionOutcome, EventDetail, EventKind, EventRecord, Input, MemStore,
    NoopDoors, NumericFeatures, ReplayMode, Store, replay_from_checkpoint, replay_log,
};
use monoharness_protocol::{
    ActorId, Audience, OpaquePayload, OriginActor, Percept, PlaceId, Taint, Time,
};

fn make_percept(actor: &str, place: &str, ts_ms: u64, payload: &[u8]) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new([ActorId::new(actor), ActorId::new("soul")]),
        Time::from_millis(ts_ms),
        OpaquePayload::from_bytes(payload),
    );
    p.named = vec![ActorId::new("soul")];
    p
}

#[test]
fn restart_with_same_config_appends_none_and_edited_config_appends_one() {
    let cfg_a = CoreConfig::default();

    let mut core = Core::open(MemStore::new(), cfg_a.clone()).expect("initial open");
    let initial_events = core.store().read_in_order(None, usize::MAX).unwrap();
    assert_eq!(initial_events.len(), 1);
    assert_eq!(initial_events[0].kind, EventKind::ConfigLoaded);

    let p1 = make_percept("per_alice", "room:1", 1_000, b"hello under A");
    core.step(
        Input::Percept(Box::new(p1)),
        Time::from_millis(1_000),
        &mut NoopDoors,
    )
    .expect("step 1");
    let count_after_step1 = core.store().read_in_order(None, usize::MAX).unwrap().len();

    // Reopen with the exact same CoreConfig -> no new config_loaded event appended.
    let store_same = core.store().clone();
    let core_same = Core::open(store_same, cfg_a.clone()).expect("reopen with same config");
    let events_same = core_same
        .store()
        .read_in_order(None, usize::MAX)
        .expect("read");
    assert_eq!(events_same.len(), count_after_step1);
    assert_eq!(
        events_same
            .iter()
            .filter(|e| e.kind == EventKind::ConfigLoaded)
            .count(),
        1
    );

    // Reopen with an edited CoreConfig -> appends one config_loaded.
    let cfg_b = CoreConfig {
        seed: 99,
        ..cfg_a
    };
    let core_b = Core::open(core_same.store().clone(), cfg_b.clone())
        .expect("reopen with edited config");
    let events_b = core_b
        .store()
        .read_in_order(None, usize::MAX)
        .expect("read");
    assert_eq!(events_b.len(), count_after_step1 + 1);
    let last = events_b.last().expect("last event");
    assert_eq!(last.kind, EventKind::ConfigLoaded);
    match &last.detail {
        Some(EventDetail::ConfigLoaded { config, .. }) => assert_eq!(config.as_ref(), &cfg_b),
        other => panic!("expected ConfigLoaded detail, got {other:?}"),
    }
}

#[test]
fn trace_pinned_replay_verifies_full_log_and_checkpoint_across_config_changes() {
    let cfg_a = CoreConfig {
        seed: 42,
        ..CoreConfig::default()
    };

    let mut core_a = Core::open(MemStore::new(), cfg_a.clone()).expect("open A");
    let mut p1 = make_percept("per_alice", "room:two", 1_000, b"first under A");
    p1.addressees.clear();
    p1.named.clear();
    core_a
        .step(
            Input::Percept(Box::new(p1)),
            Time::from_millis(1_000),
            &mut NoopDoors,
        )
        .expect("step under A");

    let ckpt_a = core_a.take_snapshot("under_a").expect("snapshot A");
    let store_after_a = core_a.store().clone();

    let cfg_b = CoreConfig {
        seed: 43,
        ..cfg_a
    };
    let mut core_b = Core::open(store_after_a, cfg_b).expect("open B");
    let mut p2 = make_percept("per_alice", "room:two", 2_000, b"second under B");
    p2.addressees = vec![ActorId::new("soul")];
    core_b
        .step(
            Input::Percept(Box::new(p2)),
            Time::from_millis(2_000),
            &mut NoopDoors,
        )
        .expect("step under B");

    let events = core_b.store().read_in_order(None, usize::MAX).unwrap();
    let mut decisions = events
        .iter()
        .filter(|e| e.kind == EventKind::Decision);
    assert_eq!(decisions.clone().count(), 2);
    assert!(matches!(
        decisions.nth(1).expect("second decision").detail,
        Some(EventDetail::Decision {
            outcome: DecisionOutcome::Go,
            ..
        })
    ));

    let full_rep = replay_from_checkpoint(core_b.store(), None, ReplayMode::Pinned)
        .expect("full replay");
    assert!(
        full_rep.is_exact(),
        "full replay diverged: {:?}",
        full_rep.mismatches
    );
    assert_eq!(full_rep.verified_decisions, 2);

    let ckpt_rep =
        replay_from_checkpoint(core_b.store(), Some(&ckpt_a), ReplayMode::Pinned)
            .expect("checkpoint replay");
    assert!(
        ckpt_rep.is_exact(),
        "ckpt replay diverged: {:?}",
        ckpt_rep.mismatches
    );
    assert_eq!(ckpt_rep.verified_decisions, 1);

    let verify_rep = core_b
        .replay_verify(ReplayMode::Pinned)
        .expect("replay_verify");
    assert!(verify_rep.is_exact());
}

#[test]
fn crash_recovery_runs_under_logged_config_before_appending_new_config() {
    let cfg_a = CoreConfig::default();
    let cfg_b = CoreConfig {
        seed: 77,
        ..CoreConfig::default()
    };

    let core_a = Core::open(MemStore::new(), cfg_a).expect("open A");
    let mut crashed_store = core_a.store().clone();
    // Simulate a crash after recording an input percept before its decision marker.
    let unconsumed = EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(5_000),
        ActorId::new("per_bob"),
        PlaceId::new("room:crash"),
        Audience::new([ActorId::new("per_bob"), ActorId::new("soul")]),
        OriginActor::new(ActorId::new("per_bob")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(b"interrupted".as_slice()),
        Vec::new(),
        None,
    );
    let unconsumed_id = crashed_store.append(unconsumed).expect("append unconsumed");

    // Reopen with cfg_b: recovery marker for unconsumed_id must be appended BEFORE config_loaded(B).
    let reopened = Core::open(crashed_store, cfg_b.clone()).expect("reopen B");
    assert_eq!(
        reopened.recovery_report().resumed_inputs,
        vec![unconsumed_id]
    );
    let events = reopened.store().read_in_order(None, usize::MAX).unwrap();
    let recovered_seq = events
        .iter()
        .find(|e| e.kind == EventKind::Decision)
        .expect("recovered decision")
        .seq;
    let cfg_b_seq = events
        .iter()
        .filter(|e| e.kind == EventKind::ConfigLoaded)
        .nth(1)
        .expect("second config_loaded")
        .seq;
    assert!(
        recovered_seq < cfg_b_seq,
        "crash recovery ({recovered_seq}) must finish before new config_loaded ({cfg_b_seq})"
    );
    assert_eq!(reopened.state().recorded_config.as_ref(), Some(&cfg_b));
}

#[test]
fn legacy_log_without_config_loaded_opens_and_replays_cleanly() {
    let mut store = MemStore::new();
    let p_rec = EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(100),
        ActorId::new("per_alice"),
        PlaceId::new("room:legacy"),
        Audience::new([ActorId::new("per_alice"), ActorId::new("soul")]),
        OriginActor::new(ActorId::new("per_alice")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(b"legacy"),
        Vec::new(),
        None,
    );
    let pid = store.append(p_rec).unwrap();
    assert_eq!(pid.as_u64(), 1);

    let core = Core::open(store, CoreConfig::default()).expect("open legacy log");
    let events = core.store().read_in_order(None, usize::MAX).unwrap();
    assert!(events.iter().any(|e| e.kind == EventKind::ConfigLoaded));
    let rep = replay_log(core.store(), ReplayMode::Unpinned).expect("replay legacy");
    assert!(rep.is_exact());
}

#[test]
fn consolidated_gist_attaches_episode_centroid_and_is_recalled_by_vector_partition() {
    use monoharness_core::RecallQuery;
    use monoharness_protocol::{EmbeddingTag, TaggedEmbedding, VisibleScope};

    let cfg = CoreConfig {
        sleep_min_episodes: 1,
        sleep_idle_ms: 1_000,
        ..CoreConfig::default()
    };
    let mut core = Core::open(MemStore::new(), cfg).unwrap();
    let tag = EmbeddingTag {
        embed_model_ver: "egemma2-256".to_owned(),
        dim_d: 4,
        prompt_regime_id: "t_d".to_owned(),
    };
    let emb = TaggedEmbedding {
        tag: tag.clone(),
        values: vec![0.8, 0.6, 0.0, 0.0],
    };

    for i in 0..3u64 {
        let mut p = make_percept("per_alice", "room:gist", 1_000 + i * 100, b"topic turn");
        p.named.clear();
        p.embeddings = vec![emb.clone()];
        core.step(
            Input::Percept(Box::new(p)),
            Time::from_millis(1_000 + i * 100),
            &mut NoopDoors,
        )
        .unwrap();
    }

    // Trigger sleep consolidation -> emits Consolidate effect for the episode.
    let sleep_eff = core
        .run_sleep_if_due(Time::from_millis(50_000), &mut NoopDoors)
        .unwrap();
    let (req_id, ep_items) = sleep_eff
        .iter()
        .find_map(|e| match e {
            monoharness_core::Effect::Model {
                purpose: monoharness_core::ModelPurpose::Consolidate,
                plan,
            } => Some((plan.trigger_event_id.unwrap(), plan.items.clone())),
            _ => None,
        })
        .expect("consolidate effect");

    core.step(
        Input::ModelResult {
            request_id: req_id,
            acts: vec![monoharness_protocol::ThoughtAct::Consolidate {
                output: monoharness_protocol::ConsolidateOutput::Gist {
                    summary: "summary of topic".to_owned(),
                    about_ids: ep_items,
                    places: vec![PlaceId::new("room:gist")],
                    people: vec![ActorId::new("per_alice")],
                    domain: None,
                },
            }],
        },
        Time::from_millis(50_100),
        &mut NoopDoors,
    )
    .unwrap();

    // Vector-partitioned recall must find the consolidated gist immediately (C-3).
    let scope = VisibleScope::new(
        Audience::new([ActorId::new("per_alice"), ActorId::new("soul")]),
        Some(PlaceId::new("room:gist")),
    );
    let mut query = RecallQuery::new(scope);
    query.partition_tag = Some(tag);
    query.query_embeddings = vec![emb];
    query.limit = 10;
    let res = core.recall(&query, Time::from_millis(50_200)).unwrap();
    assert!(
        res.items.iter().any(|item| item.source_ids.len() >= 3),
        "consolidated gist with episode centroid must appear in vector recall: {:?}",
        res.items
    );
}

