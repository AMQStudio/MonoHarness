use super::*;

#[test]
fn action_owner_index_disambiguates_and_fails_closed() {
    let mut owners: std::collections::BTreeMap<ActionId, Vec<ActionOwner>> =
        std::collections::BTreeMap::new();
    let aid = ActionId::new("7");
    index_insert(&mut owners, aid.clone(), "bot-a", Some("ha".to_owned()));
    index_insert(&mut owners, aid.clone(), "bot-b", Some("hb".to_owned()));
    // Same action_id, different h_act: approval lookup disambiguates.
    assert_eq!(
        lookup_approval_soul(&owners, &aid, "ha").as_deref(),
        Some("bot-a")
    );
    assert_eq!(
        lookup_approval_soul(&owners, &aid, "hb").as_deref(),
        Some("bot-b")
    );
    // Receipts carry no h_act: ambiguous across souls -> fail closed.
    assert_eq!(lookup_receipt_soul(&owners, &aid), None);
    // Same (action_id, h_act) claimed by two souls -> fail closed.
    index_insert(&mut owners, aid.clone(), "bot-b", Some("ha".to_owned()));
    assert_eq!(lookup_approval_soul(&owners, &aid, "ha"), None);
    // Unique receipt ownership resolves; removal clears it.
    let aid2 = ActionId::new("9");
    index_insert(&mut owners, aid2.clone(), "bot-a", None);
    assert_eq!(
        lookup_receipt_soul(&owners, &aid2).as_deref(),
        Some("bot-a")
    );
    index_remove_soul(&mut owners, &aid2, "bot-a");
    assert_eq!(lookup_receipt_soul(&owners, &aid2), None);
}

#[test]
fn owner_index_keeps_open_actions_only() {
    let receipt = |id: &str, outcome| {
        EventRecord::new_root(
            monoharness_core::EventKind::Receipt,
            Time::from_millis(1),
            ActorId::new("body"),
            PlaceId::new("room"),
            Audience::new([ActorId::new("owner")]),
            monoharness_protocol::OriginActor::new(ActorId::new("owner")),
            monoharness_protocol::Taint::Trusted,
            monoharness_core::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload::default(),
            Vec::new(),
            Some(monoharness_core::EventDetail::Receipt {
                action_id: ActionId::new(id),
                capability_id: monoharness_protocol::CapabilityId::new("tool.work"),
                outcome,
                reason_code: None,
                detail: None,
                termination_reason: None,
                progress: None,
                delivered_units: None,
                h_act: None,
            }),
        )
    };
    let mut owners = std::collections::BTreeMap::new();
    for id in ["done", "held", "running"] {
        index_insert(&mut owners, ActionId::new(id), "soul", None);
    }
    let events = [
        receipt("done", monoharness_protocol::ReceiptOutcome::Done),
        receipt("held", monoharness_protocol::ReceiptOutcome::Held),
    ];
    forget_settled_owners(&mut owners, "soul", &events);
    let open: Vec<&str> = owners.keys().map(ActionId::as_str).collect();
    assert_eq!(open, ["held", "running"]);
}

fn promise_record(
    id: u64,
    kind: ExpectKind,
    state: monoharness_core::ExpectationLifecycleState,
    due_ms: u64,
) -> monoharness_core::ExpectationRecord {
    monoharness_core::ExpectationRecord {
        expectation_id: EventId::new(id),
        origin_event_id: EventId::new(id - 1),
        target_event_id: EventId::new(id - 2),
        kind,
        state,
        version: 1,
        places: vec![PlaceId::new("room-1")],
        people: vec![ActorId::new("owner")],
        audience: Audience::new([ActorId::new("owner")]),
        domain: None,
        condition: "kirim laporan".to_owned(),
        condition_embeddings: Vec::new(),
        about_ids: Vec::new(),
        created_at_ms: Time::from_millis(1_000),
        updated_at_ms: Time::from_millis(1_000),
        due_ms: Time::from_millis(due_ms),
        expiry_ms: Time::from_millis(due_ms + 3_600_000),
        recurrence: None,
        promise_meta: None,
        urgency_weight: 0.5,
        is_overdue: false,
        due_woken: false,
        retry_count: 0,
        next_retry_at_ms: None,
        retry_action: None,
        last_action_id: None,
        last_capability_id: None,
        last_h_act: None,
        delivered_units: None,
        termination_reason: None,
        approval_prompt_emitted: false,
        effect_spec: None,
        response_spec: None,
        monitor_spec: None,
        goal_chain_ids: Vec::new(),
        linked_action_ids: Vec::new(),
        linked_expectation_id: None,
    }
}

#[test]
fn promise_list_items_filters_kinds_states_and_sorts_by_due() {
    use monoharness_core::ExpectationLifecycleState;
    let mut book = ExpectationBook::new();
    book.expectations.insert(
        EventId::new(30),
        promise_record(
            30,
            ExpectKind::Promise,
            ExpectationLifecycleState::Open,
            9_000,
        ),
    );
    book.expectations.insert(
        EventId::new(31),
        promise_record(
            31,
            ExpectKind::Promise,
            ExpectationLifecycleState::Open,
            5_000,
        ),
    );
    book.expectations.insert(
        EventId::new(32),
        promise_record(
            32,
            ExpectKind::Response,
            ExpectationLifecycleState::Open,
            1_000,
        ),
    );
    book.expectations.insert(
        EventId::new(33),
        promise_record(
            33,
            ExpectKind::Promise,
            ExpectationLifecycleState::Kept,
            2_000,
        ),
    );
    let items = promise_list_items(&book, 7_000);
    assert_eq!(items.len(), 2, "only active promises: {items:?}");
    assert_eq!(items[0].id, "31", "sorted by due ascending");
    assert!(items[0].overdue, "due 5_000 <= now 7_000 is overdue");
    assert!(!items[1].overdue, "due 9_000 > now 7_000 not overdue");
    assert_eq!(items[0].places, vec!["room-1".to_owned()]);
    assert_eq!(items[0].people, vec!["owner".to_owned()]);
    assert_eq!(items[0].condition, "kirim laporan");
}

#[test]
fn soul_limits_overlay_only_narrows() {
    let mut base = crate::config::GatewayConfig::default();
    base.model.daily_token_budget = Some(1000);
    base.model.max_output_tokens = Some(100);
    let (raised, _) = apply_soul_config_overlay(
        &base,
        "bot-a",
        "Bot A",
        &serde_json::json!({"limits": {"daily_token_budget": 5000, "max_output_tokens": 900}}),
    )
    .expect("overlay");
    assert_eq!(
        raised.model.daily_token_budget,
        Some(1000),
        "soul limit must not raise budget"
    );
    assert_eq!(
        raised.model.max_output_tokens,
        Some(100),
        "soul limit must not raise output cap"
    );
    let (lowered, _) = apply_soul_config_overlay(
        &base,
        "bot-a",
        "Bot A",
        &serde_json::json!({"limits": {"daily_token_budget": 10, "max_output_tokens": 5}}),
    )
    .expect("overlay");
    assert_eq!(lowered.model.daily_token_budget, Some(10));
    assert_eq!(lowered.model.max_output_tokens, Some(5));
}

#[test]
fn soul_rbac_narrowing_intersects_and_never_widens() {
    let mut base = crate::config::GatewayConfig::default();
    let mut rbac = monoharness_valve::RbacConfig::default();
    rbac.roles.insert(
        "member".to_owned(),
        monoharness_valve::RoleDefinition {
            name: "member".to_owned(),
            base: monoharness_valve::RoleTier::Member,
            allow: vec!["chat.speak".to_owned(), "tool.shell".to_owned()],
            deny: Vec::new(),
            approval: None,
            label: None,
            context: None,
        },
    );
    base.rbac = Some(rbac);
    let (eff, _) = apply_soul_config_overlay(
        &base,
        "bot-a",
        "Bot A",
        &serde_json::json!({"rbac": {"allow": ["chat.*"], "deny": ["tool.shell"]}}),
    )
    .expect("overlay");
    let role = &eff.rbac.expect("rbac present").roles["member"];
    assert_eq!(role.allow, vec!["chat.speak".to_owned()]);
    assert_eq!(role.deny, vec!["tool.shell".to_owned()]);

    // Wildcard soul allow retains global allows but grants nothing new.
    let (eff2, _) = apply_soul_config_overlay(
        &base,
        "bot-a",
        "Bot A",
        &serde_json::json!({"rbac": {"allow": ["*"]}}),
    )
    .expect("overlay");
    let role2 = &eff2.rbac.expect("rbac present").roles["member"];
    assert_eq!(role2.allow.len(), 2);
    assert!(role2.deny.is_empty());

    // A soul allow pattern keeps a role entry only when it covers the whole entry: a
    // wildcard keeps itself and its narrower entries, an exact id never keeps a wildcard.
    let narrowed = |role_allow: &[&str], soul_allow: &[&str]| {
        let mut cfg = base.clone();
        if let Some(rbac) = cfg.rbac.as_mut() {
            rbac.roles.get_mut("member").expect("member").allow =
                role_allow.iter().map(|s| (*s).to_owned()).collect();
        }
        let (eff, _) = apply_soul_config_overlay(
            &cfg,
            "bot-a",
            "Bot A",
            &serde_json::json!({ "rbac": { "allow": soul_allow } }),
        )
        .expect("overlay");
        eff.rbac.expect("rbac present").roles["member"]
            .allow
            .clone()
    };
    assert_eq!(narrowed(&["chat.speak"], &["chat.*"]), vec!["chat.speak"]);
    assert_eq!(narrowed(&["chat.*"], &["chat.*"]), vec!["chat.*"]);
    assert!(narrowed(&["chat.*"], &["chat.speak"]).is_empty());
    assert!(narrowed(&["tool.shell"], &["chat.*"]).is_empty());
}

#[test]
fn what_is_written_in_another_chat_stands_there_too() {
    use monoharness_core::{EventDetail, EventKind};
    use monoharness_protocol::{Action, CapabilityId, ReceiptOutcome, Taint};
    let mut core = Core::open(monoharness_core::MemStore::new(), CoreConfig::default()).unwrap();
    let ratna = PlaceId::new("app:dm:628111");
    let owner = monoharness_protocol::OriginActor::new(ActorId::new("owner"));
    let sent = |id: &str| {
        let action = Action {
            protocol_version: Default::default(),
            action_id: ActionId::new(id),
            capability_id: CapabilityId::new("chat.speak"),
            places: vec![ratna.clone()],
            audience: Audience::new([ActorId::new("guest_1")]),
            origin_actor: owner.clone(),
            taint: Taint::Trusted,
            payload: monoharness_protocol::OpaquePayload(br#"{"text":"jam 10 bisa"}"#.to_vec()),
            correlation_id: None,
            expected_effect: None,
            h_act: None,
            timestamp_ms: Time::from_millis(4),
        };
        (("soul".to_owned(), ActionId::new(id)), action)
    };
    let receipt = |id: &str, outcome| {
        EventRecord::new_root(
            EventKind::Receipt,
            Time::from_millis(5),
            ActorId::new("body"),
            PlaceId::new("web:soul"),
            Audience::new([ActorId::new("owner")]),
            owner.clone(),
            Taint::Trusted,
            monoharness_core::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::Receipt {
                action_id: ActionId::new(id),
                capability_id: CapabilityId::new("chat.speak"),
                outcome,
                reason_code: None,
                detail: None,
                termination_reason: None,
                progress: None,
                delivered_units: None,
                h_act: None,
            }),
        )
    };
    let mut on_their_way = [sent("a"), sent("b")].into();
    let events = [
        receipt("reply", ReceiptOutcome::Done),
        receipt("a", ReceiptOutcome::Refused),
    ];
    assert!(!note_words_written_elsewhere(&mut core, &mut on_their_way, &events).unwrap());
    let events = [receipt("b", ReceiptOutcome::Done)];
    assert!(note_words_written_elsewhere(&mut core, &mut on_their_way, &events).unwrap());
    assert!(on_their_way.is_empty());

    let all = core.store().read_after_seq(None, usize::MAX).unwrap();
    let there: Vec<_> = all.iter().filter(|event| event.place == ratna).collect();
    assert_eq!(there.len(), 1);
    assert_eq!(there[0].payload.as_bytes(), b"jam 10 bisa");
}

#[test]
fn a_daily_schedule_runs_once_on_a_day_whose_clock_is_changed() {
    let mapper = Some(monoharness_core::LocalCronMapper(jiff_cron_mapper));
    let at = |text: &str| {
        let ms = text
            .parse::<jiff::Timestamp>()
            .expect("a time")
            .as_millisecond();
        Time::from_millis(u64::try_from(ms).expect("after 1970"))
    };
    let next = |cron: &str, after: &str| {
        monoharness_core::next_cron_due_ms_with_tz(cron, at(after), "Europe/Berlin", mapper)
            .expect("a next time")
    };
    // 25 October 2026: 02:30 comes twice, first in summer time.
    let first = at("2026-10-25T00:30:00Z");
    assert_eq!(next("30 2 * * *", "2026-10-24T12:00:00Z"), first);
    assert_eq!(
        next("30 2 * * *", "2026-10-25T00:30:00Z"),
        at("2026-10-26T01:30:00Z")
    );
    // What runs every half hour does not pause for that hour.
    assert_eq!(
        next("*/30 * * * *", "2026-10-25T00:30:00Z"),
        at("2026-10-25T01:00:00Z")
    );
    // 29 March 2026: 02:30 is left out, so it runs when the clock goes on at 03:00.
    assert_eq!(
        next("30 2 * * *", "2026-03-28T12:00:00Z"),
        at("2026-03-29T01:00:00Z")
    );
    assert_eq!(
        next("30 2 * * *", "2026-03-29T01:00:00Z"),
        at("2026-03-30T00:30:00Z")
    );
}

#[test]
fn dropped_chat_speak_receipt_triggers_catchup_and_done_receipt_does_not() {
    use monoharness_core::{EventDetail, EventKind};
    use monoharness_protocol::{CapabilityId, OpaquePayload, ReceiptOutcome, Taint};

    let make_soul = || {
        let core = Core::open(Box::new(monoharness_core::MemStore::new()) as Box<dyn Store + Send>, CoreConfig::default())
            .expect("core");
        let doors = Box::new(monoharness_core::NoopDoors);
        Soul {
            core,
            doors,
            language: "en".to_owned(),
            budget: DailyBudgetTracker::new(Time::from_millis(0), None),
            epoch: None,
        }
    };
    let make_ctx = || {
        let ingress = IngressQueue::new();
        let (_c_tx, control_rx) = mpsc::channel(4);
        let (_u_tx, usage_rx) = mpsc::channel(4);
        let diag = DiagnosticSink::new(&monoharness_reason::ProviderSecrets::default());
        let cues = CueRecorder::new();
        let clock: Arc<dyn Clock> = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(20_000)));
        let router = BodyRouter::new(
            ingress.clone(),
            GatewaySeams::default(),
            diag.clone(),
            cues.clone(),
            Arc::clone(&clock),
            500,
            500,
            500,
            500,
        );
        let mut cfg = GatewayConfig::default();
        cfg.model.model = "m".to_owned();
        struct DummyProvider;
        impl ModelProvider for DummyProvider {
            fn provider_name(&self) -> &str {
                "dummy"
            }
            fn invoke(
                &self,
                _req: &monoharness_reason::ModelRequest,
            ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure>
            {
                unreachable!("not invoked")
            }
        }
        let provider: Arc<dyn ModelProvider> = Arc::new(DummyProvider);
        let model_exec = GatewayModelExecutor::with_routes(
            crate::provider::ModelRoutes::single(provider, &cfg),
            &cfg,
            DailyBudgetTracker::new(clock.now(), None),
            diag.clone(),
            cues,
            Arc::clone(&clock),
        );
        OwnerTaskContext {
            ingress,
            control_rx,
            usage_rx,
            router,
            model_exec,
            budget: DailyBudgetTracker::new(clock.now(), None),
            diagnostics: diag,
            clock,
            stats: OwnershipStats::default(),
            pre_queue_service: None,
            guest_notice_cooldown: Default::default(),
            owed: owed::Owed::default(),
            burst_debounce_ms: 0,
            burst_max_wait_ms: 0,
            soul_data_root: std::path::PathBuf::new(),
            soul_budgets: Default::default(),
            base_config: cfg,
            provider_secrets: Arc::new(std::sync::RwLock::new(Default::default())),
            main_provider_override: None,
            promises_snapshot: Arc::new(Mutex::new(Vec::new())),
            action_owners: Default::default(),
            written_elsewhere: Default::default(),
            user_memory: None,
            plugin_configs: Vec::new(),
            plugin_secrets_path: None,
            plugin_config_dir: None,
            plugin_rbac_enabled: false,
            soul_supervisors: Default::default(),
            event_seqs: Arc::new(Mutex::new(Default::default())),
            souls_changed: tokio::sync::watch::channel(0).0,
            channels: Arc::new(Mutex::new(crate::channels::ChannelStore::default())),
            pending_peer_forwards: Vec::new(),
            soul_health: crate::provider::SoulHealthTracker::default(),
            pending_progress_checks: Vec::new(),
            silent_notified_souls: Default::default(),
            pending_owner_notices: Vec::new(),
        }
    };

    let place = PlaceId::new("customchat:dm:6281100001");
    let ended = monoharness_valve::PlaceTakeover {
        started_at: Time::from_millis(10_000),
        expires_at: Time::from_millis(900_000),
        duration_minutes: 15,
        source: monoharness_valve::TakeoverSource::Explicit,
    };

    let append_turn = |soul: &mut Soul, outcome: ReceiptOutcome, reason: Option<&str>| {
        let mut msg = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(5_000),
            ActorId::new("guest"),
            place.clone(),
            Audience::new([ActorId::new("guest"), ActorId::new("soul")]),
            monoharness_protocol::OriginActor::new(ActorId::new("guest")),
            Taint::Untrusted,
            Default::default(),
            OpaquePayload::from_bytes(br#"{"type":"text","text":"Halo?"}"#.to_vec()),
            vec![],
            None,
        );
        msg.detail = None;
        soul.core.store_mut().append(msg).unwrap();

        let mut act = EventRecord::new_root(
            EventKind::Action,
            Time::from_millis(11_000),
            ActorId::new("soul"),
            place.clone(),
            Audience::new([ActorId::new("guest"), ActorId::new("soul")]),
            monoharness_protocol::OriginActor::new(ActorId::new("soul")),
            Taint::Trusted,
            Default::default(),
            OpaquePayload::from_bytes(b"hi".to_vec()),
            vec![],
            None,
        );
        act.detail = Some(EventDetail::Action {
            action_id: ActionId::new("act-1"),
            capability_id: CapabilityId::new("chat.speak"),
            correlation_id: None,
            h_act: None,
        });
        soul.core.store_mut().append(act).unwrap();

        let mut rec = EventRecord::new_root(
            EventKind::Receipt,
            Time::from_millis(11_001),
            ActorId::new("gateway"),
            place.clone(),
            Audience::new([ActorId::new("guest"), ActorId::new("soul")]),
            monoharness_protocol::OriginActor::new(ActorId::new("gateway")),
            Taint::Trusted,
            Default::default(),
            OpaquePayload::from_bytes(Vec::new()),
            vec![],
            None,
        );
        rec.detail = Some(EventDetail::Receipt {
            action_id: ActionId::new("act-1"),
            capability_id: CapabilityId::new("chat.speak"),
            outcome,
            reason_code: reason.map(str::to_owned),
            detail: None,
            termination_reason: None,
            progress: None,
            delivered_units: None,
            h_act: None,
        });
        soul.core.store_mut().append(rec).unwrap();
    };

    // Case A: Dropped reply (Refused / owner_is_talking) MUST trigger catch-up for pre-takeover msg.
    let mut soul_dropped = make_soul();
    append_turn(&mut soul_dropped, ReceiptOutcome::Refused, Some("owner_is_talking"));
    let ctx = make_ctx();
    assert!(
        maybe_trigger_takeover_catchup(&mut soul_dropped, &ctx, &place, &ended, Time::from_millis(20_000)),
        "dropped chat.speak must not suppress catch-up"
    );

    // Case B: Delivered reply (Done) MUST suppress catch-up.
    let mut soul_done = make_soul();
    append_turn(&mut soul_done, ReceiptOutcome::Done, None);
    let ctx2 = make_ctx();
    assert!(
        !maybe_trigger_takeover_catchup(&mut soul_done, &ctx2, &place, &ended, Time::from_millis(20_000)),
        "delivered chat.speak must suppress catch-up"
    );
}

#[test]
fn silence_notice_fires_once_per_disruption_with_plain_name_and_resets_on_any_answer() {
    use monoharness_core::EventDetail;
    use monoharness_protocol::{OpaquePayload, Taint};

    let dir = tempfile::tempdir().unwrap();
    let cfg = GatewayConfig {
        data_dir: Some(dir.path().to_path_buf()),
        model: crate::config::ModelConfig {
            model: "m".to_owned(),
            ..Default::default()
        },
        ..Default::default()
    };
    let ingress = IngressQueue::new();
    let (_c_tx, control_rx) = mpsc::channel(8);
    let (_u_tx, usage_rx) = mpsc::channel(8);
    let diag = DiagnosticSink::new(&monoharness_reason::ProviderSecrets::default());
    let cues = CueRecorder::new();
    let clock: Arc<dyn Clock> = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(1_000)));
    let router = BodyRouter::new(
        ingress.clone(),
        GatewaySeams::default(),
        diag.clone(),
        cues.clone(),
        Arc::clone(&clock),
        500,
        500,
        500,
        500,
    );
    router.note_external_app_for_test("custom-body", "customchat");
    let mut ctx = OwnerTaskContext {
        ingress,
        control_rx,
        usage_rx,
        router,
        model_exec: GatewayModelExecutor::with_routes(
            crate::provider::ModelRoutes::single(
                Arc::new(monoharness_reason::ScriptedModelProvider::new()),
                &cfg,
            ),
            &cfg,
            DailyBudgetTracker::new(clock.now(), None),
            diag.clone(),
            cues,
            Arc::clone(&clock),
        ),
        budget: DailyBudgetTracker::new(clock.now(), None),
        diagnostics: diag,
        clock: Arc::clone(&clock),
        stats: OwnershipStats::default(),
        pre_queue_service: None,
        guest_notice_cooldown: Default::default(),
        owed: owed::Owed::default(),
        burst_debounce_ms: 0,
        burst_max_wait_ms: 0,
        soul_data_root: std::path::PathBuf::new(),
        soul_budgets: Default::default(),
        base_config: cfg,
        provider_secrets: Arc::new(std::sync::RwLock::new(Default::default())),
        main_provider_override: None,
        promises_snapshot: Arc::new(Mutex::new(Vec::new())),
        action_owners: Default::default(),
        written_elsewhere: Default::default(),
        user_memory: None,
        plugin_configs: Vec::new(),
        plugin_secrets_path: None,
        plugin_config_dir: None,
        plugin_rbac_enabled: false,
        soul_supervisors: Default::default(),
        event_seqs: Arc::new(Mutex::new(Default::default())),
        souls_changed: tokio::sync::watch::channel(0).0,
        channels: Arc::new(Mutex::new(crate::channels::ChannelStore::default())),
        pending_peer_forwards: Vec::new(),
        soul_health: crate::provider::SoulHealthTracker::default(),
        pending_progress_checks: Vec::new(),
        silent_notified_souls: Default::default(),
        pending_owner_notices: Vec::new(),
    };

    let mut core: SoulCore = Core::open(
        Box::new(monoharness_core::MemStore::new()) as Box<dyn Store + Send>,
        CoreConfig::default(),
    )
    .unwrap();

    let p1 = PlaceId::new("customchat:dm:6285100000001@example.net");
    let p2 = PlaceId::new("customchat:dm:6285100000002@example.net");
    let p3 = PlaceId::new("customchat:dm:6285100000003@example.net");

    // Seed sender_name only on p1; p2 and p3 have no name.
    let mut msg1 = EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(1_000),
        ActorId::new("customchat:user:1"),
        p1.clone(),
        Audience::new([ActorId::new("customchat:user:1"), ActorId::new("soul")]),
        monoharness_protocol::OriginActor::new(ActorId::new("customchat:user:1")),
        Taint::Untrusted,
        Default::default(),
        OpaquePayload::from_bytes(
            br#"{"type":"text","chat_kind":"dm","sender_name":"Budi","text":"Halo"}"#.to_vec(),
        ),
        vec![],
        None,
    );
    msg1.detail = None;
    core.store_mut().append(msg1).unwrap();

    let make_timeout = |place: &PlaceId| {
        let mut ev = EventRecord::new_root(
            EventKind::Failure,
            clock.now(),
            ActorId::new("soul"),
            place.clone(),
            Audience::new([ActorId::new("soul")]),
            monoharness_protocol::OriginActor::new(ActorId::new("customchat:user:1")),
            Taint::Untrusted,
            Default::default(),
            OpaquePayload::from_bytes(b"idle timeout".to_vec()),
            vec![],
            None,
        );
        ev.detail = Some(EventDetail::Failure {
            target_event_id: None,
            component: "model".to_owned(),
            detail: "idle timeout after 180s".to_owned(),
        });
        ev
    };

    // Three sequential customers fail during one disruption -> exactly ONE notice, named "Budi", no raw address.
    queue_owner_silence_notices(
        &core,
        &mut ctx,
        ("soul", "id"),
        Some(ActorId::new("per_owner")),
        false,
        &[make_timeout(&p1)],
        &[],
    );
    queue_owner_silence_notices(
        &core,
        &mut ctx,
        ("soul", "id"),
        Some(ActorId::new("per_owner")),
        false,
        &[make_timeout(&p2)],
        &[],
    );
    queue_owner_silence_notices(
        &core,
        &mut ctx,
        ("soul", "id"),
        Some(ActorId::new("per_owner")),
        false,
        &[make_timeout(&p3)],
        &[],
    );
    assert_eq!(
        ctx.pending_owner_notices.len(),
        1,
        "three sequential failures in one disruption must emit one notice"
    );
    let notice1 = &ctx.pending_owner_notices[0].2;
    assert!(notice1.contains("Budi"), "expected chat name in: {notice1}");
    assert!(
        !notice1.contains("6285100000001") && !notice1.contains('@') && !notice1.contains("customchat:"),
        "must not leak raw address: {notice1}"
    );

    // An answer in ANY chat ends the disruption.
    ctx.silent_notified_souls.remove("soul");

    // Next failure on unnamed p2 emits a new notice with no chat name and no raw address.
    queue_owner_silence_notices(
        &core,
        &mut ctx,
        ("soul", "en"),
        Some(ActorId::new("per_owner")),
        false,
        &[make_timeout(&p2)],
        &[],
    );
    assert_eq!(ctx.pending_owner_notices.len(), 2);
    let notice2 = &ctx.pending_owner_notices[1].2;
    assert!(notice2.contains("stayed silent"), "expected EN text: {notice2}");
    assert!(
        !notice2.contains("6285100000002") && !notice2.contains('@') && !notice2.contains('“'),
        "unnamed chat must be omitted: {notice2}"
    );
}

#[test]
fn app_was_away_rejects_partial_multi_bubble_receipt() {
    use monoharness_core::{EventDetail, EventKind};
    use monoharness_protocol::{ActionId, CapabilityId, OpaquePayload, ReceiptOutcome, Taint};

    let make_turn_failed = |action_id: &str| {
        let mut ev = EventRecord::new_root(
            EventKind::Verdict,
            Time::from_millis(1_000),
            ActorId::new("core"),
            PlaceId::new("customchat:dm:1"),
            Audience::new([ActorId::new("soul")]),
            monoharness_protocol::OriginActor::new(ActorId::new("core")),
            Taint::Trusted,
            Default::default(),
            OpaquePayload::from_bytes(
                serde_json::json!({
                    "turn_id": "t1",
                    "reason": "final_delivery_failed",
                    "action_id": action_id,
                })
                .to_string()
                .into_bytes(),
            ),
            vec![],
            None,
        );
        ev.detail = Some(EventDetail::Verdict {
            target_event_id: monoharness_protocol::EventId::new(1),
            label: "turn.failed".to_owned(),
        });
        ev
    };

    let make_receipt = |action_id: &str, delivered_units: Option<u64>, detail: &str| {
        let mut rec = EventRecord::new_root(
            EventKind::Receipt,
            Time::from_millis(1_001),
            ActorId::new("body"),
            PlaceId::new("customchat:dm:1"),
            Audience::new([ActorId::new("soul")]),
            monoharness_protocol::OriginActor::new(ActorId::new("body")),
            Taint::Trusted,
            Default::default(),
            OpaquePayload::from_bytes(detail.as_bytes().to_vec()),
            vec![],
            None,
        );
        rec.detail = Some(EventDetail::Receipt {
            action_id: ActionId::new(action_id),
            capability_id: CapabilityId::new("chat.speak"),
            outcome: ReceiptOutcome::Failed,
            reason_code: Some("bubble_send_failed".to_owned()),
            detail: Some(detail.to_owned()),
            termination_reason: None,
            progress: delivered_units.map(|d| d as f32 / 2.0),
            delivered_units,
            h_act: None,
        });
        rec
    };

    let failed = make_turn_failed("act-1");
    let zero_sent = make_receipt("act-1", Some(0), "nothing was sent: disconnected");
    assert!(
        dispatch::app_was_away(&failed, &[failed.clone(), zero_sent]),
        "zero delivered units with not-sent prefix must be owed again"
    );

    let partial = make_receipt("act-1", Some(1), "nothing was sent: bubble 2 failed");
    assert!(
        !dispatch::app_was_away(&failed, &[failed.clone(), partial]),
        "partial multi-bubble delivery must never be owed again"
    );

    let uncertain = make_receipt("act-1", Some(0), "the phone is off: Broken pipe");
    assert!(
        !dispatch::app_was_away(&failed, &[failed.clone(), uncertain]),
        "uncertain failure without not-sent prefix must stay a plain failure"
    );
}

#[test]
fn group_reply_to_defaults_only_when_supported_and_not_already_set() {
    use crate::waist2::{ReplyToKind, reply_to_kind_of};
    let desc = |description: &str, parameters: Option<serde_json::Value>| {
        monoharness_protocol::CapabilityDescriptor {
            id: monoharness_protocol::CapabilityId::new("chat.speak"),
            description: description.to_owned(),
            places: vec![PlaceId::new("custom:group:1")],
            flags: Default::default(),
            typical_latency_ms: 50,
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new("blake3:t"),
            sensed_effect: None,
            parameters,
        }
    };
    assert_eq!(
        reply_to_kind_of(&desc(
            "Payload: plain text or JSON {\"text\": string, \"reply_to_message_id\"?: string}",
            None,
        )),
        Some(ReplyToKind::String)
    );
    assert_eq!(
        reply_to_kind_of(&desc(
            "Payload: plain text or JSON {\"text\": string, \"reply_to_message_id\"?: int}",
            None,
        )),
        Some(ReplyToKind::Integer)
    );
    assert_eq!(reply_to_kind_of(&desc("Plain text reply.", None)), None);

    // Plain text wrapped with string quote id.
    let wrapped = dispatch::apply_default_reply_to("Booked!", serde_json::json!("IN123")).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&wrapped).unwrap();
    assert_eq!(v["text"], "Booked!");
    assert_eq!(v["reply_to_message_id"], "IN123");

    // JSON object without reply_to gets filled in (integer form too).
    let filled =
        dispatch::apply_default_reply_to(r#"{"text":"Noted"}"#, serde_json::json!(42)).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&filled).unwrap();
    assert_eq!(v["reply_to_message_id"], 42);

    // Explicit reply_to chosen by the model stays untouched.
    assert_eq!(
        dispatch::apply_default_reply_to(
            r#"{"text":"Noted","reply_to_message_id":"OTHER"}"#,
            serde_json::json!("IN123"),
        ),
        None
    );
    assert_eq!(
        dispatch::apply_default_reply_to(
            r#"{"text":"Noted","reply_to_message_id":99}"#,
            serde_json::json!(42),
        ),
        None
    );
}
