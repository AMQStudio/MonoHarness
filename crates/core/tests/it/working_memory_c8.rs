use monoharness_core::{
    CapabilityCatalogEntry, ContextSlotKind, Core, CoreConfig, CoreError, Doors, Effect, Input,
    MemStore, ModelPurpose, NoopDoors, PlanStepStatus, VerificationStatus,
};
use monoharness_protocol::{
    ActionId, ActorId, Audience, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilityKind, CapabilitySchemaHash, ConsolidateOutput, OpaquePayload, Percept, PlaceId,
    Receipt, ReceiptOutcome, TerminationReason, ThoughtAct, Time,
};

fn t(ms: u64) -> Time {
    Time::from_millis(ms)
}

fn cap_entry(id: &str, communicative: bool, pin_static_core: bool) -> CapabilityCatalogEntry {
    CapabilityCatalogEntry {
        descriptor: CapabilityDescriptor {
            id: CapabilityId::new(id),
            description: format!("capability {id}"),
            places: vec![PlaceId::new("cli:terminal")],
            flags: CapabilityFlags {
                communicative,
                identity_changing: false,
                irreversible: false,
                pin_static_core,
                kind: (!communicative).then_some(CapabilityKind::Exec),
                ..CapabilityFlags::default()
            },
            typical_latency_ms: 10,
            capability_schema_hash: CapabilitySchemaHash::new(format!("hash:{id}")),
            sensed_effect: None,
            parameters: None,
        },
        is_static_core: pin_static_core,
        owner_signed: true,
        active: true,
        audience: Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        embedding: None,
    }
}

fn owner_percept(text: &str, ts_ms: u64) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new("owner"),
        PlaceId::new("cli:terminal"),
        Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        t(ts_ms),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.addressees = vec![ActorId::new("soul")];
    p
}

fn extract_reason_plan(effects: &[Effect]) -> Option<&monoharness_core::ContextPlan> {
    effects.iter().find_map(|e| match e {
        Effect::Model {
            purpose: ModelPurpose::Reason,
            plan,
        } => Some(plan),
        _ => None,
    })
}

fn extract_dispatched(effects: &[Effect]) -> Vec<monoharness_protocol::Action> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Dispatch(a) => Some(a.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn working_memory_survives_over_32_turns_compaction_and_replay() -> Result<(), CoreError> {
    let cfg = CoreConfig {
        sleep_min_episodes: 2,
        sleep_idle_ms: 10_000,
        max_context_bytes: 1_536, // Tight budget to force tail eviction on rolling history
        ..CoreConfig::default()
    };
    let mut core = Core::open(MemStore::new(), cfg.clone())?;
    let mut doors = NoopDoors;

    core.register_capability_item(cap_entry("chat.speak", true, true));
    core.register_capability_item(cap_entry("workspace.read", false, false));
    core.register_capability_item(cap_entry("workspace.edit", false, false));
    core.register_capability_item(cap_entry("shell.exec", false, false));

    // Turn 1: User starts coding task.
    let eff1 = core.step(
        Input::Percept(Box::new(owner_percept(
            "Fix type mismatch in crates/core/src/turn/actions.rs and run cargo test",
            1_000,
        ))),
        t(1_000),
        &mut doors,
    )?;
    let plan1 = extract_reason_plan(&eff1).expect("wake 1");
    let req1 = plan1.trigger_event_id.expect("req1");
    assert!(
        plan1
            .sections
            .static_core_caps
            .iter()
            .chain(plan1.sections.dynamic_caps.iter())
            .any(|c| c.id.as_str() == "working_memory.update"),
        "working_memory.update must be auto-disclosed when workspace/shell tools exist"
    );
    assert!(plan1.sections.working_memory.is_none());

    // Model updates working_memory explicitly AND dispatches workspace.edit in same batch.
    let wm_payload = serde_json::json!({
        "active_goal": "Fix type mismatch in crates/core/src/turn/actions.rs",
        "constraints": ["Keep gateway untouched", "No manual role presets"],
        "plan_steps": [
            {"step": "Inspect actions.rs", "status": "done"},
            {"step": "Patch handle_model_result_input", "status": "in_progress"},
            {"step": "Run cargo test -p monoharness-core", "status": "pending"}
        ],
        "decisions": ["Use EventKind::LearningChange with MGEV tag 43"]
    })
    .to_string();

    let eff_acts = core.step(
        Input::ModelResult {
            request_id: req1,
            acts: vec![
                ThoughtAct::Act {
                    capability_id: CapabilityId::new("working_memory.update"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(wm_payload.as_bytes()),
                    motivation: 4,
                    confidence_0_20: 18,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                },
                ThoughtAct::Act {
                    capability_id: CapabilityId::new("workspace.edit"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(
                        br#"{"path":"crates/core/src/turn/actions.rs","symbol":"handle_model_result_input"}"#,
                    ),
                    motivation: 4,
                    confidence_0_20: 18,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                },
            ],
        },
        t(1_100),
        &mut doors,
    )?;
    let dispatched1 = extract_dispatched(&eff_acts);
    assert_eq!(dispatched1.len(), 1);
    assert_eq!(dispatched1[0].capability_id.as_str(), "workspace.edit");

    // Receipt for workspace.edit auto-updates touched_artifacts and wakes follow-up reasoning.
    let eff_rcpt1 = core.step(
        Input::Receipt(Receipt {
            action_id: dispatched1[0].action_id.clone(),
            capability_id: CapabilityId::new("workspace.edit"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: Some("updated 4 lines".to_owned()),
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(1.0),
            delivered_units: Some(1),
            h_act: None,
            timestamp_ms: t(1_200),
        }),
        t(1_200),
        &mut doors,
    )?;
    let plan_after_edit = extract_reason_plan(&eff_rcpt1).expect("follow-up wake after edit");
    let wm_after_edit = plan_after_edit
        .sections
        .working_memory
        .as_ref()
        .expect("working memory present");
    assert_eq!(
        wm_after_edit.touched_artifacts[0].path,
        "crates/core/src/turn/actions.rs"
    );
    assert_eq!(
        wm_after_edit.touched_artifacts[0].symbols,
        vec!["handle_model_result_input"]
    );

    // Run shell.exec (`cargo test`) that fails with an error trace.
    let req_test = plan_after_edit.trigger_event_id.expect("req_test");
    let eff_test_act = core.step(
        Input::ModelResult {
            request_id: req_test,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("shell.exec"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(
                    br#"{"command":"cargo test -p monoharness-core"}"#,
                ),
                motivation: 4,
                confidence_0_20: 18,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_300),
        &mut doors,
    )?;
    let dispatched_test = extract_dispatched(&eff_test_act);
    assert_eq!(dispatched_test[0].capability_id.as_str(), "shell.exec");

    let eff_test_rcpt = core.step(
        Input::Receipt(Receipt {
            action_id: dispatched_test[0].action_id.clone(),
            capability_id: CapabilityId::new("shell.exec"),
            outcome: ReceiptOutcome::Failed,
            reason_code: Some("EXIT_101".to_owned()),
            detail: Some(
                "error[E0308]: mismatched types in crates/core/src/turn/actions.rs:142\ntest result: FAILED"
                    .to_owned(),
            ),
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(0.0),
            delivered_units: Some(0),
            h_act: None,
            timestamp_ms: t(1_400),
        }),
        t(1_400),
        &mut doors,
    )?;
    let plan_after_fail = extract_reason_plan(&eff_test_rcpt).expect("wake after fail");
    let req_fail = plan_after_fail.trigger_event_id.expect("req_fail");

    // Verify `[working_memory.update, chat.speak]` in the same batch does NOT withhold `chat.speak`.
    let eff_same_batch = core.step(
        Input::ModelResult {
            request_id: req_fail,
            acts: vec![
                ThoughtAct::Act {
                    capability_id: CapabilityId::new("working_memory.update"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(
                        br#"{"plan_steps":[{"step":"Inspect actions.rs","status":"done"},{"step":"Patch handle_model_result_input","status":"blocked"},{"step":"Run cargo test -p monoharness-core","status":"failed"}]}"#,
                    ),
                    motivation: 3,
                    confidence_0_20: 16,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                },
                ThoughtAct::Act {
                    capability_id: CapabilityId::new("chat.speak"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(
                        br#"{"speech_role":"progress","text":"Found E0308 on line 142; fixing now."}"#,
                    ),
                    motivation: 4,
                    confidence_0_20: 18,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                },
            ],
        },
        t(1_500),
        &mut doors,
    )?;
    assert!(
        extract_dispatched(&eff_same_batch)
            .iter()
            .any(|a| a.capability_id.as_str() == "chat.speak"),
        "working_memory.update in batch must NOT withhold chat.speak"
    );

    // Run 34 additional turns (past >32 turns, >16 place_tail limit, tight budget, and sleep compaction).
    for turn in 0..34u64 {
        let ts = 20_000 + turn * 20_000;
        crate::logical_turn::finish_turns(&mut core, ts - 10)?;
        let msg = format!(
            "Follow-up iteration #{turn}: please verify status and edge cases {}",
            "x".repeat(80)
        );
        let eff = core.step(
            Input::Percept(Box::new(owner_percept(&msg, ts))),
            t(ts),
            &mut doors,
        )?;
        if let Some(plan) = extract_reason_plan(&eff) {
            let tid = plan.trigger_event_id.unwrap();
            // Working memory must NEVER be evicted even when place_tail/recalled are trimmed.
            let wm = plan
                .sections
                .working_memory
                .as_ref()
                .expect("working_memory immune to tail eviction across 34 turns");
            assert_eq!(
                wm.active_goal.as_deref(),
                Some("Fix type mismatch in crates/core/src/turn/actions.rs")
            );
            assert!(
                wm.touched_artifacts
                    .iter()
                    .any(|a| a.path == "crates/core/src/turn/actions.rs")
            );
            assert!(wm.verification_state.iter().any(|v| {
                v.command == "cargo test -p monoharness-core"
                    && v.status == VerificationStatus::Failed
                    && v.error_trace
                        .as_deref()
                        .is_some_and(|e| e.contains("error[E0308]"))
            }));
            let _ = core.step(
                Input::ModelResult {
                    request_id: tid,
                    acts: vec![ThoughtAct::Act {
                        capability_id: CapabilityId::new("chat.speak"),
                        places: vec![PlaceId::new("cli:terminal")],
                        people: Vec::new(),
                        payload: OpaquePayload::from_bytes(b"Continuing task."),
                        motivation: 4,
                        confidence_0_20: 17,
                        used_ids: Vec::new(),
                        expected: None,
                        domain: None,
                    }],
                },
                t(ts + 100),
                &mut doors,
            )?;
        }
    }

    // Trigger sleep consolidation via Tick after idle gap and drive Consolidate model effects.
    let sleep_ts = 20_000 + 34 * 20_000 + 30_000;
    let sleep_eff = core.step(Input::Tick, t(sleep_ts), &mut doors)?;
    for eff in sleep_eff {
        if let Effect::Model {
            purpose: ModelPurpose::Consolidate,
            plan,
        } = eff
        {
            assert!(
                plan.sections.working_memory.is_some(),
                "consolidate plan should retain visible working_memory"
            );
            let req_id = plan.trigger_event_id.expect("consolidate trigger");
            let _ = core.step(
                Input::ModelResult {
                    request_id: req_id,
                    acts: vec![ThoughtAct::Consolidate {
                        output: ConsolidateOutput::Gist {
                            summary: "Fixed actions.rs, saw E0308 on cargo test".to_owned(),
                            about_ids: plan.items.clone(),
                            places: vec![PlaceId::new("cli:terminal")],
                            people: vec![ActorId::new("owner")],
                            domain: None,
                        },
                    }],
                },
                t(sleep_ts + 50),
                &mut doors,
            )?;
        }
    }

    // Take snapshot + decode + replay tail from checkpoint AND full replay from seq 0.
    let ckpt = core.take_snapshot("snap_post_35_turns")?;
    let replay_ckpt =
        monoharness_core::replay_from_checkpoint(core.store(), Some(&ckpt), Default::default())?;
    let replay_full = monoharness_core::replay_log(core.store(), Default::default())?;
    assert!(replay_ckpt.is_exact());
    assert!(replay_full.is_exact());
    assert_eq!(
        replay_ckpt.state.working_memory,
        core.state().working_memory
    );
    assert_eq!(
        replay_full.state.working_memory,
        core.state().working_memory
    );
    let cli_wm = replay_full
        .state
        .working_memory
        .get(&PlaceId::new("cli:terminal"))
        .expect("cli:terminal working memory");
    assert_eq!(
        cli_wm.touched_artifacts[0].path,
        "crates/core/src/turn/actions.rs"
    );
    assert!(
        cli_wm
            .decisions
            .contains(&"Use EventKind::LearningChange with MGEV tag 43".to_owned())
    );
    assert_eq!(cli_wm.plan_steps[1].status, PlanStepStatus::Blocked);

    Ok(())
}

#[test]
fn working_memory_enforces_visible_scope_and_hard_forget() -> Result<(), CoreError> {
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.register_capability_item(cap_entry("chat.speak", true, true));

    // Owner updates working memory in [owner, soul].
    let eff = core.step(
        Input::Percept(Box::new(owner_percept("Secret owner refactor", 1_000))),
        t(1_000),
        &mut doors,
    )?;
    let req1 = extract_reason_plan(&eff)
        .expect("wake")
        .trigger_event_id
        .expect("req1");
    core.step(
        Input::ModelResult {
            request_id: req1,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("working_memory.update"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(
                    br#"{"active_goal":"Owner private repo refactor"}"#,
                ),
                motivation: 3,
                confidence_0_20: 15,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_100),
        &mut doors,
    )?;

    // Guest wake in [guest, soul] must NEVER see owner's working memory (Δ_NI = 0).
    let mut guest_p = Percept::minimal(
        ActorId::new("guest"),
        PlaceId::new("room:guest"),
        Audience::new([ActorId::new("guest"), ActorId::new("soul")]),
        t(2_000),
        OpaquePayload::from_bytes(b"Hi there, what are you working on?"),
    );
    guest_p.addressees = vec![ActorId::new("soul")];
    let eff_guest = core.step(Input::Percept(Box::new(guest_p)), t(2_000), &mut doors)?;
    let guest_plan = extract_reason_plan(&eff_guest).expect("guest wake");
    assert!(
        guest_plan.sections.working_memory.is_none(),
        "guest must not receive owner's [WORKING_MEMORY]"
    );

    crate::logical_turn::finish_turns(&mut core, 2_900)?;
    // Owner wake still sees working memory.
    let eff_owner = core.step(
        Input::Percept(Box::new(owner_percept("Status?", 3_000))),
        t(3_000),
        &mut doors,
    )?;
    let owner_plan = extract_reason_plan(&eff_owner).expect("owner wake");
    assert_eq!(
        owner_plan
            .sections
            .working_memory
            .as_ref()
            .and_then(|w| w.active_goal.as_deref()),
        Some("Owner private repo refactor")
    );

    // HardForget on owner clears working_memory.
    core.hard_forget(
        Vec::new(),
        vec![ActorId::new("owner")],
        "forget owner",
        t(4_000),
    )?;
    assert!(core.state().working_memory.is_empty());
    Ok(())
}

#[test]
fn two_chats_keep_separate_working_memories_replay_and_forget_by_place() -> Result<(), CoreError> {
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.register_capability_item(cap_entry("chat.speak", true, true));

    let chat_a = PlaceId::new("web:chat-a");
    let chat_b = PlaceId::new("web:chat-b");
    let chat_c = PlaceId::new("room:group-c");
    let owner_aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);
    let group_aud = Audience::new([
        ActorId::new("owner"),
        ActorId::new("alice"),
        ActorId::new("soul"),
    ]);

    let mk = |actor: &str, place: &PlaceId, aud: &Audience, text: &str, ms: u64| {
        let mut p = Percept::minimal(
            ActorId::new(actor),
            place.clone(),
            aud.clone(),
            t(ms),
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        p
    };

    // Chat A sets goal "Refactor auth".
    let ea = core.step(
        Input::Percept(Box::new(mk(
            "owner",
            &chat_a,
            &owner_aud,
            "work on auth",
            1_000,
        ))),
        t(1_000),
        &mut doors,
    )?;
    let req_a = extract_reason_plan(&ea).unwrap().trigger_event_id.unwrap();
    core.step(
        Input::ModelResult {
            request_id: req_a,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("working_memory.update"),
                places: vec![chat_a.clone()],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(
                    br#"{"active_goal":"Refactor auth","plan_steps":[{"step":"edit auth.rs","status":"in_progress"}]}"#,
                ),
                motivation: 3,
                confidence_0_20: 15,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_100),
        &mut doors,
    )?;
    crate::logical_turn::finish_turns(&mut core, 1_500)?;

    // Chat B (same audience [owner, soul]!) sets goal "Plan trip".
    let eb = core.step(
        Input::Percept(Box::new(mk(
            "owner",
            &chat_b,
            &owner_aud,
            "plan trip",
            2_000,
        ))),
        t(2_000),
        &mut doors,
    )?;
    let req_b = extract_reason_plan(&eb).unwrap().trigger_event_id.unwrap();
    // Chat B must NOT see Chat A's plan.
    assert!(
        extract_reason_plan(&eb)
            .unwrap()
            .sections
            .working_memory
            .is_none(),
        "chat B must not see chat A's working memory"
    );
    core.step(
        Input::ModelResult {
            request_id: req_b,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("working_memory.update"),
                places: vec![chat_b.clone()],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(
                    br#"{"active_goal":"Plan trip","plan_steps":[{"step":"book flights","status":"in_progress"}]}"#,
                ),
                motivation: 3,
                confidence_0_20: 15,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(2_100),
        &mut doors,
    )?;
    crate::logical_turn::finish_turns(&mut core, 2_500)?;

    // Chat C (owner, alice, soul) sets goal "Shared doc".
    let ec = core.step(
        Input::Percept(Box::new(mk(
            "alice",
            &chat_c,
            &group_aud,
            "draft doc",
            3_000,
        ))),
        t(3_000),
        &mut doors,
    )?;
    let req_c = extract_reason_plan(&ec).unwrap().trigger_event_id.unwrap();
    core.step(
        Input::ModelResult {
            request_id: req_c,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("working_memory.update"),
                places: vec![chat_c.clone()],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(br#"{"active_goal":"Shared doc"}"#),
                motivation: 3,
                confidence_0_20: 15,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(3_100),
        &mut doors,
    )?;
    crate::logical_turn::finish_turns(&mut core, 3_500)?;

    // Chat A still sees "Refactor auth"; Chat B still sees "Plan trip".
    let ea2 = core.step(
        Input::Percept(Box::new(mk("owner", &chat_a, &owner_aud, "status?", 4_000))),
        t(4_000),
        &mut doors,
    )?;
    assert_eq!(
        extract_reason_plan(&ea2)
            .unwrap()
            .sections
            .working_memory
            .as_ref()
            .and_then(|w| w.active_goal.as_deref()),
        Some("Refactor auth")
    );
    crate::logical_turn::finish_turns(&mut core, 4_500)?;

    let eb2 = core.step(
        Input::Percept(Box::new(mk("owner", &chat_b, &owner_aud, "status?", 5_000))),
        t(5_000),
        &mut doors,
    )?;
    assert_eq!(
        extract_reason_plan(&eb2)
            .unwrap()
            .sections
            .working_memory
            .as_ref()
            .and_then(|w| w.active_goal.as_deref()),
        Some("Plan trip")
    );
    crate::logical_turn::finish_turns(&mut core, 5_500)?;

    // Replay equals live state.
    let replay = monoharness_core::replay_log(core.store(), Default::default())?;
    assert_eq!(replay.state.working_memory, core.state().working_memory);

    // Forgetting alice clears ONLY chat C; chat A and chat B remain intact.
    core.hard_forget(
        Vec::new(),
        vec![ActorId::new("alice")],
        "forget alice",
        t(6_000),
    )?;
    let ec2 = core.step(
        Input::Percept(Box::new(mk("owner", &chat_c, &owner_aud, "status?", 6_500))),
        t(6_500),
        &mut doors,
    )?;
    assert!(
        extract_reason_plan(&ec2)
            .unwrap()
            .sections
            .working_memory
            .is_none(),
        "chat C must be cleared when alice is forgotten"
    );
    crate::logical_turn::finish_turns(&mut core, 6_800)?;

    let ea3 = core.step(
        Input::Percept(Box::new(mk(
            "owner",
            &chat_a,
            &owner_aud,
            "still there?",
            7_000,
        ))),
        t(7_000),
        &mut doors,
    )?;
    assert_eq!(
        extract_reason_plan(&ea3)
            .unwrap()
            .sections
            .working_memory
            .as_ref()
            .and_then(|w| w.active_goal.as_deref()),
        Some("Refactor auth")
    );
    Ok(())
}

#[allow(dead_code)]
fn _assert_slot_kind_used(_s: ContextSlotKind, _d: &mut dyn Doors, _aid: ActionId) {}
