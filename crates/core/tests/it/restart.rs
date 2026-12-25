//! What a turn does after the process stopped in the middle of it and started again.

use monoharness_core::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
use monoharness_core::{Core, CoreConfig, CoreError, Effect, Input, MemStore, NoopDoors, Store};
use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, CorrelationId, EventId, OpaquePayload, OriginActor,
    PlaceId, Receipt, ReceiptOutcome, Taint, TerminationReason,
};

use crate::logical_turn::{
    HoldDoors, act, background_percept, boot, count_label, dispatches, done_receipt, markers, t,
    user_percept, wake_request,
};

const TURN: &str = "turn-restart-1";
const CAPS: &[(&str, bool)] = &[
    ("chat.speak", true),
    ("workspace.read", false),
    ("workspace.run", false),
];

/// Starts the turn and returns the request of its first model call.
fn ask(core: &mut Core<MemStore>) -> Result<EventId, CoreError> {
    let effects = core.step(
        Input::Percept(Box::new(user_percept("do the work", Some(TURN), 100))),
        t(100),
        &mut NoopDoors,
    )?;
    Ok(wake_request(&effects).expect("first wake"))
}

/// The model answers `request` with these acts.
fn answer(
    core: &mut Core<MemStore>,
    request: EventId,
    acts: &[(&str, &[u8])],
    ms: u64,
) -> Result<Vec<Action>, CoreError> {
    let effects = core.step(
        Input::ModelResult {
            request_id: request,
            acts: acts
                .iter()
                .map(|(cap, payload)| act(cap, payload, &[request]))
                .collect(),
        },
        t(ms),
        &mut NoopDoors,
    )?;
    Ok(dispatches(&effects))
}

/// Opens the same log in a new process and continues what was unfinished.
fn restart(
    core: Core<MemStore>,
    approved: &[&ActionId],
    ms: u64,
) -> Result<(Core<MemStore>, Vec<Effect>), CoreError> {
    let mut core = Core::open(core.store().clone(), CoreConfig::default())?;
    let mut effects = core.recover_startup(t(ms), &mut NoopDoors)?;
    effects.extend(resume(&mut core, approved, ms)?);
    Ok((core, effects))
}

fn resume(
    core: &mut Core<MemStore>,
    approved: &[&ActionId],
    ms: u64,
) -> Result<Vec<Effect>, CoreError> {
    let input = Input::ResumeTurns {
        approved: approved.iter().map(|id| (*id).clone()).collect(),
    };
    core.step(input, t(ms), &mut NoopDoors)
}

fn asked(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::AskOutcome(actions) => Some(actions),
            _ => None,
        })
        .flatten()
        .map(|a| a.action_id.as_str())
        .collect()
}

fn wakes(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::Model { .. }))
        .count()
}

/// Whether the prompt of the only wake says that the process restarted.
fn tells_of_restart(effects: &[Effect]) -> bool {
    effects
        .iter()
        .any(|e| matches!(e, Effect::Model { plan, .. } if plan.sections.turn_restarted))
}

fn unknown(action: &Action, ms: u64) -> Receipt {
    Receipt {
        outcome: ReceiptOutcome::Unknown,
        reason_code: Some("restarted".to_owned()),
        termination_reason: Some(TerminationReason::Normal),
        ..done_receipt(action, Some("nobody can tell"), ms)
    }
}

fn restart_reasons(core: &Core<MemStore>) -> Vec<String> {
    markers(core)
        .into_iter()
        .filter(|(label, _)| label == "turn.recovery")
        .map(|(_, data)| data["reason"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn restart_resumes_a_turn_with_one_of_two_tools_in_flight() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    let wake = ask(&mut core)?;
    let sent = answer(
        &mut core,
        wake,
        &[
            ("chat.speak", b"On it."),
            ("workspace.read", b"{\"path\":\"a\"}"),
            ("workspace.run", b"{\"cmd\":\"b\"}"),
        ],
        200,
    )?;
    let [speech, read, run] = &sent[..] else {
        panic!("expected three actions, got {sent:?}");
    };
    core.step(
        Input::Receipt(done_receipt(read, Some("content"), 300)),
        t(300),
        &mut NoopDoors,
    )?;

    let (mut core, effects) = restart(core, &[], 1_000)?;
    assert!(dispatches(&effects).is_empty(), "nothing is sent again");
    assert_eq!(
        asked(&effects),
        [speech.action_id.as_str(), run.action_id.as_str()],
        "speech settles first, so the join of the tools stays the only wake"
    );
    assert_eq!(wakes(&effects), 0, "the turn waits for the open action");
    assert_eq!(restart_reasons(&core), ["restart"]);

    let after_speech = core.step(
        Input::Receipt(done_receipt(speech, None, 1_100)),
        t(1_100),
        &mut NoopDoors,
    )?;
    let settled = core.step(
        Input::Receipt(unknown(run, 1_200)),
        t(1_200),
        &mut NoopDoors,
    )?;
    assert_eq!((wakes(&after_speech), wakes(&settled)), (0, 1));
    assert!(tells_of_restart(&settled));

    let again = resume(&mut core, &[], 1_300)?;
    assert!(again.is_empty(), "a turn resumes once per restart");

    // The tool with the unknown outcome gets one more step before the turn ends.
    let wake = wake_request(&settled).expect("wake");
    let held_back = core.step(
        Input::ModelResult {
            request_id: wake,
            acts: vec![act("chat.speak", b"Done.", &[wake])],
        },
        t(1_300),
        &mut NoopDoors,
    )?;
    let wake = wake_request(&held_back).expect("one more step");
    let reply = answer(&mut core, wake, &[("chat.speak", b"Done.")], 1_400)?;
    core.step(
        Input::Receipt(done_receipt(&reply[0], None, 1_500)),
        t(1_500),
        &mut NoopDoors,
    )?;
    assert_eq!(count_label(&core, "turn.completed"), 1);
    Ok(())
}

#[test]
fn restart_resumes_a_model_call() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    ask(&mut core)?;
    let (core, effects) = restart(core, &[], 1_000)?;
    assert_eq!((wakes(&effects), asked(&effects).len()), (1, 0));
    assert!(tells_of_restart(&effects));
    assert_eq!(count_label(&core, "turn.started"), 1);
    Ok(())
}

#[test]
fn restart_resumes_from_a_snapshot() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    ask(&mut core)?;
    core.take_snapshot("mid-turn")?;
    let (_, effects) = restart(core, &[], 1_000)?;
    assert_eq!(wakes(&effects), 1);
    Ok(())
}

#[test]
fn restart_resumes_messages_nobody_started_to_answer() -> Result<(), CoreError> {
    let mut store = boot(CAPS)?.store().clone();
    for (n, text) in ["first", "second"].iter().enumerate() {
        let id = format!("turn-unanswered-{n}");
        let percept = user_percept(text, Some(&id), 100 + n as u64);
        store.append(EventRecord::new_root(
            EventKind::Percept,
            percept.timestamp_ms,
            percept.actor.clone(),
            percept.place.clone(),
            percept.audience.clone(),
            OriginActor::new(percept.actor.clone()),
            percept.taint,
            NumericFeatures::default(),
            percept.payload.clone(),
            Vec::new(),
            Some(EventDetail::PerceptMeta {
                history_start: None,
                addressees: percept.addressees.clone(),
                named: Vec::new(),
                reply_to: None,
                correlation_id: Some(CorrelationId::new(&id)),
                embeddings: Vec::new(),
                is_dyadic_chat: false,
                answered: 0.0,
                channel: None,
                peer_expertise_margin: None,
            }),
        ))?;
    }
    let core = Core::open(store, CoreConfig::default())?;
    let (core, effects) = restart(core, &[], 1_000)?;
    assert_eq!(wakes(&effects), 1, "one turn answers both");
    let started: Vec<_> = markers(&core)
        .into_iter()
        .filter(|(label, _)| label == "turn.started")
        .map(|(_, data)| data["turn_id"].clone())
        .collect();
    assert_eq!(started, ["turn-unanswered-1"]);

    let (_, effects) = restart(core, &[], 2_000)?;
    assert_eq!(wakes(&effects), 1, "the turn itself resumes, no second one");
    Ok(())
}

#[test]
fn restart_resumes_nothing_that_waits_for_the_owner() -> Result<(), CoreError> {
    // Held for approval.
    let mut core = boot(CAPS)?;
    let wake = ask(&mut core)?;
    core.step(
        Input::ModelResult {
            request_id: wake,
            acts: vec![act("workspace.run", b"{}", &[wake])],
        },
        t(200),
        &mut HoldDoors {
            hold: "workspace.run",
        },
    )?;
    let held = core
        .state()
        .pending_approvals
        .keys()
        .next()
        .cloned()
        .expect("held action");
    let (core, effects) = restart(core, &[], 1_000)?;
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(count_label(&core, "turn.recovery"), 0);

    // Approved before the process stopped: it may be running, so its plugin is asked.
    let (mut core, effects) = restart(core, &[&held], 2_000)?;
    assert_eq!(asked(&effects), [held.as_str()]);
    assert_eq!(wakes(&effects), 0);
    let action = Action {
        action_id: held,
        ..dispatch_template("workspace.run")
    };
    let settled = core.step(
        Input::Receipt(done_receipt(&action, Some("ran"), 2_100)),
        t(2_100),
        &mut NoopDoors,
    )?;
    assert_eq!(wakes(&settled), 1);

    // A question to the owner.
    let mut core = boot(CAPS)?;
    let wake = ask(&mut core)?;
    let question = br#"{"speech_role":"question","text":"Which one?","options":["a","b"]}"#;
    answer(&mut core, wake, &[("chat.speak", question)], 200)?;
    assert_eq!(count_label(&core, "turn.waiting_question"), 1);
    let (_, effects) = restart(core, &[], 1_000)?;
    assert_eq!(wakes(&effects), 0);
    Ok(())
}

fn dispatch_template(capability: &str) -> Action {
    Action {
        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new("unset"),
        capability_id: monoharness_protocol::CapabilityId::new(capability),
        places: vec![PlaceId::new("web:soul")],
        audience: Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
        origin_actor: OriginActor::new(ActorId::new("owner")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(b"{}"),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: t(200),
    }
}

#[test]
fn restart_resumes_no_ended_turn() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    let wake = ask(&mut core)?;
    answer(&mut core, wake, &[("workspace.run", b"{}")], 200)?;
    core.step(
        Input::CancelTurn {
            correlation_id: CorrelationId::new(TURN),
        },
        t(300),
        &mut NoopDoors,
    )?;
    let (core, effects) = restart(core, &[], 1_000)?;
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(count_label(&core, "turn.recovery"), 0);
    Ok(())
}

/// A background job dies with the plugin that ran it, so the turn must not wait for it.
#[test]
fn restart_resumes_a_turn_that_waits_for_a_background_job() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    let wake = ask(&mut core)?;
    let sent = answer(&mut core, wake, &[("workspace.run", b"{}")], 200)?;
    let id = sent[0].action_id.as_str();
    let running = format!(r#"{{"job_id":"job-1","origin_action_id":"{id}","running":true}}"#);
    core.step(
        Input::Receipt(done_receipt(&sent[0], Some(&running), 300)),
        t(300),
        &mut NoopDoors,
    )?;
    assert_eq!(count_label(&core, "turn.waiting_background"), 1);

    let (mut core, effects) = restart(core, &[], 1_000)?;
    assert_eq!((wakes(&effects), asked(&effects).len()), (1, 0));
    let late = background_percept(
        serde_json::json!({"job_id": "job-1", "origin_action_id": id, "job_status": "completed"}),
        1_100,
    );
    let effects = core.step(Input::Percept(Box::new(late)), t(1_100), &mut NoopDoors)?;
    assert_eq!(
        wakes(&effects),
        0,
        "the turn already went on without the job"
    );
    Ok(())
}

#[test]
fn restart_resumes_once_and_then_fails_without_progress() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    ask(&mut core)?;
    let (core, effects) = restart(core, &[], 1_000)?;
    assert_eq!(wakes(&effects), 1);
    let (core, effects) = restart(core, &[], 2_000)?;
    assert_eq!(wakes(&effects), 0);
    let failed: Vec<_> = markers(&core)
        .into_iter()
        .filter(|(label, _)| label == "turn.failed")
        .map(|(_, data)| data["reason"].clone())
        .collect();
    assert_eq!(failed, ["restart_loop"]);
    let (core, effects) = restart(core, &[], 3_000)?;
    assert!(effects.is_empty());
    assert_eq!(count_label(&core, "turn.failed"), 1);
    Ok(())
}

#[test]
fn restart_resumes_again_after_a_successful_action() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    ask(&mut core)?;
    let (mut core, effects) = restart(core, &[], 1_000)?;
    let wake = wake_request(&effects).expect("wake");
    let sent = answer(&mut core, wake, &[("workspace.read", b"{}")], 1_100)?;
    core.step(
        Input::Receipt(done_receipt(&sent[0], Some("content"), 1_200)),
        t(1_200),
        &mut NoopDoors,
    )?;
    let (core, effects) = restart(core, &[], 2_000)?;
    assert_eq!(wakes(&effects), 1);
    assert_eq!(count_label(&core, "turn.failed"), 0);
    Ok(())
}

/// The process stopped between storing a receipt and telling the turn about it.
#[test]
fn restart_resumes_with_a_receipt_the_turn_never_saw() -> Result<(), CoreError> {
    let mut core = boot(CAPS)?;
    let wake = ask(&mut core)?;
    let sent = answer(&mut core, wake, &[("workspace.read", b"{}")], 200)?;
    let before = core.store().read_in_order(None, usize::MAX)?.len();
    core.step(
        Input::Receipt(done_receipt(&sent[0], Some("content"), 300)),
        t(300),
        &mut NoopDoors,
    )?;
    let mut cut = MemStore::new();
    for event in core.store().read_in_order(None, before + 1)? {
        cut.append(event)?;
    }
    let core = Core::open(cut, CoreConfig::default())?;
    let (core, effects) = restart(core, &[], 1_000)?;
    assert_eq!((wakes(&effects), asked(&effects).len()), (1, 0));
    assert_eq!(count_label(&core, "turn.settled"), 1);
    Ok(())
}
