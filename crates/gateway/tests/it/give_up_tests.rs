//! What a person hears from a turn that ends because nothing it tried worked.

use std::sync::Arc;

use monoharness_core::Input;
use monoharness_gateway::{DoorsAdapter, SystemClock};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId, Time};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider};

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
