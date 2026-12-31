use crate::fixtures::{mock_config, runtime_options, start_runtime};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use monoharness_core::{CLASS_A_CAPACITY, CoreConfig, EventKind, Input, ModelPurpose, NoopDoors};
use monoharness_gateway::{
    BodyRouter, Clock, CueRecorder, DiagnosticSink, GatewayConfig, GatewayError, GatewayRuntime,
    GatewaySeams, IngressQueue, LogLevel, VirtualClock,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityId, EventId,
    OpaquePayload, OriginActor, Percept, PlaceId, ReceiptOutcome, Taint, Time,
};
use monoharness_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider, ScriptedReply, TokenUsage,
};
use serde_json::json;
use tempfile::TempDir;

fn make_chat_percept(
    place: &str,
    actor: &str,
    members: &[&str],
    ts_ms: u64,
    text: &str,
) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new(members.iter().copied().map(ActorId::new)),
        Time::from_millis(ts_ms),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.taint = Taint::Trusted;
    p.addressees = vec![ActorId::new("soul")];
    p.length = Some(text.len() as u64);
    p
}

fn speak_reply_json(text: &str) -> String {
    json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [
            {
                "act": "think",
                "thought": format!("replying: {text}"),
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
                "importance": 0.5,
                "basis": "observed",
                "value": null,
                "cost": null,
                "domain": null
            },
            {
                "act": "act",
                "capability_id": "chat.speak",
                "places": ["tg:dm:1"],
                "people": ["per_alice"],
                "payload": text.as_bytes().to_vec(),
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
                "expected": null,
                "domain": null
            }
        ]
    })
    .to_string()
}

fn think_reply_json(thought: &str) -> String {
    json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [{
            "act": "think",
            "thought": thought,
            "motivation": 4,
            "confidence_0_20": 16,
            "used_ids": [],
            "importance": 0.5,
            "basis": "observed",
            "value": null,
            "cost": null,
            "domain": null
        }]
    })
    .to_string()
}

/// Blocking scripted provider that gates the first `block_count` calls behind a condvar,
/// tracking concurrent `in_flight` / `max_in_flight` and capturing every `ModelRequest`.
struct GatedProvider {
    gate: Arc<(Mutex<bool>, Condvar)>,
    block_first_n: usize,
    calls_started: Arc<AtomicUsize>,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
    captured: Arc<Mutex<Vec<ModelRequest>>>,
    replies: Mutex<Vec<String>>,
}

impl GatedProvider {
    fn new(block_first_n: usize, replies: Vec<String>) -> Self {
        Self {
            gate: Arc::new((Mutex::new(false), Condvar::new())),
            block_first_n,
            calls_started: Arc::new(AtomicUsize::new(0)),
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: Arc::new(AtomicUsize::new(0)),
            captured: Arc::new(Mutex::new(Vec::new())),
            replies: Mutex::new(replies),
        }
    }

    fn release_all(&self) {
        let (lock, cvar) = &*self.gate;
        *lock.lock().expect("gate lock") = true;
        cvar.notify_all();
    }
}

impl ModelProvider for GatedProvider {
    fn provider_name(&self) -> &str {
        "gated-mock"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let idx = self.calls_started.fetch_add(1, Ordering::SeqCst);
        let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
        self.captured
            .lock()
            .expect("captured")
            .push(request.clone());

        if idx < self.block_first_n {
            let (lock, cvar) = &*self.gate;
            let mut released = lock.lock().expect("gate lock");
            while !*released {
                released = cvar.wait(released).expect("condvar wait");
            }
        }

        self.in_flight.fetch_sub(1, Ordering::SeqCst);

        let raw = {
            let mut q = self.replies.lock().expect("replies");
            if q.is_empty() {
                think_reply_json("default")
            } else {
                q.remove(0)
            }
        };
        let inner = ScriptedModelProvider::from_replies([ScriptedReply::RawText {
            text: raw,
            usage: TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cached_tokens: None,
                reasoning_tokens: None,
                total_tokens: 15,
            },
            latency_ms: 5,
        }]);
        inner.invoke(request)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn burst_on_same_place_records_all_percepts_and_serializes_coalesced_followup_wake() {
    let mut cfg = mock_config("gated-mock");

    cfg.runtime.model_timeout_ms = 10_000;

    let provider = Arc::new(GatedProvider::new(
        1,
        vec![
            speak_reply_json("reply-to-1"),
            speak_reply_json("reply-to-burst"),
        ],
    ));

    let rt = start_runtime(
        cfg,
        &ProviderSecrets::default(),
        NoopDoors,
        runtime_options(
            &ProviderSecrets::default(),
            Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            Some(provider.clone()),
        ),
    )
    .await;
    let handle = rt.handle();

    // 1. First percept triggers an immediate wake (0 ms extra delay).
    let p1 = make_chat_percept(
        "tg:dm:1",
        "per_alice",
        &["per_alice", "soul"],
        1_000_000,
        "burst-msg-1",
    );
    handle
        .submit_and_wait(Input::Percept(Box::new(p1)))
        .await
        .expect("submit p1");

    // Wait until wake #1 is actively blocked inside GatedProvider::invoke.
    for _ in 0..200 {
        if provider.in_flight.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(provider.in_flight.load(Ordering::SeqCst), 1);

    // 2. Rapidly send p2 and p3 on the same place while wake #1 is still in-flight.
    let p2 = make_chat_percept(
        "tg:dm:1",
        "per_alice",
        &["per_alice", "soul"],
        1_000_200,
        "burst-msg-2",
    );
    let p3 = make_chat_percept(
        "tg:dm:1",
        "per_alice",
        &["per_alice", "soul"],
        1_000_400,
        "burst-msg-3",
    );
    handle
        .submit_and_wait(Input::Percept(Box::new(p2)))
        .await
        .expect("submit p2");
    handle
        .submit_and_wait(Input::Percept(Box::new(p3)))
        .await
        .expect("submit p3");

    // All 3 percepts must ALREADY be recorded in order while wake #1 is still blocked!
    let events_mid = handle.read_events().await.expect("read events");
    let recorded_texts: Vec<String> = events_mid
        .iter()
        .filter(|e| e.kind == EventKind::Percept)
        .map(|e| String::from_utf8_lossy(e.payload.as_bytes()).into_owned())
        .collect();
    assert_eq!(
        recorded_texts,
        vec!["burst-msg-1", "burst-msg-2", "burst-msg-3"]
    );
    // Zero parallel wakes spawned while wake #1 is active.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(provider.calls_started.load(Ordering::SeqCst), 1);
    assert_eq!(provider.max_in_flight.load(Ordering::SeqCst), 1);

    // 3. Release wake #1 -> exactly ONE coalesced follow-up wake runs after wake #1 finishes.
    provider.release_all();
    for _ in 0..200 {
        if provider.captured.lock().expect("captured").len() >= 2
            && provider.in_flight.load(Ordering::SeqCst) == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let captured = provider.captured.lock().expect("captured").clone();
    assert_eq!(
        captured.len(),
        2,
        "expected 1 initial wake + 1 coalesced follow-up wake, got {}",
        captured.len()
    );
    assert_eq!(
        provider.max_in_flight.load(Ordering::SeqCst),
        1,
        "same place must never run parallel wakes"
    );

    let followup_text: String = captured[1]
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            MessagePart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(followup_text.contains("burst-msg-1"), "{followup_text}");
    assert!(followup_text.contains("reply-to-1"), "{followup_text}");
    assert!(followup_text.contains("burst-msg-2"), "{followup_text}");
    assert!(followup_text.contains("burst-msg-3"), "{followup_text}");

    // Level 1 multi-bubble batching: BOTH buffered bubbles must appear chronologically inside
    // `[TRIGGER]...[/TRIGGER]`, and neither may be buried inside `[RECALLED]...[/RECALLED]`.
    let trig_start = followup_text
        .find("[TRIGGER]")
        .expect("followup prompt contains [TRIGGER]");
    let trig_end = followup_text[trig_start..]
        .find("[/TRIGGER]")
        .map(|off| trig_start + off)
        .expect("followup prompt contains [/TRIGGER]");
    let trigger_block = &followup_text[trig_start..trig_end];
    let pos_2 = trigger_block
        .find("burst-msg-2")
        .expect("burst-msg-2 must be inside [TRIGGER]");
    let pos_3 = trigger_block
        .find("burst-msg-3")
        .expect("burst-msg-3 must be inside [TRIGGER]");
    assert!(
        pos_2 < pos_3,
        "batched triggers must stay chronological inside [TRIGGER]: {trigger_block}"
    );
    if let (Some(rec_start), Some(rec_end)) = (
        followup_text.find("[RECALLED]"),
        followup_text.find("[/RECALLED]"),
    ) {
        let recalled_block = &followup_text[rec_start..rec_end];
        assert!(
            !recalled_block.contains("burst-msg-2") && !recalled_block.contains("burst-msg-3"),
            "batched trigger bubbles must not be duplicated into [RECALLED]: {recalled_block}"
        );
    }

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_chat_sliding_debounce_batches_three_bubbles_into_one_wake_and_cli_fires_immediately()
 {
    use monoharness_protocol::{
        BodyDiscoverResult, BodyId, CapabilityDescriptor, CapabilityFlags, CapabilitySchemaHash,
        PerceptEmitParams, RpcId, Waist2Headers, Waist2Method, Waist2Request, Waist2Response,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut cfg = mock_config("gated-mock");

    cfg.runtime.model_timeout_ms = 10_000;
    cfg.runtime.burst_debounce_ms = 2_500;
    cfg.runtime.burst_max_wait_ms = 8_000;

    let provider = Arc::new(GatedProvider::new(
        0,
        vec![
            think_reply_json("cli-immediate"),
            think_reply_json("batched-3-bubbles"),
        ],
    ));
    let clock = Arc::new(VirtualClock::new(Time::from_millis(2_000_000)));

    let rt = start_runtime(
        cfg,
        &ProviderSecrets::default(),
        NoopDoors,
        runtime_options(
            &ProviderSecrets::default(),
            Arc::clone(&clock) as Arc<dyn Clock>,
            Some(provider.clone()),
        ),
    )
    .await;
    let handle = rt.handle();

    // 1. Local `cli:terminal` place MUST fire immediately with 0 ms debounce delay.
    let cli_p = make_chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "soul"],
        2_000_000,
        "cli-instant-ping",
    );
    tokio::time::timeout(
        Duration::from_secs(10),
        handle.submit_and_wait(Input::Percept(Box::new(cli_p))),
    )
    .await
    .expect("diagnostic timeout: debounce submit_and_wait")
    .expect("submit cli percept");
    for _ in 0..100 {
        if provider.calls_started.load(Ordering::SeqCst) >= 1
            && provider.in_flight.load(Ordering::SeqCst) == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        provider.calls_started.load(Ordering::SeqCst),
        1,
        "local cli:terminal must bypass pre-wake debounce"
    );

    // 2. Connect an external chat adapter body declaring `chat.speak` (`pin_static_core = true`).
    let (gw_stream, body_stream) = tokio::io::duplex(65_536);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let (emit_tx, mut emit_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let body_task = tokio::spawn(async move {
        let mut lines = BufReader::new(body_read).lines();
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    if let Ok(req) = serde_json::from_str::<Waist2Request<serde_json::Value>>(&line)
                        && req.method == Waist2Method::BodyDiscover
                    {
                        let res = BodyDiscoverResult {
                            body_id: BodyId::new("body-extchat"),
                            protocol_version: CURRENT_PROTOCOL_VERSION,
                            places: vec![PlaceId::new("ext:system")],
                            capabilities: vec![CapabilityDescriptor {
                                id: CapabilityId::new("chat.speak"),
                                description: "speak".to_owned(),
                                places: vec![PlaceId::new("ext:system")],
                                flags: CapabilityFlags {
                                    communicative: true,
                                    identity_changing: false,
                                    irreversible: false,
                                    pin_static_core: true,
                                    gateway_internal: false,
                                    ..CapabilityFlags::default()
                                },
                                typical_latency_ms: 50,
                                capability_schema_hash: CapabilitySchemaHash::new("h-ext"),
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
                }
                Some(mut outbound) = emit_rx.recv() => {
                    outbound.push('\n');
                    let _ = body_write.write_all(outbound.as_bytes()).await;
                    let _ = body_write.flush().await;
                }
            }
        }
    });

    handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new("body-extchat")))
        .await
        .expect("connect extchat body");

    let send_bubble = |rpc_id: i64, ts: u64, text: &str, key: &str| {
        let p = make_chat_percept("ext:dm:1", "per_owner", &["per_owner", "soul"], ts, text);
        let req = Waist2Request::new(
            Some(RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(key), p),
        );
        emit_tx
            .send(serde_json::to_string(&req).unwrap())
            .expect("send bubble");
    };

    // Emit 3 rapid bubbles spaced 1500 ms apart (within 2500 ms sliding window, below 8000 ms cap):
    //   t=0      -> deadline 2500
    //   t=1500   -> slides to 4000
    //   t=3000   -> slides to 5500
    send_bubble(10, 2_000_000, "bubble-alpha-701", "idem-b1");
    for _ in 0..100 {
        let evs = tokio::time::timeout(Duration::from_secs(10), handle.read_events())
            .await
            .expect("diagnostic timeout: debounce read_events")
            .unwrap();
        if evs
            .iter()
            .any(|e| e.payload.as_bytes() == b"bubble-alpha-701")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    clock.advance_by(1_500);
    send_bubble(11, 2_001_500, "bubble-beta-702", "idem-b2");
    for _ in 0..100 {
        let evs = tokio::time::timeout(Duration::from_secs(10), handle.read_events())
            .await
            .expect("diagnostic timeout: debounce read_events")
            .unwrap();
        if evs
            .iter()
            .any(|e| e.payload.as_bytes() == b"bubble-beta-702")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    clock.advance_by(1_500);
    send_bubble(12, 2_003_000, "bubble-gamma-703", "idem-b3");
    for _ in 0..100 {
        let evs = tokio::time::timeout(Duration::from_secs(10), handle.read_events())
            .await
            .expect("diagnostic timeout: debounce read_events")
            .unwrap();
        if evs
            .iter()
            .any(|e| e.payload.as_bytes() == b"bubble-gamma-703")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Advance to t=5000 (still 500 ms before sliding deadline 5500): all 3 percepts are recorded,
    // yet NO external model call has fired yet (total calls still 1 from the CLI ping).
    clock.advance_by(2_000);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        provider.calls_started.load(Ordering::SeqCst),
        1,
        "sliding debounce must hold external chat wake until 2500 ms silence elapses"
    );

    // Advance past t=5500 -> exactly ONE batched model call fires containing all 3 bubbles in [TRIGGER].
    clock.advance_by(600);
    for _ in 0..100 {
        if provider.captured.lock().unwrap().len() >= 2
            && provider.in_flight.load(Ordering::SeqCst) == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(40)).await;

    let captured = provider.captured.lock().unwrap().clone();
    assert_eq!(
        captured.len(),
        2,
        "expected 1 CLI call + 1 batched 3-bubble call, got {}",
        captured.len()
    );
    let batched_text: String = captured[1]
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            MessagePart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let trig_start = batched_text.find("[TRIGGER]").expect("[TRIGGER]");
    let trig_end = batched_text[trig_start..]
        .find("[/TRIGGER]")
        .map(|off| trig_start + off)
        .expect("[/TRIGGER]");
    let trigger_block = &batched_text[trig_start..trig_end];
    let p1 = trigger_block
        .find("bubble-alpha-701")
        .expect("bubble 1 in [TRIGGER]");
    let p2 = trigger_block
        .find("bubble-beta-702")
        .expect("bubble 2 in [TRIGGER]");
    let p3 = trigger_block
        .find("bubble-gamma-703")
        .expect("bubble 3 in [TRIGGER]");
    assert!(
        p1 < p2 && p2 < p3,
        "all 3 bubbles must appear chronologically in [TRIGGER]: {trigger_block}"
    );

    body_task.abort();
    tokio::time::timeout(Duration::from_secs(10), rt.shutdown())
        .await
        .expect("diagnostic timeout: debounce shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn burst_across_different_places_or_audiences_does_not_coalesce() {
    let mut cfg = mock_config("gated-mock");

    cfg.runtime.model_timeout_ms = 10_000;

    let provider = Arc::new(GatedProvider::new(
        3,
        vec![
            think_reply_json("a"),
            think_reply_json("b"),
            think_reply_json("c"),
        ],
    ));

    let rt = start_runtime(
        cfg,
        &ProviderSecrets::default(),
        NoopDoors,
        runtime_options(
            &ProviderSecrets::default(),
            Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            Some(provider.clone()),
        ),
    )
    .await;
    let handle = rt.handle();

    let p_a = make_chat_percept(
        "tg:dm:1",
        "per_alice",
        &["per_alice", "soul"],
        1_000_000,
        "p_a",
    );
    let p_b = make_chat_percept("tg:dm:2", "per_bob", &["per_bob", "soul"], 1_000_010, "p_b");
    let p_c = make_chat_percept(
        "tg:dm:1",
        "per_alice",
        &["per_alice", "per_bob", "soul"],
        1_000_020,
        "p_c",
    );

    handle
        .submit_and_wait(Input::Percept(Box::new(p_a)))
        .await
        .expect("p_a");
    handle
        .submit_and_wait(Input::Percept(Box::new(p_b)))
        .await
        .expect("p_b");
    handle
        .submit_and_wait(Input::Percept(Box::new(p_c)))
        .await
        .expect("p_c");

    for _ in 0..200 {
        if provider.in_flight.load(Ordering::SeqCst) == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        provider.in_flight.load(Ordering::SeqCst),
        3,
        "distinct places and distinct audiences must run concurrently"
    );

    provider.release_all();
    for _ in 0..200 {
        if provider.in_flight.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    rt.shutdown().await;
}

#[tokio::test]
async fn receipt_submission_retries_on_backpressure_and_logs_error_on_shutdown() {
    // 1. Bounded retry succeeds when queue drains transiently.
    let queue = IngressQueue::new();
    for i in 0..CLASS_A_CAPACITY {
        let receipt = monoharness_protocol::Receipt {
            action_id: ActionId::new(format!("fill-{i}")),
            capability_id: CapabilityId::new("chat.speak"),
            outcome: ReceiptOutcome::Done,
            reason_code: None,
            detail: None,
            termination_reason: None,
            progress: Some(1.0),
            delivered_units: Some(1),
            h_act: None,
            timestamp_ms: Time::from_millis(1),
        };
        queue
            .try_submit(Input::Receipt(receipt))
            .expect("fill queue");
    }

    let q_drain = queue.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        let _ = q_drain.try_pop();
    });

    let retry_receipt = monoharness_protocol::Receipt {
        action_id: ActionId::new("retry-ok"),
        capability_id: CapabilityId::new("chat.speak"),
        outcome: ReceiptOutcome::Done,
        reason_code: None,
        detail: None,
        termination_reason: None,
        progress: Some(1.0),
        delivered_units: Some(1),
        h_act: None,
        timestamp_ms: Time::from_millis(2),
    };
    queue
        .submit_with_retry(Input::Receipt(retry_receipt), 10, Duration::from_millis(5))
        .await
        .expect("retry succeeds once queue drains");

    // 2. When runtime is shutting down (queue marked closed), BodyRouter emits LogLevel::Error.
    let closed_queue = IngressQueue::new();
    closed_queue.mark_closed();
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let clock = Arc::new(VirtualClock::new(Time::from_millis(5_000)));
    let router = BodyRouter::new(
        closed_queue.clone(),
        GatewaySeams::default(),
        diagnostics.clone(),
        CueRecorder::new(),
        clock,
        1_000,
        1_000,
        1_000,
        10_000,
    );

    let err = closed_queue
        .submit_with_retry(Input::Tick, 5, Duration::from_millis(5))
        .await
        .expect_err("closed queue fails immediately");
    assert_eq!(err, GatewayError::OwnerExited);

    let unknown_action = Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new("act-unknown-place"),
        capability_id: CapabilityId::new("chat.speak"),
        places: vec![PlaceId::new("missing:place")],
        audience: Audience::new([ActorId::new("per_alice"), ActorId::new("soul")]),
        origin_actor: OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(b"hi"),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: Time::from_millis(5_000),
    };
    router.dispatch_action_for_soul(unknown_action, None).await;

    let errors: Vec<_> = diagnostics
        .records()
        .into_iter()
        .filter(|r| r.level == LogLevel::Error && r.component == "gateway.receipt")
        .collect();
    assert!(
        !errors.is_empty(),
        "expected LogLevel::Error diagnostic on failed receipt submission, got {:?}",
        diagnostics.records()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daily_budget_persists_across_restart_including_repair_attempt_and_classify_calls() {
    let tmp = TempDir::new().expect("tempdir");
    let store_dir = tmp.path().join("store");
    let day1_ts = 100 * 86_400_000 + 10_000;

    let mut cfg = mock_config("budget-mock");

    cfg.model.daily_token_budget = Some(1_000);

    let invalid_act = json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [{
            "act": "chat.speak",
            "capability_id": "chat.speak",
            "places": ["cli:terminal"],
            "people": ["per_owner"],
            "payload": "hello",
            "motivation": 4,
            "confidence_0_20": 16,
            "used_ids": [],
            "expected": null,
            "domain": null
        }]
    })
    .to_string();
    let valid_think = think_reply_json("repaired");
    let classify_reply = json!({ "label": "Budget Test Title" }).to_string();

    let usage_15 = TokenUsage {
        input_tokens: 10,
        output_tokens: 5,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens: 15,
    };
    let usage_25 = TokenUsage {
        input_tokens: 15,
        output_tokens: 10,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens: 25,
    };
    let usage_30 = TokenUsage {
        input_tokens: 20,
        output_tokens: 10,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens: 30,
    };
    let usage_20 = TokenUsage {
        input_tokens: 12,
        output_tokens: 8,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens: 20,
    };

    // Boot #1: schema repair attempt #1 (15) + attempt #2 (25) + metered Classify titler call (30) = 70.
    {
        let provider = Arc::new(ScriptedModelProvider::from_replies([
            ScriptedReply::RawText {
                text: invalid_act,
                usage: usage_15,
                latency_ms: 1,
            },
            ScriptedReply::RawText {
                text: valid_think.clone(),
                usage: usage_25,
                latency_ms: 1,
            },
            ScriptedReply::RawText {
                text: classify_reply,
                usage: usage_30,
                latency_ms: 1,
            },
        ]));
        let clock = Arc::new(VirtualClock::new(Time::from_millis(day1_ts)));
        let rt = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            store_dir.clone(),
            CoreConfig::default(),
            NoopDoors,
            runtime_options(&ProviderSecrets::default(), clock.clone(), Some(provider)),
        )
        .await
        .expect("start boot 1");

        let handle = rt.handle();
        let p = make_chat_percept(
            "cli:terminal",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts,
            "hello",
        );
        handle
            .submit_and_wait(Input::Percept(Box::new(p)))
            .await
            .expect("turn 1");

        // Wait for both attempt #1 + repair attempt #2 to settle.
        for _ in 0..200 {
            if handle.budget().snapshot(clock.now()).0 >= 40 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(handle.budget().snapshot(clock.now()), (40, Some(1_000)));

        // Simulate out-of-band TUI titler Classify call via metered_classify_route().
        let (titler_provider, titler_model) = handle.metered_classify_route();
        let req = ModelRequest::text(
            EventId::new(0),
            ModelPurpose::Classify,
            titler_model,
            "sys",
            "title this",
        );
        titler_provider.invoke(&req).expect("classify call");
        assert_eq!(handle.budget().snapshot(clock.now()), (70, Some(1_000)));

        rt.shutdown().await;
    }

    // Boot #2 on same UTC day: tracker MUST seed at 70 (not 0!) and accumulate to 90.
    {
        let provider2 = Arc::new(ScriptedModelProvider::from_replies([
            ScriptedReply::RawText {
                text: valid_think,
                usage: usage_20,
                latency_ms: 1,
            },
        ]));
        let clock2 = Arc::new(VirtualClock::new(Time::from_millis(day1_ts + 5_000)));
        let rt2 = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            store_dir.clone(),
            CoreConfig::default(),
            NoopDoors,
            runtime_options(&ProviderSecrets::default(), clock2.clone(), Some(provider2)),
        )
        .await
        .expect("start boot 2");

        let handle2 = rt2.handle();
        assert_eq!(handle2.budget().snapshot(clock2.now()), (70, Some(1_000)));
        let rows = handle2.budget().usage_snapshot(clock2.now());
        assert_eq!(
            rows.iter().find(|r| r.purpose == "reason").map(|r| (
                r.counts.calls,
                r.counts.input_tokens + r.counts.output_tokens
            )),
            Some((2, 40)),
            "rows: {rows:?}"
        );
        assert_eq!(
            rows.iter().find(|r| r.purpose == "classify").map(|r| (
                r.counts.calls,
                r.counts.input_tokens + r.counts.output_tokens
            )),
            Some((1, 30)),
            "rows: {rows:?}"
        );

        let p2 = make_chat_percept(
            "cli:terminal",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 5_000,
            "second turn",
        );
        handle2
            .submit_and_wait(Input::Percept(Box::new(p2)))
            .await
            .expect("turn 2");
        for _ in 0..200 {
            if handle2.budget().snapshot(clock2.now()).0 >= 90 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(handle2.budget().snapshot(clock2.now()), (90, Some(1_000)));
        rt2.shutdown().await;
    }

    // Boot #3 on next UTC day: tracker MUST start fresh at 0.
    let clock3 = Arc::new(VirtualClock::new(Time::from_millis(day1_ts + 86_400_000)));
    let rt3 = GatewayRuntime::start_segmented(
        cfg,
        &ProviderSecrets::default(),
        store_dir,
        CoreConfig::default(),
        NoopDoors,
        runtime_options(
            &ProviderSecrets::default(),
            clock3.clone(),
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await
    .expect("start boot 3");
    assert_eq!(
        rt3.handle().budget().snapshot(clock3.now()),
        (0, Some(1_000))
    );
    rt3.shutdown().await;
}

#[tokio::test]
async fn soul_language_id_emits_indonesian_failure_notice_on_external_chat() {
    use monoharness_protocol::{
        ActionExecuteParams, ActionExecuteResult, BodyDiscoverResult, BodyId, CapabilityDescriptor,
        CapabilityFlags, CapabilityId, CapabilitySchemaHash, PerceptEmitParams, PlaceId, Receipt,
        ReceiptOutcome, RpcId, Waist2Headers, Waist2Method, Waist2Request, Waist2Response,
    };
    use monoharness_reason::ProviderFailureClass;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut cfg = GatewayConfig::default();
    cfg.soul.language = "id".to_owned();
    cfg.runtime.burst_debounce_ms = 0;

    let provider = Arc::new(ScriptedModelProvider::from_replies([
        ScriptedReply::failure(ProviderFailureClass::Authentication, "401 unauthorized"),
    ]));
    let clock = Arc::new(VirtualClock::new(Time::from_millis(5_000_000)));
    let rt = GatewayRuntime::start(
        cfg,
        &ProviderSecrets::default(),
        || Ok(monoharness_core::MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        runtime_options(&ProviderSecrets::default(), clock, Some(provider)),
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();

    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let spoken = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let spoken_clone = Arc::clone(&spoken);
    let (emit_tx, mut emit_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let body_task = tokio::spawn(async move {
        let mut reader = BufReader::new(body_read);
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                res = reader.read_line(&mut line) => {
                    let Ok(n) = res else { break; };
                    if n == 0 { break; }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else { continue; };
                    let Some(method) = val.get("method").and_then(|v| v.as_str()) else { continue; };
                    let rpc_id = val.get("id").and_then(|v| serde_json::from_value::<RpcId>(v.clone()).ok());
                    let reply = match method {
                        "body/discover" => Some(serde_json::to_string(&Waist2Response::ok(
                            rpc_id,
                            BodyDiscoverResult {
                                body_id: BodyId::new("body-tg"),
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                places: vec![PlaceId::new("tg:dm:10")],
                                capabilities: vec![CapabilityDescriptor {
                                    id: CapabilityId::new("chat.speak"),
                                    description: "speak".to_owned(),
                                    places: vec![],
                                    flags: CapabilityFlags {
                                        communicative: true,
                                        pin_static_core: true,
                                        ..CapabilityFlags::default()
                                    },
                                    typical_latency_ms: 10,
                                    capability_schema_hash: CapabilitySchemaHash::new("h1"),
                                    sensed_effect: None,
                                    parameters: None,
                                }],
                            },
                        )).unwrap()),
                        "action/execute" => {
                            let params: ActionExecuteParams =
                                serde_json::from_value(val["params"].clone()).unwrap();
                            spoken_clone
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(params.payload.as_bytes()).into_owned());
                            Some(serde_json::to_string(&Waist2Response::ok(
                                rpc_id,
                                ActionExecuteResult {
                                    accepted: true,
                                    receipt: Some(Receipt {
                                        action_id: params.action_id,
                                        capability_id: params.capability_id,
                                        outcome: ReceiptOutcome::Done,
                                        reason_code: None,
                                        detail: None,
                                        termination_reason: None,
                                        progress: Some(1.0),
                                        delivered_units: Some(1),
                                        h_act: None,
                                        timestamp_ms: Time::from_millis(5_000_050),
                                    }),
                                },
                            )).unwrap())
                        }
                        _ => None,
                    };
                    if let Some(mut r) = reply {
                        r.push('\n');
                        let _ = body_write.write_all(r.as_bytes()).await;
                        let _ = body_write.flush().await;
                    }
                }
                Some(mut outbound) = emit_rx.recv() => {
                    outbound.push('\n');
                    let _ = body_write.write_all(outbound.as_bytes()).await;
                    let _ = body_write.flush().await;
                }
            }
        }
    });

    handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new("body-tg")))
        .await
        .expect("connect body-tg");

    let p = make_chat_percept(
        "tg:dm:10",
        "per_owner",
        &["per_owner", "soul"],
        5_000_010,
        "halo",
    );
    let req = Waist2Request::new(
        Some(RpcId::Int(1)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("idem-id-notice"), p),
    );
    emit_tx.send(serde_json::to_string(&req).unwrap()).unwrap();

    for _ in 0..100 {
        if !spoken.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let replies = spoken.lock().unwrap().clone();
    assert!(
        replies.iter().any(|r| r.contains("gangguan sementara")),
        "expected Indonesian failure notice when [soul] language = 'id', got: {replies:?}"
    );
    body_task.abort();
    tokio::time::timeout(Duration::from_secs(10), rt.shutdown())
        .await
        .expect("diagnostic timeout: debounce shutdown");
}

#[tokio::test]
async fn bounded_cues_and_preview_channels_saturate_non_blockingly_without_deadlock() {
    use monoharness_gateway::{
        DEFAULT_BOUNDED_QUEUE_CAP, LifecycleCueEvent, LifecycleCueKind, PreviewEnd, PreviewEvent,
        PreviewHub,
    };

    let cues = CueRecorder::new();
    let mut cue_rx = cues.subscribe();
    let total = DEFAULT_BOUNDED_QUEUE_CAP + 32;
    for i in 0..total {
        cues.emit(LifecycleCueEvent {
            soul: None,
            wait_id: format!("wait-{i}"),
            kind: LifecycleCueKind::WorkingCue,
            place: None,
            elapsed_ms: i as u64,
            emitted_at_ms: Time::from_millis(i as u64),
            detail: format!("tick-{i}"),
        });
    }
    let mut drained_cues = 0_usize;
    while cue_rx.try_recv().is_ok() {
        drained_cues += 1;
    }
    assert_eq!(
        drained_cues, DEFAULT_BOUNDED_QUEUE_CAP,
        "bounded cue queue must cap buffered frames without blocking emitter"
    );
    // Slow subscriber remains subscribed after saturation and receives subsequent cues once drained.
    cues.emit(LifecycleCueEvent {
        soul: None,
        wait_id: "wait-after".to_owned(),
        kind: LifecycleCueKind::ProgressNote,
        place: None,
        elapsed_ms: 999,
        emitted_at_ms: Time::from_millis(999),
        detail: "recovered".to_owned(),
    });
    let next_cue = cue_rx
        .try_recv()
        .expect("subscriber stays alive after saturation");
    assert_eq!(next_cue.detail, "recovered");

    let hub = PreviewHub::new("cli:terminal");
    let mut sub = hub.subscribe();
    for i in 0..total {
        hub.publish(&PreviewEvent::Draft {
            request_id: 1,
            text: format!("chunk-{i}"),
        });
    }
    for _ in 0..DEFAULT_BOUNDED_QUEUE_CAP {
        let ev = tokio::time::timeout(Duration::from_millis(200), sub.recv())
            .await
            .expect("buffered preview event should be immediately ready")
            .expect("subscription must stay open after saturation");
        assert!(matches!(ev, PreviewEvent::Draft { .. }));
    }
    hub.publish(&PreviewEvent::End {
        request_id: 1,
        outcome: PreviewEnd::Completed,
    });
    let end = tokio::time::timeout(Duration::from_millis(200), sub.recv())
        .await
        .expect("post-drain preview event should arrive")
        .expect("subscription remains open");
    assert_eq!(
        end,
        PreviewEvent::End {
            request_id: 1,
            outcome: PreviewEnd::Completed
        }
    );
}

#[test]
fn gateway_sync_util_recovers_poisoned_locks_without_panicking() {
    use monoharness_gateway::{lock_unpoisoned, read_unpoisoned, write_unpoisoned};
    use std::sync::{Arc, Mutex, RwLock};

    let mutex = Arc::new(Mutex::new(vec![1_u32]));
    let mutex_c = Arc::clone(&mutex);
    let _ = std::thread::spawn(move || {
        let mut g = mutex_c.lock().unwrap();
        g.push(2);
        panic!("simulated mutex poison");
    })
    .join();
    assert!(mutex.is_poisoned());
    assert_eq!(*lock_unpoisoned(&mutex, "it.mutex"), vec![1, 2]);

    let rw = Arc::new(RwLock::new(10_u64));
    let rw_c = Arc::clone(&rw);
    let _ = std::thread::spawn(move || {
        let mut g = rw_c.write().unwrap();
        *g = 20;
        panic!("simulated rwlock poison");
    })
    .join();
    assert!(rw.is_poisoned());
    assert_eq!(*read_unpoisoned(&rw, "it.rw.read"), 20);
    *write_unpoisoned(&rw, "it.rw.write") = 30;
    assert_eq!(*read_unpoisoned(&rw, "it.rw.read2"), 30);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn daily_token_budget_tracks_whole_app_and_per_assistant_across_live_and_restart() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let day1_ts = 100 * 86_400_000 + 10_000;

    let mut cfg = mock_config("budget-multi");
    cfg.data_dir = Some(data_dir.clone());
    cfg.model.daily_token_budget = Some(1_000);

    let make_reply = |text: &str, total: u64| ScriptedReply::RawText {
        text: think_reply_json(text),
        usage: TokenUsage {
            input_tokens: total - 10,
            output_tokens: 10,
            cached_tokens: None,
            reasoning_tokens: None,
            total_tokens: total,
        },
        latency_ms: 1,
    };

    let make_owner = |handle: monoharness_gateway::GatewayHandle,
                      cfg: monoharness_gateway::GatewayConfig,
                      data_dir: &std::path::Path| {
        let log = monoharness_gateway::RunLog::new(
            Arc::clone(handle.clock()),
            handle.diagnostics().clone(),
            None,
        );
        let sup = monoharness_gateway::PluginSupervisor::new(
            handle.clone(),
            monoharness_gateway::PluginEnvContext {
                config_dir: None,
                data_dir: Some(data_dir.to_path_buf()),
                rbac_enabled: false,
                plugin_env: Default::default(),
            },
            Arc::clone(handle.clock()),
            log.clone(),
            monoharness_gateway::RestartPolicy::default(),
            vec![],
        );
        monoharness_gateway::GatewayOwner::new(monoharness_gateway::OwnerParams {
            handle,
            supervisor: sup,
            runlog: log,
            mode: monoharness_gateway::OwnerMode::Serve,
            config: cfg,
            config_path: data_dir.join("monoharness.toml"),
            secrets_path: data_dir.join("secrets.toml"),
            data_dir: data_dir.to_path_buf(),
            owner_actor: ActorId::new("per_owner"),
        })
    };

    let make_doors = |cfg: &monoharness_gateway::GatewayConfig, now: Time| {
        let owner_actor = ActorId::new("per_owner");
        let mut snap = monoharness_gateway::build_valve_snapshot(
            cfg.policy_sections(),
            &owner_actor,
            now,
        );
        snap.known_actors.insert(ActorId::new("soul"));
        let valve_cfg = monoharness_gateway::build_valve_config(cfg.policy_sections());
        monoharness_gateway::ValveDoorController::new(
            monoharness_valve::Valve::with_default_policies(valve_cfg, snap).expect("valve"),
        )
    };

    // Boot #1: default soul uses 300, second soul ("clinic") uses 400 + 100 classify live -> app 800, soul 300, clinic 500.
    {
        let provider = Arc::new(ScriptedModelProvider::from_replies([
            make_reply("default-1", 300),
            make_reply("clinic-1", 400),
            ScriptedReply::RawText {
                text: json!({ "label": "weigh" }).to_string(),
                usage: TokenUsage {
                    input_tokens: 90,
                    output_tokens: 10,
                    cached_tokens: None,
                    reasoning_tokens: None,
                    total_tokens: 100,
                },
                latency_ms: 1,
            },
        ]));
        let clock = Arc::new(VirtualClock::new(Time::from_millis(day1_ts)));
        let rt = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            data_dir.clone(),
            CoreConfig::default(),
            make_doors(&cfg, clock.now()),
            runtime_options(&ProviderSecrets::default(), clock.clone(), Some(provider)),
        )
        .await
        .expect("start boot 1");

        let owner = make_owner(rt.handle(), cfg.clone(), &data_dir);
        owner
            .souls_create(&json!({
                "idempotency_key": "create-clinic-1",
                "soul_id": "clinic",
                "display_name": "Clinic",
                "config_patch": { "limits": { "daily_token_budget": 600 } }
            }))
            .expect("create clinic");

        // Turn on default soul (300 tokens).
        let p_default = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts,
            "hello default",
        );
        rt.handle()
            .submit_and_wait(Input::Percept(Box::new(p_default)))
            .await
            .expect("default turn");
        for _ in 0..200 {
            if owner.usage_get()["budget"]["used"].as_u64() == Some(300) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Turn on clinic soul (400 tokens).
        let mut p_clinic = make_chat_percept(
            "web:clinic",
            "per_owner",
            &["per_owner", "clinic"],
            day1_ts + 1_000,
            "hello clinic",
        );
        p_clinic.addressees = vec![ActorId::new("clinic")];
        let clinic_outcome = rt
            .handle()
            .submit_and_wait_to_soul("clinic", Input::Percept(Box::new(p_clinic)))
            .await
            .expect("clinic turn");
        for _ in 0..200 {
            if owner.usage_get()["budget"]["used"].as_u64() == Some(700) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            owner.usage_get()["budget"]["used"],
            json!(700),
            "clinic outcome={clinic_outcome:?}, clinic_events={:?}",
            rt.handle().read_events_for_soul(Some("clinic")).await
        );

        // Classify call on clinic soul (100 tokens).
        let (cls_prov, cls_model) = rt
            .handle()
            .metered_classify_route_for_soul(Some("clinic"))
            .expect("clinic classify route");
        cls_prov
            .invoke(&ModelRequest::text(
                EventId::new(0),
                ModelPurpose::Classify,
                cls_model,
                "sys",
                "weigh",
            ))
            .expect("classify call");

        for _ in 0..200 {
            if owner.usage_get()["budget"]["used"].as_u64() == Some(800) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Whole app: 300 + 400 + 100 = 800 / 1000.
        assert_eq!(owner.usage_get()["budget"]["used"], json!(800));
        assert_eq!(owner.usage_get()["budget"]["limit"], json!(1_000));
        // Default soul alone: 300 (NOT 800!), no own limit.
        let default_usage = owner.usage_get_soul(Some("soul")).expect("default usage");
        assert_eq!(default_usage["budget"]["used"], json!(300));
        assert_eq!(default_usage["budget"]["limit"], serde_json::Value::Null);
        // Clinic soul alone: 400 + 100 = 500 / 600 (83% -> >= 80%).
        let clinic_usage = owner.usage_get_soul(Some("clinic")).expect("clinic usage");
        assert_eq!(clinic_usage["budget"]["used"], json!(500));
        assert_eq!(clinic_usage["budget"]["limit"], json!(600));

        // 80% warning must fire ONCE for whole-app cap (on default soul), NOT on clinic for the app cap.
        let mut clinic_events = Vec::new();
        let mut app_warnings_on_default = 0;
        let mut own_warnings_on_clinic = 0;
        for _ in 0..200 {
            let default_events = rt
                .handle()
                .read_events_for_soul(Some("soul"))
                .await
                .expect("soul events");
            clinic_events = rt
                .handle()
                .read_events_for_soul(Some("clinic"))
                .await
                .expect("clinic events");
            app_warnings_on_default = default_events
                .iter()
                .filter(|e| String::from_utf8_lossy(e.payload.as_bytes()).contains("800/1000"))
                .count();
            own_warnings_on_clinic = clinic_events
                .iter()
                .filter(|e| String::from_utf8_lossy(e.payload.as_bytes()).contains("500/600"))
                .count();
            if app_warnings_on_default == 1 && own_warnings_on_clinic == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let app_warnings_on_clinic = clinic_events
            .iter()
            .filter(|e| String::from_utf8_lossy(e.payload.as_bytes()).contains("800/1000"))
            .count();
        assert_eq!(app_warnings_on_default, 1, "expected 1 app 80% warning on default");
        assert_eq!(own_warnings_on_clinic, 1, "expected 1 own 80% warning on clinic");
        assert_eq!(app_warnings_on_clinic, 0, "app warning must not repeat on clinic");

        rt.shutdown().await;
    }

    // Boot #2 on same UTC day: numbers must be identical after restart (no loss, no double-count).
    {
        let provider2 = Arc::new(ScriptedModelProvider::from_replies([
            make_reply("clinic-2", 120),
            make_reply("default-still-open", 10),
            make_reply("clinic-after-raise", 50),
        ]));
        let clock2 = Arc::new(VirtualClock::new(Time::from_millis(day1_ts + 10_000)));
        let rt2 = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            data_dir.clone(),
            CoreConfig::default(),
            make_doors(&cfg, clock2.now()),
            runtime_options(&ProviderSecrets::default(), clock2.clone(), Some(provider2)),
        )
        .await
        .expect("start boot 2");

        let owner2 = make_owner(rt2.handle(), cfg.clone(), &data_dir);
        assert_eq!(owner2.usage_get()["budget"]["used"], json!(800));
        assert_eq!(owner2.usage_get()["budget"]["limit"], json!(1_000));
        let default2 = owner2.usage_get_soul(Some("soul")).expect("default usage 2");
        assert_eq!(default2["budget"]["used"], json!(300));
        let clinic2 = owner2.usage_get_soul(Some("clinic")).expect("clinic usage 2");
        assert_eq!(clinic2["budget"]["used"], json!(500));
        assert_eq!(clinic2["budget"]["limit"], json!(600));

        // Clinic uses 120 -> clinic hits 620/600 (exhausted!), app hits 920/1000 (still open).
        let mut p_clinic2 = make_chat_percept(
            "web:clinic",
            "per_owner",
            &["per_owner", "clinic"],
            day1_ts + 11_000,
            "another clinic turn",
        );
        p_clinic2.addressees = vec![ActorId::new("clinic")];
        rt2.handle()
            .submit_and_wait_to_soul("clinic", Input::Percept(Box::new(p_clinic2)))
            .await
            .expect("clinic turn 2");
        for _ in 0..200 {
            if owner2.usage_get()["budget"]["used"].as_u64() == Some(920) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(owner2.usage_get()["budget"]["used"], json!(920));
        assert_eq!(
            owner2.usage_get_soul(Some("clinic")).unwrap()["budget"]["used"],
            json!(620)
        );

        // Clinic is now blocked by its own 600 cap, so a further message makes NO model call.
        let mut p_clinic_blocked = make_chat_percept(
            "web:clinic",
            "per_owner",
            &["per_owner", "clinic"],
            day1_ts + 12_000,
            "blocked clinic turn",
        );
        p_clinic_blocked.addressees = vec![ActorId::new("clinic")];
        let blocked_out = rt2
            .handle()
            .submit_and_wait_to_soul("clinic", Input::Percept(Box::new(p_clinic_blocked)))
            .await
            .expect("clinic blocked turn");
        assert_eq!(blocked_out.effects_spawned, 0, "clinic must stop at 620/600");

        // Default soul is still under the whole-app 1000 cap (920/1000) and answers normally.
        let p_default2 = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 13_000,
            "default still open",
        );
        rt2.handle()
            .submit_and_wait(Input::Percept(Box::new(p_default2)))
            .await
            .expect("default turn 2");
        for _ in 0..200 {
            if owner2.usage_get()["budget"]["used"].as_u64() == Some(930) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(owner2.usage_get()["budget"]["used"], json!(930));

        // Raising clinic's own limit resumes clinic answering immediately.
        let clinic_epoch = owner2
            .souls_get(&json!({ "soul_id": "clinic" }))
            .expect("get clinic")["epoch"]
            .as_u64()
            .expect("epoch");
        owner2
            .souls_update(&json!({
                "soul_id": "clinic",
                "expected_epoch": clinic_epoch,
                "config_patch": { "limits": { "daily_token_budget": 1_000 } }
            }))
            .await
            .expect("raise clinic limit");
        let mut p_clinic_resumed = make_chat_percept(
            "web:clinic",
            "per_owner",
            &["per_owner", "clinic"],
            day1_ts + 14_000,
            "resumed clinic turn",
        );
        p_clinic_resumed.addressees = vec![ActorId::new("clinic")];
        rt2.handle()
            .submit_and_wait_to_soul("clinic", Input::Percept(Box::new(p_clinic_resumed)))
            .await
            .expect("clinic resumed turn");
        for _ in 0..200 {
            if owner2.usage_get()["budget"]["used"].as_u64() == Some(980) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(owner2.usage_get()["budget"]["used"], json!(980));
        assert_eq!(
            owner2.usage_get_soul(Some("clinic")).unwrap()["budget"]["used"],
            json!(670)
        );
        rt2.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn main_assistant_own_daily_token_budget_holds_live_and_after_restart() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    std::fs::write(
        data_dir.join("monoharness.toml"),
        "version = 1\n[valve]\nanswer_everyone = true\n",
    )
    .expect("write config");
    let day1_ts = 100 * 86_400_000 + 20_000;

    // No whole-app daily_token_budget: only the main assistant's own limit applies.
    let mut cfg = mock_config("budget-main-own");
    cfg.data_dir = Some(data_dir.clone());
    cfg.model.daily_token_budget = None;
    cfg.valve.answer_everyone = true;

    let make_reply = |text: &str, total: u64| ScriptedReply::RawText {
        text: think_reply_json(text),
        usage: TokenUsage {
            input_tokens: total - 10,
            output_tokens: 10,
            cached_tokens: None,
            reasoning_tokens: None,
            total_tokens: total,
        },
        latency_ms: 1,
    };

    let make_owner = |handle: monoharness_gateway::GatewayHandle,
                      cfg: monoharness_gateway::GatewayConfig,
                      data_dir: &std::path::Path| {
        let log = monoharness_gateway::RunLog::new(
            Arc::clone(handle.clock()),
            handle.diagnostics().clone(),
            None,
        );
        let sup = monoharness_gateway::PluginSupervisor::new(
            handle.clone(),
            monoharness_gateway::PluginEnvContext {
                config_dir: None,
                data_dir: Some(data_dir.to_path_buf()),
                rbac_enabled: false,
                plugin_env: Default::default(),
            },
            Arc::clone(handle.clock()),
            log.clone(),
            monoharness_gateway::RestartPolicy::default(),
            vec![],
        );
        monoharness_gateway::GatewayOwner::new(monoharness_gateway::OwnerParams {
            handle,
            supervisor: sup,
            runlog: log,
            mode: monoharness_gateway::OwnerMode::Serve,
            config: cfg,
            config_path: data_dir.join("monoharness.toml"),
            secrets_path: data_dir.join("secrets.toml"),
            data_dir: data_dir.to_path_buf(),
            owner_actor: ActorId::new("per_owner"),
        })
    };

    let make_doors = |cfg: &monoharness_gateway::GatewayConfig, now: Time| {
        let owner_actor = ActorId::new("per_owner");
        let mut snap = monoharness_gateway::build_valve_snapshot(
            cfg.policy_sections(),
            &owner_actor,
            now,
        );
        snap.known_actors.insert(ActorId::new("soul"));
        let valve_cfg = monoharness_gateway::build_valve_config(cfg.policy_sections());
        monoharness_gateway::ValveDoorController::new(
            monoharness_valve::Valve::with_default_policies(valve_cfg, snap).expect("valve"),
        )
    };

    // Boot #1: set main assistant ("soul") own limit = 200 live (no general limit).
    {
        let provider = Arc::new(ScriptedModelProvider::from_replies([
            make_reply("main-1", 250),
            make_reply("helper-still-open", 30),
        ]));
        let clock = Arc::new(VirtualClock::new(Time::from_millis(day1_ts)));
        let rt = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            data_dir.clone(),
            CoreConfig::default(),
            make_doors(&cfg, clock.now()),
            runtime_options(&ProviderSecrets::default(), clock.clone(), Some(provider)),
        )
        .await
        .expect("start boot 1");

        let owner = make_owner(rt.handle(), cfg.clone(), &data_dir);
        owner
            .souls_create(&json!({
                "idempotency_key": "create-helper-1",
                "soul_id": "helper",
                "display_name": "Helper"
            }))
            .expect("create helper");
        let main_epoch = owner
            .souls_get(&json!({ "soul_id": "soul" }))
            .expect("get soul")["epoch"]
            .as_u64()
            .expect("soul epoch");
        owner
            .souls_update(&json!({
                "soul_id": "soul",
                "expected_epoch": main_epoch,
                "config_patch": {
                    "limits": { "daily_token_budget": 200 },
                    "rbac": {
                        "fallback_role": "guest",
                        "roles": { "guest": { "base": "guest", "allow": [], "deny": ["tool.shell"] } }
                    }
                }
            }))
            .await
            .expect("set main own budget and rbac");

        // Main soul uses 250 -> 250/200 exhausted.
        let p_main = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts,
            "hello main",
        );
        rt.handle()
            .submit_and_wait(Input::Percept(Box::new(p_main)))
            .await
            .expect("main turn 1");
        let mut notice_seen = false;
        for _ in 0..200 {
            let usage = owner.usage_get_soul(Some("soul")).expect("soul usage");
            let events = rt
                .handle()
                .read_events_for_soul(Some("soul"))
                .await
                .unwrap_or_default();
            notice_seen = events
                .iter()
                .any(|e| String::from_utf8_lossy(e.payload.as_bytes()).contains("250/200"));
            if usage["budget"]["used"].as_u64() == Some(250) && notice_seen {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(notice_seen, "main exhausted notice 250/200 must be emitted");

        // Main soul MUST stop now (Valve enforces its own daily_token_budget).
        let p_main_blocked = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 1_000,
            "should be blocked live",
        );
        let blocked = rt
            .handle()
            .submit_and_wait(Input::Percept(Box::new(p_main_blocked)))
            .await
            .expect("main blocked turn");
        assert_eq!(
            blocked.effects_spawned, 0,
            "main assistant must stop at 250/200 live"
        );

        // Additional assistant with no limit keeps answering.
        let mut p_helper = make_chat_percept(
            "web:helper",
            "per_owner",
            &["per_owner", "helper"],
            day1_ts + 2_000,
            "helper still open",
        );
        p_helper.addressees = vec![ActorId::new("helper")];
        rt.handle()
            .submit_and_wait_to_soul("helper", Input::Percept(Box::new(p_helper)))
            .await
            .expect("helper turn");
        for _ in 0..200 {
            if owner.usage_get_soul(Some("helper")).unwrap()["budget"]["used"].as_u64() == Some(30)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            owner.usage_get_soul(Some("helper")).unwrap()["budget"]["used"],
            json!(30)
        );
        rt.shutdown().await;
    }

    // Boot #2: restart without calling souls_update. Main soul's own 200 cap MUST still hold.
    {
        let provider2 = Arc::new(ScriptedModelProvider::from_replies([
            make_reply("main-after-raise", 40),
            make_reply("helper-after-restart", 20),
            make_reply("main-after-app-raise", 15),
        ]));
        let clock2 = Arc::new(VirtualClock::new(Time::from_millis(day1_ts + 10_000)));
        let rt2 = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            data_dir.clone(),
            CoreConfig::default(),
            make_doors(&cfg, clock2.now()),
            runtime_options(&ProviderSecrets::default(), clock2.clone(), Some(provider2)),
        )
        .await
        .expect("start boot 2");

        let owner2 = make_owner(rt2.handle(), cfg.clone(), &data_dir);
        let p_main_blocked2 = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 11_000,
            "should still be blocked after restart",
        );
        let blocked2 = rt2
            .handle()
            .submit_and_wait(Input::Percept(Box::new(p_main_blocked2)))
            .await
            .expect("main blocked after restart");
        assert_eq!(
            blocked2.effects_spawned, 0,
            "main assistant must stay blocked at 250/200 after restart"
        );

        // Raising main's own limit unblocks main immediately.
        let main_epoch2 = owner2
            .souls_get(&json!({ "soul_id": "soul" }))
            .expect("get soul 2")["epoch"]
            .as_u64()
            .expect("soul epoch 2");
        owner2
            .souls_update(&json!({
                "soul_id": "soul",
                "expected_epoch": main_epoch2,
                "config_patch": { "limits": { "daily_token_budget": 1_000 } }
            }))
            .await
            .expect("raise main limit");

        let p_main_resumed = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 12_000,
            "main resumed after raise",
        );
        rt2.handle()
            .submit_and_wait(Input::Percept(Box::new(p_main_resumed)))
            .await
            .expect("main resumed");
        for _ in 0..200 {
            if owner2.usage_get_soul(Some("soul")).unwrap()["budget"]["used"].as_u64() == Some(290)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            owner2.usage_get_soul(Some("soul")).unwrap()["budget"]["used"],
            json!(290)
        );

        // Helper still answers.
        let mut p_helper2 = make_chat_percept(
            "web:helper",
            "per_owner",
            &["per_owner", "helper"],
            day1_ts + 13_000,
            "helper after restart",
        );
        p_helper2.addressees = vec![ActorId::new("helper")];
        rt2.handle()
            .submit_and_wait_to_soul("helper", Input::Percept(Box::new(p_helper2)))
            .await
            .expect("helper turn 2");
        for _ in 0..200 {
            if owner2.usage_get_soul(Some("helper")).unwrap()["budget"]["used"].as_u64() == Some(50)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            owner2.usage_get_soul(Some("helper")).unwrap()["budget"]["used"],
            json!(50)
        );

        // General limit tightened below total (290 + 50 = 340) blocks main even though own limit is 1000.
        owner2
            .config_apply(&json!({ "model": { "daily_token_budget": 300 } }))
            .await
            .expect("tighten general limit");
        let p_blocked_general = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 14_000,
            "blocked by general limit",
        );
        let blocked_gen = rt2
            .handle()
            .submit_and_wait(Input::Percept(Box::new(p_blocked_general)))
            .await
            .expect("blocked by general");
        assert_eq!(
            blocked_gen.effects_spawned, 0,
            "general limit 300 must block main even when own limit is 1000"
        );

        // Raising general limit resumes main.
        owner2
            .config_apply(&json!({ "model": { "daily_token_budget": 2_000 } }))
            .await
            .expect("raise general limit");
        let p_resumed_general = make_chat_percept(
            "web:soul",
            "per_owner",
            &["per_owner", "soul"],
            day1_ts + 15_000,
            "resumed after general raise",
        );
        rt2.handle()
            .submit_and_wait(Input::Percept(Box::new(p_resumed_general)))
            .await
            .expect("resumed after general raise");
        for _ in 0..200 {
            if owner2.usage_get_soul(Some("soul")).unwrap()["budget"]["used"].as_u64() == Some(305)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            owner2.usage_get_soul(Some("soul")).unwrap()["budget"]["used"],
            json!(305)
        );
        rt2.shutdown().await;
    }
}
