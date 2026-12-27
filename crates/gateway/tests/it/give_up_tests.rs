//! What a person hears from a turn that ends because nothing it tried worked.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use monoharness_core::Input;
use monoharness_gateway::{DoorsAdapter, SystemClock, VirtualClock};
use monoharness_protocol::{ActorId, Audience, BodyId, OpaquePayload, Percept, PlaceId, Time};
use monoharness_reason::{
    ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider,
};

use crate::fixtures::{act_reply, runtime_options, start_runtime, test_gateway_config};
use crate::gateway_tests::{MockBodyBehavior, spawn_ndjson_mock_body};

#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_that_names_another_action_ends_the_action_too() {
    let mut provider =
        ScriptedModelProvider::from_replies([act_reply("disk.write", "disk:main", "a.txt")]);
    provider.set_fallback(act_reply("chat.speak", "room:main", "I cannot tell."));
    let secrets = ProviderSecrets::default();
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let runtime = start_runtime(
        cfg,
        &secrets,
        DoorsAdapter(monoharness_core::NoopDoors),
        runtime_options(
            &secrets,
            Arc::new(SystemClock::new()),
            Some(Arc::new(provider)),
        ),
    )
    .await;
    let handle = runtime.handle();
    let connect = |body, place, capability, behavior| {
        spawn_ndjson_mock_body(&handle, body, place, capability, behavior)
    };
    let done = MockBodyBehavior::ImmediateDone;
    let (chat, chat_ctrl) = connect("body-chat", "room:main", "chat.speak", done);
    let wrong = MockBodyBehavior::WrongReceipt;
    let (_disk, disk_ctrl) = connect("body-disk", "disk:main", "disk.write", wrong);
    let _commands = [
        chat_ctrl.wait_connected().await,
        disk_ctrl.wait_connected().await,
    ];

    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("room:main"),
        Audience::new(["per_owner", "soul"].map(ActorId::new)),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"write a.txt".as_slice()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(Input::Percept(Box::new(percept)))
        .await
        .expect("submit percept");
    let events = crate::settled_events(&handle).await;
    assert_eq!(crate::open_turns(&events), 0, "{events:#?}");
    runtime.shutdown().await;
    let said = chat.await.expect("chat body");
    let said = said.last().expect("something is said");
    assert_eq!(said.payload.as_bytes(), b"I cannot tell.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_gives_up_names_the_last_error() {
    let mut provider = ScriptedModelProvider::new();
    provider.set_fallback(act_reply("disk.write", "disk:main", "a.txt"));
    let secrets = ProviderSecrets::default();
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let clock = Arc::new(SystemClock::new());
    let runtime = start_runtime(
        cfg,
        &secrets,
        DoorsAdapter(monoharness_core::NoopDoors),
        runtime_options(&secrets, clock, Some(Arc::new(provider))),
    )
    .await;
    let handle = runtime.handle();
    let connect = |body, place, capability, behavior| {
        spawn_ndjson_mock_body(&handle, body, place, capability, behavior)
    };
    let chat_behavior = MockBodyBehavior::ImmediateDone;
    let (chat, chat_ctrl) = connect("body-chat", "room:main", "chat.speak", chat_behavior);
    let disk_behavior = MockBodyBehavior::Fail("disk is\n read-only");
    let (_disk, disk_ctrl) = connect("body-disk", "disk:main", "disk.write", disk_behavior);
    let _commands = [
        chat_ctrl.wait_connected().await,
        disk_ctrl.wait_connected().await,
    ];

    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("room:main"),
        Audience::new(["per_owner", "soul"].map(ActorId::new)),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"write a.txt".as_slice()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(Input::Percept(Box::new(percept)))
        .await
        .expect("submit percept");
    let events = crate::settled_events(&handle).await;
    assert_eq!(crate::open_turns(&events), 0, "the turn has ended");
    runtime.shutdown().await;

    let said: Vec<String> = chat
        .await
        .expect("chat body")
        .iter()
        .map(|action| String::from_utf8_lossy(action.payload.as_bytes()).into_owned())
        .collect();
    let [notice] = said.as_slice() else {
        panic!("expected one notice, got {said:?}");
    };
    assert!(notice.contains("Last error: disk is read-only"), "{notice}");
}

/// Gives as many answers as it is allowed to.
struct Patient {
    inner: ScriptedModelProvider,
    asked: AtomicUsize,
    may_answer: Arc<AtomicUsize>,
}

impl ModelProvider for Patient {
    fn provider_name(&self) -> &str {
        self.inner.provider_name()
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let nth = self.asked.fetch_add(1, Ordering::SeqCst);
        while nth >= self.may_answer.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.inner.invoke(request)
    }
}

/// The app is restarted while the answer is written. A person there cannot press "Try again".
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_could_not_be_sent_comes_once_the_app_is_back() {
    let mut inner = ScriptedModelProvider::new();
    inner.set_fallback(act_reply("chat.speak", "wa:dm:1", "Buka jam 9."));
    let may_answer = Arc::new(AtomicUsize::new(0));
    let provider = Patient {
        inner,
        asked: AtomicUsize::new(0),
        may_answer: may_answer.clone(),
    };
    let secrets = ProviderSecrets::default();
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let runtime = start_runtime(
        cfg,
        &secrets,
        crate::tool_disclosure_tests::guardrails(None),
        runtime_options(&secrets, clock.clone(), Some(Arc::new(provider))),
    )
    .await;
    let handle = runtime.handle();
    let connect = || {
        let behavior = MockBodyBehavior::ImmediateDone;
        spawn_ndjson_mock_body(&handle, "body-chat", "wa:dm:1", "chat.speak", behavior)
    };
    let (stopped, stopped_ctrl) = connect();
    let _commands = stopped_ctrl.wait_connected().await;

    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("wa:dm:1"),
        Audience::new(["per_owner", "soul"].map(ActorId::new)),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"jam berapa buka?".as_slice()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(Input::Percept(Box::new(percept)))
        .await
        .expect("submit percept");
    stopped.abort();
    while (handle.router()).is_body_connected(&BodyId::new("body-chat")) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    may_answer.store(usize::MAX, Ordering::SeqCst);
    let events = crate::settled_events(&handle).await;
    assert_eq!(crate::open_turns(&events), 0, "nothing could be sent");

    let (chat, chat_ctrl) = connect();
    let _commands = chat_ctrl.wait_connected().await;
    clock.advance_by(30_000);
    let before = events.len();
    for _ in 0..200 {
        if handle.read_events().await.expect("read events").len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let events = crate::settled_events(&handle).await;
    assert_eq!(crate::open_turns(&events), 0, "{events:#?}");
    runtime.shutdown().await;

    let said: Vec<String> = (chat.await.expect("chat body").iter())
        .map(|action| String::from_utf8_lossy(action.payload.as_bytes()).into_owned())
        .collect();
    assert_eq!(said, ["Buka jam 9."]);
}

/// The app goes away after the answer was handed to it.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_lost_on_its_way_comes_once_the_app_is_back() {
    let mut provider = ScriptedModelProvider::new();
    provider.set_fallback(act_reply("chat.speak", "wa:dm:1", "Buka jam 9."));
    let secrets = ProviderSecrets::default();
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let runtime = start_runtime(
        cfg,
        &secrets,
        crate::tool_disclosure_tests::guardrails(None),
        runtime_options(&secrets, clock.clone(), Some(Arc::new(provider))),
    )
    .await;
    let handle = runtime.handle();
    let connect =
        |behavior| spawn_ndjson_mock_body(&handle, "body-chat", "wa:dm:1", "chat.speak", behavior);
    let (stopped, stopped_ctrl) = connect(MockBodyBehavior::Fail(
        "nothing was sent: the app of this chat is not connected",
    ));
    let _commands = stopped_ctrl.wait_connected().await;

    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("wa:dm:1"),
        Audience::new(["per_owner", "soul"].map(ActorId::new)),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"jam berapa buka?".as_slice()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(Input::Percept(Box::new(percept)))
        .await
        .expect("submit percept");
    let events = crate::settled_events(&handle).await;
    assert_eq!(crate::open_turns(&events), 0, "{events:#?}");
    stopped.abort();
    while (handle.router()).is_body_connected(&BodyId::new("body-chat")) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let (chat, chat_ctrl) = connect(MockBodyBehavior::ImmediateDone);
    let _commands = chat_ctrl.wait_connected().await;
    clock.advance_by(30_000);
    let before = events.len();
    for _ in 0..200 {
        if handle.read_events().await.expect("read events").len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    crate::settled_events(&handle).await;
    runtime.shutdown().await;

    let said: Vec<String> = (chat.await.expect("chat body").iter())
        .map(|action| String::from_utf8_lossy(action.payload.as_bytes()).into_owned())
        .collect();
    assert_eq!(said, ["Buka jam 9."]);
}

/// Somebody writes twice. The first message was answered before the app went away, so only the
/// second one is asked again.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_message_whose_answer_was_lost_is_asked_again() {
    let first = act_reply("chat.speak", "wa:dm:1", "Buka jam 9.");
    let mut inner = ScriptedModelProvider::from_replies([first]);
    inner.set_fallback(act_reply("chat.speak", "wa:dm:1", "Ada parkir."));
    let may_answer = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(Patient {
        inner,
        asked: AtomicUsize::new(0),
        may_answer: may_answer.clone(),
    });
    let secrets = ProviderSecrets::default();
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let runtime = start_runtime(
        cfg,
        &secrets,
        crate::tool_disclosure_tests::guardrails(None),
        runtime_options(&secrets, clock.clone(), Some(provider.clone())),
    )
    .await;
    let handle = runtime.handle();
    let connect =
        |behavior| spawn_ndjson_mock_body(&handle, "body-chat", "wa:dm:1", "chat.speak", behavior);
    let gone = async |body: tokio::task::JoinHandle<_>| {
        body.abort();
        while (handle.router()).is_body_connected(&BodyId::new("body-chat")) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let (first, first_ctrl) = connect(MockBodyBehavior::ImmediateDone);
    let _commands = first_ctrl.wait_connected().await;

    for (n, text) in ["jam berapa buka?", "ada parkir?"].iter().enumerate() {
        let mut percept = Percept::minimal(
            ActorId::new("per_owner"),
            PlaceId::new("wa:dm:1"),
            Audience::new(["per_owner", "soul"].map(ActorId::new)),
            Time::from_millis(1_000_000 + n as u64),
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.addressees = vec![ActorId::new("soul")];
        handle
            .submit_and_wait(Input::Percept(Box::new(percept)))
            .await
            .expect("submit percept");
    }
    may_answer.store(1, Ordering::SeqCst);
    while provider.asked.load(Ordering::SeqCst) < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    gone(first).await;
    let (second, second_ctrl) = connect(MockBodyBehavior::Fail(
        "nothing was sent: the app of this chat is not connected",
    ));
    let _commands = second_ctrl.wait_connected().await;
    may_answer.store(usize::MAX, Ordering::SeqCst);
    crate::settled_events(&handle).await;
    gone(second).await;

    let (chat, chat_ctrl) = connect(MockBodyBehavior::ImmediateDone);
    let _commands = chat_ctrl.wait_connected().await;
    clock.advance_by(30_000);
    let mut heard: Vec<String> = Vec::new();
    for _ in 0..200 {
        let events = handle.read_events().await.expect("read events");
        heard = (events.iter())
            .filter(|event| event.kind == monoharness_core::EventKind::Percept)
            .map(|event| String::from_utf8_lossy(event.payload.as_bytes()).into_owned())
            .collect();
        if heard.len() > 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    crate::settled_events(&handle).await;
    runtime.shutdown().await;
    assert_eq!(heard, ["jam berapa buka?", "ada parkir?", "ada parkir?"]);
    let said: Vec<String> = (chat.await.expect("chat body").iter())
        .map(|action| String::from_utf8_lossy(action.payload.as_bytes()).into_owned())
        .collect();
    assert_eq!(said, ["Ada parkir."]);
}
