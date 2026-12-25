//! Messages that arrive while a turn runs, and turns on channels that do not name them.

use monoharness_core::{Core, CoreConfig, CoreError, Effect, Input, MemStore, NoopDoors, Store};
use monoharness_protocol::{Action, ActorId, Audience, EventId, OriginActor, Percept, Receipt};

use crate::logical_turn::{
    HoldDoors, act, background_percept, boot, count_label, dispatches, done_receipt, markers, t,
    user_percept, wake_request,
};

const CAPS: &[(&str, bool)] = &[
    ("chat.speak", true),
    ("workspace.read", false),
    ("workspace.run", false),
];

/// A core whose clock moves by ten milliseconds with every input.
pub(crate) struct Chat {
    pub(crate) core: Core<MemStore>,
    pub(crate) now: u64,
}

impl Chat {
    pub(crate) fn new() -> Result<Self, CoreError> {
        Ok(Self {
            core: boot(CAPS)?,
            now: 100,
        })
    }

    pub(crate) fn step(&mut self, input: Input) -> Result<Vec<Effect>, CoreError> {
        self.now += 10;
        self.core.step(input, t(self.now), &mut NoopDoors)
    }

    pub(crate) fn say(&mut self, percept: Percept) -> Result<Vec<Effect>, CoreError> {
        self.step(Input::Percept(Box::new(percept)))
    }

    pub(crate) fn owner_says(&mut self, text: &str) -> Result<Vec<Effect>, CoreError> {
        self.say(user_percept(text, None, self.now + 10))
    }

    pub(crate) fn answer(
        &mut self,
        request: EventId,
        acts: &[(&str, &[u8])],
    ) -> Result<Vec<Effect>, CoreError> {
        self.step(Input::ModelResult {
            request_id: request,
            acts: acts
                .iter()
                .map(|(cap, payload)| act(cap, payload, &[request]))
                .collect(),
        })
    }

    pub(crate) fn receipt(&mut self, receipt: Receipt) -> Result<Vec<Effect>, CoreError> {
        self.step(Input::Receipt(receipt))
    }

    pub(crate) fn done(
        &mut self,
        action: &Action,
        detail: Option<&str>,
    ) -> Result<Vec<Effect>, CoreError> {
        let receipt = done_receipt(action, detail, self.now + 10);
        self.receipt(receipt)
    }

    /// The model says `text` and the channel delivers it.
    pub(crate) fn reply(&mut self, request: EventId, text: &str) -> Result<Vec<Effect>, CoreError> {
        let sent = dispatches(&self.answer(request, &[("chat.speak", text.as_bytes())])?);
        assert_eq!(sent.len(), 1, "the reply is sent");
        self.done(&sent[0], None)
    }

    /// What the only prompt of `effects` shows of this turn, in order.
    pub(crate) fn shown(&self, effects: &[Effect]) -> Vec<String> {
        let plans: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Model { plan, .. } => Some(plan),
                _ => None,
            })
            .collect();
        let [plan] = &plans[..] else {
            panic!("expected one prompt, got {}", plans.len());
        };
        plan.sections
            .transcript
            .iter()
            .chain(&plan.sections.coalesced_triggers)
            .chain(&plan.sections.trigger)
            .filter_map(|segment| segment.event_id)
            .map(|id| self.payload(id))
            .collect()
    }

    pub(crate) fn payload(&self, id: EventId) -> String {
        let event = self.core.store().get(id).expect("read").expect("event");
        String::from_utf8_lossy(event.payload.as_bytes()).into_owned()
    }

    pub(crate) fn completed(&self) -> usize {
        count_label(&self.core, "turn.completed")
    }
}

fn wakes(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::Model { .. }))
        .count()
}

fn position(shown: &[String], text: &str) -> usize {
    shown
        .iter()
        .position(|s| s.contains(text))
        .unwrap_or_else(|| panic!("'{text}' is not in the prompt: {shown:?}"))
}

#[test]
fn steering_while_a_tool_runs_follows_the_result() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("summarise a.txt")?).expect("wake");
    let tools = dispatches(&chat.answer(wake, &[("workspace.read", b"{\"path\":\"a.txt\"}")])?);

    let joined = chat.owner_says("use the other file")?;
    assert_eq!(wakes(&joined), 0, "the tool is still running");

    let next = chat.done(&tools[0], Some("content of a"))?;
    let prompt = chat.shown(&next);
    assert!(position(&prompt, "content of a") < position(&prompt, "use the other file"));

    let end = chat.reply(wake_request(&next).expect("wake"), "Here is b.")?;
    assert_eq!((wakes(&end), chat.completed()), (0, 1));
    assert_eq!(count_label(&chat.core, "turn.started"), 1);
    Ok(())
}

#[test]
fn steering_during_the_last_step_is_answered() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("hello")?).expect("wake");
    assert_eq!(wakes(&chat.owner_says("and what is the time?")?), 0);

    let next = chat.reply(wake, "Hello!")?;
    assert_eq!(chat.completed(), 0, "a message still waits");
    position(&chat.shown(&next), "and what is the time?");

    chat.reply(wake_request(&next).expect("wake"), "Noon.")?;
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn steering_while_the_reply_is_delivered_is_answered() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("hello")?).expect("wake");
    let sent = dispatches(&chat.answer(wake, &[("chat.speak", b"Hello!")])?);
    assert_eq!(wakes(&chat.owner_says("one more thing")?), 0);

    let next = chat.done(&sent[0], None)?;
    assert_eq!(chat.completed(), 0);
    position(&chat.shown(&next), "one more thing");
    chat.reply(wake_request(&next).expect("wake"), "Sure.")?;
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn steering_with_two_messages_takes_one_step() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("hello")?).expect("wake");
    chat.owner_says("first addition")?;
    chat.owner_says("second addition")?;

    let next = chat.reply(wake, "Hello!")?;
    let prompt = chat.shown(&next);
    assert!(position(&prompt, "first addition") < position(&prompt, "second addition"));
    let end = chat.reply(wake_request(&next).expect("wake"), "Both done.")?;
    assert_eq!((wakes(&end), chat.completed()), (0, 1));
    Ok(())
}

#[test]
fn steering_by_another_person_starts_their_own_turn() -> Result<(), CoreError> {
    let group = Audience::new(["owner", "guest", "soul"].map(ActorId::new));
    let from = |who: &str, text: &str, ms| {
        let mut p = user_percept(text, None, ms);
        p.actor = ActorId::new(who);
        p.origin_actor = Some(OriginActor::new(ActorId::new(who)));
        p.audience = group.clone();
        p
    };
    let mut chat = Chat::new()?;
    let first = wake_request(&chat.say(from("owner", "hello", 110))?).expect("wake");
    let second = wake_request(&chat.say(from("guest", "me too", 120))?).expect("own wake");
    assert_ne!(first, second);
    assert_eq!(count_label(&chat.core, "turn.started"), 2);

    chat.reply(first, "Hello, owner.")?;
    assert_eq!(
        chat.completed(),
        1,
        "the other person's message is not waited for"
    );
    chat.reply(second, "Hello, guest.")?;
    assert_eq!(chat.completed(), 2);
    Ok(())
}

#[test]
fn steering_message_survives_a_restart() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("summarise a.txt")?).expect("wake");
    let tools = dispatches(&chat.answer(wake, &[("workspace.read", b"{\"path\":\"a.txt\"}")])?);
    chat.owner_says("use the other file")?;

    chat.core = Core::open(chat.core.store().clone(), CoreConfig::default())?;
    let now = t(chat.now);
    chat.core.recover_startup(now, &mut NoopDoors)?;
    let resumed = chat.step(Input::ResumeTurns {
        approved: Vec::new(),
    })?;
    assert_eq!(wakes(&resumed), 0, "the read is still open");

    let next = chat.done(&tools[0], Some("content of a"))?;
    position(&chat.shown(&next), "use the other file");
    chat.reply(wake_request(&next).expect("wake"), "Here is b.")?;
    assert_eq!(chat.completed(), 1);
    assert_eq!(count_label(&chat.core, "turn.started"), 1);
    Ok(())
}

#[test]
fn steering_wakes_a_turn_that_waits_for_a_background_job() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("build it")?).expect("wake");
    let run = dispatches(&chat.answer(wake, &[("workspace.run", b"{\"cmd\":\"make\"}")])?);
    let id = run[0].action_id.as_str();
    let started = format!(r#"{{"origin_action_id":"{id}","job_id":"job-1","running":true}}"#);
    assert_eq!(wakes(&chat.done(&run[0], Some(&started))?), 0, "parked");

    let asked = chat.owner_says("how far is it?")?;
    position(&chat.shown(&asked), "how far is it?");
    let look = dispatches(&chat.answer(
        wake_request(&asked).expect("wakes at once"),
        &[("workspace.read", b"{\"path\":\"log\"}")],
    )?);
    let seen = chat.done(&look[0], Some("half way"))?;
    let told = chat.reply(wake_request(&seen).expect("the read is shown"), "Half way.")?;
    assert_eq!((wakes(&told), chat.completed()), (0, 0), "parked again");

    let finished = serde_json::json!({
        "origin_action_id": id, "job_id": "job-1", "job_status": "completed",
        "exit_code": 0, "stdout_tail": "built",
    });
    let done = chat.say(background_percept(finished, 500))?;
    position(&chat.shown(&done), "built");
    chat.reply(wake_request(&done).expect("wake"), "It is built.")?;
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn steering_keeps_a_job_result_that_arrives_while_the_model_answers() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("build it")?).expect("wake");
    let run = dispatches(&chat.answer(wake, &[("workspace.run", b"{\"cmd\":\"make\"}")])?);
    let id = run[0].action_id.as_str();
    let started = format!(r#"{{"origin_action_id":"{id}","job_id":"job-1","running":true}}"#);
    chat.done(&run[0], Some(&started))?;
    let asked = chat.owner_says("how far is it?")?;

    let finished = serde_json::json!({
        "origin_action_id": id, "job_id": "job-1", "job_status": "completed",
        "exit_code": 0, "stdout_tail": "built",
    });
    let during = chat.say(background_percept(finished, 500))?;
    assert_eq!(wakes(&during), 0, "one model call at a time");
    let next = chat.reply(wake_request(&asked).expect("wake"), "Still running.")?;
    assert_eq!(chat.completed(), 0);
    position(&chat.shown(&next), "built");
    Ok(())
}

#[test]
fn steering_with_an_open_question_is_its_answer() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("deploy")?).expect("wake");
    chat.answer(
        wake,
        &[(
            "chat.speak",
            br#"{"speech_role":"question","text":"Which one?","options":["a","b"]}"#,
        )],
    )?;
    assert_eq!(count_label(&chat.core, "turn.waiting_question"), 1);

    let answered = chat.owner_says("the second")?;
    assert_eq!(count_label(&chat.core, "turn.question_resolved"), 1);
    position(&chat.shown(&answered), "the second");
    assert_eq!(count_label(&chat.core, "turn.started"), 1);
    Ok(())
}

#[test]
fn steering_does_not_wait_for_an_approval() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("delete it")?).expect("wake");
    let now = t(chat.now + 10);
    let acts = vec![act("workspace.run", b"{\"cmd\":\"rm\"}", &[wake])];
    chat.core.step(
        Input::ModelResult {
            request_id: wake,
            acts,
        },
        now,
        &mut HoldDoors {
            hold: "workspace.run",
        },
    )?;
    assert_eq!(count_label(&chat.core, "turn.waiting_approval"), 1);

    let other = chat.owner_says("meanwhile, what is the time?")?;
    chat.reply(wake_request(&other).expect("own turn"), "Noon.")?;
    assert_eq!(count_label(&chat.core, "turn.started"), 2);
    assert_eq!(chat.completed(), 1);
    Ok(())
}

/// A message that came while the model call failed was never shown to the model, so the turn goes on
/// with it. The next failure, with nothing new to show, ends the turn.
#[test]
fn a_failed_call_does_not_lose_the_message_that_waits() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let first = wake_request(&chat.owner_says("first")?).expect("wake");
    assert_eq!(wakes(&chat.owner_says("second")?), 0);

    let fail = |request_id| Input::ModelFailure {
        request_id,
        reason: "server_error".to_owned(),
    };
    let again = chat.step(fail(first))?;
    let shown = chat.shown(&again);
    assert!(position(&shown, "first") < position(&shown, "second"));
    assert_eq!(count_label(&chat.core, "turn.failed"), 0);

    let second = wake_request(&again).expect("wake");
    assert_eq!(wakes(&chat.step(fail(second))?), 0);
    assert_eq!(count_label(&chat.core, "turn.failed"), 1);
    Ok(())
}

#[test]
fn stop_drops_the_messages_that_wait() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("hello")?).expect("wake");
    chat.owner_says("and this")?;
    let id = markers(&chat.core)[0].1["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    chat.step(Input::CancelTurn {
        correlation_id: monoharness_protocol::CorrelationId::new(&id),
    })?;
    let late = chat.answer(wake, &[("chat.speak", b"Hello!")])?;
    assert!(late.is_empty());
    let next = chat.owner_says("start again")?;
    assert_eq!(wakes(&next), 1, "the next message starts a turn");
    Ok(())
}

#[test]
fn channel_turn_joins_tools() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("compare a and b")?).expect("wake");
    let tools = dispatches(&chat.answer(
        wake,
        &[
            ("workspace.read", b"{\"path\":\"a\"}"),
            ("workspace.read", b"{\"path\":\"b\"}"),
        ],
    )?);
    assert_eq!(wakes(&chat.done(&tools[0], Some("content a"))?), 0);
    let next = chat.done(&tools[1], Some("content b"))?;
    let prompt = chat.shown(&next);
    assert!(position(&prompt, "content a") < position(&prompt, "content b"));

    chat.reply(wake_request(&next).expect("one wake"), "They differ.")?;
    assert_eq!(chat.completed(), 1);
    Ok(())
}

#[test]
fn channel_turn_may_end_in_silence() -> Result<(), CoreError> {
    let mut chat = Chat::new()?;
    let wake = wake_request(&chat.owner_says("thanks!")?).expect("wake");
    let end = chat.answer(wake, &[])?;
    assert!(end.is_empty(), "silence is a choice, not a failure");
    assert_eq!(chat.completed(), 1);
    assert_eq!(wakes(&chat.owner_says("one more question")?), 1);
    Ok(())
}
