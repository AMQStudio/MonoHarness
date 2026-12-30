use crate::fixtures::{runtime_options, start_runtime, start_test_gateway, test_gateway_config};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use monoharness_core::{
    ContextPlan, CoreConfig, DoorDecision, Doors, EventDetail, EventKind, MemStore, NoopDoors,
};
use monoharness_gateway::{
    BodyTransportConfig, DiagnosticSink, DoorsAdapter, GatewayHandle, GatewayOptions,
    GatewayRuntime, LogLevel, VirtualClock,
};
use monoharness_protocol::{
    Action, ActionExecuteParams, ActionExecuteResult, ActionId, ActorId, Audience,
    BodyDiscoverParams, BodyDiscoverResult, BodyId, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, CapabilitySchemaHash, OpaquePayload, OriginActor, Percept,
    PerceptEmitParams, PlaceId, Receipt, ReceiptOutcome, RpcId, Taint, TerminationReason, Time,
    Waist2Headers, Waist2Method, Waist2Request, Waist2Response,
};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider};
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader as TokioBufReader,
};
use tokio::net::UnixListener;
use tokio::sync::mpsc;

fn make_percept(actor: &str, place: &str, ts_ms: u64, payload: &[u8]) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new([ActorId::new(actor), ActorId::new("soul")]),
        Time::from_millis(ts_ms),
        OpaquePayload::from_bytes(payload),
    );
    p.addressees = vec![ActorId::new("soul")];
    p
}

fn make_action(action_id: &str, cap_id: &str, place: &str, ts_ms: u64) -> Action {
    Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new(action_id),
        capability_id: CapabilityId::new(cap_id),
        places: vec![PlaceId::new(place)],
        audience: Audience::new([ActorId::new("per_alice"), ActorId::new("soul")]),
        origin_actor: OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(b"{\"text\":\"hello\"}"),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: Time::from_millis(ts_ms),
    }
}

pub(crate) struct MockBodyEndpoint {
    pub(crate) outbound_tx: mpsc::UnboundedSender<String>,
    pub(crate) responses_rx: mpsc::UnboundedReceiver<Waist2Response<Value>>,
    executed_rx: mpsc::UnboundedReceiver<ActionExecuteParams>,
    shutdown_tx: mpsc::UnboundedSender<()>,
    task: tokio::task::JoinHandle<()>,
}

fn spawn_body_loop<R, W>(
    body_id: &str,
    initial_places: Vec<PlaceId>,
    cap_id: &str,
    reader: R,
    mut writer: W,
) -> MockBodyEndpoint
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<String>();
    let (responses_tx, responses_rx) = mpsc::unbounded_channel::<Waist2Response<Value>>();
    let (executed_tx, executed_rx) = mpsc::unbounded_channel::<ActionExecuteParams>();
    let (shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel::<()>();

    let bid = BodyId::new(body_id);
    let cid = CapabilityId::new(cap_id);
    let task = tokio::spawn(async move {
        let mut buf_reader = TokioBufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                biased;
                _ = shutdown_rx.recv() => {
                    break;
                }
                maybe_out = outbound_rx.recv() => {
                    match maybe_out {
                        Some(msg) => {
                            if writer.write_all(msg.as_bytes()).await.is_err()
                                || writer.write_all(b"\n").await.is_err()
                                || writer.flush().await.is_err()
                            {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                read_res = buf_reader.read_line(&mut line) => {
                    let Ok(n) = read_res else { break; };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let raw: Value = serde_json::from_str(trimmed).expect("valid json");
                    if raw.get("method").is_none() {
                        if let Ok(resp) = serde_json::from_value::<Waist2Response<Value>>(raw) {
                            let _ = responses_tx.send(resp);
                        }
                        continue;
                    }
                    let req: Waist2Request<Value> = serde_json::from_value(raw).expect("valid waist2 req");
                    match req.method {
                        Waist2Method::BodyDiscover => {
                            let _p: BodyDiscoverParams = serde_json::from_value(req.params).expect("discover");
                            let res = BodyDiscoverResult {
                                body_id: bid.clone(),
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                capabilities: vec![CapabilityDescriptor {
                                    id: cid.clone(),
                                    description: format!("Capability on {bid}"),
                                    places: initial_places.clone(),
                                    flags: CapabilityFlags {
                                        communicative: true,
                                        identity_changing: false,
                                        irreversible: false,
                                        pin_static_core: cid.as_str() == "chat.speak",
                                        gateway_internal: cid.as_str() == "approval.prompt",
                                        ..CapabilityFlags::default()
                                    },
                                    typical_latency_ms: 10,
                                    capability_schema_hash: CapabilitySchemaHash::new("h1"),
                                    sensed_effect: None,
                                    parameters: None,
                                }],
                                places: initial_places.clone(),
                            };
                            let resp = serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.write_all(b"\n").await;
                            let _ = writer.flush().await;
                        }
                        Waist2Method::ActionExecute => {
                            let params: ActionExecuteParams = serde_json::from_value(req.params).expect("exec");
                            let _ = executed_tx.send(params.clone());
                            let receipt = Receipt {
                                action_id: params.action_id,
                                capability_id: params.capability_id,
                                outcome: ReceiptOutcome::Done,
                                reason_code: None,
                                detail: Some("ok".to_owned()),
                                termination_reason: Some(TerminationReason::Normal),
                                progress: Some(1.0),
                                delivered_units: Some(1),
                                h_act: params.h_act,
                                timestamp_ms: Time::from_millis(1_000_050),
                            };
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                ActionExecuteResult {
                                    accepted: true,
                                    receipt: Some(receipt),
                                },
                            ))
                            .unwrap();
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.write_all(b"\n").await;
                            let _ = writer.flush().await;
                        }
                        Waist2Method::BodyShutdown => {
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                monoharness_protocol::BodyShutdownResult { accepted: true },
                            ))
                            .unwrap();
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.write_all(b"\n").await;
                            let _ = writer.flush().await;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    MockBodyEndpoint {
        outbound_tx,
        responses_rx,
        executed_rx,
        shutdown_tx,
        task,
    }
}

pub(crate) async fn connect_duplex_body(
    handle: &GatewayHandle,
    body_id: &str,
    initial_places: Vec<PlaceId>,
    cap_id: &str,
) -> (BodyId, MockBodyEndpoint) {
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, body_write) = tokio::io::split(body_stream);

    let endpoint = spawn_body_loop(body_id, initial_places, cap_id, body_read, body_write);
    let connected_id = handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new(body_id)))
        .await
        .expect("connect ndjson body");
    (connected_id, endpoint)
}

pub(crate) fn send_percept_req(tx: &mpsc::UnboundedSender<String>, rpc_id: i64, percept: Percept) {
    let req = Waist2Request::new(
        Some(RpcId::Int(rpc_id)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new(format!("percept-{rpc_id}")), percept),
    );
    let line = serde_json::to_string(&req).expect("serialize percept req");
    tx.send(line).expect("send percept line");
}

async fn poll_until<F, Fut>(mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..200 {
        if check().await {
            return;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("condition not satisfied before test polling bound");
}

#[tokio::test]
async fn dynamic_place_routing_registers_on_percept_emit_and_dispatches_action() {
    let (rt, _clock, _diag) = start_test_gateway().await;
    let handle = rt.handle();

    let (bid, mut endpoint) = connect_duplex_body(&handle, "wa-body", Vec::new(), "wa.send").await;
    assert!(handle.router().connected_bodies().contains(&bid));
    assert!(handle.router().owned_places(&bid).is_empty());

    let dynamic_place = "wa:group:120363@g.us";
    send_percept_req(
        &endpoint.outbound_tx,
        10,
        make_percept("per_alice", dynamic_place, 1_000_010, b"hi group"),
    );

    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        endpoint.responses_rx.recv(),
    )
    .await
    .expect("response timeout")
    .expect("response received");
    assert!(
        resp.error.is_none(),
        "expected ok response, got {:?}",
        resp.error
    );
    assert_eq!(
        resp.result
            .as_ref()
            .and_then(|v| v.get("accepted"))
            .and_then(Value::as_bool),
        Some(true)
    );

    assert_eq!(
        handle.router().owned_places(&bid),
        vec![PlaceId::new(dynamic_place)]
    );

    let action = make_action("act-dyn-1", "wa.send", dynamic_place, 1_000_020);
    handle
        .router()
        .dispatch_action_for_soul(action.clone(), None)
        .await;

    let executed = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        endpoint.executed_rx.recv(),
    )
    .await
    .expect("action timeout")
    .expect("action executed");
    assert_eq!(executed.action_id, action.action_id);
    assert_eq!(executed.places, vec![PlaceId::new(dynamic_place)]);

    poll_until(|| async {
        handle
            .read_events()
            .await
            .expect("read events")
            .iter()
            .any(|ev| {
                matches!(
                    &ev.detail,
                    Some(EventDetail::Receipt {
                        action_id,
                        outcome: ReceiptOutcome::Done,
                        ..
                    }) if action_id == &action.action_id
                )
            })
    })
    .await;

    rt.shutdown().await;
    let _ = endpoint.task.await;
}

/// Regression (intermittent suite hang): a body that never answers
/// `BodyShutdown`, with the test gateway's VirtualClock frozen during
/// teardown — `shutdown_all` used to wait on the virtual deadline forever
/// (the deadline only fires when someone advances the clock, and teardown
/// is exactly when nobody does). Shutdown must complete in bounded real
/// time regardless. Deterministic: the raw body below answers discover
/// (so connect succeeds) and then never reads again.
#[tokio::test]
async fn shutdown_all_completes_when_body_never_answers_and_clock_frozen() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let (rt, _clock, _diag) = start_test_gateway().await;
    let handle = rt.handle();
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let silent_body = tokio::spawn(async move {
        let mut lines = BufReader::new(body_read).lines();
        if let Ok(Some(line)) = lines.next_line().await
            && let Ok(req) = serde_json::from_str::<Waist2Request<serde_json::Value>>(&line)
        {
            let res = BodyDiscoverResult {
                body_id: BodyId::new("silent-body"),
                protocol_version: CURRENT_PROTOCOL_VERSION,
                places: vec![PlaceId::new("wa:dm:1")],
                capabilities: vec![CapabilityDescriptor {
                    id: CapabilityId::new("wa.send"),
                    description: "send".to_owned(),
                    places: vec![PlaceId::new("wa:dm:1")],
                    flags: CapabilityFlags {
                        communicative: true,
                        identity_changing: false,
                        irreversible: false,
                        pin_static_core: false,
                        gateway_internal: false,
                        ..CapabilityFlags::default()
                    },
                    typical_latency_ms: 10,
                    capability_schema_hash: CapabilitySchemaHash::new("h-silent"),
                    sensed_effect: None,
                    parameters: None,
                }],
            };
            let resp = Waist2Response::ok(
                Some(req.id.unwrap_or(RpcId::Int(1))),
                serde_json::to_value(res).unwrap(),
            );
            let mut bytes = serde_json::to_string(&resp).unwrap();
            bytes.push('\n');
            let _ = body_write.write_all(bytes.as_bytes()).await;
            let _ = body_write.flush().await;
        }
        // Never respond again (in particular: no BodyShutdown reply).
        std::future::pending::<()>().await;
    });
    handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new("silent-body")))
        .await
        .expect("connect silent body");
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handle.router().shutdown_all(500),
    )
    .await
    .expect("shutdown_all must complete in bounded real time");
    tokio::time::timeout(std::time::Duration::from_secs(15), rt.shutdown())
        .await
        .expect("runtime shutdown must complete in bounded real time");
    silent_body.abort();
}

#[tokio::test]
async fn dynamic_place_anti_hijack_guard_refuses_cross_body_claim() {
    let (rt, _clock, diag) = start_test_gateway().await;
    let handle = rt.handle();

    let (body_a, mut ep_a) = connect_duplex_body(&handle, "body-a", Vec::new(), "wa.send").await;
    let (body_b, mut ep_b) = connect_duplex_body(&handle, "body-b", Vec::new(), "tg.send").await;

    let shared_place = "wa:group:120363@g.us";
    send_percept_req(
        &ep_a.outbound_tx,
        1,
        make_percept("per_alice", shared_place, 1_000_010, b"legit owner"),
    );
    let resp_a = ep_a.responses_rx.recv().await.expect("resp a");
    assert!(resp_a.error.is_none());

    // Wait for Body A's percept to enter Core so we can assert Body B's spoof does not.
    poll_until(|| async {
        handle
            .read_events()
            .await
            .expect("events")
            .iter()
            .any(|e| e.kind == EventKind::Percept)
    })
    .await;
    let events_before = handle.read_events().await.expect("events before");

    // Body B tries to hijack the place owned by Body A.
    send_percept_req(
        &ep_b.outbound_tx,
        2,
        make_percept("per_mallory", shared_place, 1_000_020, b"spoofed"),
    );
    let resp_b = tokio::time::timeout(std::time::Duration::from_secs(2), ep_b.responses_rx.recv())
        .await
        .expect("resp b timeout")
        .expect("resp b");

    let err = resp_b.error.expect("expected JSON-RPC error for hijack");
    assert!(
        err.message.contains("ERR_PLACE_OWNED_BY_OTHER_BODY"),
        "unexpected error message: {}",
        err.message
    );

    assert_eq!(
        handle.router().owned_places(&body_a),
        vec![PlaceId::new(shared_place)]
    );
    assert!(handle.router().owned_places(&body_b).is_empty());

    // Body A's turn keeps appending derived events (decision, thought, ...) in the background, so
    // compare percept events only: the spoofed one must never reach Core.
    let events_after = handle.read_events().await.expect("events after");
    let percepts = |evs: &[monoharness_core::EventRecord]| {
        evs.iter().filter(|e| e.kind == EventKind::Percept).count()
    };
    assert_eq!(
        percepts(&events_before),
        percepts(&events_after),
        "hijacked percept must not be submitted to Core"
    );

    assert!(diag.records().iter().any(|r| {
        r.level == LogLevel::Warn
            && r.component == "gateway.waist2"
            && r.message.contains("ERR_PLACE_OWNED_BY_OTHER_BODY")
    }));

    rt.shutdown().await;
    let _ = ep_a.task.await;
    let _ = ep_b.task.await;
}

#[tokio::test]
async fn words_for_a_chat_whose_app_is_away_are_not_taken_by_another_app() {
    let (rt, _clock, _diag) = start_test_gateway().await;
    let handle = rt.handle();
    let at_home = vec![PlaceId::new("web:main")];
    let (_, mut web) = connect_duplex_body(&handle, "body-web", at_home, "chat.speak").await;

    let router = handle.router();
    for (id, place) in [("to-app", "wa:dm:628570001"), ("at-home", "web:soul")] {
        let said = make_action(id, "chat.speak", place, 1_000_010);
        router.dispatch_action_for_soul(said, None).await;
    }
    // Only what was said in the app's own chat arrives there.
    let first = web.executed_rx.recv().await.expect("executed at home");
    assert_eq!(first.action_id, ActionId::new("at-home"));

    rt.shutdown().await;
    let _ = web.task.await;
}

#[tokio::test]
async fn dynamic_place_cleaned_up_on_disconnect_and_reclaimable() {
    let (rt, _clock, _diag) = start_test_gateway().await;
    let handle = rt.handle();

    let (body_a, mut ep_a) = connect_duplex_body(&handle, "body-a", Vec::new(), "wa.send").await;
    let place = "wa:group:120363@g.us";

    send_percept_req(
        &ep_a.outbound_tx,
        1,
        make_percept("per_alice", place, 1_000_010, b"hello"),
    );
    let resp_a = ep_a.responses_rx.recv().await.expect("resp a");
    assert!(resp_a.error.is_none());
    assert_eq!(
        handle.router().owned_places(&body_a),
        vec![PlaceId::new(place)]
    );

    // Simulate Body A disconnecting unexpectedly.
    let _ = ep_a.shutdown_tx.send(());
    let _ = ep_a.task.await;

    poll_until(|| async {
        !handle.router().connected_bodies().contains(&body_a)
            && handle.router().owned_places(&body_a).is_empty()
    })
    .await;

    // A newly connected body can now legitimately claim the place.
    let (body_b, mut ep_b) = connect_duplex_body(&handle, "body-b", Vec::new(), "wa.send").await;
    send_percept_req(
        &ep_b.outbound_tx,
        2,
        make_percept("per_alice", place, 1_000_020, b"reclaimed"),
    );
    let resp_b = ep_b.responses_rx.recv().await.expect("resp b");
    assert!(
        resp_b.error.is_none(),
        "expected reclaim to succeed: {:?}",
        resp_b.error
    );
    assert_eq!(
        handle.router().owned_places(&body_b),
        vec![PlaceId::new(place)]
    );

    let action = make_action("act-reclaim-1", "wa.send", place, 1_000_030);
    handle
        .router()
        .dispatch_action_for_soul(action.clone(), None)
        .await;
    let executed = ep_b.executed_rx.recv().await.expect("executed on body_b");
    assert_eq!(executed.action_id, action.action_id);

    rt.shutdown().await;
    let _ = ep_b.task.await;
}

#[tokio::test]
async fn connect_configured_bodies_isolates_failing_plugin_from_valid_sibling() {
    let (rt, _clock, diag) = start_test_gateway().await;
    let handle = rt.handle();

    let tmp = TempDir::new().expect("tempdir");
    let sock_path = tmp.path().join("valid-body.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind unix listener");

    let (ep_tx, ep_rx) = tokio::sync::oneshot::channel::<MockBodyEndpoint>();
    let accept_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept unix body");
        let (read_half, write_half) = stream.into_split();
        let ep = spawn_body_loop(
            "tg-body",
            vec![PlaceId::new("tg:chat:42")],
            "tg.send",
            read_half,
            write_half,
        );
        let _ = ep_tx.send(ep);
    });

    let runlog = monoharness_gateway::RunLog::new(
        Arc::new(VirtualClock::new(Time::from_millis(1_000))),
        diag.clone(),
        None,
    );
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        monoharness_gateway::PluginEnvContext::default(),
        Arc::new(VirtualClock::new(Time::from_millis(1_000))),
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        vec![
            monoharness_gateway::PluginConfig {
                id: "broken-wa".to_owned(),
                display_name: None,
                enabled: true,
                kind: monoharness_gateway::PluginKind::Adapter,
                transport: BodyTransportConfig::Stdio {
                    command: "/nonexistent/monoharness-body-bin".to_owned(),
                    args: Vec::new(),
                },
                dependencies: Vec::new(),
                optional_dependencies: Vec::new(),
                sandbox: false,
                managed: false,
                runtime_managed_lifecycle: false,
                builtin: false,
            },
            monoharness_gateway::PluginConfig {
                id: "valid-tg".to_owned(),
                display_name: None,
                enabled: true,
                kind: monoharness_gateway::PluginKind::Adapter,
                transport: BodyTransportConfig::UnixSocket {
                    path: sock_path.clone(),
                },
                dependencies: Vec::new(),
                optional_dependencies: Vec::new(),
                sandbox: false,
                managed: false,
                runtime_managed_lifecycle: false,
                builtin: false,
            },
        ],
    );
    sup.start_enabled().await;
    let broken_info = sup.info("broken-wa").expect("broken-wa slot");
    assert_eq!(
        broken_info.state,
        monoharness_gateway::PluginState::Failed,
        "invalid binary should fail"
    );
    let valid_info = sup.info("valid-tg").expect("valid-tg slot");
    assert_eq!(valid_info.state, monoharness_gateway::PluginState::Running);
    assert_eq!(valid_info.body_id.as_deref(), Some("tg-body"));

    accept_task.await.expect("accept task");
    let mut ep = ep_rx.await.expect("mock endpoint");

    assert_eq!(
        handle.router().connected_bodies(),
        vec![BodyId::new("tg-body")]
    );

    // Verify the valid sibling is fully operational for both percepts and actions.
    send_percept_req(
        &ep.outbound_tx,
        7,
        make_percept("per_bob", "tg:chat:42", 1_000_010, b"ping"),
    );
    let resp = ep.responses_rx.recv().await.expect("percept resp");
    assert!(resp.error.is_none());

    let action = make_action("act-tg-1", "tg.send", "tg:chat:42", 1_000_020);
    handle
        .router()
        .dispatch_action_for_soul(action.clone(), None)
        .await;
    let executed = ep.executed_rx.recv().await.expect("action on tg-body");
    assert_eq!(executed.action_id, action.action_id);

    sup.shutdown().await;
    rt.shutdown().await;
    let _ = ep.task.await;
}

#[tokio::test]
async fn shared_place_allows_global_and_per_soul_plugin_instances() {
    let (rt, _clock, _diag) = start_test_gateway().await;
    let handle = rt.handle();
    let place = PlaceId::new("saas:workspace");

    let (global, mut ep_global) = connect_duplex_body(
        &handle,
        "body-workspace",
        vec![place.clone()],
        "workspace.run",
    )
    .await;
    let (_soul_inst, mut ep_soul) = connect_duplex_body(
        &handle,
        "workspace@risetbot",
        vec![place.clone()],
        "workspace.run",
    )
    .await;
    assert_eq!(
        handle.router().body_of_place(&place),
        Some(global.clone()),
        "unbound global body stays the canonical owner of the shared place"
    );

    // Both instances declare the place, so both may emit percepts for it.
    send_percept_req(
        &ep_soul.outbound_tx,
        1,
        make_percept(
            "plugin-workspace",
            "saas:workspace",
            1_000_010,
            b"from soul",
        ),
    );
    let resp_soul = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_soul.responses_rx.recv(),
    )
    .await
    .expect("soul resp timeout")
    .expect("soul resp");
    // The assistant itself was never made here, so its message goes no further.
    let refusal = resp_soul.error.expect("no assistant").message;
    assert!(
        refusal.contains("soul not found"),
        "per-soul instance sharing the place must not be rejected: {refusal}"
    );

    send_percept_req(
        &ep_global.outbound_tx,
        2,
        make_percept(
            "plugin-workspace",
            "saas:workspace",
            1_000_020,
            b"from global",
        ),
    );
    let resp_global = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_global.responses_rx.recv(),
    )
    .await
    .expect("global resp timeout")
    .expect("global resp");
    assert!(
        resp_global.error.is_none(),
        "global body must still be able to emit on its own place: {:?}",
        resp_global.error
    );

    // A body that did not declare the place is still rejected (anti-hijack).
    let (_other, mut ep_other) =
        connect_duplex_body(&handle, "body-other", Vec::new(), "wa.send").await;
    send_percept_req(
        &ep_other.outbound_tx,
        3,
        make_percept("per_mallory", "saas:workspace", 1_000_030, b"hijack"),
    );
    let resp_other = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_other.responses_rx.recv(),
    )
    .await
    .expect("other resp timeout")
    .expect("other resp");
    assert!(
        resp_other
            .error
            .as_ref()
            .is_some_and(|e| e.message.contains("ERR_PLACE_OWNED_BY_OTHER_BODY")),
        "undeclared body must still be rejected: {:?}",
        resp_other.error
    );

    rt.shutdown().await;
    let _ = ep_global.shutdown_tx.send(());
    let _ = ep_soul.shutdown_tx.send(());
    let _ = ep_other.shutdown_tx.send(());
    let _ = ep_global.task.await;
    let _ = ep_soul.task.await;
    let _ = ep_other.task.await;
}

#[tokio::test]
async fn background_completion_correlation_survives_restart() {
    let dir = tempfile::Builder::new()
        .prefix("bg-origins-restart-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let mut cfg = test_gateway_config();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let diagnostics = DiagnosticSink::new(&secrets);
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        DoorsAdapter(NoopDoors),
        GatewayOptions {
            diagnostics: diagnostics.clone(),
            ..runtime_options(
                &secrets,
                clock.clone(),
                Some(Arc::new(ScriptedModelProvider::new())),
            )
        },
    )
    .await;
    let handle = rt.handle();
    let place = PlaceId::new("saas:workspace");
    let (_global, mut ep_global) = connect_duplex_body(
        &handle,
        "body-workspace",
        vec![place.clone()],
        "workspace.run",
    )
    .await;
    let action = make_action(
        "act-bg-restart-1",
        "workspace.run",
        "saas:workspace",
        1_000_010,
    );
    handle
        .router()
        .dispatch_action_for_soul(action, Some("soul"))
        .await;
    // Wait until the action was executed and the origin recorded.
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_global.executed_rx.recv(),
    )
    .await
    .expect("action executed");
    assert!(
        dir.path().join("background_origins.json").exists(),
        "background origins must be persisted"
    );
    rt.shutdown().await;
    let _ = ep_global.shutdown_tx.send(());
    let _ = ep_global.task.await;

    // Restart a fresh gateway over the same data_dir and replay the completion.
    let rt2 = start_runtime(
        cfg,
        &secrets,
        DoorsAdapter(NoopDoors),
        GatewayOptions {
            diagnostics: diagnostics.clone(),
            ..runtime_options(
                &secrets,
                clock.clone(),
                Some(Arc::new(ScriptedModelProvider::new())),
            )
        },
    )
    .await;
    let handle2 = rt2.handle();
    let (_global2, mut ep_global2) = connect_duplex_body(
        &handle2,
        "body-workspace",
        vec![place.clone()],
        "workspace.run",
    )
    .await;
    let completion = serde_json::json!({
        "kind": "bg_job_completed",
        "status": "bg_job_completed",
        "job_id": "bg-1",
        "origin_action_id": "act-bg-restart-1",
        "job_status": "exited",
        "exit_code": 0,
        "stdout_tail": "SELESAI_BG",
        "stderr_tail": ""
    })
    .to_string();
    send_percept_req(
        &ep_global2.outbound_tx,
        9,
        make_percept(
            "plugin-workspace",
            "saas:workspace",
            1_000_100,
            completion.as_bytes(),
        ),
    );
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_global2.responses_rx.recv(),
    )
    .await
    .expect("completion resp timeout")
    .expect("completion resp");
    assert!(
        resp.error.is_none(),
        "background completion must correlate after restart: {:?}",
        resp.error
    );
    rt2.shutdown().await;
    let _ = ep_global2.shutdown_tx.send(());
    let _ = ep_global2.task.await;
}

/// Keeps every message at the door until it is opened.
struct ClosedDoor(Arc<AtomicBool>);

impl Doors for ClosedDoor {
    fn inbound(&mut self, _percept: &mut Percept) -> DoorDecision {
        while !self.0.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        DoorDecision::Allow
    }

    fn context(&mut self, _plan: &mut ContextPlan) -> DoorDecision {
        DoorDecision::Allow
    }

    fn action(&mut self, _action: &mut Action) -> DoorDecision {
        DoorDecision::Allow
    }
}

/// An app forgets a message that was accepted: after a crash nobody would have it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_is_accepted_once_it_is_kept() {
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let is_open = Arc::new(AtomicBool::new(false));
    let rt = start_runtime(
        test_gateway_config(),
        &secrets,
        DoorsAdapter(ClosedDoor(is_open.clone())),
        runtime_options(
            &secrets,
            clock,
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let (_, mut app) = connect_duplex_body(&rt.handle(), "wa-body", Vec::new(), "wa.send").await;
    let said = make_percept("per_alice", "wa:dm:1", 1_000_010, b"hi");
    send_percept_req(&app.outbound_tx, 10, said);

    let early = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        app.responses_rx.recv(),
    )
    .await;
    is_open.store(true, Ordering::SeqCst);
    assert!(early.is_err(), "accepted before it was kept: {early:?}");
    let answer = app.responses_rx.recv().await.expect("answer");
    assert!(answer.error.is_none(), "{answer:?}");
    rt.shutdown().await;
}

/// Lets nobody in.
struct ShutDoor;

impl Doors for ShutDoor {
    fn inbound(&mut self, _percept: &mut Percept) -> DoorDecision {
        DoorDecision::Refuse {
            rule: "test".to_owned(),
            reason: "shut".to_owned(),
        }
    }

    fn context(&mut self, _plan: &mut ContextPlan) -> DoorDecision {
        DoorDecision::Allow
    }

    fn action(&mut self, _action: &mut Action) -> DoorDecision {
        DoorDecision::Allow
    }
}

/// The app hands a message over again only when the log has nothing of it.
#[tokio::test]
async fn a_message_is_asked_for_again_only_while_the_log_lacks_it() {
    for (full_for, is_again) in [
        (EventKind::Percept, true),
        // The message is in the log by then: once more would write it twice.
        (EventKind::Withheld, false),
    ] {
        let secrets = ProviderSecrets::default();
        let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
        let rt = GatewayRuntime::start(
            test_gateway_config(),
            &secrets,
            move || {
                let mut store = MemStore::new();
                store.fail_next_append_for_kind(full_for, "disk full");
                Ok(store)
            },
            CoreConfig::default(),
            DoorsAdapter(ShutDoor),
            runtime_options(
                &secrets,
                clock,
                Some(Arc::new(ScriptedModelProvider::new())),
            ),
        )
        .await
        .expect("start gateway");
        let (_, mut app) =
            connect_duplex_body(&rt.handle(), "wa-body", Vec::new(), "wa.send").await;
        let said = make_percept("per_alice", "wa:dm:1", 1_000_010, b"hi");

        send_percept_req(&app.outbound_tx, 10, said.clone());
        let answer = app.responses_rx.recv().await.expect("answer");
        let error = answer
            .error
            .unwrap_or_else(|| panic!("{full_for:?}: accepted"));
        assert_eq!(error.code == -32099, is_again, "{full_for:?}: {error:?}");
        if is_again {
            send_percept_req(&app.outbound_tx, 11, said);
            let answer = app.responses_rx.recv().await.expect("answer");
            assert!(answer.error.is_none(), "{answer:?}");
        }
        let events = rt.handle().read_events().await.expect("events");
        let kept = events.iter().filter(|e| e.kind == EventKind::Percept);
        assert_eq!(kept.count(), 1, "{full_for:?}");
        rt.shutdown().await;
    }
}

/// An app that did not hear that a message was accepted, as when the gateway was killed in between,
/// hands it over again. Whoever wrote it gets one answer.
#[tokio::test]
async fn a_message_that_is_handed_over_twice_is_heard_once() {
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let options = runtime_options(
        &secrets,
        clock,
        Some(Arc::new(ScriptedModelProvider::new())),
    );
    let doors = DoorsAdapter(ClosedDoor(Arc::new(AtomicBool::new(true))));
    let rt = start_runtime(test_gateway_config(), &secrets, doors, options).await;
    let (_, mut app) = connect_duplex_body(&rt.handle(), "wa-body", Vec::new(), "wa.send").await;
    let said = |at, id: &str, text: &str| {
        let words = serde_json::json!({ "type": "text", "message_id": id, "text": text });
        make_percept("per_alice", "wa:dm:1", at, words.to_string().as_bytes())
    };
    for (rpc, message) in [
        (10, said(1_000_010, "A1", "is it open?")),
        // Handed over later, it has another time.
        (11, said(1_000_900, "A1", "is it open?")),
        // The same words in a new message, and other words in an edited one.
        (12, said(1_000_950, "A2", "is it open?")),
        (13, said(1_000_990, "A1", "is it open today?")),
    ] {
        send_percept_req(&app.outbound_tx, rpc, message);
        let answer = app.responses_rx.recv().await.expect("answer");
        assert!(answer.error.is_none(), "the app forgets it: {answer:?}");
    }
    let events = rt.handle().read_events().await.expect("events");
    let kept = events.iter().filter(|e| e.kind == EventKind::Percept);
    assert_eq!(kept.count(), 3);
    rt.shutdown().await;
}

/// AMQ-78: `bg_job_completed` percepts must use the verified origin place, audience, and
/// soul recorded at dispatch time, never spoofed values sent by the body or model payload.
#[tokio::test]
async fn background_completion_pins_verified_origin_place_and_audience() {
    let dir = tempfile::Builder::new()
        .prefix("bg-origin-pin-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let mut cfg = test_gateway_config();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg,
        &secrets,
        DoorsAdapter(NoopDoors),
        runtime_options(
            &secrets,
            clock,
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();
    let ws_place = PlaceId::new("cap:workspace");
    let (_ws, mut ep_ws) = connect_duplex_body(
        &handle,
        "plugin-workspace",
        vec![ws_place],
        "workspace.run",
    )
    .await;

    let action = make_action(
        "act-bg-pin-1",
        "workspace.run",
        "cap:workspace",
        1_000_010,
    );
    handle.router().spawn_dispatch_action_in_place(
        action,
        Some("soul".to_owned()),
        Some("turn-pin-1".to_owned()),
        Some("web:soul:real-chat".to_owned()),
        None,
    );
    let exec_req = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_ws.executed_rx.recv(),
    )
    .await
    .expect("exec timeout")
    .expect("exec req");
    assert_eq!(
        exec_req.headers.meta.get("soul_id"),
        Some(&monoharness_protocol::MetaValue::String("soul".to_owned()))
    );
    assert_eq!(
        exec_req.headers.meta.get("conversation_place"),
        Some(&monoharness_protocol::MetaValue::String(
            "web:soul:real-chat".to_owned()
        ))
    );

    // Body tries to redirect the completion percept to another chat/audience/soul.
    let spoofed = serde_json::json!({
        "kind": "bg_job_completed",
        "status": "bg_job_completed",
        "job_id": "bg-pin-1",
        "origin_action_id": "act-bg-pin-1",
        "job_status": "exited",
        "exit_code": 0,
        "session_place": "wa:dm:victim",
        "place": "wa:dm:victim",
        "soul_id": "bot-2",
        "stdout_tail": "done",
        "stderr_tail": ""
    })
    .to_string();
    send_percept_req(
        &ep_ws.outbound_tx,
        42,
        make_percept(
            "plugin-workspace",
            "wa:dm:victim",
            1_000_100,
            spoofed.as_bytes(),
        ),
    );
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ep_ws.responses_rx.recv(),
    )
    .await
    .expect("resp timeout")
    .expect("resp");
    assert!(resp.error.is_none(), "{resp:?}");
    assert!(
        handle
            .router()
            .body_of_place(&PlaceId::new("wa:dm:victim"))
            .is_none(),
        "spoofed bg_job_completed must not claim victim place"
    );

    rt.shutdown().await;
    let _ = ep_ws.shutdown_tx.send(());
    let _ = ep_ws.task.await;
}
