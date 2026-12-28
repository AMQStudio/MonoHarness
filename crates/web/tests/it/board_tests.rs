//! End-to-end HTTP + prompt-context tests for the universal living room Board API (`/api/board`).

use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use monoharness_core::MemStore;
use monoharness_gateway::{
    Clock, GatewayConfig, VirtualClock,
    governance::{build_valve_config, build_valve_snapshot},
    parse_config_str,
};
use monoharness_protocol::{ActorId, CURRENT_PROTOCOL_VERSION, Time};
use monoharness_reason::{
    CallOutcome, ModelCallFailure, ModelCallRecord, ModelCallSuccess, ModelOutput, ModelProvider,
    ModelRequest, ParsedModelActs, TokenUsage,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::common;

#[derive(Clone, Default)]
struct CaptureProvider {
    prompts: Arc<Mutex<Vec<String>>>,
}

impl ModelProvider for CaptureProvider {
    fn provider_name(&self) -> &str {
        "capture"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let joined = request
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                monoharness_reason::model::MessagePart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.prompts.lock().unwrap().push(joined);
        Ok(ModelCallSuccess {
            record: ModelCallRecord {
                request_id: request.request_id,
                purpose: request.purpose,
                provider: "capture".to_owned(),
                model: request.model.clone(),
                usage: Some(TokenUsage {
                    input_tokens: 40,
                    output_tokens: 8,
                    cached_tokens: Some(0),
                    reasoning_tokens: None,
                    total_tokens: 48,
                }),
                latency_ms: 1,
                outcome: CallOutcome::Success,
                strict_schema: true,
            },
            output: ModelOutput::ThoughtActs(ParsedModelActs {
                protocol_version: CURRENT_PROTOCOL_VERSION,
                acts: Vec::new(),
                rubrics: Vec::new(),
                fallback_plain_text: false,
            }),
            raw_text: "Noted.".to_owned(),
        })
    }
}

async fn send_json(
    env: &common::Env,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf);
    let req = if let Some(val) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(val.to_string())).unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (st, json)
}

async fn boot_board_env(provider: Arc<dyn ModelProvider>) -> common::Env {
    let dir = TempDir::new().unwrap();
    let text = format!(
        "{}\n[valve]\nmode = \"enforcing\"\npending_approval = false\nanswer_everyone = true\n",
        common::ollama_config("http://127.0.0.1:9", "")
    );
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &text).unwrap();
    std::fs::write(&secrets_path, "approval_attestation_key = \"test-mac\"\n").unwrap();
    let mut cfg: GatewayConfig =
        parse_config_str(&text, &config_path, &secrets_path).expect("parse");
    cfg.data_dir = Some(dir.path().to_path_buf());
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_700_000_000_000)));
    let mut snapshot = build_valve_snapshot(
        cfg.policy_sections(),
        &ActorId::new("per_owner"),
        clock.now(),
    );
    snapshot.known_actors.insert(ActorId::new("soul"));
    let valve_cfg = build_valve_config(cfg.policy_sections());
    let valve = tokio::task::block_in_place(|| {
        monoharness_valve::Valve::with_default_policies(valve_cfg, snapshot)
    })
    .expect("build valve");
    let (rt, state, app) = common::boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        clock,
        Some(provider),
        monoharness_gateway::ValveDoorController::new(valve),
        || Ok(MemStore::new()),
    )
    .await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
    common::Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn board_api_crud_validation_and_runtime_context_injection() {
    let provider = Arc::new(CaptureProvider::default());
    let env = boot_board_env(provider.clone()).await;

    // Starts empty.
    let (st, list) = send_json(
        &env,
        "GET",
        "/api/board?soul_id=soul&place=web%3Asoul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list failed: {list}");
    assert_eq!(list["items"], json!([]));

    // Rejects invalid soul_id, unknown soul_id, invalid kind, and missing title.
    let (st, _) = send_json(&env, "GET", "/api/board?soul_id=..&place=web%3Asoul", None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &env,
        "GET",
        "/api/board?soul_id=ghost&place=web%3Asoul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(
        &env,
        "POST",
        "/api/board",
        Some(json!({ "soul_id": "soul", "place": "web:soul", "kind": "task", "title": "Nope" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &env,
        "POST",
        "/api/board",
        Some(json!({ "soul_id": "soul", "place": "web:soul", "kind": "note", "title": "   " })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Create a Decision item.
    let (st, created) = send_json(
        &env,
        "POST",
        "/api/board",
        Some(json!({
            "soul_id": "soul",
            "place": "web:soul",
            "kind": "decision",
            "title": "Editorial monochrome UI",
            "body": "Keep chats calm and uncluttered."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let id = created["item"]["id"].as_str().expect("id").to_owned();
    assert_eq!(created["item"]["kind"], "decision");

    // Update it.
    let (st, patched) = send_json(
        &env,
        "PATCH",
        &format!("/api/board/{id}"),
        Some(json!({
            "soul_id": "soul",
            "place": "web:soul",
            "title": "Editorial monochrome UI v2"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "patch failed: {patched}");
    assert_eq!(patched["item"]["title"], "Editorial monochrome UI v2");

    // Sending a chat message injects the active Board item into the Reason prompt.
    let (st, _) = send_json(
        &env,
        "POST",
        "/api/sessions/web%3Asoul/chat",
        Some(json!({ "text": "Remind me what we decided?" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut saw_board = false;
    for _ in 0..40 {
        let prompts = provider.prompts.lock().unwrap().clone();
        if prompts.iter().any(|p| {
            p.contains("[ROOM BOARD — LIVING CONTEXT]")
                && p.contains(
                    "[decision] Editorial monochrome UI v2: Keep chats calm and uncluttered.",
                )
        }) {
            saw_board = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        saw_board,
        "expected Board block in Reason prompt: {:?}",
        provider.prompts.lock().unwrap()
    );

    // Delete item and confirm empty.
    let (st, deleted) = send_json(
        &env,
        "DELETE",
        &format!("/api/board/{id}?soul_id=soul&place=web%3Asoul"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "delete failed: {deleted}");
    assert_eq!(deleted["ok"], true);
    let (st, after) = send_json(
        &env,
        "GET",
        "/api/board?soul_id=soul&place=web%3Asoul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after["items"], json!([]));
}
