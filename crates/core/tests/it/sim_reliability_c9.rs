use std::fmt::Write as _;

use monoharness_core::{
    CapabilityCatalogEntry, ContextPlan, Core, CoreConfig, CoreError, DoorDecision, Doors, Effect,
    EventDetail, Input, MAX_RECEIPT_ARTIFACTS, MAX_SIM_ATTEMPTS_PER_PROBLEM, MAX_SIM_PROBLEMS,
    MemStore, ModelPurpose, NoopDoors, RECEIPT_SPILLOVER_THRESHOLD_BYTES, RecordSimAttemptParams,
    SimAttemptOutcome, SimModelCondition, SkillBook, Store,
};
use monoharness_protocol::{
    Action, ActorId, Audience, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, DomainId, EmbeddingTag, EventId, OpaquePayload, Percept, PlaceId,
    Receipt, ReceiptOutcome, TaggedEmbedding, Taint, TerminationReason, ThoughtAct, Time,
    VisibleScope,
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

/// The newest tool result that `plan` shows.
fn shown_result(
    core: &Core<MemStore>,
    plan: &monoharness_core::ContextPlan,
) -> monoharness_core::EventRecord {
    plan.sections
        .transcript
        .iter()
        .chain(&plan.sections.trigger)
        .filter_map(|segment| core.store().get(segment.event_id?).ok()?)
        .filter(|event| event.kind == monoharness_core::EventKind::Receipt)
        .max_by_key(|event| event.id)
        .expect("a tool result in the prompt")
}

#[test]
fn sim_skillbook_merges_root_cause_preserves_negative_carryover_and_scrubs_on_hard_forget()
-> Result<(), CoreError> {
    let mut book = SkillBook::new();
    let owner_aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);
    let other_aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);

    // 1. Merge attempts with normalized root_cause while preserving both failed/rejected and accepted.
    let p1 = book
        .record_sim_attempt(RecordSimAttemptParams {
            problem_id: Some(EventId::new(10)),
            root_cause: "  Cargo  E0308   Type Mismatch ".to_owned(),
            domain: Some(DomainId::new("rust")),
            capability_id: Some(CapabilityId::new("shell.exec")),
            audience: owner_aud.clone(),
            taint: Taint::Trusted,
            what: "Tried casting raw integer without From impl".to_owned(),
            predicted: Some("build succeeds".to_owned()),
            outcome: SimAttemptOutcome::Failed,
            accepted: false,
            model_condition: SimModelCondition::ModelSpecific("gpt-5".to_owned()),
            embedding: None,
            source_event_id: Some(EventId::new(10)),
            timestamp_ms: t(1_000),
        })
        .expect("record failure");
    let p2 = book
        .record_sim_attempt(RecordSimAttemptParams {
            problem_id: None,
            root_cause: "cargo e0308 type mismatch".to_owned(),
            domain: None,
            capability_id: None,
            audience: owner_aud.clone(),
            taint: Taint::Untrusted,
            what: "Tried suppressive allow attribute".to_owned(),
            predicted: None,
            outcome: SimAttemptOutcome::Rejected,
            accepted: false,
            model_condition: SimModelCondition::Universal,
            embedding: None,
            source_event_id: Some(EventId::new(11)),
            timestamp_ms: t(2_000),
        })
        .expect("record rejected");
    let p3 = book
        .record_sim_attempt(RecordSimAttemptParams {
            problem_id: None,
            root_cause: "CARGO E0308 TYPE MISMATCH".to_owned(),
            domain: None,
            capability_id: None,
            audience: owner_aud.clone(),
            taint: Taint::Trusted,
            what: "Converted Time::from_millis at call site".to_owned(),
            predicted: Some("cargo test passes".to_owned()),
            outcome: SimAttemptOutcome::Succeeded,
            accepted: true,
            model_condition: SimModelCondition::Universal,
            embedding: None,
            source_event_id: Some(EventId::new(12)),
            timestamp_ms: t(3_000),
        })
        .expect("record fix");

    assert_eq!(p1.problem_id, p2.problem_id);
    assert_eq!(p1.problem_id, p3.problem_id);
    assert_eq!(book.sim_problems.len(), 1);
    assert_eq!(p3.attempts.len(), 3);
    assert_eq!(p3.taint, Taint::Untrusted);
    assert!(p3.attempts.iter().any(|a| !a.accepted));
    assert!(p3.attempts.iter().any(|a| a.accepted));

    // Same root_cause in a different audience must stay isolated (never merged across audiences).
    book.record_sim_attempt(RecordSimAttemptParams {
        problem_id: Some(EventId::new(20)),
        root_cause: "cargo e0308 type mismatch".to_owned(),
        domain: None,
        capability_id: None,
        audience: other_aud,
        taint: Taint::Trusted,
        what: "Alice private attempt".to_owned(),
        predicted: None,
        outcome: SimAttemptOutcome::Failed,
        accepted: false,
        model_condition: SimModelCondition::Universal,
        embedding: None,
        source_event_id: Some(EventId::new(20)),
        timestamp_ms: t(3_500),
    });
    assert_eq!(book.sim_problems.len(), 2);

    // 2. Enforce MAX_SIM_ATTEMPTS_PER_PROBLEM = 12 while keeping both positive and negative carry-over.
    for i in 0..15_u64 {
        book.record_sim_attempt(RecordSimAttemptParams {
            problem_id: None,
            root_cause: "cargo e0308 type mismatch".to_owned(),
            domain: None,
            capability_id: None,
            audience: owner_aud.clone(),
            taint: Taint::Trusted,
            what: format!("Extra failed attempt {i}"),
            predicted: None,
            outcome: SimAttemptOutcome::Failed,
            accepted: false,
            model_condition: SimModelCondition::Universal,
            embedding: None,
            source_event_id: Some(EventId::new(100 + i)),
            timestamp_ms: t(4_000 + i * 100),
        });
    }
    let capped_entry = &book.sim_problems[&EventId::new(10)];
    assert_eq!(capped_entry.attempts.len(), MAX_SIM_ATTEMPTS_PER_PROBLEM);
    assert!(
        capped_entry.attempts.iter().any(|a| a.accepted),
        "accepted fix must not be evicted by repeated failed attempts"
    );
    assert!(
        capped_entry.attempts.iter().any(|a| !a.accepted),
        "negative carry-over must remain present"
    );

    // 3. Enforce MAX_SIM_PROBLEMS = 256 cap.
    for i in 0..(MAX_SIM_PROBLEMS + 10) {
        book.record_sim_attempt(RecordSimAttemptParams {
            problem_id: None,
            root_cause: format!("distinct_problem_{i}"),
            domain: None,
            capability_id: None,
            audience: owner_aud.clone(),
            taint: Taint::Trusted,
            what: format!("Attempt for problem {i}"),
            predicted: None,
            outcome: SimAttemptOutcome::Failed,
            accepted: false,
            model_condition: SimModelCondition::Universal,
            embedding: None,
            source_event_id: None,
            timestamp_ms: t(10_000 + i as u64),
        });
    }
    assert_eq!(book.sim_problems.len(), MAX_SIM_PROBLEMS);

    // 4. Atomic hard_forget scrub by event ID and actor, plus end-to-end Core receipt -> recovery -> forget.
    book.forget(&[EventId::new(20)], &[]);
    assert!(!book.sim_problems.contains_key(&EventId::new(20)));

    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.register_capability_item(cap_entry("chat.speak", true, true));
    core.register_capability_item(cap_entry("shell.exec", false, false));

    let eff = core.step(
        Input::Percept(Box::new(owner_percept("Run cargo check on core", 1_000))),
        t(1_000),
        &mut doors,
    )?;
    let req1 = extract_reason_plan(&eff)
        .expect("wake1")
        .trigger_event_id
        .expect("req1");
    let eff_act1 = core.step(
        Input::ModelResult {
            request_id: req1,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("shell.exec"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(b"cargo check --broken"),
                motivation: 4,
                confidence_0_20: 15,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_100),
        &mut doors,
    )?;
    let a1 = extract_dispatched(&eff_act1).pop().expect("dispatched a1");
    let eff_fail = core.step(
        Input::Receipt(Receipt {
            action_id: a1.action_id,
            capability_id: CapabilityId::new("shell.exec"),
            outcome: ReceiptOutcome::Failed,
            reason_code: Some("EXIT_101".to_owned()),
            detail: Some("unexpected argument --broken".to_owned()),
            termination_reason: Some(TerminationReason::Normal),
            progress: None,
            delivered_units: None,
            h_act: None,
            timestamp_ms: t(1_200),
        }),
        t(1_200),
        &mut doors,
    )?;
    let req2 = extract_reason_plan(&eff_fail)
        .expect("wake2")
        .trigger_event_id
        .expect("req2");
    let eff_act2 = core.step(
        Input::ModelResult {
            request_id: req2,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("shell.exec"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(b"cargo check"),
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
    let a2 = extract_dispatched(&eff_act2).pop().expect("dispatched a2");
    let _ = core.step(
        Input::Receipt(Receipt {
            action_id: a2.action_id,
            capability_id: CapabilityId::new("shell.exec"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: Some("Finished dev target".to_owned()),
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(1.0),
            delivered_units: Some(1),
            h_act: None,
            timestamp_ms: t(1_400),
        }),
        t(1_400),
        &mut doors,
    )?;

    assert_eq!(core.state().skill_book.sim_problems.len(), 1);
    let entry = core
        .state()
        .skill_book
        .sim_problems
        .values()
        .next()
        .expect("sim entry");
    assert_eq!(entry.attempts.len(), 2);
    assert!(!entry.attempts[0].accepted);
    assert!(entry.attempts[1].accepted);

    crate::logical_turn::finish_turns(&mut core, 1_990)?;
    // Next wake for owner retrieves the SIM lesson into ContextPlan!
    let eff_next = core.step(
        Input::Percept(Box::new(owner_percept(
            "Run shell.exec EXIT_101 check",
            2_000,
        ))),
        t(2_000),
        &mut doors,
    )?;
    let next_plan = extract_reason_plan(&eff_next).expect("wake next");
    assert!(
        !next_plan.sections.sim_lessons.is_empty(),
        "relevant SIM lesson must be injected into ContextPlan"
    );

    // HardForget on owner scrubs SIM problems atomically.
    core.hard_forget(
        Vec::new(),
        vec![ActorId::new("owner")],
        "forget owner",
        t(3_000),
    )?;
    assert!(core.state().skill_book.sim_problems.is_empty());

    Ok(())
}

#[test]
fn sim_skillbook_hybrid_retrieval_respects_visible_scope() {
    let tag = EmbeddingTag {
        embed_model_ver: "egemma2-256".to_owned(),
        dim_d: 4,
        prompt_regime_id: "t_d".to_owned(),
    };
    let emb_match = TaggedEmbedding {
        tag: tag.clone(),
        values: vec![1.0, 0.0, 0.0, 0.0],
    };
    let emb_other = TaggedEmbedding {
        tag,
        values: vec![0.0, 1.0, 0.0, 0.0],
    };

    let mut book = SkillBook::new();
    let bob_aud = Audience::new([
        ActorId::new("alice"),
        ActorId::new("bob"),
        ActorId::new("soul"),
    ]);
    let owner_secret_aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);

    book.record_sim_attempt(RecordSimAttemptParams {
        problem_id: Some(EventId::new(1)),
        root_cause: "koneksi database terputus timeout".to_owned(),
        domain: Some(DomainId::new("db")),
        capability_id: Some(CapabilityId::new("db.query")),
        audience: bob_aud.clone(),
        taint: Taint::Trusted,
        what: "Retry with exponential backoff on socket timeout".to_owned(),
        predicted: None,
        outcome: SimAttemptOutcome::Succeeded,
        accepted: true,
        model_condition: SimModelCondition::Universal,
        embedding: Some(emb_match.clone()),
        source_event_id: Some(EventId::new(1)),
        timestamp_ms: t(1_000),
    });
    book.record_sim_attempt(RecordSimAttemptParams {
        problem_id: Some(EventId::new(2)),
        root_cause: "layout css overflow".to_owned(),
        domain: Some(DomainId::new("ui")),
        capability_id: Some(CapabilityId::new("ui.render")),
        audience: bob_aud,
        taint: Taint::Trusted,
        what: "Use overflow-x auto".to_owned(),
        predicted: None,
        outcome: SimAttemptOutcome::Succeeded,
        accepted: true,
        model_condition: SimModelCondition::Universal,
        embedding: Some(emb_other),
        source_event_id: Some(EventId::new(2)),
        timestamp_ms: t(2_000),
    });

    let bob_scope = VisibleScope::new(
        Audience::new([ActorId::new("bob"), ActorId::new("soul")]),
        Some(PlaceId::new("room:shared")),
    );
    let baseline: Vec<(EventId, f64)> = book
        .retrieve_relevant_sim_entries(
            "timeout koneksi database",
            std::slice::from_ref(&emb_match),
            &bob_scope,
            t(5_000),
            4,
        )
        .into_iter()
        .map(|(e, s)| (e.problem_id, s))
        .collect();
    assert_eq!(baseline.len(), 1);
    assert_eq!(baseline[0].0, EventId::new(1));

    // Add invisible owner-only entries with identical tokens and high embedding match -> Δ_NI = 0!
    for i in 10..15_u64 {
        book.record_sim_attempt(RecordSimAttemptParams {
            problem_id: Some(EventId::new(i)),
            root_cause: format!("secret timeout koneksi database {i}"),
            domain: Some(DomainId::new("db")),
            capability_id: Some(CapabilityId::new("db.query")),
            audience: owner_secret_aud.clone(),
            taint: Taint::Trusted,
            what: "Owner secret database credentials".to_owned(),
            predicted: None,
            outcome: SimAttemptOutcome::Succeeded,
            accepted: true,
            model_condition: SimModelCondition::Universal,
            embedding: Some(emb_match.clone()),
            source_event_id: Some(EventId::new(i)),
            timestamp_ms: t(3_000 + i),
        });
    }

    let with_secret: Vec<(EventId, f64)> = book
        .retrieve_relevant_sim_entries(
            "timeout koneksi database",
            std::slice::from_ref(&emb_match),
            &bob_scope,
            t(5_000),
            4,
        )
        .into_iter()
        .map(|(e, s)| (e.problem_id, s))
        .collect();
    assert_eq!(
        with_secret, baseline,
        "invisible entries must not appear OR perturb BM25 IDF / RRF scores (Δ_NI = 0)"
    );
}

#[test]
fn receipt_spillover_stores_content_addressed_artifact_and_artifact_read_slices_within_scope()
-> Result<(), CoreError> {
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.register_capability_item(cap_entry("chat.speak", true, true));
    core.register_capability_item(cap_entry("shell.exec", false, false));

    let eff1 = core.step(
        Input::Percept(Box::new(owner_percept("Inspect big build log", 1_000))),
        t(1_000),
        &mut doors,
    )?;
    let req1 = extract_reason_plan(&eff1)
        .expect("wake1")
        .trigger_event_id
        .expect("req1");

    let eff_act = core.step(
        Input::ModelResult {
            request_id: req1,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("shell.exec"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(b"cat build.log"),
                motivation: 4,
                confidence_0_20: 16,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_100),
        &mut doors,
    )?;
    let dispatched = extract_dispatched(&eff_act)
        .pop()
        .expect("dispatched shell.exec");

    // Generate > 16 KiB multi-line output (240 lines).
    let mut big_output = String::new();
    for line_no in 1..=240 {
        let _ = writeln!(
            big_output,
            "LOG_LINE_{line_no:03}: compiling module_{line_no} with deterministic trace payload padding 0123456789abcdef"
        );
    }
    assert!(big_output.len() > RECEIPT_SPILLOVER_THRESHOLD_BYTES);

    let eff_rec = core.step(
        Input::Receipt(Receipt {
            action_id: dispatched.action_id,
            capability_id: CapabilityId::new("shell.exec"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: Some(big_output.clone()),
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(1.0),
            delivered_units: Some(1),
            h_act: None,
            timestamp_ms: t(1_200),
        }),
        t(1_200),
        &mut doors,
    )?;

    assert_eq!(core.state().receipt_artifacts.len(), 1);
    let (full_hash, art) = core
        .state()
        .receipt_artifacts
        .iter()
        .next()
        .expect("stored artifact");
    let short_hash = &full_hash[..16];
    assert_eq!(art.total_lines, 240);
    assert_eq!(art.content, big_output.trim());

    let wake_plan = extract_reason_plan(&eff_rec).expect("follow-up wake");
    assert!(
        wake_plan
            .sections
            .dynamic_caps
            .iter()
            .any(|c| c.id.as_str() == "receipt.read"),
        "receipt.read is disclosed to read the spilled receipt"
    );
    let trig_id = wake_plan.trigger_event_id.expect("request id");
    let trig_rec = shown_result(&core, wake_plan);
    let trig_text = String::from_utf8_lossy(trig_rec.payload.as_bytes());
    assert!(trig_text.len() <= RECEIPT_SPILLOVER_THRESHOLD_BYTES);
    assert!(trig_text.contains(&format!("[artifact:blake3:{short_hash}")));
    assert!(trig_text.contains(&format!("receipt.read(hash=\"{short_hash}\"")));

    // Owner calls artifact.read for lines 40..64 -> Done receipt + follow-up wake with line slice <= 4096B.
    let read_payload =
        format!("{{\"hash\":\"{short_hash}\",\"offset_line\":40,\"limit_lines\":25}}");
    let eff_read = core.step(
        Input::ModelResult {
            request_id: trig_id,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("receipt.read"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(read_payload.as_bytes()),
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
    assert!(
        extract_dispatched(&eff_read).is_empty(),
        "artifact.read must execute internally without Effect::Dispatch"
    );
    let read_plan = extract_reason_plan(&eff_read).expect("artifact.read follow-up wake");
    let read_rec = shown_result(&core, read_plan);
    let read_text = String::from_utf8_lossy(read_rec.payload.as_bytes());
    assert!(read_text.len() <= 4_096);
    assert!(read_text.contains("40: LOG_LINE_040"));
    assert!(read_text.contains("64: LOG_LINE_064"));
    assert!(!read_text.contains("65: LOG_LINE_065"));

    // Guest wake in [guest, soul] attempting artifact.read on owner's hash MUST be refused (Δ_NI = 0).
    let mut guest_p = Percept::minimal(
        ActorId::new("guest"),
        PlaceId::new("room:guest"),
        Audience::new([ActorId::new("guest"), ActorId::new("soul")]),
        t(2_000),
        OpaquePayload::from_bytes(b"Read owner artifact"),
    );
    guest_p.addressees = vec![ActorId::new("soul")];
    let eff_guest = core.step(Input::Percept(Box::new(guest_p)), t(2_000), &mut doors)?;
    let guest_plan = extract_reason_plan(&eff_guest).expect("guest wake");
    // The tool is listed from the enabled capabilities, not from what artifacts exist, so its
    // listing says nothing about the owner's receipts; reading one is what stays closed.
    assert!(
        guest_plan
            .sections
            .dynamic_caps
            .iter()
            .any(|c| c.id.as_str() == "receipt.read"),
        "the tool list does not move with another actor's artifacts"
    );
    let guest_req = guest_plan.trigger_event_id.expect("guest req");
    let eff_guest_read = core.step(
        Input::ModelResult {
            request_id: guest_req,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("receipt.read"),
                places: vec![PlaceId::new("room:guest")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(read_payload.as_bytes()),
                motivation: 4,
                confidence_0_20: 18,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(2_100),
        &mut doors,
    )?;
    let guest_read_plan = extract_reason_plan(&eff_guest_read).expect("guest read follow-up");
    let guest_rec = shown_result(&core, guest_read_plan);
    let guest_rec_text = String::from_utf8_lossy(guest_rec.payload.as_bytes());
    assert!(guest_rec_text.contains("artifact not found or outside visible scope"));
    assert!(!guest_rec_text.contains("LOG_LINE_"));

    // Verify hard_forget scrubs owner's artifacts atomically.
    core.hard_forget(
        Vec::new(),
        vec![ActorId::new("owner")],
        "forget owner",
        t(3_000),
    )?;
    assert!(core.state().receipt_artifacts.is_empty());

    // Verify LRU eviction cap (MAX_RECEIPT_ARTIFACTS = 64).
    for i in 0..(MAX_RECEIPT_ARTIFACTS + 5) {
        crate::logical_turn::finish_turns(&mut core, 3_995 + (i as u64) * 10)?;
        let content = format!(
            "artifact_{i}_padding_{}",
            "x".repeat(RECEIPT_SPILLOVER_THRESHOLD_BYTES + 100)
        );
        let eff_p = core.step(
            Input::Percept(Box::new(owner_percept(
                &format!("run {i}"),
                4_000 + (i as u64) * 10,
            ))),
            t(4_000 + (i as u64) * 10),
            &mut doors,
        )?;
        let rid = extract_reason_plan(&eff_p)
            .unwrap()
            .trigger_event_id
            .unwrap();
        let eff_a = core.step(
            Input::ModelResult {
                request_id: rid,
                acts: vec![ThoughtAct::Act {
                    capability_id: CapabilityId::new("shell.exec"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(format!("cmd {i}").as_bytes()),
                    motivation: 4,
                    confidence_0_20: 18,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                }],
            },
            t(4_001 + (i as u64) * 10),
            &mut doors,
        )?;
        let act = extract_dispatched(&eff_a).pop().unwrap();
        let _ = core.step(
            Input::Receipt(Receipt {
                action_id: act.action_id,
                capability_id: CapabilityId::new("shell.exec"),
                outcome: ReceiptOutcome::Done,
                reason_code: None,
                detail: Some(content),
                termination_reason: Some(TerminationReason::Normal),
                progress: Some(1.0),
                delivered_units: Some(1),
                h_act: None,
                timestamp_ms: t(4_002 + (i as u64) * 10),
            }),
            t(4_002 + (i as u64) * 10),
            &mut doors,
        )?;
    }
    assert_eq!(core.state().receipt_artifacts.len(), MAX_RECEIPT_ARTIFACTS);

    Ok(())
}

#[test]
fn tool_loop_brake_trips_on_identical_and_ping_pong_loops_and_resets_on_human_percept()
-> Result<(), CoreError> {
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.register_capability_item(cap_entry("chat.speak", true, true));
    core.register_capability_item(cap_entry("shell.exec", false, false));
    core.register_capability_item(cap_entry("workspace.read", false, false));

    let eff1 = core.step(
        Input::Percept(Box::new(owner_percept("Check tests", 1_000))),
        t(1_000),
        &mut doors,
    )?;
    let req1 = extract_reason_plan(&eff1)
        .unwrap()
        .trigger_event_id
        .unwrap();

    // 1. Identical FAILING tool call: Wave 5 guard trips only after >= 5 identical
    // failing receipts — attempts 1..=5 dispatch, the 6th attempt is refused.
    let mut last_req = req1;
    for attempt in 1..=6_u64 {
        let eff = core.step(
            Input::ModelResult {
                request_id: last_req,
                acts: vec![ThoughtAct::Act {
                    capability_id: CapabilityId::new("shell.exec"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(b"cargo test"),
                    motivation: 4,
                    confidence_0_20: 17,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                }],
            },
            t(1_100 + attempt * 100),
            &mut doors,
        )?;
        let dispatched = extract_dispatched(&eff);
        if attempt < 6 {
            assert_eq!(dispatched.len(), 1, "attempt {attempt} should dispatch");
            let act = &dispatched[0];
            let rec_eff = core.step(
                Input::Receipt(Receipt {
                    action_id: act.action_id.clone(),
                    capability_id: CapabilityId::new("shell.exec"),
                    outcome: ReceiptOutcome::Failed,
                    reason_code: Some("EXIT_1".to_owned()),
                    detail: Some("test failed".to_owned()),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: None,
                    delivered_units: None,
                    h_act: None,
                    timestamp_ms: t(1_110 + attempt * 100),
                }),
                t(1_110 + attempt * 100),
                &mut doors,
            )?;
            last_req = extract_reason_plan(&rec_eff)
                .unwrap()
                .trigger_event_id
                .unwrap();
        } else {
            assert!(
                dispatched.is_empty(),
                "6th identical failing call must trip tool_loop_brake and skip Effect::Dispatch"
            );
            assert!(
                core.state()
                    .terminal_receipts
                    .values()
                    .any(|r| r.outcome == ReceiptOutcome::Refused
                        && r.reason_code.as_deref() == Some("tool_loop_brake")),
                "terminal_receipts must record tool_loop_brake refusal"
            );
            assert!(
                core.state()
                    .recent_receipt_cues
                    .iter()
                    .any(|c| c.contains("tool_loop_brake")),
                "recent_receipt_cues must contain actionable English recovery cue"
            );
        }
    }

    crate::logical_turn::finish_turns(&mut core, 2_900)?;
    // 2. Non-automated human Percept resets the place's tool fingerprint ring.
    let eff_reset = core.step(
        Input::Percept(Box::new(owner_percept("Try again with fresh run", 3_000))),
        t(3_000),
        &mut doors,
    )?;
    assert!(
        !core
            .state()
            .recent_tool_fingerprints
            .contains_key(&PlaceId::new("cli:terminal")),
        "human Percept must clear recent_tool_fingerprints for the place"
    );
    let req_reset = extract_reason_plan(&eff_reset)
        .unwrap()
        .trigger_event_id
        .unwrap();

    // 3. Alternating A -> B -> A -> B ping-pong with Done receipts: Wave 5 removed
    // the successful-call brake, so ALL FOUR calls dispatch (no trip on success).
    let mut seq_req = req_reset;
    for (idx, (cap, arg)) in [
        ("shell.exec", "cargo test"),
        ("workspace.read", "src/lib.rs"),
        ("shell.exec", "cargo test"),
        ("workspace.read", "src/lib.rs"),
    ]
    .into_iter()
    .enumerate()
    {
        let eff = core.step(
            Input::ModelResult {
                request_id: seq_req,
                acts: vec![ThoughtAct::Act {
                    capability_id: CapabilityId::new(cap),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(arg.as_bytes()),
                    motivation: 4,
                    confidence_0_20: 17,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                }],
            },
            t(3_100 + (idx as u64) * 100),
            &mut doors,
        )?;
        let dispatched = extract_dispatched(&eff);
        {
            assert_eq!(dispatched.len(), 1, "ping-pong step {idx} should dispatch");
            let act = &dispatched[0];
            let rec_eff = core.step(
                Input::Receipt(Receipt {
                    action_id: act.action_id.clone(),
                    capability_id: CapabilityId::new(cap),
                    outcome: ReceiptOutcome::Done,
                    reason_code: None,
                    detail: Some("ok".to_owned()),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: Some(1.0),
                    delivered_units: Some(1),
                    h_act: None,
                    timestamp_ms: t(3_110 + (idx as u64) * 100),
                }),
                t(3_110 + (idx as u64) * 100),
                &mut doors,
            )?;
            seq_req = extract_reason_plan(&rec_eff)
                .unwrap()
                .trigger_event_id
                .unwrap();
        }
    }

    Ok(())
}

#[test]
fn error_doom_loop_trips_after_five_same_target_failures_and_evicted_pinned_tools_survive()
-> Result<(), CoreError> {
    use monoharness_core::{CapabilityCatalogEntry, ToolSelectionBudget, select_tools_for_context};
    use monoharness_protocol::VisibleScope;

    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;

    for (cap_id, comm, pin) in [
        ("chat.speak", true, true),
        ("workspace.env_info", false, true),
        ("workspace.list_dir", false, true),
        ("workspace.read", false, true),
        ("workspace.edit", false, false),
        ("workspace.run", false, true),
        ("workspace.write", false, true),
    ] {
        core.register_capability_item(cap_entry(cap_id, comm, pin));
    }

    // Verify Tool RAG retains evicted static_core tools (workspace.run, workspace.write) in dynamic_caps
    let entries: Vec<CapabilityCatalogEntry> =
        core.state().capability_catalog.values().cloned().collect();
    let scope = VisibleScope::new(
        Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        None,
    );
    let selected = select_tools_for_context(
        &["hello".to_owned()],
        &[],
        &entries,
        &[],
        &scope,
        t(150),
        ToolSelectionBudget::default(),
    );
    assert_eq!(selected.static_core.len(), 4);
    assert!(
        selected
            .dynamic_caps
            .iter()
            .any(|c| c.id.as_str() == "workspace.run"),
        "evicted pinned static tool workspace.run must survive in dynamic_caps"
    );

    let req0_eff = core.step(
        Input::Percept(Box::new(owner_percept("edit app.rs", 200))),
        t(200),
        &mut doors,
    )?;
    let mut seq_req = extract_reason_plan(&req0_eff)
        .unwrap()
        .trigger_event_id
        .unwrap();

    // 3 different edit payloads targeting the SAME path, all failing with ERR_EDIT_FAILED:
    for idx in 0..6 {
        let payload = format!(r#"{{"path":"app.rs","old":"bad_{idx}","new":"good"}}"#);
        let eff = core.step(
            Input::ModelResult {
                request_id: seq_req,
                acts: vec![ThoughtAct::Act {
                    capability_id: CapabilityId::new("workspace.edit"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: vec![ActorId::new("owner")],
                    payload: OpaquePayload::from_bytes(payload.as_bytes()),
                    motivation: 5,
                    confidence_0_20: 18,
                    used_ids: vec![seq_req],
                    expected: None,
                    domain: None,
                }],
            },
            t(300 + idx * 100),
            &mut doors,
        )?;
        let dispatched = extract_dispatched(&eff);
        if idx < 5 {
            assert_eq!(dispatched.len(), 1, "attempt {idx} should dispatch");
            let rec_eff = core.step(
                Input::Receipt(Receipt {
                    action_id: dispatched[0].action_id.clone(),
                    capability_id: CapabilityId::new("workspace.edit"),
                    outcome: ReceiptOutcome::Failed,
                    reason_code: Some("ERR_EDIT_FAILED".to_owned()),
                    detail: Some("old text not found".to_owned()),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: Some(0.0),
                    delivered_units: Some(0),
                    h_act: None,
                    timestamp_ms: t(320 + idx * 100),
                }),
                t(320 + idx * 100),
                &mut doors,
            )?;
            seq_req = extract_reason_plan(&rec_eff)
                .unwrap()
                .trigger_event_id
                .unwrap();
        } else {
            assert!(
                dispatched.is_empty(),
                "6th edit after 5 ERR_EDIT_FAILED on same target must trip error doom loop"
            );
        }
    }
    Ok(())
}

#[test]
fn held_doom_loop_trips_after_five_same_target_holds() -> Result<(), CoreError> {
    // A tool repeatedly held for approval (valve withholding) must count
    // toward the doom-loop streak exactly like repeated failures: after 5
    // identical held attempts on the same target, the 6th dispatch is
    // refused by the tool_loop_brake instead of dispatching again. This is
    // the repeated-preamble spam loop seen live (speak + held tool, every
    // step, never braking because Held recorded nothing).
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;

    for (cap_id, comm, pin) in [
        ("chat.speak", true, true),
        ("workspace.read", false, true),
        ("workspace.edit", false, false),
    ] {
        core.register_capability_item(cap_entry(cap_id, comm, pin));
    }

    let req0_eff = core.step(
        Input::Percept(Box::new(owner_percept("edit app.rs", 200))),
        t(200),
        &mut doors,
    )?;
    let mut seq_req = extract_reason_plan(&req0_eff)
        .unwrap()
        .trigger_event_id
        .unwrap();

    for idx in 0..6 {
        let payload = format!(r#"{{"path":"app.rs","old":"bad_{idx}","new":"good"}}"#);
        let eff = core.step(
            Input::ModelResult {
                request_id: seq_req,
                acts: vec![ThoughtAct::Act {
                    capability_id: CapabilityId::new("workspace.edit"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: vec![ActorId::new("owner")],
                    payload: OpaquePayload::from_bytes(payload.as_bytes()),
                    motivation: 5,
                    confidence_0_20: 18,
                    used_ids: vec![seq_req],
                    expected: None,
                    domain: None,
                }],
            },
            t(300 + idx * 100),
            &mut doors,
        )?;
        let dispatched = extract_dispatched(&eff);
        if idx < 5 {
            assert_eq!(dispatched.len(), 1, "attempt {idx} should dispatch");
            let rec_eff = core.step(
                Input::Receipt(Receipt {
                    action_id: dispatched[0].action_id.clone(),
                    capability_id: CapabilityId::new("workspace.edit"),
                    outcome: ReceiptOutcome::Held,
                    reason_code: Some("awaiting_approval".to_owned()),
                    detail: Some("held for approval".to_owned()),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: Some(0.0),
                    delivered_units: Some(0),
                    h_act: None,
                    timestamp_ms: t(320 + idx * 100),
                }),
                t(320 + idx * 100),
                &mut doors,
            )?;
            if let Some(plan) = extract_reason_plan(&rec_eff) {
                seq_req = plan.trigger_event_id.unwrap();
            }
        } else {
            assert!(
                dispatched.is_empty(),
                "6th edit after 5 held attempts on same target must trip the doom-loop brake"
            );
        }
    }
    Ok(())
}

#[test]
fn artifact_read_supports_cat_grep_cursors_and_brakes_identical_loops() -> Result<(), CoreError> {
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = NoopDoors;
    core.register_capability_item(cap_entry("chat.speak", true, true));
    core.register_capability_item(cap_entry("shell.exec", false, false));

    let eff1 = core.step(
        Input::Percept(Box::new(owner_percept("Inspect single-line JSON", 1_000))),
        t(1_000),
        &mut doors,
    )?;
    let req1 = extract_reason_plan(&eff1)
        .expect("wake1")
        .trigger_event_id
        .expect("req1");
    let eff_act = core.step(
        Input::ModelResult {
            request_id: req1,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("shell.exec"),
                places: vec![PlaceId::new("cli:terminal")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(b"cat data.json"),
                motivation: 4,
                confidence_0_20: 16,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_100),
        &mut doors,
    )?;
    let dispatched = extract_dispatched(&eff_act)
        .pop()
        .expect("dispatched shell.exec");

    // One giant JSON line > 16 KiB (the exact shape that used to loop forever).
    let mut json_line = String::from("{\"items\":[");
    for i in 0..600 {
        if i > 0 {
            json_line.push(',');
        }
        let _ = write!(
            json_line,
            "{{\"id\":{i},\"name\":\"item-{i}\",\"note\":\"NEEDLE_{i:03}\"}}"
        );
    }
    json_line.push_str("]}");
    assert!(json_line.len() > RECEIPT_SPILLOVER_THRESHOLD_BYTES);
    assert_eq!(json_line.lines().count(), 1);

    let eff_rec = core.step(
        Input::Receipt(Receipt {
            action_id: dispatched.action_id,
            capability_id: CapabilityId::new("shell.exec"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: Some(json_line.clone()),
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(1.0),
            delivered_units: Some(1),
            h_act: None,
            timestamp_ms: t(1_200),
        }),
        t(1_200),
        &mut doors,
    )?;
    let full_hash = core
        .state()
        .receipt_artifacts
        .keys()
        .next()
        .expect("artifact")
        .clone();
    let short = &full_hash[..16];
    let mut req = extract_reason_plan(&eff_rec)
        .expect("follow-up wake")
        .trigger_event_id
        .expect("req");

    let read_act = |payload: String| ThoughtAct::Act {
        capability_id: CapabilityId::new("receipt.read"),
        places: vec![PlaceId::new("cli:terminal")],
        people: Vec::new(),
        payload: OpaquePayload::from_bytes(payload.as_bytes()),
        motivation: 4,
        confidence_0_20: 18,
        used_ids: Vec::new(),
        expected: None,
        domain: None,
    };
    let read_receipt_text = |core: &Core<MemStore>, req: EventId| -> Result<String, CoreError> {
        let rec = core.store().get(req)?.expect("receipt event");
        Ok(String::from_utf8_lossy(rec.payload.as_bytes()).to_string())
    };

    // 1. Byte slice advances with a next cursor (single-line JSON).
    let eff = core.step(
        Input::ModelResult {
            request_id: req,
            acts: vec![read_act(format!(
                "{{\"hash\":\"{short}\",\"offset_bytes\":0,\"limit_bytes\":1000}}"
            ))],
        },
        t(1_300),
        &mut doors,
    )?;
    req = extract_reason_plan(&eff)
        .expect("wake after byte slice")
        .trigger_event_id
        .expect("req");
    let text = read_receipt_text(&core, req)?;
    assert!(text.contains("bytes=0..=1000"), "{text}");
    assert!(text.contains("\"offset_bytes\":1000"), "{text}");
    assert!(text.len() <= 4_096);

    // 2. Following the cursor reads the next chunk.
    let eff = core.step(
        Input::ModelResult {
            request_id: req,
            acts: vec![read_act(format!(
                "{{\"hash\":\"{short}\",\"offset_bytes\":1000,\"limit_bytes\":1000}}"
            ))],
        },
        t(1_400),
        &mut doors,
    )?;
    req = extract_reason_plan(&eff)
        .expect("wake after second byte slice")
        .trigger_event_id
        .expect("req");
    let text = read_receipt_text(&core, req)?;
    assert!(text.contains("bytes=1000..=2000"), "{text}");

    // 3. Grep query returns matching line(s).
    let eff = core.step(
        Input::ModelResult {
            request_id: req,
            acts: vec![read_act(format!(
                "{{\"hash\":\"{short}\",\"query\":\"NEEDLE_150\"}}"
            ))],
        },
        t(1_500),
        &mut doors,
    )?;
    req = extract_reason_plan(&eff)
        .expect("wake after grep")
        .trigger_event_id
        .expect("req");
    let text = read_receipt_text(&core, req)?;
    assert!(text.contains("artifact_grep"), "{text}");
    assert!(text.contains("NEEDLE_150"), "{text}");

    // 4. Explicit byte slice smaller than the single long line yields a next cursor.
    let eff = core.step(
        Input::ModelResult {
            request_id: req,
            acts: vec![read_act(format!(
                "{{\"hash\":\"{short}\",\"offset_bytes\":0,\"limit_bytes\":2000}}"
            ))],
        },
        t(1_600),
        &mut doors,
    )?;
    req = extract_reason_plan(&eff)
        .expect("wake after head")
        .trigger_event_id
        .expect("req");
    let text = read_receipt_text(&core, req)?;
    assert!(text.contains("next_cursor"), "{text}");
    assert!(text.contains("offset_bytes"), "{text}");

    // 5. Identical successful artifact.read repeated 4 times: the 4th is refused
    //    with a recovery cue, while a different cursor still passes.
    let same = format!("{{\"hash\":\"{short}\",\"offset_bytes\":0,\"limit_bytes\":500}}");
    for round in 0..4u64 {
        let before = core.state().last_seq;
        let eff = core.step(
            Input::ModelResult {
                request_id: req,
                acts: vec![read_act(same.clone())],
            },
            t(2_000 + round * 100),
            &mut doors,
        )?;
        let new_events = core.store().read_after_seq(Some(before), 32)?;
        let receipt = new_events
            .iter()
            .rev()
            .find(|e| e.kind == monoharness_core::EventKind::Receipt)
            .expect("receipt for artifact.read");
        let receipt_text = String::from_utf8_lossy(receipt.payload.as_bytes()).to_string();
        if round < 3 {
            req = extract_reason_plan(&eff)
                .expect("wake after read")
                .trigger_event_id
                .expect("req");
        } else {
            assert!(
                receipt_text.contains("receipt_read_loop"),
                "4th identical read must be braked: {receipt_text}"
            );
            assert!(
                extract_reason_plan(&eff).is_some(),
                "brake refusal must wake the model with the recovery cue"
            );
        }
    }
    Ok(())
}

#[test]
fn receipt_read_returns_20kb_result_whole_in_one_call() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = CoreConfig::default();
    let mut core = Core::open(MemStore::new(), cfg)?;
    let mut doors = NoopDoors;
    core.register_capability_item(CapabilityCatalogEntry {
        descriptor: CapabilityDescriptor {
            id: CapabilityId::new("system.config_inspect"),
            description: "Inspect configuration".to_owned(),
            places: vec![PlaceId::new("room:owner")],
            flags: CapabilityFlags {
                kind: Some(monoharness_protocol::CapabilityKind::Read),
                spill: true,
                ..CapabilityFlags::default()
            },
            typical_latency_ms: 5,
            capability_schema_hash: CapabilitySchemaHash::new("h-cfg"),
            sensed_effect: None,
            parameters: None,
        },
        is_static_core: false,
        owner_signed: true,
        active: true,
        audience: Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        embedding: None,
    });

    // ~20 KB result spread across 400 lines (exceeds both 4 KB preview and old 120-line default).
    let mut big = String::new();
    for i in 1..=400 {
        big.push_str(&format!(
            "line_{i:03}_key=value_{i:03}_padding_0123456789abcdef0123456789abcdef\n"
        ));
    }
    assert!(
        big.len() > 20_000 && big.len() < 30_000,
        "len={}",
        big.len()
    );

    let mut p = Percept::minimal(
        ActorId::new("owner"),
        PlaceId::new("room:owner"),
        Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        t(1_000),
        OpaquePayload::from_bytes(b"inspect config"),
    );
    p.addressees = vec![ActorId::new("soul")];
    let eff = core.step(Input::Percept(Box::new(p)), t(1_000), &mut doors)?;
    let req = extract_reason_plan(&eff)
        .expect("wake")
        .trigger_event_id
        .expect("req");
    let eff2 = core.step(
        Input::ModelResult {
            request_id: req,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("system.config_inspect"),
                places: vec![PlaceId::new("room:owner")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(b"{}"),
                motivation: 4,
                confidence_0_20: 18,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
        },
        t(1_100),
        &mut doors,
    )?;
    let action_id = eff2
        .iter()
        .find_map(|e| match e {
            Effect::Dispatch(a) if a.capability_id.as_str() == "system.config_inspect" => {
                Some(a.action_id.clone())
            }
            _ => None,
        })
        .expect("dispatch");
    let eff3 = core.step(
        Input::Receipt(Receipt {
            action_id,
            capability_id: CapabilityId::new("system.config_inspect"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: Some(big.clone()),
            termination_reason: None,
            progress: None,
            delivered_units: None,
            h_act: None,
            timestamp_ms: t(1_200),
        }),
        t(1_200),
        &mut doors,
    )?;
    let plan3 = extract_reason_plan(&eff3).expect("wake with spilled preview");
    let hash_hex = core
        .state()
        .receipt_artifacts
        .keys()
        .next()
        .expect("stored artifact")
        .clone();
    let short_hash = &hash_hex[..16];
    let trig_rec = shown_result(&core, plan3);
    let trig_text = String::from_utf8_lossy(trig_rec.payload.as_bytes()).to_string();
    assert!(
        !trig_text.contains("limit_bytes=4000"),
        "preview pointer must not nudge the model to read in 4000-byte chunks: {trig_text}"
    );
    let req3 = plan3.trigger_event_id.expect("req3");
    let eff4 = core.step(
        Input::ModelResult {
            request_id: req3,
            acts: vec![ThoughtAct::Act {
                capability_id: CapabilityId::new("receipt.read"),
                places: vec![PlaceId::new("room:owner")],
                people: Vec::new(),
                payload: OpaquePayload::from_bytes(
                    format!(r#"{{"hash":"{short_hash}"}}"#).as_bytes(),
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
    let read_plan = extract_reason_plan(&eff4).expect("wake after receipt.read");
    let read_rec = shown_result(&core, read_plan);
    let read_text = String::from_utf8_lossy(read_rec.payload.as_bytes());
    assert!(read_text.contains("1: line_001_key="), "missing start");
    assert!(
        read_text.contains("400: line_400_key="),
        "single receipt.read must return the entire 20 KB result whole; got len={}",
        read_text.len()
    );
    assert!(
        !read_text.contains("[next_cursor:"),
        "single receipt.read must not paginate a 20 KB result"
    );
    Ok(())
}

#[test]
fn context_door_refusal_records_door_reason_on_turn_failed()
-> Result<(), Box<dyn std::error::Error>> {
    struct RefuseBudgetContext;
    impl Doors for RefuseBudgetContext {
        fn inbound(&mut self, _p: &mut Percept) -> DoorDecision {
            DoorDecision::Allow
        }
        fn context(&mut self, _plan: &mut ContextPlan) -> DoorDecision {
            DoorDecision::Refuse {
                rule: "valve.context.budget_guard".to_owned(),
                reason: "budget_exhausted".to_owned(),
            }
        }
        fn action(&mut self, _a: &mut Action) -> DoorDecision {
            DoorDecision::Allow
        }
    }

    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let mut doors = RefuseBudgetContext;
    let mut p = Percept::minimal(
        ActorId::new("owner"),
        PlaceId::new("web:soul"),
        Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        t(1_000),
        OpaquePayload::from_bytes(b"hello"),
    );
    p.addressees = vec![ActorId::new("soul")];
    let _ = core.step(Input::Percept(Box::new(p)), t(1_000), &mut doors)?;
    let events = core.store().read_in_order(None, 64)?;
    let failed_payload = events
        .iter()
        .find_map(|ev| match &ev.detail {
            Some(EventDetail::Verdict { label, .. }) if label == "turn.failed" => {
                serde_json::from_slice::<serde_json::Value>(ev.payload.as_bytes()).ok()
            }
            _ => None,
        })
        .expect("turn.failed marker");
    assert_eq!(
        failed_payload["reason"].as_str(),
        Some("budget_exhausted"),
        "turn.failed must carry the door reason, got {failed_payload}"
    );
    Ok(())
}
