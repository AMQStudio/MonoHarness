//! End-to-end tests for MN-0010 Owner Takeover: configurable timeout, explicit takeover/return,
//! generic Waist-2 owner-reply delivery, conversation snapshots, and catch-up reading.

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use monoharness_gateway::Clock;
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActorId, Audience, BodyDiscoverResult, BodyId,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, OpaquePayload, PlaceId, Receipt, ReceiptOutcome, Taint,
    TerminationReason, Time,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::common::{self, CaptureProvider, send_json};

const APP_PLACE: &str = "customchat:dm:alice";
const APP_SYSTEM_PLACE: &str = "customchat:system";

async fn connect_mock_messaging_body_for(
    env: &common::Env,
    body_id: &str,
) -> Arc<Mutex<Vec<(String, String)>>> {
    let delivered = Arc::new(Mutex::new(Vec::new()));
    let delivered_clone = Arc::clone(&delivered);
    let (body_end, gw_end) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_end);
    let discover = BodyDiscoverResult {
        body_id: BodyId::new(body_id),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: vec![CapabilityDescriptor {
            id: CapabilityId::new("chat.speak"),
            description: "Send a chat message".to_owned(),
            capability_schema_hash: CapabilitySchemaHash::new("customchat-speak-v1"),
            places: vec![PlaceId::new(APP_SYSTEM_PLACE)],
            typical_latency_ms: 10,
            flags: CapabilityFlags {
                communicative: true,
                pin_static_core: true,
                ..CapabilityFlags::default()
            },
            sensed_effect: None,
            parameters: None,
        }],
        places: vec![PlaceId::new(APP_SYSTEM_PLACE)],
    };
    let discover_for_loop = discover.clone();
    tokio::spawn(async move {
        let (r, mut w) = tokio::io::split(body_end);
        let mut lines = tokio::io::BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(req) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(rpc_id) = req.get("id").cloned() else {
                continue;
            };
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            let frame = match method {
                "body/discover" => {
                    json!({ "jsonrpc": "2.0", "id": rpc_id, "result": discover_for_loop })
                }
                "action/execute" => {
                    let exec: ActionExecuteParams = serde_json::from_value(params).unwrap();
                    let place = exec
                        .places
                        .first()
                        .map(|p| p.as_str().to_owned())
                        .unwrap_or_default();
                    let text = String::from_utf8_lossy(exec.payload.as_bytes()).into_owned();
                    delivered_clone.lock().unwrap().push((place, text));
                    let result = ActionExecuteResult {
                        accepted: true,
                        receipt: Some(Receipt {
                            action_id: exec.action_id,
                            capability_id: exec.capability_id,
                            outcome: ReceiptOutcome::Done,
                            reason_code: None,
                            detail: Some("sent".to_owned()),
                            termination_reason: Some(TerminationReason::Normal),
                            progress: None,
                            delivered_units: Some(1),
                            h_act: exec.h_act,
                            timestamp_ms: Time::from_millis(1_700_000_000_000),
                        }),
                    };
                    json!({ "jsonrpc": "2.0", "id": rpc_id, "result": result })
                }
                _ => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": {} }),
            };
            let mut raw = frame.to_string();
            raw.push('\n');
            if w.write_all(raw.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    if body_id.contains('@') {
        env.state
            .owner
            .handle()
            .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new(body_id)))
            .await
            .expect("connect per-soul body");
    } else {
        let _ = env.state.owner.register_inprocess_ndjson_body(
            gw_read,
            gw_write,
            discover,
            Some("CustomChat".to_owned()),
        );
    }
    delivered
}

async fn connect_mock_messaging_body(env: &common::Env) -> Arc<Mutex<Vec<(String, String)>>> {
    connect_mock_messaging_body_for(env, "body-customchat").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn takeover_lifecycle_owner_reply_and_catchup_work_generically() {
    let t0 = 1_700_000_000_000u64;
    let provider = Arc::new(CaptureProvider::default());
    let (env, clock) = common::boot_valve_env(t0, provider.clone(), true, false).await;
    let delivered = connect_mock_messaging_body(&env).await;

    // 1. Default timeout is 15 minutes and live-patchable via PATCH /api/config.
    let (st, cfg) = send_json(&env, "GET", "/api/config", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg["valve"]["owner_takeover_minutes"], 15);
    let (st, _) = send_json(
        &env,
        "PATCH",
        "/api/config",
        Some(json!({ "valve": { "owner_takeover_minutes": 20 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, cfg) = send_json(&env, "GET", "/api/config", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg["valve"]["owner_takeover_minutes"], 20);

    // 2. Non-app chats reject takeover mutations and report can_reply: false.
    let (st, non_app) = send_json(&env, "GET", "/api/sessions/web%3Asoul/takeover", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(non_app["can_reply"], false);
    let (st, err) = send_json(&env, "POST", "/api/sessions/web%3Asoul/takeover", None).await;
    assert_eq!(
        (st, &err["error"]),
        (StatusCode::CONFLICT, &json!("not_connected_app"))
    );

    // 3. Connected app initially held by assistant with can_reply: true (plugin-agnostic).
    let encoded = "customchat%3Adm%3Aalice";
    let (st, initial) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{encoded}/takeover"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(initial["active"], false);
    assert_eq!(initial["holder"], "assistant");
    assert_eq!(initial["duration_minutes"], 20);
    assert_eq!(initial["can_reply"], true);

    // 4. Existing /chat stays read_only on connected apps; invalid takeover duration is 400.
    let (st, err) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/chat"),
        Some(json!({ "text": "hello" })),
    )
    .await;
    assert_eq!(
        (st, &err["error"]),
        (StatusCode::CONFLICT, &json!("read_only"))
    );
    let (st, err) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({ "duration_minutes": 0 })),
    )
    .await;
    assert_eq!(
        (st, &err["error"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_duration_minutes"))
    );

    // 5. Explicit takeover activates owner control with remaining_seconds.
    let (st, active) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(active["active"], true);
    assert_eq!(active["holder"], "owner");
    assert_eq!(active["source"], "explicit");
    assert_eq!(active["duration_minutes"], 20);
    assert_eq!(active["remaining_seconds"], 1200);

    // 6. Owner reply delivers raw UTF-8 text over Waist-2 (no JSON quotes) and resets timer.
    clock.advance_by(30_000);
    let (st, reply) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/owner-reply"),
        Some(json!({ "text": "Halo Alice, saya bantu langsung ya." })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "owner-reply failed: {reply}");
    assert_eq!(reply["text"], "Halo Alice, saya bantu langsung ya.");
    assert_eq!(reply["takeover"]["active"], true);
    assert_eq!(reply["takeover"]["remaining_seconds"], 1200);
    {
        let sent = delivered.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, APP_PLACE);
        assert_eq!(sent[0].1, "Halo Alice, saya bantu langsung ya.");
    }

    // 7. Customer follow-up during takeover is recorded with owner_is_talking and NOT answered.
    clock.advance_by(10_000);
    let mut inbound = monoharness_protocol::Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new(APP_PLACE),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        clock.now(),
        OpaquePayload::from_bytes(
            br#"{"type":"text","sender_name":"Alice","text":"Oke kak, jam buka besok berapa?","message_id":"m-alice-1"}"#,
        ),
    );
    inbound.taint = Taint::Untrusted;
    let _ = env
        .state
        .owner
        .handle()
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(inbound)))
        .await
        .expect("customer percept");
    assert!(
        provider.prompts.lock().unwrap().is_empty(),
        "assistant must stay silent during explicit takeover"
    );

    // 8. Conversation list projects takeover state on connected-app rows.
    let (st, convs) = send_json(&env, "GET", "/api/conversations", None).await;
    assert_eq!(st, StatusCode::OK);
    let row = convs["other"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["place"] == APP_PLACE)
        .expect("connected app row in /api/conversations");
    assert_eq!(row["takeover"]["active"], true);
    assert_eq!(row["takeover"]["holder"], "owner");

    // 9. Return to Mono clears takeover and triggers catch-up reading with BOTH owner reply and customer message.
    clock.advance_by(5_000);
    let (st, returned) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/return"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(returned["active"], false);
    assert_eq!(returned["holder"], "assistant");
    assert_eq!(returned["catchup_triggered"], true);

    let mut caught_up = false;
    for _ in 0..40 {
        clock.advance_by(500);
        let prompts = provider.prompts.lock().unwrap().clone();
        if let Some(p) = prompts
            .iter()
            .find(|p| p.contains("Catch-up after owner takeover ended"))
        {
            assert!(
                p.contains("Halo Alice, saya bantu langsung ya."),
                "missing owner reply: {p}"
            );
            assert!(
                p.contains("Oke kak, jam buka besok berapa?"),
                "missing customer message: {p}"
            );
            caught_up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    if !caught_up {
        let prompts = provider.prompts.lock().unwrap().clone();
        let events = env
            .state
            .owner
            .handle()
            .read_events()
            .await
            .unwrap_or_default();
        panic!(
            "expected catch-up turn prompt; got {} prompts: {:?}; events: {:?}",
            prompts.len(),
            prompts,
            events
                .iter()
                .map(|e| format!(
                    "{:?}:{} {:?} {}",
                    e.kind,
                    e.place,
                    e.detail,
                    String::from_utf8_lossy(e.payload.as_bytes())
                ))
                .collect::<Vec<_>>()
        );
    }

    // 10. Messages API hides internal catch-up prompt and tags owner reply with from_me/source.
    let (st, msgs) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{encoded}/messages"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = msgs["messages"].as_array().unwrap();
    assert!(
        !items.iter().any(|m| m["text"]
            .as_str()
            .unwrap_or("")
            .contains("Catch-up after owner takeover")),
        "catch-up prompt must not appear in user-facing transcript: {items:?}"
    );
    let owner_msg = items
        .iter()
        .find(|m| m["text"] == "Halo Alice, saya bantu langsung ya.")
        .expect("owner reply in messages transcript");
    assert_eq!(owner_msg["app"]["from_me"], true);
    assert_eq!(owner_msg["app"]["source"], "webui_takeover");

    // 11. Returning again when no takeover is active does not spuriously trigger catch-up.
    let (st, ret2) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/return"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ret2["catchup_triggered"], false);

    // 12. Timer auto-expiry clears takeover and triggers catch-up for unanswered messages.
    let (st, _) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({ "duration_minutes": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let prompts_before = provider.prompts.lock().unwrap().len();
    clock.advance_by(5_000);
    let mut late_msg = monoharness_protocol::Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new(APP_PLACE),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        clock.now(),
        OpaquePayload::from_bytes(
            br#"{"type":"text","sender_name":"Alice","text":"Auto-expiry follow-up question","message_id":"m-alice-2"}"#,
        ),
    );
    late_msg.taint = Taint::Untrusted;
    let _ = env
        .state
        .owner
        .handle()
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(late_msg)))
        .await
        .expect("late percept");
    assert_eq!(provider.prompts.lock().unwrap().len(), prompts_before);
    clock.advance_by(60_000);
    let mut expired_catchup = false;
    for _ in 0..40 {
        clock.advance_by(500);
        let prompts = provider.prompts.lock().unwrap().clone();
        if prompts
            .iter()
            .skip(prompts_before)
            .any(|p| p.contains("Auto-expiry follow-up question"))
        {
            expired_catchup = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(expired_catchup, "expected auto-expiry catch-up turn");
    let (st, after_exp) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{encoded}/takeover"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_exp["active"], false);
    assert_eq!(after_exp["holder"], "assistant");

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn takeover_on_second_assistant_routes_all_handlers_and_stops_in_flight() {
    let t0 = 1_700_000_000_000u64;
    let provider = Arc::new(CaptureProvider::default());
    let (env, clock) = common::boot_valve_env(t0, provider.clone(), true, true).await;

    // Create a second assistant and connect the messaging app to it (`body-customchat@clinic`).
    let (st, created) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "soul_id": "clinic", "display_name": "Clinic" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let delivered = connect_mock_messaging_body_for(&env, "body-customchat@clinic").await;

    let encoded = "customchat%3Adm%3Aalice";
    // Seed an inbound customer message on `clinic` so the chat exists under `clinic`.
    let mut incoming = monoharness_protocol::Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new(APP_PLACE),
        Audience::new([ActorId::new("alice"), ActorId::new("clinic")]),
        clock.now(),
        OpaquePayload::from_bytes(
            br#"{"type":"text","text":"Hi clinic","message_id":"m-1"}"#.to_vec(),
        ),
    );
    incoming.taint = Taint::Untrusted;
    let _ = env
        .state
        .owner
        .handle()
        .submit_and_wait_to_soul(
            "clinic",
            monoharness_core::Input::Percept(Box::new(incoming)),
        )
        .await
        .expect("seed percept on clinic");

    // 1. GET status must find `clinic` and report `can_reply: true`.
    let (st, initial) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{encoded}/takeover"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{initial}");
    assert_eq!(initial["can_reply"], true, "must resolve clinic: {initial}");
    assert_eq!(initial["active"], false);

    // 2. Explicit takeover starts on `clinic` (not default `soul`).
    let (st, active) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{active}");
    assert_eq!(active["active"], true);
    assert_eq!(active["can_reply"], true, "{active}");

    // 3. `GET /api/sessions/{place}` must reflect the active takeover on `clinic`.
    let (st, sess) = send_json(&env, "GET", &format!("/api/sessions/{encoded}"), None).await;
    assert_eq!(st, StatusCode::OK, "{sess}");
    assert_eq!(sess["takeover"]["active"], true, "{sess}");

    // 4. Owner reply delivers through `clinic`'s app body.
    let (st, reply) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/owner-reply"),
        Some(json!({ "text": "Owner speaking from web" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(
        delivered.lock().unwrap().as_slice(),
        &[(APP_PLACE.to_owned(), "Owner speaking from web".to_owned())]
    );

    // 5. Return clears takeover on `clinic`.
    let (st, returned) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/return"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{returned}");
    assert_eq!(returned["active"], false);

    env.rt.shutdown().await;
}

/// A model provider that blocks the first call until released, letting a test take over mid-flight.
struct HoldingProvider {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    prompts: Arc<Mutex<Vec<String>>>,
    hold_next: Arc<std::sync::atomic::AtomicBool>,
    reply_text: String,
}

impl monoharness_reason::ModelProvider for HoldingProvider {
    fn provider_name(&self) -> &str {
        "holding"
    }

    fn invoke(
        &self,
        req: &monoharness_reason::ModelRequest,
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        let prompt = format!("{:?}", req.messages);
        self.prompts.lock().unwrap().push(prompt);
        if self
            .hold_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.entered.notify_waiters();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("rt");
            rt.block_on(self.release.notified());
        }
        let body = json!({
            "acts": [{
                "act": "act",
                "capability_id": "chat.speak",
                "places": [APP_PLACE],
                "people": [],
                "motivation": 4,
                "confidence_0_20": 15,
                "used_ids": [],
                "payload": self.reply_text,
            }]
        })
        .to_string();
        let parsed = monoharness_reason::parse_thought_output(&body).expect("parse acts");
        Ok(monoharness_reason::ModelCallSuccess {
            output: monoharness_reason::ModelOutput::ThoughtActs(parsed),
            raw_text: body,
            record: monoharness_reason::ModelCallRecord {
                request_id: req.request_id,
                purpose: req.purpose,
                provider: "holding".to_owned(),
                model: req.model.clone(),
                usage: Some(monoharness_reason::TokenUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cached_tokens: None,
                    reasoning_tokens: None,
                    total_tokens: 15,
                }),
                latency_ms: 1,
                outcome: monoharness_reason::CallOutcome::Success,
                strict_schema: true,
            },
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelled_in_flight_reply_triggers_catchup_once_and_respects_owner_answer() {
    let t0 = 1_700_000_000_000u64;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let hold_next = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let provider = Arc::new(HoldingProvider {
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        prompts: Arc::clone(&prompts),
        hold_next: Arc::clone(&hold_next),
        reply_text: "Catch-up answer".to_owned(),
    });
    let (env, clock) = common::boot_valve_env(t0, provider, true, false).await;
    let delivered = connect_mock_messaging_body(&env).await;
    let encoded = "customchat%3Adm%3Aalice";

    // Customer writes BEFORE takeover; assistant starts composing (held inside HoldingProvider).
    let mut msg1 = monoharness_protocol::Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new(APP_PLACE),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        clock.now(),
        OpaquePayload::from_bytes(
            br#"{"type":"text","text":"Jam berapa buka?","message_id":"m-10"}"#.to_vec(),
        ),
    );
    msg1.taint = Taint::Untrusted;
    msg1.addressees = vec![ActorId::new("soul")];
    env.state
        .owner
        .handle()
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(msg1)))
        .await
        .expect("submit m1");
    let mut started = false;
    for _ in 0..80 {
        clock.advance_by(500);
        if !prompts.lock().unwrap().is_empty() {
            started = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(started, "model call 1 must start");

    // Owner takes over while model is still working; release model afterwards.
    clock.advance_by(1_000);
    let (st, tk) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tk}");
    assert_eq!(tk["active"], true);
    release.notify_waiters();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        delivered.lock().unwrap().is_empty(),
        "in-flight reply must NOT be delivered after takeover"
    );

    // Owner writes nothing and returns: customer message MUST be answered by catch-up!
    clock.advance_by(2_000);
    let (st, ret) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/return"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ret}");
    assert_eq!(
        ret["catchup_triggered"], true,
        "dropped/cancelled pre-takeover message must trigger catch-up: {ret}"
    );
    let mut got_catchup = false;
    for _ in 0..80 {
        clock.advance_by(500);
        if prompts
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("Catch-up after owner takeover ended") && p.contains("Jam berapa buka?"))
        {
            got_catchup = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(got_catchup, "catch-up prompt must include pre-takeover message");
    for _ in 0..80 {
        if !delivered.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(delivered.lock().unwrap().len(), 1, "expected 1 catch-up reply");

    // Now test Case 2: reply already delivered -> takeover with nothing written -> NO catch-up!
    clock.advance_by(5_000);
    let (st, _) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    clock.advance_by(5_000);
    let (st, ret2) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/return"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ret2}");
    assert_eq!(
        ret2["catchup_triggered"], false,
        "already-answered message must not trigger catch-up again: {ret2}"
    );

    // Case 3: pre-takeover message dropped while owner answers it during takeover -> catch-up
    // includes owner answer and NO_REPLY guidance so the assistant stays silent.
    delivered.lock().unwrap().clear();
    hold_next.store(true, std::sync::atomic::Ordering::SeqCst);
    clock.advance_by(5_000);
    let mut msg2 = monoharness_protocol::Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new(APP_PLACE),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        clock.now(),
        OpaquePayload::from_bytes(
            br#"{"type":"text","text":"Biaya berapa?","message_id":"m-11"}"#.to_vec(),
        ),
    );
    msg2.taint = Taint::Untrusted;
    msg2.addressees = vec![ActorId::new("soul")];
    env.state
        .owner
        .handle()
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(msg2)))
        .await
        .expect("submit m2");
    let prompts_before_m2 = prompts.lock().unwrap().len();
    let mut started2 = false;
    for _ in 0..80 {
        clock.advance_by(500);
        if prompts.lock().unwrap().len() > prompts_before_m2 {
            started2 = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(started2, "model call 2 must start");
    clock.advance_by(1_000);
    let (st, _) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/takeover"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    release.notify_waiters();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let (st, _) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/owner-reply"),
        Some(json!({ "text": "Biaya 75 ribu ya." })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    clock.advance_by(2_000);
    let (st, ret3) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{encoded}/return"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ret3}");
    assert_eq!(ret3["catchup_triggered"], true);
    let mut saw_both = false;
    for _ in 0..80 {
        clock.advance_by(500);
        if prompts.lock().unwrap().iter().any(|p| {
            p.contains("Biaya berapa?")
                && p.contains("Owner (answered during takeover): Biaya 75 ribu ya.")
                && p.contains("NO_REPLY")
        }) {
            saw_both = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        saw_both,
        "catch-up must carry both the pre-takeover question and the owner answer"
    );

    env.rt.shutdown().await;
}
