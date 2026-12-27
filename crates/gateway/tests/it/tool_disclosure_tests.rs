//! What a model with native tools is sent: every capability described once, in a list that does
//! not move with the text of a message, and on-demand capabilities that stay guarded.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use monoharness_core::{EventDetail, Input};
use monoharness_gateway::ValveDoorController;
use monoharness_protocol::{
    ActionExecuteParams, ActorId, ApprovalResolveParams, Audience, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, CapabilityKind, CapabilitySchemaHash, HAct, OpaquePayload,
    Percept, PlaceId, ReceiptOutcome, Time, Waist2Headers,
};
use monoharness_valve::{
    PERMISSION_AGENT_CONVERSE, Valve, ValveConfig, ValveSnapshot, default_test_approval_mac_key,
    sign_approval_resolution,
};
use serde_json::{Value, json};

use crate::guest_tests::{guest_rbac, spawn_mock_body_with_caps};
use crate::registry_admin_tests::{
    CHAT_REPLY, Env, Seen, boot, boot_guarded, config_text, registry_text, serve_with,
};

pub(crate) const PLACE: &str = "room:main";

/// A provider answer calling one native tool.
pub(crate) fn calls(name: &str, arguments: &Value) -> &'static str {
    let reply = json!({
        "model": "m",
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": format!("call_{name}"),
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110 }
    });
    Box::leak(reply.to_string().into_boxed_str())
}

/// Answers the model calls with `replies` in order, then with no acts.
pub(crate) fn script(replies: Vec<&'static str>) -> (String, Seen) {
    let next = AtomicUsize::new(0);
    serve_with(move |line, _| {
        if !line.contains("/chat/completions") {
            return (404, "{}");
        }
        let at = next.fetch_add(1, Ordering::SeqCst);
        (200, replies.get(at).copied().unwrap_or(CHAT_REPLY))
    })
}

pub(crate) fn capability(id: &str, flags: CapabilityFlags) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: format!("Summary of {id}. Details of the {id} payload."),
        places: vec![PlaceId::new(PLACE)],
        flags,
        typical_latency_ms: 5,
        capability_schema_hash: CapabilitySchemaHash::new(id),
        sensed_effect: None,
        parameters: None,
    }
}

pub(crate) fn speak() -> CapabilityDescriptor {
    capability(
        "chat.speak",
        CapabilityFlags {
            communicative: true,
            pin_static_core: true,
            ..CapabilityFlags::default()
        },
    )
}

pub(crate) fn listed(flags: CapabilityFlags) -> CapabilityFlags {
    CapabilityFlags {
        on_demand: true,
        ..flags
    }
}

pub(crate) fn message_from(actor: &str, text: &str, at: u64) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(PLACE),
        Audience::new([ActorId::new(actor), ActorId::new("soul")]),
        Time::from_millis(at),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.addressees = vec![ActorId::new("soul")];
    p
}

async fn wait_for(signal: &tokio::sync::Notify, what: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(20), signal.notified())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

pub(crate) async fn events_until(
    env: &Env,
    what: &str,
    done: impl Fn(&[monoharness_core::EventRecord]) -> bool,
) -> Vec<monoharness_core::EventRecord> {
    for _ in 0..600 {
        let events = env.owner.handle().read_events().await.expect("events");
        if done(&events) {
            return events;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let events = env.owner.handle().read_events().await.expect("events");
    let trail: Vec<_> = events.iter().map(|e| (&e.kind, &e.detail)).collect();
    panic!("timed out waiting for {what}: {trail:#?}");
}

/// Receipt outcomes recorded for `capability_id`.
pub(crate) fn outcomes(
    events: &[monoharness_core::EventRecord],
    capability_id: &str,
) -> Vec<ReceiptOutcome> {
    events
        .iter()
        .filter_map(|e| match &e.detail {
            Some(EventDetail::Receipt {
                capability_id: cap,
                outcome,
                ..
            }) if cap.as_str() == capability_id => Some(*outcome),
            _ => None,
        })
        .collect()
}

pub(crate) fn tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["function"]["name"].as_str().expect("name").to_owned())
        .collect()
}

/// Guardrails with `per_owner` as owner and `rbac` roles for everyone else.
pub(crate) fn guardrails(rbac: Option<monoharness_valve::RbacConfig>) -> ValveDoorController {
    let mut snapshot = ValveSnapshot::new(monoharness_core::LogSeq::ZERO, Time::from_millis(0));
    snapshot.owner_actor_id = Some(ActorId::new("per_owner"));
    snapshot.known_actors.insert(ActorId::new("per_owner"));
    snapshot.known_actors.insert(ActorId::new("soul"));
    let config = ValveConfig {
        answer_everyone: true,
        rbac,
        ..ValveConfig::default()
    };
    ValveDoorController::new(Valve::with_default_policies(config, snapshot).expect("valve"))
}

pub(crate) async fn guarded_env(base: &str, rbac: Option<monoharness_valve::RbacConfig>) -> Env {
    let doors = tokio::task::spawn_blocking(move || guardrails(rbac))
        .await
        .expect("valve task");
    boot_guarded(
        &registry_text(base, None),
        &config_text("model-one", "[runtime]\nburst_debounce_ms = 0\n"),
        None,
        doors,
    )
    .await
}

fn approve(action_id: &str, h_act: &str, state_epoch: u64) -> ApprovalResolveParams {
    let action_id = monoharness_protocol::ActionId::new(action_id);
    let h_act = HAct::new(h_act.to_owned());
    let resolved_at_ms = Time::from_millis(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as u64,
    );
    let signature = sign_approval_resolution(
        &default_test_approval_mac_key(),
        &action_id,
        &h_act,
        state_epoch,
        true,
        resolved_at_ms,
    );
    ApprovalResolveParams {
        headers: Waist2Headers::new("tool-call-approval"),
        action_id,
        h_act,
        state_epoch,
        approved: true,
        resolver: ActorId::new("per_owner"),
        resolved_at_ms,
        out_of_band_channel: true,
        signature: Some(signature),
        reason: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn on_demand_tool_is_gated_as_itself() {
    let (base, seen) = script(vec![
        calls("tool_describe", &json!({ "ids": ["wallet.pay"] })),
        calls(
            "tool_call",
            &json!({ "id": "wallet.pay", "payload": "{\"amount\":50}" }),
        ),
    ]);
    let env = guarded_env(&base, None).await;
    let (body, ctrl, executed) = spawn_mock_body_with_caps(
        env.owner.handle(),
        "body-wallet",
        &[PLACE],
        vec![
            speak(),
            capability(
                "wallet.pay",
                listed(CapabilityFlags {
                    handles_credentials_or_money: true,
                    kind: Some(CapabilityKind::Write),
                    ..CapabilityFlags::default()
                }),
            ),
        ],
    );
    let body_tx = ctrl.wait_connected().await;

    env.owner
        .handle()
        .submit_and_wait(Input::Percept(Box::new(message_from(
            "per_owner",
            "pay 50",
            1_000_000,
        ))))
        .await
        .expect("turn");

    // The approval card names the real capability and its payload.
    events_until(&env, "a held wallet.pay", |events| {
        outcomes(events, "wallet.pay").contains(&ReceiptOutcome::Held)
    })
    .await;
    let pending = env.owner.approvals_pending().await.expect("pending");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].capability_id, "wallet.pay");
    assert!(pending[0].canonical_payload_utf8.contains("\"amount\":50"));

    let requests = wait_for_requests(&seen, 2).await;
    let names = tool_names(&requests[0]);
    assert!(names.contains(&"tool_call".to_owned()), "{names:?}");
    assert!(names.contains(&"tool_describe".to_owned()), "{names:?}");
    assert!(!names.contains(&"wallet_pay".to_owned()), "{names:?}");
    assert!(system_text(&requests[0]).contains("- wallet.pay: Summary of wallet.pay"));
    assert!(
        !requests[0]
            .to_string()
            .contains("Details of the wallet.pay")
    );
    assert!(
        requests[1]
            .to_string()
            .contains("Details of the wallet.pay"),
        "tool.describe returns the full description: {}",
        requests[1]
    );

    env.owner
        .approvals_resolve(approve(
            &pending[0].action_id,
            &pending[0].h_act,
            pending[0].state_epoch,
        ))
        .await
        .expect("approve");
    wait_for(&executed, "the body to run the action").await;
    let events = events_until(&env, "a finished wallet.pay", |events| {
        outcomes(events, "wallet.pay").contains(&ReceiptOutcome::Done)
    })
    .await;
    assert!(outcomes(&events, "tool.call").is_empty());

    // The mock body serves while its sender lives.
    env.owner.handle().router().shutdown_all(100).await;
    let ran: Vec<ActionExecuteParams> = body.await.expect("body");
    drop(body_tx);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].capability_id.as_str(), "wallet.pay");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn on_demand_index_respects_permissions() {
    let (base, seen) = script(vec![
        calls("tool_describe", &json!({ "ids": ["demo.admin"] })),
        calls("tool_call", &json!({ "id": "demo.admin" })),
    ]);
    let env = guarded_env(
        &base,
        Some(guest_rbac(&[
            PERMISSION_AGENT_CONVERSE,
            "chat.speak",
            "demo.lookup",
        ])),
    )
    .await;
    let (_body, ctrl, _executed) = spawn_mock_body_with_caps(
        env.owner.handle(),
        "body-demo",
        &[PLACE],
        vec![
            speak(),
            capability("demo.lookup", listed(CapabilityFlags::default())),
            capability("demo.admin", listed(CapabilityFlags::default())),
        ],
    );
    let _body_tx = ctrl.wait_connected().await;

    env.owner
        .handle()
        .submit_and_wait(Input::Percept(Box::new(message_from(
            "per_guest",
            "change the settings",
            1_000_000,
        ))))
        .await
        .expect("turn");

    let requests = wait_for_requests(&seen, 2).await;
    let index = system_text(&requests[0]);
    assert!(index.contains("- demo.lookup:"), "{index}");
    assert!(!index.contains("demo.admin"), "{index}");
    for admin in [
        "system.config_set",
        "system.rbac_manage",
        "system.soul_manage",
    ] {
        assert!(
            !requests[0].to_string().contains(admin),
            "{admin} is named to a guest: {}",
            requests[0]
        );
    }
    assert!(
        requests[1]
            .to_string()
            .contains("demo.admin: not available"),
        "tool.describe refuses what the guest may not use: {}",
        requests[1]
    );
    assert!(
        !requests[1]
            .to_string()
            .contains("Details of the demo.admin")
    );

    let events = events_until(&env, "a refusal of demo.admin", |events| {
        outcomes(events, "demo.admin").contains(&ReceiptOutcome::Refused)
    })
    .await;
    assert!(!outcomes(&events, "demo.admin").contains(&ReceiptOutcome::Done));
}

/// Bytes of each part of a model request: the tool definitions and every `[SECTION]` of the text.
fn section_sizes(request: &Value) -> BTreeMap<String, usize> {
    let mut sizes = BTreeMap::new();
    sizes.insert("tools".to_owned(), request["tools"].to_string().len());
    let mut section = "text".to_owned();
    for message in request["messages"].as_array().expect("messages") {
        let content = &message["content"];
        let text = content
            .as_str()
            .map_or_else(|| content.to_string(), str::to_owned);
        for line in text.lines() {
            if let Some(name) = line
                .strip_prefix('[')
                .and_then(|l| l.strip_suffix(']'))
                .filter(|n| !n.starts_with('/') && !n.contains(' '))
            {
                section = name.to_owned();
            }
            *sizes.entry(section.clone()).or_default() += line.len() + 1;
        }
        section = "text".to_owned();
    }
    sizes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn hello_request_stays_within_budget() {
    let budget: Value = serde_json::from_str(include_str!(
        "../../../conformance/fixtures/eval/hello_budget.json"
    ))
    .expect("budget fixture");
    let (base, seen) = script(vec![
        r#"{"model":"m","choices":[{"message":{"content":"Hello!"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":3,"total_tokens":103}}"#,
    ]);
    let env = boot(&base, &config_text("model-one", "")).await;
    let (_body, ctrl, executed) =
        spawn_mock_body_with_caps(env.owner.handle(), "body-chat", &[PLACE], vec![speak()]);
    let _body_tx = ctrl.wait_connected().await;

    say(&env, "hello", 1_000_000).await;
    wait_for(&executed, "the body to run the action").await;

    let requests = model_requests(&seen);
    assert_eq!(requests.len(), 1, "a greeting takes one model call");
    let bytes = requests[0].to_string().len();
    let limit = budget["request_bytes"].as_u64().expect("request_bytes");
    let sizes = section_sizes(&requests[0]);
    let grown: Vec<String> = sizes
        .iter()
        .filter(|(name, size)| {
            budget["sections"][name.as_str()]
                .as_u64()
                .is_none_or(|recorded| **size as u64 > recorded * 105 / 100)
        })
        .map(|(name, size)| {
            format!(
                "{name}: {size} (recorded {})",
                budget["sections"][name.as_str()]
            )
        })
        .collect();
    assert!(
        bytes as u64 <= limit,
        "greeting request is {bytes} bytes, budget {limit}; grown sections: {grown:?}; all: {sizes:?}"
    );
}

pub(crate) async fn say(env: &Env, text: &str, at: u64) {
    env.owner
        .handle()
        .submit_and_wait(Input::Percept(Box::new(message_from(
            "per_owner",
            text,
            at,
        ))))
        .await
        .expect("turn");
}

pub(crate) fn model_requests(seen: &Seen) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(line, _, _)| line.contains("/chat/completions"))
        .map(|(_, _, body)| serde_json::from_str(body).expect("request body is JSON"))
        .collect()
}

pub(crate) async fn wait_for_requests(seen: &Seen, count: usize) -> Vec<Value> {
    for _ in 0..600 {
        let requests = model_requests(seen);
        if requests.len() >= count {
            return requests;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("model was not called {count} times");
}

fn system_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["role"] == "system")
        .map(|m| m["content"].to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn tools_are_byte_stable_across_messages() {
    let (base, seen) = serve_with(|_, _| (200, CHAT_REPLY));
    let env = boot(&base, &config_text("model-one", "")).await;

    say(&env, "hello", 1_000_000).await;
    wait_for_requests(&seen, 1).await;
    say(
        &env,
        "manage the plugin schedule, the people, the soul and the subscription",
        1_001_000,
    )
    .await;
    let requests = wait_for_requests(&seen, 2).await;

    let (first, second) = (&requests[0], &requests[1]);
    assert!(
        first["tools"].as_array().is_some_and(|t| !t.is_empty()),
        "native tools are sent"
    );
    assert_eq!(first["tools"].to_string(), second["tools"].to_string());
    assert_eq!(system_text(first), system_text(second));
    for request in [first, second] {
        let text = request["messages"].to_string();
        assert!(
            !text.contains("schema_hash="),
            "a native tool is not listed again as text: {text}"
        );
    }
}
