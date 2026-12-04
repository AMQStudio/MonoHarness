use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use monoagens_core::{
    CLASS_A_CAPACITY, CoreConfig, EventKind, Input, MemStore, ModelPurpose, NoopDoors,
};
use monoagens_gateway::{
    BodyRouter, Clock, CueRecorder, DiagnosticSink, GatewayConfig, GatewayError, GatewayOptions,
    GatewayRuntime, GatewaySeams, IngressQueue, LogLevel, ModelProviderKind, VirtualClock,
};
use monoagens_protocol::{
    Action, ActionId, ActorId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityId, EventId,
    OpaquePayload, OriginActor, Percept, PlaceId, ReceiptOutcome, Taint, Time,
};
use monoagens_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest,
    ProviderSecrets, ScriptedModelProvider, ScriptedReply, TokenUsage,
};
use serde_json::json;
use tempfile::TempDir;

fn make_chat_percept(place: &str, actor: &str, members: &[&str], ts_ms: u64, text: &str) -> Percept {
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
        self.captured.lock().expect("captured").push(request.clone());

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
    let mut cfg = GatewayConfig::default();
    cfg.model.provider = ModelProviderKind::Scripted;
    cfg.model.model = "gated-mock".to_owned();
    cfg.runtime.model_timeout_ms = 10_000;

    let provider = Arc::new(GatedProvider::new(
        1,
        vec![
            speak_reply_json("reply-to-1"),
            speak_reply_json("reply-to-burst"),
        ],
    ));

    let rt = GatewayRuntime::start(
        cfg,
        &ProviderSecrets::default(),
        || Ok(MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        GatewayOptions {
            clock: Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            provider: Some(provider.clone()),
            diagnostics: DiagnosticSink::new(&ProviderSecrets::default()),
            cues: CueRecorder::new(),
            seams: GatewaySeams::default(),
        },
    )
    .await
    .expect("start gateway");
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

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn burst_across_different_places_or_audiences_does_not_coalesce() {
    let mut cfg = GatewayConfig::default();
    cfg.model.provider = ModelProviderKind::Scripted;
    cfg.model.model = "gated-mock".to_owned();
    cfg.runtime.model_timeout_ms = 10_000;

    let provider = Arc::new(GatedProvider::new(
        3,
        vec![
            think_reply_json("a"),
            think_reply_json("b"),
            think_reply_json("c"),
        ],
    ));

    let rt = GatewayRuntime::start(
        cfg,
        &ProviderSecrets::default(),
        || Ok(MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        GatewayOptions {
            clock: Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            provider: Some(provider.clone()),
            diagnostics: DiagnosticSink::new(&ProviderSecrets::default()),
            cues: CueRecorder::new(),
            seams: GatewaySeams::default(),
        },
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();

    let p_a = make_chat_percept("tg:dm:1", "per_alice", &["per_alice", "soul"], 1_000_000, "p_a");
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
        let receipt = monoagens_protocol::Receipt {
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
        queue.try_submit(Input::Receipt(receipt)).expect("fill queue");
    }

    let q_drain = queue.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        let _ = q_drain.try_pop();
    });

    let retry_receipt = monoagens_protocol::Receipt {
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
    router.dispatch_action(unknown_action).await;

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

    let mut cfg = GatewayConfig::default();
    cfg.model.provider = ModelProviderKind::Scripted;
    cfg.model.model = "budget-mock".to_owned();
    cfg.model.daily_token_budget = 1_000;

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
            GatewayOptions {
                clock: clock.clone(),
                provider: Some(provider),
                diagnostics: DiagnosticSink::new(&ProviderSecrets::default()),
                cues: CueRecorder::new(),
                seams: GatewaySeams::default(),
            },
        )
        .await
        .expect("start boot 1");

        let handle = rt.handle();
        let p = make_chat_percept("cli:terminal", "per_owner", &["per_owner", "soul"], day1_ts, "hello");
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
        assert_eq!(handle.budget().snapshot(clock.now()), (40, 1_000));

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
        assert_eq!(handle.budget().snapshot(clock.now()), (70, 1_000));

        rt.shutdown().await;
    }

    // Boot #2 on same UTC day: tracker MUST seed at 70 (not 0!) and accumulate to 90.
    {
        let provider2 = Arc::new(ScriptedModelProvider::from_replies([ScriptedReply::RawText {
            text: valid_think,
            usage: usage_20,
            latency_ms: 1,
        }]));
        let clock2 = Arc::new(VirtualClock::new(Time::from_millis(day1_ts + 5_000)));
        let rt2 = GatewayRuntime::start_segmented(
            cfg.clone(),
            &ProviderSecrets::default(),
            store_dir.clone(),
            CoreConfig::default(),
            NoopDoors,
            GatewayOptions {
                clock: clock2.clone(),
                provider: Some(provider2),
                diagnostics: DiagnosticSink::new(&ProviderSecrets::default()),
                cues: CueRecorder::new(),
                seams: GatewaySeams::default(),
            },
        )
        .await
        .expect("start boot 2");

        let handle2 = rt2.handle();
        assert_eq!(handle2.budget().snapshot(clock2.now()), (70, 1_000));
        let rows = handle2.budget().usage_snapshot(clock2.now());
        assert_eq!(
            rows.iter()
                .find(|r| r.purpose == "reason")
                .map(|r| (r.counts.calls, r.counts.input_tokens + r.counts.output_tokens)),
            Some((2, 40)),
            "rows: {rows:?}"
        );
        assert_eq!(
            rows.iter()
                .find(|r| r.purpose == "classify")
                .map(|r| (r.counts.calls, r.counts.input_tokens + r.counts.output_tokens)),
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
        assert_eq!(handle2.budget().snapshot(clock2.now()), (90, 1_000));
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
        GatewayOptions {
            clock: clock3.clone(),
            provider: Some(Arc::new(ScriptedModelProvider::new())),
            diagnostics: DiagnosticSink::new(&ProviderSecrets::default()),
            cues: CueRecorder::new(),
            seams: GatewaySeams::default(),
        },
    )
    .await
    .expect("start boot 3");
    assert_eq!(rt3.handle().budget().snapshot(clock3.now()), (0, 1_000));
    rt3.shutdown().await;
}
