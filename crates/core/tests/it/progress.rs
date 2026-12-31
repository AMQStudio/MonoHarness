//! What a turn is told about its own failures, and the one extra step before it ends.

use monoharness_core::{ContextPlan, CoreError, Effect, TurnNote};
use monoharness_protocol::EventId;

use crate::logical_turn::{count_label, dispatches, failed_receipt, markers, wake_request};
use crate::steering::Chat;

const READ: &str = "workspace.read";
const RUN: &str = "workspace.run";

fn plan(effects: &[Effect]) -> &ContextPlan {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::Model { plan, .. } => Some(plan),
            _ => None,
        })
        .expect("a prompt")
}

fn note(effects: &[Effect]) -> TurnNote {
    plan(effects).sections.turn_note.clone().unwrap_or_default()
}

fn start(chat: &mut Chat) -> Result<EventId, CoreError> {
    Ok(wake_request(&chat.owner_says("do the work")?).expect("wake"))
}

impl Chat {
    /// The model calls one tool and gets `detail` back, or a failure when there is none.
    fn call(
        &mut self,
        request: EventId,
        capability: &str,
        payload: &str,
        detail: Option<&str>,
    ) -> Result<Vec<Effect>, CoreError> {
        let sent = dispatches(&self.answer(request, &[(capability, payload.as_bytes())])?);
        assert_eq!(sent.len(), 1, "the call runs");
        match detail {
            Some(detail) => self.done(&sent[0], Some(detail)),
            None => {
                let receipt = failed_receipt(&sent[0], "EXIT_1", self.now + 10);
                self.receipt(receipt)
            }
        }
    }

    fn result(&self, effects: &[Effect]) -> String {
        let segments = &plan(effects).sections.transcript;
        let receipts = segments
            .iter()
            .filter(|s| s.label == "transcript_tool_result");
        let newest = receipts.filter_map(|s| s.event_id).max();
        self.payload(newest.expect("a result"))
    }
}

#[test]
fn progress_note_names_capability_count_and_last_error() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let mut ask = start(&mut chat)?;
    for failures in 1..=4u32 {
        let next = chat.call(
            ask,
            RUN,
            &format!(r#"{{"command":"try {failures}"}}"#),
            None,
        )?;
        let failing = note(&next).failing;
        if failures < 3 {
            assert!(failing.is_empty(), "{failures} failures need no note yet");
        } else {
            assert_eq!(failing.len(), 1);
            assert_eq!(failing[0].capability.as_str(), RUN);
            assert_eq!(failing[0].failures, failures);
            let error = chat.payload(failing[0].last_receipt);
            assert!(error.contains("boom"), "{error}");
        }
        ask = wake_request(&next).expect("the turn goes on");
    }
    let recovery = markers(&chat.core)
        .into_iter()
        .find(|(label, _)| label == "turn.recovery")
        .expect("recorded")
        .1;
    assert_eq!(recovery["capability"], RUN);
    assert_eq!(recovery["failures"], 3);

    let good = chat.call(ask, RUN, r#"{"command":"other"}"#, Some("fine"))?;
    assert!(note(&good).failing.is_empty(), "it works again");
    Ok(())
}

#[test]
fn progress_note_says_that_an_answer_was_empty() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let asked = chat.say(crate::logical_turn::user_percept("hi", Some("turn-x"), 110))?;
    let next = chat.answer(wake_request(&asked).expect("wake"), &[])?;
    assert_eq!(note(&next).empty_answers, 1);
    Ok(())
}

#[test]
fn repeat_notice_from_the_third_same_result() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let mut ask = start(&mut chat)?;
    let same = r#"{"path":"a"}"#;
    for call in 1..=5 {
        let next = chat.call(ask, READ, same, Some("content"))?;
        let expected = match call {
            1 | 2 => "content".to_owned(),
            n => format!("content\nsame result as before ({n} times)"),
        };
        assert_eq!(chat.result(&next), expected);
        ask = wake_request(&next).expect("the call is never refused");
    }
    let other = chat.call(ask, READ, r#"{"path":"b"}"#, Some("content"))?;
    assert_eq!(chat.result(&other), "content", "another call");

    // The model has not seen the message yet when it makes the next call.
    chat.owner_says("look again")?;
    let again = chat.call(
        wake_request(&other).expect("wake"),
        READ,
        same,
        Some("content"),
    )?;
    let fresh = chat.call(
        wake_request(&again).expect("wake"),
        READ,
        same,
        Some("content"),
    )?;
    assert_eq!(chat.result(&fresh), "content", "a message resets the count");
    Ok(())
}

#[test]
fn repeat_notice_is_not_for_polling() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let mut ask = start(&mut chat)?;
    for percent in 1..=6 {
        let next = chat.call(
            ask,
            READ,
            r#"{"path":"log"}"#,
            Some(&format!("{percent} %")),
        )?;
        assert_eq!(chat.result(&next), format!("{percent} %"));
        ask = wake_request(&next).expect("wake");
    }
    Ok(())
}

#[test]
fn unresolved_before_end_shows_a_failed_write_once() -> Result<(), CoreError> {
    for (claim, honest) in [
        ("All done!", "Writing a.txt failed."),
        ("Sudah selesai!", "Gagal menulis a.txt."),
        ("完了しました", "書き込みに失敗しました"),
    ] {
        let mut chat = Chat::new()?;
        let ask = start(&mut chat)?;
        let failed = chat.call(ask, RUN, r#"{"path":"a.txt"}"#, None)?;
        let ask = wake_request(&failed).expect("wake");
        let check = chat.answer(ask, &[("chat.speak", claim.as_bytes())])?;
        assert!(dispatches(&check).is_empty(), "the claim is not sent");
        let before_end = note(&check).before_end.expect("the facts");
        assert_eq!(before_end.failed.len(), 1);
        assert_eq!(before_end.failed[0].capability.as_str(), RUN);
        assert!(before_end.reply_held_back);
        assert_eq!(chat.completed(), 0);

        chat.reply(wake_request(&check).expect("one more step"), honest)?;
        assert_eq!(chat.completed(), 1, "whatever comes next is final");
    }
    Ok(())
}

#[test]
fn unresolved_before_end_accepts_silence_after_the_step() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let ask = start(&mut chat)?;
    let failed = chat.call(ask, RUN, r#"{"path":"a.txt"}"#, None)?;
    let check = chat.answer(wake_request(&failed).expect("wake"), &[])?;
    assert!(!note(&check).before_end.expect("the facts").reply_held_back);
    let end = chat.answer(wake_request(&check).expect("one more step"), &[])?;
    assert_eq!(wake_request(&end), None);
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn unresolved_before_end_is_over_after_a_success() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let ask = start(&mut chat)?;
    let failed = chat.call(ask, RUN, r#"{"path":"a.txt"}"#, None)?;
    let ask = wake_request(&failed).expect("wake");
    let fixed = chat.call(ask, RUN, r#"{"path":"a.txt"}"#, Some("written"))?;
    chat.reply(wake_request(&fixed).expect("wake"), "Done.")?;
    assert_eq!(chat.completed(), 1);
    assert_eq!(count_label(&chat.core, "turn.check"), 0);
    Ok(())
}

#[test]
fn unresolved_before_end_never_delays_a_conversation() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let ask = start(&mut chat)?;
    let end = chat.reply(ask, "I will look at it tomorrow, promise!")?;
    assert!(end.is_empty());
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn unresolved_before_end_continues_an_announcement_without_a_tool() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let ask = start(&mut chat)?;
    let announce = |text: &str| format!(r#"{{"speech_role":"progress","text":"{text}"}}"#);
    let said =
        dispatches(&chat.answer(ask, &[("chat.speak", announce("Checking now.").as_bytes())])?);
    let next = chat.done(&said[0], None)?;
    assert!(note(&next).before_end.expect("the facts").announced);
    let ask = wake_request(&next).expect("one more step");
    chat.reply(ask, &announce("Still checking."))?;
    assert_eq!(chat.completed(), 1, "a second announcement is the end");
    Ok(())
}

#[test]
fn unresolved_before_end_shows_an_open_plan() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let ask = start(&mut chat)?;
    let plan = br#"{"plan_steps":[{"id":"1","content":"write","status":"pending"}]}"#;
    let read = dispatches(&chat.answer(
        ask,
        &[("working_memory.update", plan), (READ, br#"{"path":"a"}"#)],
    )?);
    let next = chat.done(&read[0], Some("content"))?;
    let check = chat.answer(
        wake_request(&next).expect("wake"),
        &[("chat.speak", b"Finished.")],
    )?;
    assert!(note(&check).before_end.expect("the facts").plan_open);
    chat.reply(wake_request(&check).expect("wake"), "I stop here.")?;
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn a_question_to_the_person_is_sent_although_the_plan_is_open() -> Result<(), CoreError> {
    let plan = br#"{"plan_steps":[{"id":"1","content":"ask","status":"in_progress"}]}"#;
    for (reply, sent) in [
        ("Noted. **What does it cost?** 🙂", 1),
        ("Why it failed? I do not know.", 0),
    ] {
        let mut chat = Chat::new()?;
        let ask = start(&mut chat)?;
        let read = [
            ("working_memory.update", &plan[..]),
            (READ, br#"{"path":"a"}"#),
        ];
        let read = dispatches(&chat.answer(ask, &read)?);
        let next = chat.done(&read[0], Some("content"))?;
        let said = [("chat.speak", reply.as_bytes())];
        let end = chat.answer(wake_request(&next).expect("wake"), &said)?;
        assert_eq!(dispatches(&end).len(), sent, "{reply}");
    }
    Ok(())
}

#[test]
fn repeated_identical_successful_tool_calls_terminate_turn() -> Result<(), CoreError> {
    let mut chat = Chat {
        core: crate::logical_turn::boot(&[("chat.speak", true), ("workspace.write", false)])?,
        now: 100,
    };
    let mut ask = start(&mut chat)?;
    let payload = r#"{"path":"a.txt","text":"same"}"#;
    let mut calls = 0u32;
    let mut ended = false;
    for _ in 0..20 {
        calls += 1;
        let next = chat.call(ask, "workspace.write", payload, Some(r#"{"ok":true}"#))?;
        match wake_request(&next) {
            Some(next_ask) => ask = next_ask,
            None => {
                ended = true;
                break;
            }
        }
    }
    assert!(ended, "turn must terminate instead of looping forever");
    assert_eq!(calls, 11, "stops cleanly after two recovery attempts");
    assert_eq!(count_label(&chat.core, "turn.recovery"), 2);
    let failed = markers(&chat.core)
        .into_iter()
        .find(|(label, _)| label == "turn.failed")
        .expect("turn.failed marker")
        .1;
    assert_eq!(failed["reason"], "no_progress");
    Ok(())
}

#[test]
fn polling_running_background_job_does_not_trip_no_progress() -> Result<(), CoreError> {
    let single = r#"{"job_id":"bg-1","running":true,"status":"running","stdout":""}"#;
    let listed = r#"{"jobs":[{"job_id":"bg-1","running":true,"status":"running"}],"count":1}"#;
    for detail in [single, listed] {
        let mut chat = Chat {
            core: crate::logical_turn::boot(&[
                ("chat.speak", true),
                ("workspace.bg_status", false),
            ])?,
            now: 100,
        };
        let mut ask = start(&mut chat)?;
        for _ in 0..15 {
            let next = chat.call(
                ask,
                "workspace.bg_status",
                r#"{"job_id":"bg-1"}"#,
                Some(detail),
            )?;
            assert_eq!(
                chat.result(&next),
                detail,
                "no repeat notice for running job"
            );
            ask = wake_request(&next).expect("running-job poll must keep turn alive");
        }
        assert_eq!(count_label(&chat.core, "turn.recovery"), 0);
        assert_eq!(count_label(&chat.core, "turn.failed"), 0);
    }
    Ok(())
}

fn boot_with_kinds(
    caps: &[(&str, monoharness_protocol::CapabilityFlags)],
) -> Result<Chat, CoreError> {
    use monoharness_core::{Core, CoreConfig, Input, MemStore};
    use monoharness_protocol::{
        BodyId, BodyState, BodyStatus, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor,
        CapabilityId, CapabilitySchemaHash, PlaceId,
    };
    let mut core = Core::open(MemStore::new(), CoreConfig::default())?;
    let capabilities = caps
        .iter()
        .map(|(name, flags)| CapabilityDescriptor {
            id: CapabilityId::new(*name),
            description: format!("test {name}"),
            places: vec![PlaceId::new("web:soul")],
            flags: *flags,
            typical_latency_ms: 50,
            capability_schema_hash: CapabilitySchemaHash::new("blake3:test"),
            sensed_effect: None,
            parameters: None,
        })
        .collect();
    let _ = core.step(
        Input::BodyState(BodyState {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            body_id: BodyId::new("body-web"),
            status: BodyStatus::Ready,
            capabilities,
            timestamp_ms: crate::logical_turn::t(1),
        }),
        crate::logical_turn::t(1),
        &mut monoharness_core::NoopDoors,
    )?;
    Ok(Chat { core, now: 100 })
}

#[test]
fn silent_end_after_write_gets_one_check_and_ends_if_silent_again() -> Result<(), CoreError> {
    use monoharness_protocol::{CapabilityFlags, CapabilityKind};
    let mut chat = boot_with_kinds(&[
        (
            "chat.speak",
            CapabilityFlags {
                communicative: true,
                pin_static_core: true,
                ..CapabilityFlags::default()
            },
        ),
        (
            "custom.mutate",
            CapabilityFlags {
                kind: Some(CapabilityKind::Write),
                ..CapabilityFlags::default()
            },
        ),
    ])?;
    let asked = chat.say(crate::logical_turn::user_percept("book room C", None, 110))?;
    let after_write = chat.call(
        wake_request(&asked).expect("wake"),
        "custom.mutate",
        r#"{"room":"C"}"#,
        Some(r#"{"ok":true}"#),
    )?;
    let check = chat.answer(wake_request(&after_write).expect("wake"), &[])?;
    assert_eq!(chat.completed(), 0, "silence after write must get one check");
    assert_eq!(count_label(&chat.core, "turn.check"), 1);
    let before_end = note(&check).before_end.expect("before_end note");
    assert_eq!(
        before_end
            .changed_without_reply
            .iter()
            .map(|c| c.as_str())
            .collect::<Vec<_>>(),
        vec!["custom.mutate"]
    );
    let end = chat.answer(wake_request(&check).expect("one more step"), &[])?;
    assert_eq!(wake_request(&end), None);
    assert_eq!(chat.completed(), 1, "second silence must end the turn");
    Ok(())
}

#[test]
fn silent_end_after_read_only_or_react_completes_without_check() -> Result<(), CoreError> {
    use monoharness_protocol::{CapabilityFlags, CapabilityKind};
    let caps = [
        (
            "chat.speak",
            CapabilityFlags {
                communicative: true,
                pin_static_core: true,
                ..CapabilityFlags::default()
            },
        ),
        (
            "chat.react",
            CapabilityFlags {
                communicative: true,
                ..CapabilityFlags::default()
            },
        ),
        (
            "custom.read",
            CapabilityFlags {
                kind: Some(CapabilityKind::Read),
                ..CapabilityFlags::default()
            },
        ),
        (
            "custom.mutate",
            CapabilityFlags {
                kind: Some(CapabilityKind::Write),
                ..CapabilityFlags::default()
            },
        ),
    ];
    // Read-only followed by silence ends immediately.
    let mut chat = boot_with_kinds(&caps)?;
    let asked = chat.say(crate::logical_turn::user_percept("check status", None, 110))?;
    let read = chat.call(
        wake_request(&asked).expect("wake"),
        "custom.read",
        r#"{}"#,
        Some(r#"{"status":"open"}"#),
    )?;
    let end = chat.answer(wake_request(&read).expect("wake"), &[])?;
    assert_eq!(wake_request(&end), None);
    assert_eq!(count_label(&chat.core, "turn.check"), 0);
    assert_eq!(chat.completed(), 1);

    // Write followed by chat.react ends immediately without a check.
    let mut chat = boot_with_kinds(&caps)?;
    let asked = chat.say(crate::logical_turn::user_percept("note it", None, 110))?;
    let write = chat.call(
        wake_request(&asked).expect("wake"),
        "custom.mutate",
        r#"{}"#,
        Some(r#"{"ok":true}"#),
    )?;
    let react = chat.call(
        wake_request(&write).expect("wake"),
        "chat.react",
        r#"{"emoji":"ok"}"#,
        Some(r#"{"ok":true}"#),
    )?;
    assert_eq!(wake_request(&react), None, "react cleared unreported change and ended turn");
    assert_eq!(count_label(&chat.core, "turn.check"), 0);
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn silent_end_after_write_in_scheduled_turn_completes_without_check() -> Result<(), CoreError> {
    use monoharness_protocol::{CapabilityFlags, CapabilityKind};
    let mut chat = boot_with_kinds(&[
        (
            "chat.speak",
            CapabilityFlags {
                communicative: true,
                pin_static_core: true,
                ..CapabilityFlags::default()
            },
        ),
        (
            "custom.mutate",
            CapabilityFlags {
                kind: Some(CapabilityKind::Write),
                ..CapabilityFlags::default()
            },
        ),
    ])?;
    let asked = chat.say(crate::logical_turn::user_percept(
        "[Scheduled: nightly] tidy up",
        None,
        110,
    ))?;
    let write = chat.call(
        wake_request(&asked).expect("wake"),
        "custom.mutate",
        r#"{}"#,
        Some(r#"{"ok":true}"#),
    )?;
    let end = chat.answer(wake_request(&write).expect("wake"), &[])?;
    assert_eq!(wake_request(&end), None);
    assert_eq!(count_label(&chat.core, "turn.check"), 0);
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn silent_end_after_undeclared_kind_or_memory_note_completes_without_check() -> Result<(), CoreError>
{
    use monoharness_protocol::{CapabilityFlags, CapabilityKind};
    let mut chat = boot_with_kinds(&[
        (
            "chat.speak",
            CapabilityFlags {
                communicative: true,
                pin_static_core: true,
                ..CapabilityFlags::default()
            },
        ),
        (
            "owner.tell",
            CapabilityFlags {
                kind: Some(CapabilityKind::Read),
                ..CapabilityFlags::default()
            },
        ),
        ("memory.keep", CapabilityFlags::default()),
    ])?;
    // Undeclared kind (memory.keep) + silence: no extra step.
    let asked = chat.say(crate::logical_turn::user_percept("remember this", None, 110))?;
    let mem = chat.call(
        wake_request(&asked).expect("wake"),
        "memory.keep",
        r#"{"text":"prefers morning"}"#,
        Some(r#"{"ok":true}"#),
    )?;
    let end = chat.answer(wake_request(&mem).expect("wake"), &[])?;
    assert_eq!(wake_request(&end), None);
    assert_eq!(count_label(&chat.core, "turn.check"), 0);

    // [chat.speak, owner.tell] in both receipt orders -> no extra step, one message.
    for speak_first in [true, false] {
        let mut chat = boot_with_kinds(&[
            (
                "chat.speak",
                CapabilityFlags {
                    communicative: true,
                    pin_static_core: true,
                    ..CapabilityFlags::default()
                },
            ),
            (
                "owner.tell",
                CapabilityFlags {
                    kind: Some(CapabilityKind::Read),
                    ..CapabilityFlags::default()
                },
            ),
        ])?;
        let asked = chat.say(crate::logical_turn::user_percept("pass this on", None, 110))?;
        let sent = dispatches(&chat.answer(
            wake_request(&asked).expect("wake"),
            &[
                ("chat.speak", b"I passed that on."),
                ("owner.tell", br#"{"what":"customer asked"}"#),
            ],
        )?);
        assert_eq!(sent.len(), 2);
        let (first, second) = if speak_first {
            (&sent[0], &sent[1])
        } else {
            (&sent[1], &sent[0])
        };
        let r1 = chat.done(first, Some(r#"{"ok":true}"#))?;
        assert!(wake_request(&r1).is_none() || r1.iter().any(|e| matches!(e, Effect::Model { .. })));
        let after = if let Some(w) = wake_request(&r1) {
            let _ = w;
            chat.done(second, Some(r#"{"ok":true}"#))?
        } else {
            chat.done(second, Some(r#"{"ok":true}"#))?
        };
        if let Some(w) = wake_request(&after) {
            let end = chat.answer(w, &[])?;
            assert_eq!(wake_request(&end), None);
        }
        assert_eq!(
            count_label(&chat.core, "turn.check"),
            0,
            "speak_first={speak_first}: [chat.speak, owner.tell] must not trigger check"
        );
    }
    Ok(())
}

#[test]
fn silent_end_after_preamble_speak_and_write_still_gets_one_check() -> Result<(), CoreError> {
    use monoharness_protocol::{CapabilityFlags, CapabilityKind};
    for speak_first in [true, false] {
        let mut chat = boot_with_kinds(&[
            (
                "chat.speak",
                CapabilityFlags {
                    communicative: true,
                    pin_static_core: true,
                    ..CapabilityFlags::default()
                },
            ),
            (
                "custom.mutate",
                CapabilityFlags {
                    kind: Some(CapabilityKind::Write),
                    ..CapabilityFlags::default()
                },
            ),
        ])?;
        let asked = chat.say(crate::logical_turn::user_percept("book room C", None, 110))?;
        let sent = dispatches(&chat.answer(
            wake_request(&asked).expect("wake"),
            &[
                ("chat.speak", b"One moment, checking."),
                ("custom.mutate", br#"{"room":"C"}"#),
            ],
        )?);
        assert_eq!(sent.len(), 2);
        let (first, second) = if speak_first {
            (&sent[0], &sent[1])
        } else {
            (&sent[1], &sent[0])
        };
        let _ = chat.done(first, Some(r#"{"ok":true}"#))?;
        let after = chat.done(second, Some(r#"{"ok":true}"#))?;
        let check = chat.answer(wake_request(&after).expect("wake"), &[])?;
        assert_eq!(
            count_label(&chat.core, "turn.check"),
            1,
            "speak_first={speak_first}: preamble speech before write result must still check once"
        );
        let end = chat.answer(wake_request(&check).expect("one more step"), &[])?;
        assert_eq!(wake_request(&end), None);
        assert_eq!(chat.completed(), 1);
    }
    Ok(())
}
