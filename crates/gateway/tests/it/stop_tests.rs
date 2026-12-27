//! Stopping a turn reaches the plugins that run its actions.

use std::sync::Arc;
use std::time::{Duration, Instant};

use monoharness_core::{EventDetail, Input};
use monoharness_gateway::GatewayHandle;
use monoharness_protocol::{
    ActionId, BodyDiscoverResult, BodyId, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, CapabilityKind, CapabilitySchemaHash, CorrelationId, PlaceId,
    Receipt, ReceiptOutcome, StateQueryResult, StateQueryStatus, TerminationReason, Time,
    Waist2Method, Waist2Request, Waist2Response,
};
use monoharness_reason::{ScriptedModelProvider, ScriptedReply};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::gateway_tests::mpsc_tx_handle::BodyControl;
use crate::soul_isolation_tests::{
    ActOnMarkerProvider, boot_inner, boot_live_valve, chat_percept, test_dir, wait_for_outcomes,
};

pub(crate) const CAPABILITY: &str = "tool.work";

/// Connects a body that answers `body/discover` and, when it `knows` something, `state/query`.
/// It stays silent on every other request. Returns the requests it received and a sender for
/// frames it should write.
pub(crate) async fn connect_silent_body(
    handle: &GatewayHandle,
    places: &[&str],
    knows: Option<fn(ActionId) -> StateQueryStatus>,
) -> (
    mpsc::UnboundedReceiver<(Waist2Method, Value)>,
    mpsc::UnboundedSender<String>,
) {
    connect_silent_body_with(handle, CAPABILITY, places, knows).await
}

pub(crate) async fn connect_silent_body_with(
    handle: &GatewayHandle,
    capability: &'static str,
    places: &[&str],
    knows: Option<fn(ActionId) -> StateQueryStatus>,
) -> (
    mpsc::UnboundedReceiver<(Waist2Method, Value)>,
    mpsc::UnboundedSender<String>,
) {
    let (gateway, body) = tokio::io::duplex(64 * 1024);
    let (gateway_read, gateway_write) = tokio::io::split(gateway);
    let (body_read, mut body_write) = tokio::io::split(body);
    let (seen_tx, seen) = mpsc::unbounded_channel();
    let (frames, mut frames_rx) = mpsc::unbounded_channel::<String>();
    let places: Vec<PlaceId> = places.iter().map(|p| PlaceId::new(*p)).collect();
    tokio::spawn(async move {
        let mut lines = BufReader::new(body_read).lines();
        loop {
            let reply = tokio::select! {
                Some(frame) = frames_rx.recv() => frame,
                Ok(Some(line)) = lines.next_line() => {
                    let Ok(req) = serde_json::from_str::<Waist2Request<Value>>(&line) else {
                        continue;
                    };
                    if let (Waist2Method::StateQuery, Some(knows)) = (&req.method, knows) {
                        let action_id =
                            ActionId::new(req.params["action_id"].as_str().unwrap_or_default());
                        let known = StateQueryResult {
                            action_id: action_id.clone(),
                            status: knows(action_id),
                        };
                        let answer = Waist2Response::ok(req.id, known);
                        let frame = serde_json::to_string(&answer).expect("state");
                        let _ = seen_tx.send((req.method, req.params));
                        if body_write.write_all(format!("{frame}\n").as_bytes()).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    if req.method != Waist2Method::BodyDiscover {
                        let _ = seen_tx.send((req.method, req.params));
                        continue;
                    }
                    let found = BodyDiscoverResult {
                        body_id: BodyId::new("body-silent"),
                        protocol_version: CURRENT_PROTOCOL_VERSION,
                        capabilities: vec![CapabilityDescriptor {
                            id: CapabilityId::new(capability),
                            description: "Long work".to_owned(),
                            places: places.clone(),
                            // Reads run at the same time.
                            flags: CapabilityFlags {
                                communicative: capability == "chat.speak",
                                kind: Some(CapabilityKind::Read),
                                ..CapabilityFlags::default()
                            },
                            typical_latency_ms: 10,
                            capability_schema_hash: CapabilitySchemaHash::new("h1"),
                            sensed_effect: None,
                            parameters: None,
                        }],
                        places: places.clone(),
                    };
                    let mut found = json!(found);
                    // It keeps several actions running without answering any of them.
                    found["_meta"] = json!({ "concurrent": true });
                    serde_json::to_string(&Waist2Response::ok(req.id, found)).expect("discover")
                }
                else => break,
            };
            if body_write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .is_err()
            {
                break;
            }
        }
    });
    handle
        .connect_ndjson_body(
            gateway_read,
            gateway_write,
            Some(BodyId::new("body-silent")),
        )
        .await
        .expect("connect body");
    (seen, frames)
}

pub(crate) fn work_reply(place: &str) -> String {
    json!({ "acts": [{
        "act": "act",
        "capability_id": CAPABILITY,
        "places": [place],
        "people": ["per_owner"],
        "payload": "{}",
        "motivation": 4,
        "confidence_0_20": 16,
        "used_ids": [],
        "expected": null,
        "domain": null
    }] })
    .to_string()
}

/// Starts `turn_id` for `soul` with the message `text`.
pub(crate) async fn start_turn(
    handle: &GatewayHandle,
    soul: &str,
    turn_id: &str,
    text: &str,
    ts: u64,
) {
    let mut percept = chat_percept(
        &format!("web:{soul}:{turn_id}"),
        "per_owner",
        &["per_owner", soul],
        soul,
        text,
        ts,
    );
    percept.correlation_id = Some(CorrelationId::new(turn_id));
    handle
        .submit_and_wait_to_soul(soul, Input::Percept(Box::new(percept)))
        .await
        .expect("turn");
}

pub(crate) async fn next_request(
    seen: &mut mpsc::UnboundedReceiver<(Waist2Method, Value)>,
) -> Option<(Waist2Method, String)> {
    let (method, params) = tokio::time::timeout(Duration::from_secs(3), seen.recv())
        .await
        .ok()??;
    let action = params["action_id"].as_str().unwrap_or_default().to_owned();
    Some((method, action))
}

/// Stop cancels the actions of that turn and that soul only, settles each once without waiting
/// for the body, and leaves the soul able to act again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_the_running_actions_of_one_turn_on_a_body_that_never_answers() {
    let dir = test_dir();
    let turns = [
        ("soul", "turn-stop", "work:1"),
        ("soul", "turn-other", "work:2"),
        ("bot-a", "turn-stop", "work:3"),
        ("soul", "turn-next", "work:4"),
    ];
    let provider = ScriptedModelProvider::from_replies(
        turns.map(|(_, _, place)| ScriptedReply::text(work_reply(place))),
    );
    let (rt, owner) = boot_inner(dir.path(), Arc::new(provider)).await;
    let handle = rt.handle();
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "stop-1"}))
        .expect("create bot-a");
    let (mut seen, frames) = connect_silent_body(&handle, &turns.map(|(_, _, p)| p), None).await;

    let mut actions = Vec::new();
    let mut ts = 1_700_000_500_000u64;
    for (soul, turn, place) in &turns[..3] {
        ts += 1_000;
        start_turn(&handle, soul, turn, "do the work", ts).await;
        let id = wait_for_outcomes(dir.path(), &handle, soul, place, &[]).await;
        assert_eq!(
            next_request(&mut seen).await,
            Some((Waist2Method::ActionExecute, id.as_str().to_owned()))
        );
        actions.push(id);
    }

    let started = Instant::now();
    owner
        .turn_cancel_by_id("soul", "turn-stop")
        .await
        .expect("stop");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "Stop waited for the body: {:?}",
        started.elapsed()
    );
    assert_eq!(
        next_request(&mut seen).await,
        Some((Waist2Method::ActionCancel, actions[0].as_str().to_owned()))
    );

    // The body reports the stopped action as done afterwards: the settled result stays.
    BodyControl::send_receipt(&frames, 9_001, done(&actions[0], ts));
    ts += 1_000;
    start_turn(&handle, "soul", "turn-next", "do the work", ts).await;
    let next = wait_for_outcomes(dir.path(), &handle, "soul", "work:4", &[]).await;
    assert_eq!(
        next_request(&mut seen).await,
        Some((Waist2Method::ActionExecute, next.as_str().to_owned())),
        "only the stopped turn's action was cancelled"
    );
    wait_for_outcomes(
        dir.path(),
        &handle,
        "soul",
        "work:1",
        &[ReceiptOutcome::Failed],
    )
    .await;
    wait_for_outcomes(dir.path(), &handle, "soul", "work:2", &[]).await;
    wait_for_outcomes(dir.path(), &handle, "bot-a", "work:3", &[]).await;
    let reasons: Vec<_> = handle
        .read_events()
        .await
        .expect("events")
        .into_iter()
        .filter_map(|e| match e.detail {
            Some(EventDetail::Receipt {
                action_id,
                termination_reason,
                ..
            }) if action_id == actions[0] => termination_reason,
            _ => None,
        })
        .collect();
    assert_eq!(reasons, [TerminationReason::CanceledByCore]);
}

/// A request that waits for approval ends with its turn: nobody can approve it afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_withdraws_an_action_that_waits_for_approval() {
    let dir = test_dir();
    let (rt, owner) = boot_live_valve(dir.path(), Arc::new(ActOnMarkerProvider)).await;
    let handle = rt.handle();
    let turn = "turn-held";
    start_turn(&handle, "soul", turn, "APPROVE_A please", 1_700_000_300_000).await;
    let waiting = async || {
        handle
            .live_pending_approval_ids()
            .await
            .expect("approval manager")
            .len()
    };
    for _ in 0..200 {
        if waiting().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(waiting().await, 1, "the action waits for approval");
    owner.turn_cancel_by_id("soul", turn).await.expect("stop");
    assert_eq!(waiting().await, 0);
}

pub(crate) fn done(action_id: &ActionId, ts: u64) -> Receipt {
    Receipt {
        action_id: action_id.clone(),
        capability_id: CapabilityId::new(CAPABILITY),
        outcome: ReceiptOutcome::Done,
        reason_code: None,
        detail: Some("late".to_owned()),
        termination_reason: Some(TerminationReason::Normal),
        progress: None,
        delivered_units: None,
        h_act: None,
        timestamp_ms: Time::from_millis(ts),
    }
}
