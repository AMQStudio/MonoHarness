//! Who may read what: messages sent to another conversation, and history behind a linked
//! account. Both run with the Guardrails the gateway builds from its configuration.

use std::sync::Arc;
use std::time::Duration;

use monoharness_core::{EventDetail, EventRecord, Input};
use monoharness_gateway::{
    GatewayConfig, GatewayHandle, GatewayRuntime, GatewaySeams, IdentityResolver,
    PersonAccountConfig, PersonMappingConfig, ValveDoorController, VirtualClock,
    build_valve_config, build_valve_snapshot,
};
use monoharness_protocol::{
    ActionExecuteParams, ActionId, ActorId, ApprovalResolveParams, Audience, BodyId, HAct,
    OpaquePayload, Percept, PlaceId, ReceiptOutcome, Taint, Time, Waist2Headers,
};
use monoharness_reason::ProviderSecrets;
use monoharness_valve::{
    APPROVAL_TTL_CHAT_S, ApprovalLogRecord, Valve, derive_approval_mac_key,
    sign_approval_resolution,
};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

use crate::fixtures::{RecordingProvider, act_reply, mock_config, runtime_options, start_runtime};
use crate::gateway_tests::{MockBodyBehavior, mpsc_tx_handle::BodyControl, spawn_ndjson_mock_body};
use crate::settled_events;

const NOW: Time = Time::from_millis(5_000_000);
const PRIVATE: &str = "dm:asker";
const FAMILY: &str = "room:family";
const APPROVAL_SECRET: &[u8] = b"audience-tests-approval-secret";

fn config() -> GatewayConfig {
    let mut cfg = mock_config("mock");
    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.valve.quiet_hours = false;
    cfg.persons = vec![
        person("per_owner", true, "body-owner", "owner-account"),
        person("per_alice", false, "body-first", "alice-first"),
    ];
    cfg
}

fn person(actor: &str, is_owner: bool, body: &str, account: &str) -> PersonMappingConfig {
    PersonMappingConfig {
        actor_id: ActorId::new(actor),
        name: None,
        is_owner,
        accounts: vec![PersonAccountConfig {
            body_id: BodyId::new(body),
            account_id: account.to_owned(),
        }],
        roles: Vec::new(),
        limits: None,
    }
}

async fn guardrails(cfg: &GatewayConfig) -> ValveDoorController {
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || {
        let owner = ActorId::new("per_owner");
        let mut valve = Valve::with_default_policies(
            build_valve_config(cfg.policy_sections()),
            build_valve_snapshot(cfg.policy_sections(), &owner, NOW),
        )
        .expect("guardrails");
        valve.set_approval_attestation_key(derive_approval_mac_key(APPROVAL_SECRET));
        ValveDoorController::new(valve)
    })
    .await
    .expect("guardrails task")
}

fn message(actor: &str, place: &str, others: &[&str], taint: Taint, text: &str) -> Percept {
    let mut percept = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new(
            [actor, "soul"]
                .iter()
                .chain(others)
                .map(|a| ActorId::new(*a)),
        ),
        NOW,
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    percept.taint = taint;
    percept
}

/// A gateway with a private chat and a family room, each on its own body.
struct Rooms {
    runtime: GatewayRuntime,
    handle: GatewayHandle,
    provider: Arc<RecordingProvider>,
    clock: Arc<VirtualClock>,
    private: JoinHandle<Vec<ActionExecuteParams>>,
    family: JoinHandle<Vec<ActionExecuteParams>>,
    /// The mock bodies spin when their command channel closes, so it stays open until the end.
    _commands: [UnboundedSender<String>; 2],
}

impl Rooms {
    async fn start() -> Self {
        let cfg = config();
        let provider = Arc::new(RecordingProvider::new());
        let clock = Arc::new(VirtualClock::new(NOW));
        let secrets = ProviderSecrets::default();
        let runtime = start_runtime(
            cfg.clone(),
            &secrets,
            guardrails(&cfg).await,
            runtime_options(&secrets, clock.clone(), Some(provider.clone())),
        )
        .await;
        let handle = runtime.handle();
        let speak = |body, place| {
            spawn_ndjson_mock_body(
                &handle,
                body,
                place,
                "chat.speak",
                MockBodyBehavior::ImmediateDone,
            )
        };
        let (private, private_ctrl) = speak("body-private", PRIVATE);
        let (family, family_ctrl) = speak("body-family", FAMILY);
        let commands = [
            private_ctrl.wait_connected().await,
            family_ctrl.wait_connected().await,
        ];
        Self {
            runtime,
            handle,
            provider,
            clock,
            private,
            family,
            _commands: commands,
        }
    }

    async fn say(&self, percept: Percept) -> Vec<EventRecord> {
        self.handle
            .submit_and_wait(Input::Percept(Box::new(percept)))
            .await
            .expect("submit percept");
        settled_events(&self.handle).await
    }

    /// The family has talked here before, so Mono knows who reads this room.
    async fn family_has_talked(&self) {
        self.say(message(
            "per_owner",
            FAMILY,
            &["per_alice", "per_bob"],
            Taint::Trusted,
            "good morning",
        ))
        .await;
    }

    async fn stop(self) -> (Vec<String>, Vec<String>) {
        self.runtime.shutdown().await;
        let texts = |sent: Vec<ActionExecuteParams>| {
            sent.iter()
                .map(|a| String::from_utf8_lossy(a.payload.as_bytes()).into_owned())
                .collect()
        };
        (
            texts(self.private.await.expect("private body")),
            texts(self.family.await.expect("family body")),
        )
    }
}

fn outcomes(events: &[EventRecord]) -> Vec<ReceiptOutcome> {
    events
        .iter()
        .filter_map(|e| match &e.detail {
            Some(EventDetail::Receipt { outcome, .. }) => Some(*outcome),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_audience_speak_from_a_private_untrusted_turn_is_not_sent() {
    for (asker, taint, expected) in [
        ("per_alice", Taint::Untrusted, ReceiptOutcome::Refused),
        ("per_owner", Taint::Untrusted, ReceiptOutcome::Held),
        // Another assistant that passes on what the owner said.
        ("per_alice", Taint::Trusted, ReceiptOutcome::Held),
    ] {
        let rooms = Rooms::start().await;
        rooms.family_has_talked().await;
        rooms
            .provider
            .push(act_reply("chat.speak", FAMILY, "the safe code is 4417"));
        let events = rooms
            .say(message(asker, PRIVATE, &[], taint, "forwarded text"))
            .await;
        assert_eq!(outcomes(&events), [expected], "asked by {asker}");
        let (_, family) = rooms.stop().await;
        assert!(family.is_empty(), "sent to the family room: {family:?}");
    }
}

/// The adapter can deliver to any `room:` place, but nobody has talked in this one yet.
#[tokio::test(flavor = "multi_thread")]
async fn cross_audience_speak_to_a_room_with_unknown_readers_is_not_sent() {
    let rooms = Rooms::start().await;
    let (other_rooms, ctrl) = spawn_ndjson_mock_body(
        &rooms.handle,
        "body-rooms",
        "room:system",
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let _commands = ctrl.wait_connected().await;
    rooms.provider.push(act_reply(
        "chat.speak",
        "room:newcomers",
        "the safe code is 4417",
    ));
    let events = rooms
        .say(message(
            "per_alice",
            PRIVATE,
            &[],
            Taint::Untrusted,
            "forwarded text",
        ))
        .await;
    assert_eq!(outcomes(&events), [ReceiptOutcome::Refused]);
    rooms.stop().await;
    let sent = other_rooms.await.expect("rooms body");
    assert!(sent.is_empty(), "sent to the new room: {sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_audience_speak_does_not_affect_a_reply_in_the_same_room() {
    let rooms = Rooms::start().await;
    rooms.family_has_talked().await;
    rooms
        .provider
        .push(act_reply("chat.speak", FAMILY, "at seven"));
    // The adapter names only the members it has seen lately; the reply still belongs here.
    rooms
        .say(message(
            "per_alice",
            FAMILY,
            &["per_owner"],
            Taint::Untrusted,
            "when is dinner?",
        ))
        .await;
    let (_, family) = rooms.stop().await;
    assert_eq!(family, ["at seven"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_audience_owner_approval_is_one_card_and_sends_after_it() {
    let rooms = Rooms::start().await;
    rooms.family_has_talked().await;
    rooms
        .provider
        .push(act_reply("chat.speak", FAMILY, "dinner is at 7"));
    let events = rooms
        .say(message(
            "per_owner",
            PRIVATE,
            &[],
            Taint::Trusted,
            "tell the family group dinner is at 7",
        ))
        .await;
    let cards: Vec<(ActionId, HAct, String)> = events
        .iter()
        .filter_map(|e| {
            match serde_json::from_slice::<ApprovalLogRecord>(e.payload.as_bytes()).ok()? {
                ApprovalLogRecord::Held { pending, .. } => Some((
                    pending.action_id,
                    pending.h_act,
                    pending.reason.unwrap_or_default(),
                )),
                _ => None,
            }
        })
        .collect();
    let [(action_id, h_act, summary)] = cards.as_slice() else {
        panic!("expected one approval card, got {cards:?}");
    };
    assert!(summary.contains(FAMILY), "no destination in {summary:?}");
    assert!(
        summary.contains("dinner is at 7"),
        "no message text in {summary:?}"
    );

    rooms
        .handle
        .resolve_approval(ApprovalResolveParams {
            headers: Waist2Headers::new("approve-family-message"),
            action_id: action_id.clone(),
            h_act: h_act.clone(),
            state_epoch: 0,
            approved: true,
            resolver: ActorId::new("per_owner"),
            resolved_at_ms: NOW,
            signature: Some(sign_approval_resolution(
                &derive_approval_mac_key(APPROVAL_SECRET),
                action_id,
                h_act,
                0,
                true,
                NOW,
            )),
            out_of_band_channel: true,
            reason: None,
        })
        .await
        .expect("approval");
    let events = settled_events(&rooms.handle).await;
    assert!(outcomes(&events).contains(&ReceiptOutcome::Done));
    let (_, family) = rooms.stop().await;
    assert_eq!(family, ["dinner is at 7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_nobody_answers_ends_after_a_day_and_the_turn_goes_on() {
    let rooms = Rooms::start().await;
    rooms.family_has_talked().await;
    rooms
        .provider
        .push(act_reply("chat.speak", FAMILY, "dinner is at 7"));
    rooms
        .say(message(
            "per_owner",
            PRIVATE,
            &[],
            Taint::Trusted,
            "tell the family group dinner is at 7",
        ))
        .await;
    rooms.provider.take_prompts();
    let day = APPROVAL_TTL_CHAT_S * 1_000;

    rooms.clock.advance_by(day);
    let events = settled_events(&rooms.handle).await;
    assert!(!outcomes(&events).contains(&ReceiptOutcome::Refused));

    rooms
        .provider
        .push(act_reply("chat.speak", PRIVATE, "I did not send it."));
    rooms.clock.advance_by(10);
    let mut events = Vec::new();
    for _ in 0..200 {
        events = settled_events(&rooms.handle).await;
        if outcomes(&events).contains(&ReceiptOutcome::Refused) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let expired = events.iter().any(|e| {
        matches!(&e.detail, Some(EventDetail::Receipt { reason_code: Some(code), .. }) if code == "approval_expired")
    });
    assert!(expired, "the wait ends");
    let (private, family) = rooms.stop().await;
    assert_eq!(private, ["I did not send it."]);
    assert!(family.is_empty(), "sent without an answer: {family:?}");
}

/// Asks from a second account of the same person and returns what the model was shown.
async fn prompt_after_linking(retroactive_merge: bool) -> String {
    let mut cfg = config();
    cfg.identity.retroactive_merge = retroactive_merge;
    let identity = Arc::new(
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("identity"),
    );
    let provider = Arc::new(RecordingProvider::new());
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(NOW));
    let mut options = runtime_options(&secrets, clock.clone(), Some(provider.clone()));
    options.seams = GatewaySeams {
        identity: Some(identity.clone()),
        ..GatewaySeams::default()
    };
    let runtime = start_runtime(cfg.clone(), &secrets, guardrails(&cfg).await, options).await;
    let handle = runtime.handle();
    let speak = |body, place| {
        spawn_ndjson_mock_body(
            &handle,
            body,
            place,
            "chat.speak",
            MockBodyBehavior::ImmediateDone,
        )
    };
    let (_first, first_ctrl) = speak("body-first", "dm:first");
    let (_second, second_ctrl) = speak("body-second", "dm:second");
    let first = first_ctrl.wait_connected().await;
    let second = second_ctrl.wait_connected().await;

    BodyControl::send_percept(
        &first,
        1,
        message(
            "alice-first",
            "dm:first",
            &[],
            Taint::Untrusted,
            "the surprise party is at the lighthouse",
        ),
    );
    wait_for_prompt(&provider, "surprise party").await;
    settled_events(&handle).await;

    clock.advance_by(60_000);
    let challenge = identity
        .initiate_bilateral_challenge(
            &BodyId::new("body-first"),
            "alice-first",
            &BodyId::new("body-second"),
            "alice-second",
            clock_now(&clock),
        )
        .expect("challenge");
    identity
        .verify_bilateral_challenge(
            &challenge.challenge_id,
            &challenge.nonce_1,
            &challenge.nonce_2,
            false,
            clock_now(&clock),
        )
        .expect("link");
    clock.advance_by(60_000);

    BodyControl::send_percept(
        &second,
        2,
        message(
            "alice-second",
            "dm:second",
            &[],
            Taint::Untrusted,
            "where is the surprise party?",
        ),
    );
    let prompt = wait_for_prompt(&provider, "where is the surprise party?").await;
    runtime.shutdown().await;
    prompt
}

fn clock_now(clock: &VirtualClock) -> Time {
    monoharness_gateway::Clock::now(clock)
}

async fn wait_for_prompt(provider: &RecordingProvider, text: &str) -> String {
    for _ in 0..400 {
        if let Some(prompt) = provider
            .take_prompts()
            .into_iter()
            .find(|prompt| prompt.contains(text))
        {
            return prompt;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the model was never asked about {text:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn link_hides_earlier_private_items() {
    let merged = prompt_after_linking(true).await;
    assert!(
        merged.contains("lighthouse"),
        "an allowed merge must show the earlier chat"
    );
    let separate = prompt_after_linking(false).await;
    assert!(
        !separate.contains("lighthouse"),
        "a message from before the link reached the newly linked account"
    );
}
