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
