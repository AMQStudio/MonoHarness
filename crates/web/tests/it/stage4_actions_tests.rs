//! End-to-end integration tests for Stage 4: executable action registry, `harness.change` /
//! `harness.state` through real model tool calls and HTTP routes, rollback/undo conflict checks,
//! owner-only taint guard, secret isolation, `kept` real memory deletion, per-soul `trouble` +
//! USD `daily_limit` stop, `look.photo` upload/serve/delete, and approval `warning`.

use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use monoharness_gateway::{CAP_HARNESS_CHANGE, GatewayConfig, parse_config_str};
use monoharness_protocol::{ActorId, CapabilityId, OpaquePayload, PlaceId, ThoughtAct};
use monoharness_reason::{
    CallOutcome, ModelCallFailure, ModelCallRecord, ModelCallSuccess, ModelOutput, ModelProvider,
    ModelRequest, ParsedModelActs, ProviderFailureClass, TokenUsage,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::common;

/// The acts of one answer, or how the call fails.
type Step = Result<Vec<ThoughtAct>, (ProviderFailureClass, String)>;

/// Scripted provider that executes a programmed sequence of responses and captures every request.
#[derive(Clone, Default)]
struct SequenceProvider {
    steps: Arc<Mutex<Vec<Step>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl SequenceProvider {
    fn with_steps(steps: Vec<Step>) -> Self {
        Self {
            steps: Arc::new(Mutex::new(steps)),
            ..Self::default()
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn captured_prompts(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ModelProvider for SequenceProvider {
    fn provider_name(&self) -> &str {
        "seq-test"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let joined: String = request
            .messages
            .iter()
            .map(|m| {
                m.parts
                    .iter()
                    .filter_map(|p| match p {
                        monoharness_reason::model::MessagePart::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect::<Vec<_>>()
            .join("\n---\n");
        self.calls.lock().unwrap().push(joined);

        let next = {
            let mut q = self.steps.lock().unwrap();
            if q.is_empty() {
                Ok(vec![speak_act("web:soul", "ok")])
            } else {
                q.remove(0)
            }
        };
        match next {
            Ok(acts) => Ok(ModelCallSuccess {
                record: ModelCallRecord {
                    request_id: request.request_id,
                    purpose: request.purpose,
                    provider: "seq-test".to_owned(),
                    model: request.model.clone(),
                    usage: Some(TokenUsage {
                        input_tokens: 1_000,
                        output_tokens: 500,
                        cached_tokens: None,
                        reasoning_tokens: None,
                        total_tokens: 1_500,
                    }),
                    latency_ms: 5,
                    outcome: CallOutcome::Success,
                    strict_schema: true,
                },
                output: ModelOutput::ThoughtActs(ParsedModelActs {
                    protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                    rubrics: vec![None; acts.len()],
                    acts,
                    fallback_plain_text: false,
                }),
                raw_text: String::new(),
            }),
            Err((class, msg)) => Err(ModelCallFailure {
                class,
                detail: msg,
                status_code: None,
                failed_wake: None,
                raw_text: None,
                record: Box::new(ModelCallRecord {
                    request_id: request.request_id,
                    purpose: request.purpose,
                    provider: "seq-test".to_owned(),
                    model: request.model.clone(),
                    usage: None,
                    latency_ms: 5,
                    outcome: CallOutcome::Failed(class),
                    strict_schema: true,
                }),
            }),
        }
    }
}

fn speak_act(place: &str, text: &str) -> ThoughtAct {
    ThoughtAct::Act {
        capability_id: CapabilityId::new("chat.speak"),
        places: vec![PlaceId::new(place)],
        people: vec![ActorId::new("per_owner")],
        payload: OpaquePayload::from_bytes(json!({ "text": text }).to_string().as_bytes()),
        motivation: 4,
        confidence_0_20: 10,
        used_ids: Vec::new(),
        expected: None,
        domain: None,
    }
}

fn harness_change_act(place: &str, payload: Value) -> ThoughtAct {
    ThoughtAct::Act {
        capability_id: CapabilityId::new(CAP_HARNESS_CHANGE),
        places: vec![PlaceId::new(place)],
        people: vec![ActorId::new("per_owner")],
        payload: OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        motivation: 4,
        confidence_0_20: 10,
        used_ids: Vec::new(),
        expected: None,
        domain: None,
    }
}

async fn send_raw(
    env: &common::Env,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    b = b
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf);
    let req = if let Some(v) = body {
        b.header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

async fn send_bytes(
    env: &common::Env,
    method: &str,
    uri: &str,
    bytes: Vec<u8>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/octet-stream")
        .body(Body::from(bytes))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
}

fn minimal_png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(33);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    out.extend_from_slice(&[0, 0, 0, 0]); // CRC placeholder (header check only)
    out
}

/// A config in `dir` whose models cost 10 and 20 dollars per million tokens.
fn test_config(dir: &std::path::Path, extra: &str) -> GatewayConfig {
    let raw = format!(
        "{}\n[model.prices.\"alpha\"]\ninput_per_mtok = 10.0\noutput_per_mtok = 20.0\n{extra}\n",
        common::ollama_config(
            "http://127.0.0.1:9",
            "[soul]\nname = \"Mono\"\nlanguage = \"en\"\n"
        )
    );
    let file = dir.join("monoharness.toml");
    std::fs::write(&file, &raw).unwrap();
    let mut cfg = parse_config_str(&raw, &file, dir).expect("valid test config");
    cfg.data_dir = Some(dir.to_path_buf());
    cfg
}

#[tokio::test]
async fn harness_change_light_applies_undo_restores_and_external_edit_blocks_undo() {
    let dir = tempfile::TempDir::new().unwrap();
    let cfg = test_config(dir.path(), "");
    let provider = SequenceProvider::with_steps(vec![Ok(vec![
        harness_change_act(
            "system:gateway",
            json!({
                "changes": [{ "id": "appearance.language", "input": { "language": "id", "from": "bogus_fake" } }]
            }),
        ),
        speak_act("web:soul", "Switched language."),
    ])]);
    let env = common::finish_boot(cfg, dir, Some(Arc::new(provider))).await;

    // Trigger a real turn over HTTP that invokes harness.change.
    let (st, _) = send_raw(
        &env,
        "POST",
        "/api/sessions/web:soul/chat",
        Some(json!({ "text": "Switch language to Indonesian" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Wait briefly for the concierge action to land.
    let mut prop_id = None;
    for _ in 0..40 {
        let (_, msgs) = send_raw(&env, "GET", "/api/sessions/web:soul/messages", None).await;
        if let Some(arr) = msgs["messages"].as_array() {
            for m in arr {
                if let Some(p) = m.get("proposal") {
                    prop_id = p
                        .get("proposal_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    assert_eq!(
                        p["state"], "applied",
                        "light change should apply immediately: {p}"
                    );
                    assert_eq!(
                        p["rows"][0]["from"], "en",
                        "harness must read live 'from' and ignore model-supplied 'bogus_fake'"
                    );
                }
            }
        }
        if prop_id.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let prop_id = prop_id.expect("light proposal card created");

    // Effect check: real config on disk/API is now "id".
    let cfg_now = env.state.owner.config_get().unwrap();
    assert_eq!(cfg_now["values"]["soul"]["language"], "id");

    // Undo restores "en".
    let (st, undone) = send_raw(
        &env,
        "POST",
        &format!("/api/proposals/{prop_id}"),
        Some(json!({ "action": "undo" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "undo failed: {undone}");
    assert_eq!(undone["proposal"]["state"], "undone");
    assert_eq!(
        env.state.owner.config_get().unwrap()["values"]["soul"]["language"],
        "en"
    );

    // Second proposal: modify externally after apply, then undo MUST refuse with 409.
    let stored = env
        .state
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap()
        .put_proposal(monoharness_gateway::ProposalItem {
            proposal_id: "prop-conflict".to_owned(),
            place: "web:soul".to_owned(),
            soul_id: "soul".to_owned(),
            title: "Change language".to_owned(),
            risk: monoharness_gateway::ActionRisk::Normal,
            consequence: None,
            rows: vec![json!({ "name": "Change language", "id": "appearance.language", "from": "en", "to": "id" })],
            secret: None,
            state: "open".to_owned(),
            pending_changes: vec![monoharness_gateway::PendingChange {
                id: "appearance.language".to_owned(),
                input: json!({ "language": "id" }),
                from: json!("en"),
                to: json!("id"),
            }],
            undo_records: Vec::new(),
            error: None,
            turn_id: None,
            at_ms: 0,
        })
        .unwrap();
    assert_eq!(stored.state, "open");
    let (st, _) = send_raw(
        &env,
        "POST",
        "/api/proposals/prop-conflict",
        Some(json!({ "action": "apply" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // External edit directly via config_apply.
    env.state
        .owner
        .config_apply(&json!({ "soul": { "language": "en" } }))
        .await
        .unwrap();
    let (st, conflict) = send_raw(
        &env,
        "POST",
        "/api/proposals/prop-conflict",
        Some(json!({ "action": "undo" })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "expected 409 on external edit: {conflict}"
    );
}

/// Small models write an argument that has parts out as text, or put the fields of a change beside
/// its id, and do it again when they are told what is wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn harness_change_reads_changes_in_the_ways_that_small_models_write_them() {
    let input = json!({ "language": "id", "from": "bogus_fake" });
    let written = json!([{ "id": "appearance.language", "input": input.to_string() }]);
    let mut beside = input;
    beside["id"] = json!("appearance.language");
    for changes in [json!(written.to_string()), json!([beside])] {
        let dir = tempfile::TempDir::new().unwrap();
        let provider = SequenceProvider::with_steps(vec![Ok(vec![
            harness_change_act("system:gateway", json!({ "changes": changes })),
            speak_act("web:soul", "Switched language."),
        ])]);
        let env = common::boot_with_approvals(dir, Vec::new(), Arc::new(provider)).await;
        let ask = json!({ "text": "Switch language to Indonesian" });
        let (st, _) = send_raw(&env, "POST", "/api/sessions/web:soul/chat", Some(ask)).await;
        assert_eq!(st, StatusCode::OK);

        let mut card = Value::Null;
        for _ in 0..40 {
            let (_, msgs) = send_raw(&env, "GET", "/api/sessions/web:soul/messages", None).await;
            let mut messages = msgs["messages"].as_array().into_iter().flatten();
            if let Some(found) = messages.find_map(|m| m.get("proposal")) {
                card = found.clone();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(card["state"], "applied", "{changes} is refused: {card}");
        assert_eq!(card["rows"][0]["from"], "en", "{card}");
        let now = env.state.owner.config_get().unwrap();
        assert_eq!(now["values"]["soul"]["language"], "id");
    }
}

/// A card that can only fail helps nobody: the owner cannot put it right, the assistant can.
#[tokio::test]
async fn a_change_that_could_not_be_applied_makes_no_card() {
    let person = json!({ "name": "Rina", "may": "see the stock" });
    let mut files_by_name = person.clone();
    files_by_name["number"] = json!("0812-7777-0002");
    files_by_name["sees"] = json!(["stock.md"]);
    for input in [person, files_by_name] {
        let changes = json!([{ "id": "people.allow", "input": input }]);
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = test_config(dir.path(), "");
        let provider = SequenceProvider::with_steps(vec![
            Ok(vec![harness_change_act(
                "system:gateway",
                json!({ "changes": changes }),
            )]),
            Ok(vec![speak_act("web:soul", "One more thing is missing.")]),
        ]);
        let env = common::finish_boot(cfg, dir, Some(Arc::new(provider))).await;
        let ask = json!({ "text": "Rina may ask for the stock" });
        let (st, _) = send_raw(&env, "POST", "/api/sessions/web:soul/chat", Some(ask)).await;
        assert_eq!(st, StatusCode::OK);

        let mut answered = false;
        for _ in 0..40 {
            let (_, msgs) = send_raw(&env, "GET", "/api/sessions/web:soul/messages", None).await;
            let messages = msgs["messages"].as_array().cloned().unwrap_or_default();
            assert!(
                messages.iter().all(|m| m.get("proposal").is_none()),
                "a card that cannot be applied: {messages:?}"
            );
            answered = messages
                .iter()
                .any(|m| m["text"].as_str() == Some("One more thing is missing."));
            if answered {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(answered, "{input}");
    }
}

#[tokio::test]
async fn harness_change_risky_waits_in_yolo_atomic_rollback_and_owner_only() {
    let dir = tempfile::TempDir::new().unwrap();
    let cfg = test_config(dir.path(), "[valve]\napproval_mode = \"yolo\"\n");
    let provider = SequenceProvider::with_steps(vec![Ok(vec![
        harness_change_act(
            "system:gateway",
            json!({
                "changes": [{ "id": "soul.approval_mode", "input": { "soul_id": "soul", "approval_mode": "auto" } }]
            }),
        ),
        speak_act("web:soul", "Proposed approval mode change."),
    ])]);
    let env = common::finish_boot(cfg, dir, Some(Arc::new(provider))).await;

    // Direct concierge call without verified owner provenance MUST be refused.
    let (outcome, reason, _) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        CAP_HARNESS_CHANGE,
        json!({ "changes": [{ "id": "appearance.language", "input": { "language": "id" } }] })
            .to_string()
            .as_bytes(),
    )
    .await;
    assert_eq!(outcome, monoharness_protocol::ReceiptOutcome::Refused);
    assert_eq!(reason.as_deref(), Some("OWNER_TRUSTED_ONLY"));

    // Even in yolo mode, a Risky proposal via real turn MUST stay "open" with a consequence.
    let (st, _) = send_raw(
        &env,
        "POST",
        "/api/sessions/web:soul/chat",
        Some(json!({ "text": "Switch approval mode to strict" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut found = None;
    for _ in 0..40 {
        let (_, msgs) = send_raw(&env, "GET", "/api/sessions/web:soul/messages", None).await;
        if let Some(arr) = msgs["messages"].as_array() {
            for m in arr {
                if let Some(p) = m.get("proposal") {
                    found = Some(p.clone());
                }
            }
        }
        if found.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let prop = found.expect("risky proposal card created");
    assert_eq!(
        prop["state"], "open",
        "yolo mode must never auto-apply risky proposal"
    );
    assert!(prop["consequence"].as_str().is_some_and(|c| !c.is_empty()));

    // Multi-change rollback: create a channel, then propose [rename, invalid action].
    let (st, ch) = send_raw(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Original Title", "members": ["soul"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ch_id = ch["place"]
        .as_str()
        .unwrap()
        .strip_prefix("web:ch-")
        .unwrap()
        .to_owned();

    env.state
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap()
        .put_proposal(monoharness_gateway::ProposalItem {
            proposal_id: "prop-rollback".to_owned(),
            place: "web:soul".to_owned(),
            soul_id: "soul".to_owned(),
            title: "Two changes".to_owned(),
            risk: monoharness_gateway::ActionRisk::Normal,
            consequence: None,
            rows: vec![],
            secret: None,
            state: "open".to_owned(),
            pending_changes: vec![
                monoharness_gateway::PendingChange {
                    id: "channel.rename".to_owned(),
                    input: json!({ "id": ch_id, "title": "Temporary Title" }),
                    from: json!("Original Title"),
                    to: json!("Temporary Title"),
                },
                monoharness_gateway::PendingChange {
                    id: "soul.approval_mode".to_owned(),
                    input: json!({ "soul_id": "nonexistent_soul_xyz", "approval_mode": "strict" }),
                    from: json!(null),
                    to: json!("strict"),
                },
            ],
            undo_records: Vec::new(),
            error: None,
            turn_id: None,
            at_ms: 0,
        })
        .unwrap();
    let (st, fail_resp) = send_raw(
        &env,
        "POST",
        "/api/proposals/prop-rollback",
        Some(json!({ "action": "apply" })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "expected rollback failure: {fail_resp}"
    );
    assert_eq!(fail_resp["proposal"]["state"], "failed");
    assert!(
        fail_resp["proposal"]["error"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    let after_ch = env
        .state
        .owner
        .channel_by_place(&format!("web:ch-{ch_id}"))
        .unwrap();
    assert_eq!(
        after_ch.title, "Original Title",
        "first change must be rolled back"
    );
}

#[tokio::test]
async fn harness_state_volatile_line_trouble_usage_daily_limit_kept_and_photo() {
    let dir = tempfile::TempDir::new().unwrap();
    let cfg = test_config(dir.path(), "");
    // Step 1: auth failure -> trouble=key_refused. Step 2: success -> clears trouble & records USD.
    let provider = SequenceProvider::with_steps(vec![
        Err((
            ProviderFailureClass::Authentication,
            "HTTP 401 unauthorized".to_owned(),
        )),
        Ok(vec![speak_act("web:soul", "Working again!")]),
        Ok(vec![speak_act("web:soul", "Should never run")]),
    ]);
    let env = common::finish_boot(cfg, dir, Some(Arc::new(provider.clone()))).await;

    // 1. harness.state returns live config values.
    let (outcome, _, state_val) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_HARNESS_STATE,
        json!({ "area": "appearance" }).to_string().as_bytes(),
    )
    .await;
    assert_eq!(outcome, monoharness_protocol::ReceiptOutcome::Done);
    assert!(
        state_val["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == "appearance.language" && a["current"] == "en")
    );

    // 2. First call fails with 401 -> GET /api/souls shows trouble: key_refused.
    let _ = send_raw(
        &env,
        "POST",
        "/api/sessions/web:soul/chat",
        Some(json!({ "text": "Hello" })),
    )
    .await;
    for _ in 0..30 {
        if provider.call_count() >= 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let (_, souls1) = send_raw(&env, "GET", "/api/souls", None).await;
    assert_eq!(souls1["souls"][0]["trouble"]["code"], "key_refused");

    // 3. Second call succeeds -> trouble cleared, usage.today > 0 USD, volatile state line <= 360B.
    let _ = send_raw(
        &env,
        "POST",
        "/api/sessions/web:soul/chat",
        Some(json!({ "text": "Try again" })),
    )
    .await;
    for _ in 0..30 {
        if provider.call_count() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let (_, souls2) = send_raw(&env, "GET", "/api/souls", None).await;
    assert!(
        souls2["souls"][0]["trouble"].is_null(),
        "trouble must clear after success"
    );
    let today_usd = souls2["souls"][0]["usage"]["today"].as_f64().unwrap_or(0.0);
    assert!(
        today_usd > 0.0,
        "expected real USD spend > 0, got {today_usd}"
    );

    let prompt = provider.captured_prompts().into_iter().nth(1).unwrap();
    let state_line = prompt
        .lines()
        .find(|l| l.starts_with("state: here="))
        .expect("volatile state line missing from prompt");
    assert!(
        state_line.len() <= 360,
        "state line too long: {}",
        state_line.len()
    );

    // 4. Set daily_limit below today's spend -> next call stops before invoking provider.
    let (st, _) = send_raw(
        &env,
        "PATCH",
        "/api/souls/soul",
        Some(json!({ "daily_limit": 0.0001 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let calls_before = provider.call_count();
    let _ = send_raw(
        &env,
        "POST",
        "/api/sessions/web:soul/chat",
        Some(json!({ "text": "Blocked by daily limit" })),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    assert_eq!(
        provider.call_count(),
        calls_before,
        "daily_limit must stop before calling provider"
    );

    // 5. kept delete removes the REAL UserMemoryStore fact.
    let um = env.state.owner.handle().user_memory().clone().unwrap();
    let fact_id = um
        .record_with_id(&monoharness_gateway::UserFact {
            person_id: "per_owner".to_owned(),
            category: "preference".to_owned(),
            key: None,
            text: "Likes dark mode".to_owned(),
            origin_soul_id: "soul".to_owned(),
            source_event_id: None,
            created_ms: 1000,
        })
        .unwrap();
    env.state
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap()
        .set_kept(
            "msg-99",
            monoharness_gateway::KeptItem {
                id: fact_id.to_string(),
                text: "Likes dark mode".to_owned(),
            },
        )
        .unwrap();
    assert!(
        um.all_facts(Some("per_owner"), None)
            .iter()
            .any(|f| f.text == "Likes dark mode")
    );
    let (st, del) = send_raw(
        &env,
        "DELETE",
        "/api/messages/msg-99/kept?place=web:soul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del["memory_deleted"], true);
    assert!(
        !um.all_facts(Some("per_owner"), None)
            .iter()
            .any(|f| f.text == "Likes dark mode"),
        "DELETE /api/messages/{{id}}/kept must remove the real UserMemoryStore fact"
    );

    // 6. look.photo rejects bad format & >256px, accepts valid PNG, serves with Cache-Control, deletes.
    let (st, _, _) = send_bytes(
        &env,
        "POST",
        "/api/souls/soul/photo",
        b"not-an-image".to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_bytes(&env, "POST", "/api/souls/soul/photo", minimal_png(300, 300)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let valid_png = minimal_png(16, 16);
    let (st, _, body) = send_bytes(&env, "POST", "/api/souls/soul/photo", valid_png.clone()).await;
    assert_eq!(
        st,
        StatusCode::OK,
        "upload valid png: {}",
        String::from_utf8_lossy(&body)
    );
    let (st, headers, got) = send_bytes(&env, "GET", "/api/souls/soul/photo", Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got, valid_png);
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert!(
        headers
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.contains("immutable"))
    );
    let (_, souls_after_photo) = send_raw(&env, "GET", "/api/souls", None).await;
    assert!(
        souls_after_photo["souls"][0]["look"]["photo"]
            .as_str()
            .is_some_and(|p| p.starts_with("/api/souls/soul/photo")),
        "{souls_after_photo:#}"
    );
    let (st, _, _) = send_bytes(&env, "DELETE", "/api/souls/soul/photo", Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = send_bytes(&env, "GET", "/api/souls/soul/photo", Vec::new()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// What an assistant changes is what the profile and settings pages change: it can be read back,
/// and undoing it brings the old value back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_setting_changes_and_comes_back() {
    let dir = tempfile::TempDir::new().unwrap();
    let cfg = test_config(dir.path(), "");
    let env = common::finish_boot(cfg, dir, Some(Arc::new(SequenceProvider::default()))).await;
    let owner = &env.state.owner;
    let (_, made) = send_raw(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Riset", "model": "alpha" })),
    )
    .await;
    let riset = made["soul_id"].as_str().unwrap().to_owned();
    let (_, ch) = send_raw(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Rumah", "members": ["soul", riset], "main": "soul" })),
    )
    .await;
    let ch = ch["place"].as_str().unwrap().to_owned();

    let mut changes = vec![
        ("channel.rename", json!({ "id": ch, "title": "Dapur" })),
        ("channel.main", json!({ "id": ch, "main": riset })),
        ("channel.level", json!({ "id": ch, "level": "active" })),
        ("channel.director", json!({ "id": ch, "director": "off" })),
        ("channel.members", json!({ "id": ch, "members": ["soul"] })),
        ("appearance.theme", json!({ "theme": "dark" })),
        ("appearance.language", json!({ "language": "id" })),
    ];
    for sid in ["soul", riset.as_str()] {
        changes.extend([
            (
                "soul.rename",
                json!({ "soul_id": sid, "display_name": "Baru" }),
            ),
            (
                "soul.look",
                json!({ "soul_id": sid, "look": { "color": "#c4412a" } }),
            ),
            ("soul.model", json!({ "soul_id": sid, "model": "beta" })),
            (
                "soul.character",
                json!({ "soul_id": sid, "instructions": "Be kind." }),
            ),
            (
                "soul.timezone",
                json!({ "soul_id": sid, "timezone": "Asia/Jakarta" }),
            ),
            (
                "soul.thinking",
                json!({ "soul_id": sid, "reasoning_effort": "low" }),
            ),
            (
                "soul.approval_mode",
                json!({ "soul_id": sid, "approval_mode": "auto" }),
            ),
            (
                "soul.daily_limit",
                json!({ "soul_id": sid, "daily_limit": 2.5 }),
            ),
            ("soul.peers", json!({ "soul_id": sid, "peers": false })),
        ]);
    }
    let mut wrong: Vec<String> = Vec::new();
    for (id, input) in changes {
        let read = || monoharness_gateway::read_action_value(owner, id, &input);
        let before = read().unwrap();
        let applied = match monoharness_gateway::apply_action(owner, id, &input, None).await {
            Ok(applied) => applied,
            Err(e) => {
                wrong.push(format!("{id} {input}: {e}"));
                continue;
            }
        };
        let after = read().unwrap();
        if before == after || applied.from != before {
            wrong.push(format!("{id} {input}: {before} -> {after}"));
        }
        let undo = applied.undo.expect("can be undone");
        if let Err(e) = monoharness_gateway::undo_changes_checked(owner, &[undo]).await {
            wrong.push(format!("{id} {input}: undo {e}"));
        } else if read().unwrap() != before {
            wrong.push(format!(
                "{id} {input}: undone to {} not {before}",
                read().unwrap()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    env.rt.shutdown().await;
}

/// The model and the character of an assistant count from its next message on, also for the main assistant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_model_and_character_count_from_the_next_message() {
    let (base, seen) = common::serve_fake_seen(
        r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#,
    );
    let dir = common::test_dir("web-new-model-");
    let text = common::ollama_config(&base, "");
    let file = dir.path().join("monoharness.toml");
    std::fs::write(&file, &text).unwrap();
    let mut cfg = parse_config_str(&text, &file, dir.path()).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, None).await;
    let (_, made) = send_raw(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Riset" })),
    )
    .await;
    for sid in ["soul", made["soul_id"].as_str().unwrap()] {
        let chat = format!("/api/sessions/web:{sid}/chat");
        let _ = send_raw(&env, "POST", &chat, Some(json!({ "text": "one" }))).await;
        let (st, body) = send_raw(
            &env,
            "PATCH",
            &format!("/api/souls/{sid}"),
            Some(json!({ "model": "beta", "instructions": "Be very kind." })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        seen.lock().unwrap().clear();
        let answer = send_raw(&env, "POST", &chat, Some(json!({ "text": "two" }))).await;
        let asked = seen.lock().unwrap().clone();
        assert!(!asked.is_empty(), "{sid} asked no model: {answer:?}");
        let (st, body) = send_raw(
            &env,
            "PATCH",
            &format!("/api/souls/{sid}"),
            Some(json!({ "model": "no-such-model" })),
        )
        .await;
        assert!(
            st.is_client_error(),
            "{sid} took a model that is not there: {st} {body}"
        );
        let file = std::fs::read_to_string(env.dir.path().join("monoharness.toml")).unwrap();
        assert!(!file.contains("no-such-model"), "{file}");
        for request in asked {
            assert!(
                request.contains("Be very kind."),
                "{sid} kept its old character"
            );
            let request: Value = serde_json::from_str(&request).unwrap();
            assert_eq!(request["model"], "up-beta", "{sid}");
        }
    }
    env.rt.shutdown().await;
}
