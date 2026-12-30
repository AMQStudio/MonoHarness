//! Deterministic tests for inbound Waist-2 messages arriving before body registration completes
//! (AMQ-80). No sleeps, no retries: barriers force the exact race window.

use std::sync::Arc;
use std::time::Duration;

use monoharness_core::{CoreConfig, EventKind, Input, MemStore, NoopDoors};
use monoharness_gateway::{
    BodyRouter, CueRecorder, DiagnosticSink, GatewayOptions, GatewayRuntime, GatewaySeams,
    IdentityResolver, IngressQueue, PersonAccountConfig, PersonMappingConfig, VirtualClock,
    derive_guest_actor_id,
};
use monoharness_protocol::{
    ActorId, Audience, BodyDiscoverResult, BodyId, CURRENT_PROTOCOL_VERSION, OpaquePayload,
    Percept, PerceptEmitParams, PlaceId, ProtocolVersion, RpcId, Time, Waist2Headers, Waist2Method,
    Waist2Request, Waist2Response,
};
use monoharness_reason::ProviderSecrets;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use crate::fixtures::{mock_config, runtime_options};

fn make_router(persons: &[PersonMappingConfig]) -> (BodyRouter, IngressQueue, Arc<VirtualClock>) {
    let ingress = IngressQueue::new();
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(5_000_000)));
    let identity = Arc::new(
        IdentityResolver::new(Default::default(), persons, None).expect("identity resolver"),
    );
    let seams = GatewaySeams {
        identity: Some(identity),
        ..Default::default()
    };
    let router = BodyRouter::new(
        ingress.clone(),
        seams,
        DiagnosticSink::new(&secrets),
        CueRecorder::new(),
        clock.clone(),
        5_000,
        1_000,
        1_000,
        10_000,
    );
    (router, ingress, clock)
}

fn percept_line(
    rpc_id: i64,
    actor: &str,
    place: &str,
    message_id: &str,
    text: &str,
    ts_ms: u64,
) -> String {
    let payload = json!({
        "type": "text",
        "chat_kind": "dm",
        "message_id": message_id,
        "text": text,
    })
    .to_string();
    let mut percept = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new([ActorId::new(actor), ActorId::new("soul")]),
        Time::from_millis(ts_ms),
        OpaquePayload::from_bytes(payload.as_bytes()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    let req = Waist2Request::new(
        Some(RpcId::Int(rpc_id)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new(format!("idem-{message_id}")), percept),
    );
    serde_json::to_string(&req).expect("serialize percept/emit")
}

fn discover_ok_line(
    discover_id: Value,
    body_id: &str,
    place: &str,
    version: ProtocolVersion,
) -> String {
    let result = BodyDiscoverResult {
        protocol_version: version,
        body_id: BodyId::new(body_id),
        places: vec![PlaceId::new(place)],
        capabilities: vec![],
    };
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": discover_id,
        "result": result,
    }))
    .expect("serialize body/discover ok")
}

async fn read_json_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Value {
    let mut buf = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut buf))
        .await
        .expect("timed out reading NDJSON line")
        .expect("read NDJSON line");
    assert!(n > 0, "unexpected EOF waiting for NDJSON line");
    serde_json::from_str(buf.trim()).expect("parse JSON-RPC line")
}

/// (a) A guest message sent BEFORE the `body/discover` answer must receive `guest_...`, never the
/// raw account id, and must wait until registration finishes before entering Core.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_message_before_discover_guest_gets_guest_name() {
    let (router, ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let (got_discover_tx, got_discover_rx) = oneshot::channel::<Value>();
    let (send_discover_tx, send_discover_rx) = oneshot::channel::<()>();

    let body_task = tokio::spawn(async move {
        let discover_req = read_json_line(&mut body_reader).await;
        let discover_id = discover_req["id"].clone();
        got_discover_tx.send(discover_id.clone()).unwrap();

        // Send percept/emit BEFORE answering body/discover.
        let msg = percept_line(
            10,
            "tg:user:555001",
            "tg:dm:555001",
            "early-guest-1",
            "hello before discover",
            5_000_010,
        );
        body_write.write_all(msg.as_bytes()).await.unwrap();
        body_write.write_all(b"\n").await.unwrap();
        body_write.flush().await.unwrap();

        send_discover_rx.await.unwrap();

        let ok = discover_ok_line(
            discover_id,
            "body-telegram",
            "tg:system",
            CURRENT_PROTOCOL_VERSION,
        );
        body_write.write_all(ok.as_bytes()).await.unwrap();
        body_write.write_all(b"\n").await.unwrap();
        body_write.flush().await.unwrap();

        // Keep stream open until caller finishes checking ingress.
        body_write
    });

    let connect_router = router.clone();
    let connect_task = tokio::spawn(async move {
        connect_router
            .connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("telegram"))
            .await
    });

    let _discover_id = tokio::time::timeout(Duration::from_secs(5), got_discover_rx)
        .await
        .expect("discover sent")
        .expect("discover id");

    // While body/discover is unanswered, nothing from the app may enter ingress.
    tokio::task::yield_now().await;
    assert!(
        ingress.try_pop().is_none(),
        "early percept must NOT be handled before body/discover completes"
    );

    send_discover_tx.send(()).unwrap();
    let bid = tokio::time::timeout(Duration::from_secs(5), connect_task)
        .await
        .expect("connect finished")
        .expect("connect join")
        .expect("connect ok");
    assert_eq!(bid.as_str(), "body-telegram");

    let mut body_write = body_task.await.unwrap();
    let mut percept_seen = None;
    for _ in 0..8 {
        if let Ok((_, env)) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(item) = ingress.try_pop() {
                    return item;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
            && let Input::Percept(p) = env.input
        {
            percept_seen = Some(*p);
            break;
        }
    }
    let percept = percept_seen.expect("early guest percept must be handled after registration");
    let expected_guest = derive_guest_actor_id(&BodyId::new("body-telegram"), "tg:user:555001");
    assert_ne!(
        percept.actor.as_str(),
        "tg:user:555001",
        "raw account id must never be stored as actor"
    );
    assert_eq!(percept.actor, expected_guest);
    body_write.shutdown().await.ok();
}

/// (b) Owner's linked phone number sent right after `body/discover` in the same burst resolves to
/// `per_owner`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_message_after_discover_owner_linked_number_is_owner() {
    let owner_persons = vec![PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: Some("Owner".to_owned()),
        is_owner: true,
        roles: vec!["owner".to_owned()],
        limits: None,
        accounts: vec![PersonAccountConfig {
            body_id: BodyId::new("body-whatsapp"),
            account_id: "wa:user:6280000000001@s.whatsapp.net".to_owned(),
        }],
    }];
    let (router, ingress, _clock) = make_router(&owner_persons);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let connect_router = router.clone();
    let connect_task = tokio::spawn(async move {
        connect_router
            .connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("whatsapp"))
            .await
    });

    let discover_req = read_json_line(&mut body_reader).await;
    let ok = discover_ok_line(
        discover_req["id"].clone(),
        "body-whatsapp",
        "wa:system",
        CURRENT_PROTOCOL_VERSION,
    );
    let msg = percept_line(
        20,
        "wa:user:6280000000001@s.whatsapp.net",
        "wa:dm:6280000000001@s.whatsapp.net",
        "early-owner-1",
        "hi from owner",
        5_000_020,
    );
    // Single write combining discover reply + immediate percept/emit.
    let burst = format!("{ok}\n{msg}\n");
    body_write.write_all(burst.as_bytes()).await.unwrap();
    body_write.flush().await.unwrap();

    let bid = tokio::time::timeout(Duration::from_secs(5), connect_task)
        .await
        .expect("connect finished")
        .expect("connect join")
        .expect("connect ok");
    assert_eq!(bid.as_str(), "body-whatsapp");

    let percept = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((_, env)) = ingress.try_pop()
                && let Input::Percept(p) = env.input
            {
                return *p;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owner percept enqueued");
    assert_eq!(
        percept.actor.as_str(),
        "per_owner",
        "owner's linked number sent right after discover must resolve to per_owner"
    );
    body_write.shutdown().await.ok();
}

/// (c) An app bound to a second assistant (`chat-app@bot2`) sending a message BEFORE its
/// `body/discover` answer must reach `bot2`, never the main assistant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_message_for_second_assistant_reaches_second_not_main() {
    let (router, ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let connect_router = router.clone();
    let expected = BodyId::new("chat-app@bot2");
    let connect_task = tokio::spawn(async move {
        connect_router
            .connect_ndjson_stream_for_soul(
                gw_read,
                gw_write,
                Some(expected),
                None,
                Some("chat-app"),
            )
            .await
    });

    let discover_req = read_json_line(&mut body_reader).await;
    let msg = percept_line(
        30,
        "wa:user:6280000000002@s.whatsapp.net",
        "wa:dm:6280000000002@s.whatsapp.net",
        "early-bot2-1",
        "hello bot2",
        5_000_030,
    );
    let ok = discover_ok_line(
        discover_req["id"].clone(),
        "chat-app",
        "wa:system",
        CURRENT_PROTOCOL_VERSION,
    );
    // Message BEFORE discover reply.
    let burst = format!("{msg}\n{ok}\n");
    body_write.write_all(burst.as_bytes()).await.unwrap();
    body_write.flush().await.unwrap();

    let bid = tokio::time::timeout(Duration::from_secs(5), connect_task)
        .await
        .expect("connect finished")
        .expect("connect join")
        .expect("connect ok");
    assert_eq!(bid.as_str(), "chat-app@bot2");

    let (soul_id, percept) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((_, env)) = ingress.try_pop()
                && let Input::Percept(p) = env.input
            {
                return (env.soul_id, *p);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("bot2 percept enqueued");
    assert_eq!(
        soul_id.as_deref(),
        Some("bot2"),
        "early message for chat-app@bot2 must route to bot2, not main"
    );
    assert!(
        percept.audience.members.contains(&ActorId::new("bot2")),
        "audience must target bot2, got {:?}",
        percept.audience.members
    );
    assert!(
        !percept.audience.members.contains(&ActorId::new("soul")),
        "audience must not target main soul, got {:?}",
        percept.audience.members
    );
    assert_eq!(
        percept.actor,
        derive_guest_actor_id(
            &BodyId::new("chat-app@bot2"),
            "wa:user:6280000000002@s.whatsapp.net"
        )
    );
    body_write.shutdown().await.ok();
}

/// (d) Re-delivering the exact same message BEFORE `body/discover` after a restart must be
/// deduplicated by `is_in_the_log` (single event, guest actor, no raw address).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_message_handed_over_again_after_restart_is_answered_once() {
    let cfg = mock_config("test-model");
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(6_000_000)));
    let identity =
        Arc::new(IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).unwrap());
    let seams = GatewaySeams {
        identity: Some(identity),
        ..Default::default()
    };
    let rt = GatewayRuntime::start(
        cfg,
        &secrets,
        || Ok(MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        GatewayOptions {
            seams,
            ..runtime_options(&secrets, clock, None)
        },
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();
    let router = handle.router().clone();

    let send_once = |msg_before_discover: bool| {
        let router = router.clone();
        async move {
            let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
            let (gw_read, gw_write) = tokio::io::split(gw_stream);
            let (body_read, mut body_write) = tokio::io::split(body_stream);
            let mut body_reader = BufReader::new(body_read);

            let connect_task = tokio::spawn(async move {
                router
                    .connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("telegram"))
                    .await
            });
            let discover_req = read_json_line(&mut body_reader).await;
            let ok = discover_ok_line(
                discover_req["id"].clone(),
                "body-telegram",
                "tg:system",
                CURRENT_PROTOCOL_VERSION,
            );
            let msg = percept_line(
                515,
                "tg:user:555002",
                "tg:dm:555002",
                "msg-515",
                "repeat after restart",
                6_000_010,
            );
            if msg_before_discover {
                let burst = format!("{msg}\n{ok}\n");
                body_write.write_all(burst.as_bytes()).await.unwrap();
                body_write.flush().await.unwrap();
            } else {
                body_write.write_all(ok.as_bytes()).await.unwrap();
                body_write.write_all(b"\n").await.unwrap();
                body_write.flush().await.unwrap();
                let _ = connect_task.await.unwrap().unwrap();
                body_write.write_all(msg.as_bytes()).await.unwrap();
                body_write.write_all(b"\n").await.unwrap();
                body_write.flush().await.unwrap();
                // Wait for ack of message 515.
                let ack = read_json_line(&mut body_reader).await;
                assert_eq!(ack["result"]["accepted"], json!(true));
                body_write.shutdown().await.ok();
                return;
            }
            let _ = connect_task.await.unwrap().unwrap();
            let ack = read_json_line(&mut body_reader).await;
            assert_eq!(ack["result"]["accepted"], json!(true));
            body_write.shutdown().await.ok();
        }
    };

    // First delivery after normal connect.
    send_once(false).await;
    // Re-connect and send the exact same message BEFORE discover answer.
    send_once(true).await;

    let events = crate::settled_events(&handle).await;
    let matched: Vec<_> = events
        .iter()
        .filter(|e| {
            e.kind == EventKind::Percept
                && e.place.as_str() == "tg:dm:555002"
                && String::from_utf8_lossy(e.payload.as_bytes()).contains("msg-515")
        })
        .collect();
    let expected_guest = derive_guest_actor_id(&BodyId::new("body-telegram"), "tg:user:555002");
    assert_eq!(
        matched.len(),
        1,
        "re-delivered message 515 must appear once, found {:?}",
        matched
            .iter()
            .map(|e| (e.seq.as_u64(), e.actor.as_str()))
            .collect::<Vec<_>>()
    );
    assert_eq!(matched[0].actor, expected_guest);
    rt.shutdown().await;
}

/// (e) Several early messages sent before `body/discover` must keep their exact arrival order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_messages_keep_fifo_order() {
    let (router, ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let connect_router = router.clone();
    let connect_task = tokio::spawn(async move {
        connect_router
            .connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("telegram"))
            .await
    });

    let discover_req = read_json_line(&mut body_reader).await;
    let mut burst = String::new();
    for i in 1..=4 {
        burst.push_str(&percept_line(
            100 + i,
            "tg:user:555003",
            "tg:dm:555003",
            &format!("seq-{i}"),
            &format!("msg-{i}"),
            5_000_000 + i as u64,
        ));
        burst.push('\n');
    }
    burst.push_str(&discover_ok_line(
        discover_req["id"].clone(),
        "body-telegram",
        "tg:system",
        CURRENT_PROTOCOL_VERSION,
    ));
    burst.push('\n');
    body_write.write_all(burst.as_bytes()).await.unwrap();
    body_write.flush().await.unwrap();

    let _ = tokio::time::timeout(Duration::from_secs(5), connect_task)
        .await
        .expect("connect finished")
        .expect("connect join")
        .expect("connect ok");

    let mut texts = Vec::new();
    let expected_guest = derive_guest_actor_id(&BodyId::new("body-telegram"), "tg:user:555003");
    while texts.len() < 4 {
        let (_, env) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(item) = ingress.try_pop() {
                    return item;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("timed out waiting for ordered early percepts");
        if let Input::Percept(p) = env.input {
            assert_eq!(p.actor, expected_guest);
            let v: Value = serde_json::from_slice(p.payload.as_bytes()).unwrap();
            texts.push(v["text"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(texts, vec!["msg-1", "msg-2", "msg-3", "msg-4"]);
    body_write.shutdown().await.ok();
}

/// If `body/discover` fails, queued early requests must be rejected (never accepted) and never
/// enter Core so the app hands them over again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_message_rejected_when_registration_fails() {
    let (router, ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let connect_router = router.clone();
    let connect_task = tokio::spawn(async move {
        connect_router
            .connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("telegram"))
            .await
    });

    let discover_req = read_json_line(&mut body_reader).await;
    let msg = percept_line(
        77,
        "tg:user:555004",
        "tg:dm:555004",
        "fail-reg-1",
        "should not be accepted",
        5_000_077,
    );
    let bad_discover = discover_ok_line(
        discover_req["id"].clone(),
        "body-telegram",
        "tg:system",
        ProtocolVersion::new(99, 0),
    );
    let burst = format!("{msg}\n{bad_discover}\n");
    body_write.write_all(burst.as_bytes()).await.unwrap();
    body_write.flush().await.unwrap();

    let err = tokio::time::timeout(Duration::from_secs(5), connect_task)
        .await
        .expect("connect finished")
        .expect("connect join")
        .expect_err("incompatible protocol must fail registration");
    assert!(
        err.to_string().contains("99") || err.to_string().contains("version"),
        "unexpected error: {err}"
    );

    let reply = read_json_line(&mut body_reader).await;
    let parsed: Waist2Response<Value> = serde_json::from_value(reply).expect("json-rpc response");
    assert_eq!(parsed.id, Some(RpcId::Int(77)));
    assert!(
        parsed.error.is_some(),
        "early request must be rejected with error when registration fails, got {:?}",
        parsed.result
    );
    assert!(
        ingress.try_pop().is_none(),
        "early request must never reach ingress when registration fails"
    );
    body_write.shutdown().await.ok();
}

/// Requests beyond the early registration queue limit are rejected with back-pressure so the app
/// retries them, while the first 256 keep their FIFO order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_message_over_limit_rejected_not_dropped() {
    let (router, ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(256 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let connect_router = router.clone();
    let connect_task = tokio::spawn(async move {
        connect_router
            .connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("telegram"))
            .await
    });

    let discover_req = read_json_line(&mut body_reader).await;
    let discover_id = discover_req["id"].clone();

    // Send 257 requests before answering body/discover.
    let writer_task = tokio::spawn(async move {
        for i in 1..=257 {
            let line = percept_line(
                1000 + i,
                "tg:user:555005",
                "tg:dm:555005",
                &format!("lim-{i}"),
                &format!("lim-{i}"),
                5_000_000 + i as u64,
            );
            body_write.write_all(line.as_bytes()).await.unwrap();
            body_write.write_all(b"\n").await.unwrap();
        }
        body_write.flush().await.unwrap();
        body_write
    });

    // Wait for the 257th request to be rejected immediately with back-pressure.
    let reject = read_json_line(&mut body_reader).await;
    let parsed: Waist2Response<Value> = serde_json::from_value(reject).expect("reject response");
    assert_eq!(parsed.id, Some(RpcId::Int(1257)));
    assert!(
        parsed.error.is_some(),
        "overflow early request must be rejected with error, got {:?}",
        parsed.result
    );

    let mut body_write = writer_task.await.unwrap();
    let ok = discover_ok_line(
        discover_id,
        "body-telegram",
        "tg:system",
        CURRENT_PROTOCOL_VERSION,
    );
    body_write.write_all(ok.as_bytes()).await.unwrap();
    body_write.write_all(b"\n").await.unwrap();
    body_write.flush().await.unwrap();

    let _ = tokio::time::timeout(Duration::from_secs(5), connect_task)
        .await
        .expect("connect finished")
        .expect("connect join")
        .expect("connect ok");

    let mut seen = Vec::new();
    while seen.len() < 256 {
        let (_, env) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(item) = ingress.try_pop() {
                    return item;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("wait for 256 queued percepts");
        if let Input::Percept(p) = env.input {
            let v: Value = serde_json::from_slice(p.payload.as_bytes()).unwrap();
            seen.push(v["text"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(seen.first().map(String::as_str), Some("lim-1"));
    assert_eq!(seen.last().map(String::as_str), Some("lim-256"));
    body_write.shutdown().await.ok();
}

/// A duplicate connection attempt with the same `expected_body_id` must fail without disconnecting
/// the already-registered body.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_duplicate_connect_does_not_disconnect_live_body() {
    let (router, _ingress, _clock) = make_router(&[]);
    let (gw1_stream, body1_stream) = tokio::io::duplex(64 * 1024);
    let (gw1_read, gw1_write) = tokio::io::split(gw1_stream);
    let (body1_read, mut body1_write) = tokio::io::split(body1_stream);
    let mut body1_reader = BufReader::new(body1_read);

    let r1 = router.clone();
    let t1 = tokio::spawn(async move {
        r1.connect_ndjson_stream_for_soul(
            gw1_read,
            gw1_write,
            Some(BodyId::new("chat-app@bot2")),
            None,
            Some("chat-app"),
        )
        .await
    });
    let d1 = read_json_line(&mut body1_reader).await;
    let ok1 = discover_ok_line(
        d1["id"].clone(),
        "chat-app",
        "wa:system",
        CURRENT_PROTOCOL_VERSION,
    );
    body1_write.write_all(ok1.as_bytes()).await.unwrap();
    body1_write.write_all(b"\n").await.unwrap();
    body1_write.flush().await.unwrap();
    t1.await.unwrap().expect("first connect succeeds");

    // Second connection tries the same expected_body_id.
    let (gw2_stream, body2_stream) = tokio::io::duplex(64 * 1024);
    let (gw2_read, gw2_write) = tokio::io::split(gw2_stream);
    let (body2_read, mut body2_write) = tokio::io::split(body2_stream);
    let mut body2_reader = BufReader::new(body2_read);

    let r2 = router.clone();
    let t2 = tokio::spawn(async move {
        r2.connect_ndjson_stream_for_soul(
            gw2_read,
            gw2_write,
            Some(BodyId::new("chat-app@bot2")),
            None,
            Some("chat-app"),
        )
        .await
    });
    let d2 = read_json_line(&mut body2_reader).await;
    let ok2 = discover_ok_line(
        d2["id"].clone(),
        "chat-app",
        "wa:system",
        CURRENT_PROTOCOL_VERSION,
    );
    body2_write.write_all(ok2.as_bytes()).await.unwrap();
    body2_write.write_all(b"\n").await.unwrap();
    body2_write.flush().await.unwrap();
    assert!(
        t2.await.unwrap().is_err(),
        "duplicate expected_body_id must be rejected"
    );
    body2_write.shutdown().await.ok();
    tokio::task::yield_now().await;

    assert!(
        router
            .connected_bodies()
            .contains(&BodyId::new("chat-app@bot2")),
        "failed duplicate connect must NOT disconnect the live body"
    );
    body1_write.shutdown().await.ok();
}

/// AMQ-80 (10b #4): EOF immediately after the `body/discover` answer on an app with an
/// `expected_body_id` must cleanly disconnect the dead body so a subsequent connect succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eof_right_after_discover_with_expected_id_allows_reconnect() {
    let (router, ingress, _clock) = make_router(&[]);
    let expected = BodyId::new("chat-app@bot2");

    // Run several rapid iterations to hit both EOF-before-insert and EOF-after-insert timings.
    for round in 0..10 {
        let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
        let (gw_read, gw_write) = tokio::io::split(gw_stream);
        let (body_read, mut body_write) = tokio::io::split(body_stream);
        let mut body_reader = BufReader::new(body_read);

        let r1 = router.clone();
        let exp1 = expected.clone();
        let t1 = tokio::spawn(async move {
            r1.connect_ndjson_stream_for_soul(gw_read, gw_write, Some(exp1), None, Some("chat-app"))
                .await
        });

        let discover_req = read_json_line(&mut body_reader).await;
        let ok = discover_ok_line(
            discover_req["id"].clone(),
            "chat-app",
            "wa:system",
            CURRENT_PROTOCOL_VERSION,
        );
        body_write.write_all(ok.as_bytes()).await.unwrap();
        body_write.write_all(b"\n").await.unwrap();
        body_write.flush().await.unwrap();
        // Immediate EOF right after body/discover answer.
        drop(body_write);
        drop(body_reader);

        let _ = tokio::time::timeout(Duration::from_secs(5), t1)
            .await
            .expect("first connect must settle")
            .expect("connect join");

        // Wait briefly for the spawned reader task to finish disconnect cleanup.
        let cleaned = tokio::time::timeout(Duration::from_secs(2), async {
            while router.connected_bodies().contains(&expected) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            cleaned.is_ok(),
            "round {round}: dead body '{expected}' remained stuck in router after EOF right after discover"
        );
    }

    // Reconnect with the same expected_body_id must now succeed cleanly.
    let (gw2_stream, body2_stream) = tokio::io::duplex(64 * 1024);
    let (gw2_read, gw2_write) = tokio::io::split(gw2_stream);
    let (body2_read, mut body2_write) = tokio::io::split(body2_stream);
    let mut body2_reader = BufReader::new(body2_read);

    let r2 = router.clone();
    let exp2 = expected.clone();
    let t2 = tokio::spawn(async move {
        r2.connect_ndjson_stream_for_soul(gw2_read, gw2_write, Some(exp2), None, Some("chat-app"))
            .await
    });
    let d2 = read_json_line(&mut body2_reader).await;
    let ok2 = discover_ok_line(
        d2["id"].clone(),
        "chat-app",
        "wa:system",
        CURRENT_PROTOCOL_VERSION,
    );
    let msg = percept_line(
        901,
        "wa:user:6280000000088@s.whatsapp.net",
        "wa:dm:6280000000088@s.whatsapp.net",
        "after-eof-reconnect",
        "reconnected ok",
        5_000_901,
    );
    body2_write
        .write_all(format!("{ok2}\n{msg}\n").as_bytes())
        .await
        .unwrap();
    body2_write.flush().await.unwrap();

    let bid = tokio::time::timeout(Duration::from_secs(5), t2)
        .await
        .expect("reconnect timed out")
        .expect("reconnect join")
        .expect("reconnect with expected_body_id must succeed");
    assert_eq!(bid, expected);

    let soul_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((_, env)) = ingress.try_pop()
                && matches!(env.input, Input::Percept(_))
            {
                return env.soul_id;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reconnected percept enqueued");
    assert_eq!(soul_id.as_deref(), Some("bot2"));
    body2_write.shutdown().await.ok();
}

/// AMQ-80 (10b #4): EOF with a non-empty `early` queue and no `body/discover` answer must fail
/// immediately with Disconnected instead of waiting for `hook_timeout_ms`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eof_with_early_request_and_no_discover_fails_immediately() {
    let (router, _ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let r = router.clone();
    let t = tokio::spawn(async move {
        r.connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("telegram"))
            .await
    });
    let _discover_req = read_json_line(&mut body_reader).await;

    // Send an early request, then immediately close stdout without answering discover.
    let msg = percept_line(
        902,
        "tg:user:555099",
        "tg:dm:555099",
        "early-then-eof",
        "crash before discover",
        5_000_902,
    );
    body_write.write_all(msg.as_bytes()).await.unwrap();
    body_write.write_all(b"\n").await.unwrap();
    body_write.flush().await.unwrap();
    drop(body_write);
    drop(body_reader);

    // hook_timeout_ms is 5_000 ms; with pending RPCs dropped on EOF this must settle well under 1s.
    let res = tokio::time::timeout(Duration::from_millis(800), t)
        .await
        .expect("connect must fail immediately on EOF instead of waiting for discover timeout")
        .expect("connect join");
    assert!(
        res.is_err(),
        "connect must fail when body closes before discover"
    );
}

/// Round 12: a slash command arriving while the program is starting and `control_tx` is not
/// wired yet is NOT answered early and NOT dropped; it is kept in ingress as an ordinary percept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_before_control_channel_is_kept_as_ordinary_message_not_lost() {
    let (router, ingress, _clock) = make_router(&[]);
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let mut body_reader = BufReader::new(body_read);

    let r = router.clone();
    let connect_task = tokio::spawn(async move {
        r.connect_ndjson_stream_for_soul(gw_read, gw_write, None, None, Some("whatsapp"))
            .await
    });

    let discover_req = read_json_line(&mut body_reader).await;
    let discover_ok = discover_ok_line(
        discover_req["id"].clone(),
        "body-whatsapp",
        "wa:dm:628110000401@s.whatsapp.net",
        CURRENT_PROTOCOL_VERSION,
    );
    body_write.write_all(discover_ok.as_bytes()).await.unwrap();
    body_write.write_all(b"\n").await.unwrap();
    body_write.flush().await.unwrap();
    let _bid = connect_task.await.unwrap().expect("connected");

    let cmd = percept_line(
        903,
        "wa:user:628110000401@s.whatsapp.net",
        "wa:dm:628110000401@s.whatsapp.net",
        "startup-help",
        "/help",
        5_000_903,
    );
    body_write.write_all(cmd.as_bytes()).await.unwrap();
    body_write.write_all(b"\n").await.unwrap();
    body_write.flush().await.unwrap();

    let env = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if let Some((_, env)) = ingress.try_pop()
                && matches!(env.input, Input::Percept(_))
            {
                return env;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("slash command during startup must be enqueued as an ordinary percept");
    let Input::Percept(p) = &env.input else {
        unreachable!();
    };
    assert_eq!(
        p.actor,
        derive_guest_actor_id(
            &BodyId::new("body-whatsapp"),
            "wa:user:628110000401@s.whatsapp.net"
        )
    );
    let body_json: Value = serde_json::from_slice(p.payload.as_bytes()).expect("json payload");
    assert_eq!(body_json["text"], json!("/help"));

    // No action/execute reply may be emitted while control_tx is absent (keep `env` alive so its
    // ack sender does not fire the gateway-stopped response).
    let mut line = String::new();
    let unexpected =
        tokio::time::timeout(Duration::from_millis(100), body_reader.read_line(&mut line)).await;
    assert!(
        unexpected.is_err(),
        "unexpected outbound frame while control_tx is absent: {line}"
    );
    drop(env);
    body_write.shutdown().await.ok();
}
