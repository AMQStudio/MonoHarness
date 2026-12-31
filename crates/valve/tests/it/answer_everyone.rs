//! Whom assistants answer: strangers are admitted with the fallback role, `agent.converse`
//! decides whether they may wake the agent, and guests are recognised again after replay.

use monoharness_core::{DoorDecision, Doors, EventKind, EventRecord, LogSeq, NumericFeatures};
use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, CapabilityId, OpaquePayload, OriginActor, Percept,
    PlaceId, Taint, Time,
};
use monoharness_valve::{
    ApprovalMode, PERMISSION_AGENT_CONVERSE, RbacConfig, RbacDecision, RoleDefinition, RoleTier,
    Valve, ValveConfig, ValveSnapshot,
};

const WA: &str = "wa:user:6280000000960@s.whatsapp.net";

fn snapshot() -> ValveSnapshot {
    let mut snap = ValveSnapshot::new(LogSeq::new(1), Time::from_millis(1_000_000));
    snap.owner_actor_id = Some(ActorId::new("per_owner"));
    snap.known_actors.insert(ActorId::new("per_owner"));
    snap.known_actors.insert(ActorId::new("per_family"));
    snap
}

fn percept(actor: &str) -> Percept {
    Percept::minimal(
        ActorId::new(actor),
        PlaceId::new("wa:dm:6280000000960@s.whatsapp.net"),
        Audience::new([ActorId::new(actor), ActorId::new("soul")]),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"halo"),
    )
}

fn role(name: &str, base: RoleTier, allow: &[&str]) -> RoleDefinition {
    RoleDefinition {
        name: name.to_owned(),
        base,
        allow: allow.iter().map(|s| (*s).to_owned()).collect(),
        deny: Vec::new(),
        approval: None,
        label: None,
        context: None,
    }
}

fn rbac(guest_allow: &[&str]) -> RbacConfig {
    let mut cfg = RbacConfig {
        fallback_role: Some("guest".to_owned()),
        ..RbacConfig::default()
    };
    cfg.roles.insert(
        "guest".to_owned(),
        role("guest", RoleTier::Guest, guest_allow),
    );
    cfg.roles
        .insert("family".to_owned(), role("family", RoleTier::Member, &[]));
    cfg
}

fn valve(answer_everyone: bool, rbac: Option<RbacConfig>) -> Valve {
    let cfg = ValveConfig {
        answer_everyone,
        rbac,
        ..ValveConfig::default()
    };
    Valve::with_default_policies(cfg, snapshot()).expect("verified")
}

fn refusal(decision: &DoorDecision) -> Option<&str> {
    match decision {
        DoorDecision::Refuse { reason, .. } => Some(reason.as_str()),
        _ => None,
    }
}

#[test]
fn strangers_are_not_answered_until_the_owner_wants_it() {
    let mut v = valve(false, None);
    let mut p = percept(WA);
    assert_eq!(refusal(&v.inbound(&mut p)), Some("unknown_audience"));
}

#[test]
fn everyone_is_answered_unless_a_rule_denies_it() {
    for rules in [None, Some(rbac(&[]))] {
        let mut p = percept(WA);
        assert_eq!(valve(true, rules).inbound(&mut p), DoorDecision::Allow);
    }
    let mut members_only = rbac(&[]);
    members_only
        .permission_bases
        .insert(PERMISSION_AGENT_CONVERSE.to_owned(), Some(RoleTier::Member));
    let mut p = percept(WA);
    assert_eq!(
        refusal(&valve(true, Some(members_only)).inbound(&mut p)),
        Some("agent_not_permitted")
    );
}

#[test]
fn some_people_are_never_answered() {
    let answered = |entry: &str, name: &str| {
        let mut v = Valve::with_default_policies(
            ValveConfig {
                answer_everyone: true,
                never_answer: vec![entry.to_owned()],
                ..ValveConfig::default()
            },
            snapshot(),
        )
        .expect("verified");
        let mut p = percept(WA);
        let message =
            format!(r#"{{"chat_title":"RT 04 Guyub","sender_name":"{name}","text":"halo"}}"#);
        p.payload = OpaquePayload::from_bytes(message.as_bytes());
        refusal(&v.inbound(&mut p)).is_none()
    };
    // The number as it is written at home, in full, the name the person writes under, or a group.
    for entry in ["080000000960", "+62 800-0000-0960", "lina", "RT 04 guyub"] {
        assert!(!answered(entry, "Lina (istri)"), "{entry}");
    }
    for entry in ["080000000961", "0960", "Lin", "", "Guyub"] {
        assert!(answered(entry, "Lina"), "{entry}");
    }
}

#[test]
fn an_answer_that_is_being_written_stops_when_its_reader_is_blocked() {
    let sent = |never: &[&str], writer: &str| {
        let config = ValveConfig {
            answer_everyone: true,
            never_answer: never.iter().map(|n| (*n).to_owned()).collect(),
            ..ValveConfig::default()
        };
        let mut v = Valve::with_default_policies(config, snapshot()).expect("verified");
        let place = PlaceId::new("wa:dm:6280000000960@s.whatsapp.net");
        let mut action = Action {
            protocol_version: Default::default(),
            action_id: ActionId::new("act-1"),
            capability_id: CapabilityId::new("chat.speak"),
            places: vec![place],
            audience: Audience::new([ActorId::new(writer), ActorId::new("soul")]),
            origin_actor: OriginActor::new(ActorId::new(writer)),
            taint: Taint::Trusted,
            payload: OpaquePayload::from_bytes(b"Baik, saya teruskan."),
            correlation_id: None,
            expected_effect: None,
            h_act: None,
            timestamp_ms: Time::from_millis(1_000_000),
        };
        match v.action(&mut action) {
            DoorDecision::Refuse { rule, .. } => rule != "valve.action.never_answer",
            _ => true,
        }
    };
    let guest = "guest_225a3a903b634d00";
    assert!(sent(&["0800-0000-0961"], guest));
    assert!(!sent(&["0800-0000-0960"], guest));
    assert!(
        sent(&["0800-0000-0960"], "per_owner"),
        "the owner may write"
    );
}

#[test]
fn nobody_is_answered_except_the_named_ones() {
    let answered = |chat: &str, name: &str, never: &[&str]| {
        let config = ValveConfig {
            always_answer: vec!["080000000960".to_owned(), "Kelas C".to_owned()],
            never_answer: never.iter().map(|n| (*n).to_owned()).collect(),
            ..ValveConfig::default()
        };
        let mut v = Valve::with_default_policies(config, snapshot()).expect("verified");
        let mut p = percept(if name == "Lina" {
            WA
        } else {
            "628990001@s.whatsapp.net"
        });
        p.place = PlaceId::new(if chat.is_empty() {
            "wa:dm:628990001@s.whatsapp.net"
        } else {
            "wa:group:1@g.us"
        });
        let message = format!(r#"{{"chat_title":"{chat}","sender_name":"{name}","text":"halo"}}"#);
        p.payload = OpaquePayload::from_bytes(message.as_bytes());
        refusal(&v.inbound(&mut p)).is_none()
    };
    assert!(answered("", "Lina", &[]), "a person by number");
    assert!(
        answered("Kelas C", "Budi", &[]),
        "everybody in the named group"
    );
    assert!(!answered("", "Budi", &[]), "the same person elsewhere");
    assert!(!answered("Keluarga", "Budi", &[]), "another group");
    assert!(!answered("Kelas C", "Budi", &["Budi"]), "never comes first");
}

#[test]
fn a_group_with_a_copied_name_is_not_the_group_that_was_named() {
    let answered = |place: &str| {
        let config = ValveConfig {
            always_answer: vec!["Pengurus (wa:group:1@g.us)".to_owned()],
            ..ValveConfig::default()
        };
        let mut v = Valve::with_default_policies(config, snapshot()).expect("verified");
        let mut p = percept(WA);
        p.place = PlaceId::new(place);
        p.payload = OpaquePayload::from_bytes(br#"{"chat_title":"Pengurus","text":"kas?"}"#);
        refusal(&v.inbound(&mut p)).is_none()
    };
    assert!(answered("wa:group:1@g.us"));
    assert!(!answered("wa:group:2@g.us"));
}

#[test]
fn registered_people_and_the_owner_still_converse() {
    let mut v = valve(true, Some(rbac(&[])));
    let mut owner = percept("per_owner");
    assert_eq!(v.inbound(&mut owner), DoorDecision::Allow);
    let mut family = percept("per_family");
    assert_eq!(v.inbound(&mut family), DoorDecision::Allow);
}

#[test]
fn guests_are_rebuilt_from_percept_events_after_restart() {
    let ev = EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(900_000),
        ActorId::new(WA),
        PlaceId::new("wa:dm:6280000000960@s.whatsapp.net"),
        Audience::new([ActorId::new(WA), ActorId::new("soul")]),
        OriginActor::new(ActorId::new(WA)),
        Taint::Untrusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(b"halo"),
        Vec::new(),
        None,
    );
    // A fresh valve (a restart) has no guest facts until the log is replayed.
    let mut restarted = valve(true, Some(rbac(&[PERMISSION_AGENT_CONVERSE])));
    assert!(restarted.snapshot().guest_actors.is_empty());
    restarted.replay_from_events(&[ev]);
    assert!(
        restarted
            .snapshot()
            .guest_actors
            .contains(&ActorId::new(WA))
    );
    let mut p = percept(WA);
    assert_eq!(restarted.inbound(&mut p), DoorDecision::Allow);
}

#[test]
fn admitted_guest_is_default_denied_unlisted_capabilities_while_member_base_and_owner_work() {
    let place = PlaceId::new("wa:dm:6280000000960@s.whatsapp.net");
    let guest_actor = ActorId::new(WA);
    let member_actor = ActorId::new("per_family");
    let owner_actor = ActorId::new("per_owner");

    // 1. Guest with allow = ["chat.*", "web.search", "web.fetch", "agent.converse"] and empty permission_bases.
    let mut cfg = rbac(&[
        "chat.*",
        "web.search",
        "web.fetch",
        PERMISSION_AGENT_CONVERSE,
    ]);
    cfg.actor_roles
        .insert(member_actor.clone(), vec!["family".to_owned()]);

    let mut v = valve(true, Some(cfg));
    let mut p = percept(WA);
    assert_eq!(v.inbound(&mut p), DoorDecision::Allow);

    for cap in [
        "chat.speak",
        "web.search",
        "web.fetch",
        PERMISSION_AGENT_CONVERSE,
    ] {
        assert_eq!(
            v.rbac_config()
                .unwrap()
                .evaluate(&guest_actor, &owner_actor, Some(&place), cap),
            RbacDecision::Allow,
            "guest should be allowed '{cap}'"
        );
    }
    for cap in [
        "workspace.run",
        "workspace.write",
        "pdf.delete",
        "identity.change_mode",
    ] {
        assert!(
            matches!(
                v.rbac_config()
                    .unwrap()
                    .evaluate(&guest_actor, &owner_actor, Some(&place), cap),
                RbacDecision::Deny { .. }
            ),
            "guest should be denied '{cap}'"
        );
    }
    for cap in ["workspace.run", "pdf.delete", "identity.change_mode"] {
        assert_eq!(
            v.rbac_config()
                .unwrap()
                .evaluate(&owner_actor, &owner_actor, Some(&place), cap),
            RbacDecision::Allow
        );
    }

    // 2. Explicit `[permission_bases]` ("web.search" = "member") allows member-tier role and denies guest-tier role.
    let mut base_cfg = rbac(&["chat.*", PERMISSION_AGENT_CONVERSE]);
    base_cfg
        .actor_roles
        .insert(member_actor.clone(), vec!["family".to_owned()]);
    base_cfg
        .permission_bases
        .insert("web.search".to_owned(), Some(RoleTier::Member));
    base_cfg.roles.insert(
        "owner_strict".to_owned(),
        RoleDefinition {
            name: "owner_strict".to_owned(),
            base: RoleTier::Owner,
            allow: vec!["*".to_owned()],
            deny: Vec::new(),
            approval: Some(ApprovalMode::Strict),
            label: None,
            context: None,
        },
    );

    let v2 = valve(true, Some(base_cfg.clone()));
    assert_eq!(
        v2.rbac_config()
            .unwrap()
            .evaluate(&member_actor, &owner_actor, Some(&place), "web.search"),
        RbacDecision::Allow
    );
    assert!(matches!(
        v2.rbac_config()
            .unwrap()
            .evaluate(&guest_actor, &owner_actor, Some(&place), "web.search"),
        RbacDecision::Deny { .. }
    ));

    // 3. Owner with explicit ApprovalMode::Strict holds.
    let mut strict_owner_cfg = base_cfg;
    strict_owner_cfg
        .actor_roles
        .insert(owner_actor.clone(), vec!["owner_strict".to_owned()]);
    let v3 = valve(true, Some(strict_owner_cfg));
    assert!(matches!(
        v3.rbac_config().unwrap().evaluate(
            &owner_actor,
            &owner_actor,
            Some(&place),
            "workspace.run"
        ),
        RbacDecision::Hold { .. }
    ));
}

#[test]
fn agent_converse_permitted_returns_false_when_guest_access_is_disabled() {
    let cfg = rbac(&[PERMISSION_AGENT_CONVERSE]);
    let owner = ActorId::new("per_owner");
    let guest = ActorId::new(WA);
    let place = PlaceId::new("wa:dm:6280000000960@s.whatsapp.net");
    assert!(!monoharness_valve::agent_converse_permitted(
        Some(&cfg),
        Some(&owner),
        &guest,
        Some(&place),
        false,
        false,
    ));
    assert!(!monoharness_valve::agent_converse_permitted(
        None,
        Some(&owner),
        &guest,
        Some(&place),
        false,
        false,
    ));
    // Registered person still permitted when answer_everyone = false.
    assert!(monoharness_valve::agent_converse_permitted(
        Some(&cfg),
        Some(&owner),
        &ActorId::new("per_family"),
        Some(&place),
        true,
        false,
    ));
}

#[test]
fn context_door_strips_unauthorized_and_identity_changing_tools_for_member_and_backfills() {
    use monoharness_core::{ContextPlan, ContextSegment, ContextSlotKind, TrustSegmentKind};
    use monoharness_protocol::{
        CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilitySchemaHash, EventId,
    };

    let cap = |id: &str, comm: bool, id_chg: bool| CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: id.to_owned(),
        places: vec![PlaceId::new("wa:dm:1")],
        flags: CapabilityFlags {
            communicative: comm,
            identity_changing: id_chg,
            irreversible: false,
            pin_static_core: id == "chat.speak",
            gateway_internal: id == "approval.prompt",
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 10,
        capability_schema_hash: CapabilitySchemaHash::new(format!("h:{id}")),
        sensed_effect: None,
        parameters: None,
    };

    let mut cfg = rbac(&[]);
    cfg.roles.insert(
        "member".to_owned(),
        role("member", RoleTier::Member, &["chat.*"]),
    );
    cfg.actor_roles
        .insert(ActorId::new("per_family"), vec!["member".to_owned()]);

    let mut snap = snapshot();
    snap.register_capability(cap("chat.speak", true, false));
    snap.register_capability(cap("chat.react", true, false));
    snap.register_capability(cap("approval.prompt", true, false));
    snap.register_capability(cap("identity.change_mode", false, true));
    snap.register_capability(cap("workspace.write", false, false));

    let mut v = Valve::with_default_policies(
        ValveConfig {
            answer_everyone: true,
            rbac: Some(cfg),
            ..ValveConfig::default()
        },
        snap,
    )
    .expect("valve");

    let mut plan = ContextPlan {
        place: Some(PlaceId::new("wa:dm:1")),
        visible_scope: Some(monoharness_protocol::VisibleScope::new(
            Audience::new([ActorId::new("per_family"), ActorId::new("soul")]),
            Some(PlaceId::new("wa:dm:1")),
        )),
        ..ContextPlan::default()
    };
    plan.sections.trigger = Some(ContextSegment {
        slot: ContextSlotKind::Trigger,
        segment_kind: TrustSegmentKind::UntrustedQuoted,
        event_id: Some(EventId::new(10)),
        place: None,
        origin_actor: OriginActor::new(ActorId::new("per_family")),
        taint: Taint::Untrusted,
        timestamp_ms: Some(Time::from_millis(1_000_000)),
        basis: None,
        recollection: None,
        is_gist: false,
        superseded_by: None,
        attachments: Vec::new(),
        estimated_bytes: 32,
        is_reference_only: false,
        label: "change_mode write".to_owned(),
    });
    plan.sections.static_core_caps = vec![cap("chat.speak", true, false)];
    plan.sections.dynamic_caps = vec![
        cap("approval.prompt", true, false),
        cap("identity.change_mode", false, true),
        cap("workspace.write", false, false),
    ];

    let _ = v.context(&mut plan);
    let all_ids: Vec<&str> = plan
        .sections
        .static_core_caps
        .iter()
        .chain(plan.sections.dynamic_caps.iter())
        .map(|c| c.id.as_str())
        .collect();
    assert!(
        all_ids.contains(&"chat.speak"),
        "chat.speak kept: {all_ids:?}"
    );
    assert!(
        all_ids.contains(&"chat.react"),
        "permitted chat.react should be backfilled: {all_ids:?}"
    );
    assert!(
        !all_ids.contains(&"approval.prompt")
            && !all_ids.contains(&"identity.change_mode")
            && !all_ids.contains(&"workspace.write"),
        "unauthorized / internal tools must be stripped: {all_ids:?}"
    );
}

#[test]
fn a_stranger_gets_talk_and_a_word_to_the_owner_but_no_other_tool() {
    let mut v = valve(true, None);
    let mut may = |who: &str, capability: &str| {
        let mut action = Action {
            protocol_version: Default::default(),
            action_id: ActionId::new(format!("{who}-{capability}")),
            capability_id: CapabilityId::new(capability),
            places: vec![PlaceId::new("wa:dm:6280000000960@s.whatsapp.net")],
            audience: Audience::new([ActorId::new(who), ActorId::new("soul")]),
            origin_actor: OriginActor::new(ActorId::new(who)),
            taint: Taint::Trusted,
            payload: OpaquePayload::from_bytes(b"{}"),
            correlation_id: None,
            expected_effect: None,
            h_act: None,
            timestamp_ms: Time::from_millis(1_000_000),
        };
        v.action(&mut action) == DoorDecision::Allow
    };
    for capability in [
        "chat.speak",
        "chat.react",
        "owner.tell",
        "records.keep",
        "records.read",
    ] {
        assert!(may(WA, capability), "{capability}");
    }
    for capability in ["workspace.list_dir", "workspace.run", "web.search"] {
        assert!(!may(WA, capability), "{capability}");
        assert!(may("per_family", capability), "{capability}");
    }
}

#[test]
fn old_messages_and_chats_where_the_owner_talks_are_left_alone() {
    let mut v = valve(true, None);
    let mut says = |payload: &str, minute: u64, named: bool| {
        let mut snap = snapshot();
        snap.t_now = Time::from_millis(1_000_000 + minute * 60_000);
        v.update_snapshot(snap);
        let mut p = percept(WA);
        p.payload = OpaquePayload::from_bytes(payload.as_bytes());
        if named {
            p.named = vec![ActorId::new("soul")];
        }
        refusal(&v.inbound(&mut p)).map(str::to_owned)
    };
    let asks = r#"{"type":"text","text":"harga?"}"#;
    assert_eq!(says(asks, 0, false), None);
    let old = r#"{"type":"text","text":"harga?","history":true}"#;
    assert_eq!(says(old, 1, false).as_deref(), Some("only_recorded"));
    assert_eq!(says(asks, 1, false), None);
    let owner = r#"{"type":"text","text":"75rb bu","from_me":true}"#;
    assert_eq!(says(owner, 2, false).as_deref(), Some("only_recorded"));
    assert_eq!(says(asks, 3, false).as_deref(), Some("owner_is_talking"));
    assert_eq!(says(asks, 4, true), None);
    assert_eq!(says(asks, 16, false).as_deref(), Some("owner_is_talking"));
    assert_eq!(says(asks, 17, false), None);
}

#[test]
fn explicit_takeover_holds_named_calls_respects_custom_duration_and_replays() {
    use monoharness_core::{DoorKind, EventDetail, EventKind, EventRecord, NumericFeatures};
    use monoharness_protocol::{OriginActor, Taint};
    use monoharness_valve::{PlaceTakeover, TAKEOVER_RULE, TakeoverSource};

    let mut v = valve(true, None);
    let place = percept(WA).place;
    let t0 = Time::from_millis(2_000_000);
    let taken = v.set_takeover(place.clone(), t0, Some(20), TakeoverSource::Explicit);
    assert_eq!(taken.duration_minutes, 20);
    assert_eq!(taken.expires_at, t0.saturating_add_ms(20 * 60_000));

    let check = |v: &mut Valve, minute: u64, named: bool| {
        let mut snap = snapshot();
        snap.t_now = t0.saturating_add_ms(minute * 60_000);
        v.update_snapshot(snap);
        let mut p = percept(WA);
        p.payload = OpaquePayload::from_bytes(br#"{"type":"text","text":"halo"}"#);
        if named {
            p.named = vec![ActorId::new("soul")];
        }
        refusal(&v.inbound(&mut p)).map(str::to_owned)
    };
    // Explicit takeover pauses even direct @mentions until expiry or explicit return.
    assert_eq!(check(&mut v, 1, true).as_deref(), Some("owner_is_talking"));
    assert_eq!(
        check(&mut v, 19, false).as_deref(),
        Some("owner_is_talking")
    );
    assert_eq!(check(&mut v, 20, false), None);

    // Clear returns immediately.
    let _ = v.set_takeover(place.clone(), t0, Some(15), TakeoverSource::Explicit);
    assert!(v.clear_takeover(&place).is_some());
    assert_eq!(check(&mut v, 1, false), None);

    // Replay restores active takeover and honors return verdict.
    let start_ev = EventRecord::new_root(
        EventKind::DoorVerdict,
        t0,
        ActorId::new("per_owner"),
        place.clone(),
        Audience::new([ActorId::new("per_owner")]),
        OriginActor::new(ActorId::new("per_owner")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(
            serde_json::to_vec(&serde_json::json!({
                "action": "takeover",
                "started_at_ms": t0.as_millis(),
                "expires_at_ms": t0.saturating_add_ms(15 * 60_000).as_millis(),
                "duration_minutes": 15,
                "source": "explicit",
            }))
            .unwrap()
            .as_slice(),
        ),
        Vec::new(),
        Some(EventDetail::DoorVerdict {
            door: DoorKind::Inbound,
            target_event_id: None,
            rule: TAKEOVER_RULE.to_owned(),
            verdict: "takeover".to_owned(),
            removed_ids: Vec::new(),
        }),
    );
    let mut replayed = valve(true, None);
    replayed.replay_from_events(std::slice::from_ref(&start_ev));
    let active: PlaceTakeover = replayed
        .takeover_for(&place, t0.saturating_add_ms(60_000))
        .expect("replayed takeover");
    assert_eq!(active.source, TakeoverSource::Explicit);
    assert_eq!(active.duration_minutes, 15);

    let mut return_ev = start_ev;
    return_ev.timestamp_ms = t0.saturating_add_ms(120_000);
    return_ev.payload = OpaquePayload::from_bytes(br#"{"action":"return"}"#);
    replayed.replay_from_events(&[
        EventRecord::new_root(
            EventKind::DoorVerdict,
            t0,
            ActorId::new("per_owner"),
            place.clone(),
            Audience::new([ActorId::new("per_owner")]),
            OriginActor::new(ActorId::new("per_owner")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(
                serde_json::to_vec(&serde_json::json!({
                    "action": "takeover",
                    "started_at_ms": t0.as_millis(),
                    "expires_at_ms": t0.saturating_add_ms(15 * 60_000).as_millis(),
                    "duration_minutes": 15,
                    "source": "explicit",
                }))
                .unwrap()
                .as_slice(),
            ),
            Vec::new(),
            Some(EventDetail::DoorVerdict {
                door: DoorKind::Inbound,
                target_event_id: None,
                rule: TAKEOVER_RULE.to_owned(),
                verdict: "takeover".to_owned(),
                removed_ids: Vec::new(),
            }),
        ),
        return_ev,
    ]);
    assert!(
        replayed
            .takeover_for(&place, t0.saturating_add_ms(180_000))
            .is_none()
    );
}

#[test]
fn a_limited_person_sees_what_the_owner_shows_them_and_nothing_else() {
    // A role that may do more does not widen what the owner said about this person.
    for rules in [None, Some(rbac(&["*"]))] {
        looks_only_at_what_is_shown(valve(false, rules));
    }
}

fn looks_only_at_what_is_shown(mut v: Valve) {
    let mut snap = snapshot();
    snap.limited.insert(
        ActorId::new("per_family"),
        vec![monoharness_valve::Share {
            tool: "workspace.read".to_owned(),
            with: [("path".to_owned(), "stok.md".to_owned())].into(),
            of: None,
        }],
    );
    v.update_snapshot(snap);
    let mut look = |capability: &str, payload: &str| {
        let mut action = Action {
            protocol_version: Default::default(),
            action_id: ActionId::new(payload),
            capability_id: CapabilityId::new(capability),
            places: vec![PlaceId::new("wa:dm:6280000000960@s.whatsapp.net")],
            audience: Audience::new([ActorId::new("per_family"), ActorId::new("soul")]),
            origin_actor: OriginActor::new(ActorId::new("per_family")),
            taint: Taint::Trusted,
            payload: OpaquePayload::from_bytes(payload.as_bytes()),
            correlation_id: None,
            expected_effect: None,
            h_act: None,
            timestamp_ms: Time::from_millis(1_000_000),
        };
        let allowed = v.action(&mut action) == DoorDecision::Allow;
        (allowed, v.owner_shows(&action).is_some())
    };
    let stock = r#"{"path":"stok.md","offset":0}"#;
    assert_eq!(look("workspace.read", stock), (true, true));
    for other in [
        r#"{"path":"gaji.md"}"#,
        r#"{"path":"stok.md","folder":"/home"}"#,
        "{}",
    ] {
        assert_eq!(look("workspace.read", other), (false, false), "{other}");
    }
    let write = r#"{"path":"stok.md"}"#;
    assert_eq!(look("workspace.write", write), (false, false));
    assert_eq!(look("workspace.run", "{}"), (false, false));
    let tell = r#"{"what":"freon habis"}"#;
    assert_eq!(look("owner.tell", tell), (true, false));
}

#[test]
fn never_answer_matches_sender_phone_in_groups_without_matching_short_or_partial_numbers() {
    let answered = |entry: &str, sender_phone: &str| {
        let mut v = Valve::with_default_policies(
            ValveConfig {
                answer_everyone: true,
                never_answer: vec![entry.to_owned()],
                ..ValveConfig::default()
            },
            snapshot(),
        )
        .expect("verified");
        let mut p = Percept::minimal(
            ActorId::new("guest_225a3a903b634d00"),
            PlaceId::new("wa:group:111@g.us"),
            Audience::new([ActorId::new("guest_225a3a903b634d00"), ActorId::new("soul")]),
            Time::from_millis(1_000_000),
            OpaquePayload::from_bytes(
                format!(
                    r#"{{"chat_kind":"group","chat_title":"Umum","sender_name":"Tamu","sender_phone":"{sender_phone}","text":"/help"}}"#
                )
                .as_bytes(),
            ),
        );
        let preview = v.would_answer_inbound(&p, Time::from_millis(1_000_000));
        let real = matches!(v.inbound(&mut p), DoorDecision::Allow);
        assert_eq!(
            preview, real,
            "preview must match inbound for entry={entry}"
        );
        real
    };

    for entry in ["6280000000960", "080000000960", "+62 800-0000-0960"] {
        assert!(
            !answered(entry, "+6280000000960"),
            "never_answer entry {entry} must match sender_phone +6280000000960"
        );
        assert!(
            !answered(entry, "6280000000960"),
            "never_answer entry {entry} must match sender_phone 6280000000960"
        );
    }

    for entry in [
        "",
        "0960",
        "0000960",
        "08000000",
        "08000000096",
        "080000000961",
        "880000000960",
    ] {
        assert!(
            answered(entry, "6280000000960"),
            "short/partial/different entry {entry:?} must not match 6280000000960"
        );
    }
}

#[test]
fn would_answer_inbound_matches_inbound_for_owner_help_in_taken_over_chat() {
    let place = PlaceId::new("wa:dm:6280000000960@s.whatsapp.net");
    let now = Time::from_millis(1_000_000);
    let make_owner_msg = |text: &str, from_me: bool, named: bool| {
        let mut p = Percept::minimal(
            ActorId::new("per_owner"),
            place.clone(),
            Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
            now,
            OpaquePayload::from_bytes(
                format!(r#"{{"type":"text","from_me":{from_me},"text":"{text}"}}"#).as_bytes(),
            ),
        );
        if named {
            p.named = vec![ActorId::new("soul")];
        }
        p
    };

    for source in [
        monoharness_valve::TakeoverSource::Explicit,
        monoharness_valve::TakeoverSource::OwnerReply,
    ] {
        for (from_me, named) in [(true, false), (true, true), (false, false), (false, true)] {
            let mut v = valve(false, None);
            v.set_takeover(place.clone(), now, Some(15), source);
            let mut help = make_owner_msg("/help", from_me, named);
            let mut plain = make_owner_msg("halo", from_me, named);
            let help_preview = v.would_answer_inbound(&help, now);
            let plain_preview = v.would_answer_inbound(&plain, now);
            let help_real = v.inbound(&mut help);
            let plain_real = v.inbound(&mut plain);
            assert_eq!(help_preview, plain_preview, "{source:?} {from_me} {named}");
            assert_eq!(help_real, plain_real, "{source:?} {from_me} {named}");
            assert_eq!(
                help_preview,
                matches!(help_real, DoorDecision::Allow),
                "{source:?} {from_me} {named}"
            );
            let expected_allow =
                !from_me && source == monoharness_valve::TakeoverSource::OwnerReply && named;
            assert_eq!(
                help_preview, expected_allow,
                "{source:?} from_me={from_me} named={named}"
            );
        }
    }
}
