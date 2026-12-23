//! Integration tests for `monoharness-web` turn streaming, no-duplicate replies,
//! and cross-soul isolation (server streams durable events; client folds them).

use crate::common;

use std::sync::Arc;

use axum::http::StatusCode;
use monoharness_reason::{ProviderFailureClass, ScriptedModelProvider, ScriptedReply};
use serde_json::{Value, json};

use common::{boot_from_toml, call_with_headers, json_req, ollama_config};

/// End-to-end HTTP `POST /api/sessions/{place}/chat` + `GET /api/sessions/{place}/messages`
/// check across `AppState` reload verifying:
/// - `INV-TURN-01` (exactly one assistant reply per completed user turn, no duplicate messages)
/// - `INV-SOUL-01` (cross-soul messages never leak across souls on reload)
/// - Server never persists folded `web_turn_traces.json`.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn http_messages_enforces_no_duplicates_and_soul_isolation() {
    let soul_place = "web:soul:p1";
    let coding_place = "web:coding:p1";
    let soul_speak = json!({
        "acts": [{
            "act": "act",
            "capability_id": "chat.speak",
            "places": [soul_place],
            "people": [],
            "payload": "Single reply",
            "motivation": 4,
            "confidence_0_20": 10,
            "used_ids": []
        }]
    })
    .to_string();
    let coding_speak = json!({
        "acts": [{
            "act": "act",
            "capability_id": "chat.speak",
            "places": [coding_place],
            "people": [],
            "payload": "Coding reply",
            "motivation": 4,
            "confidence_0_20": 10,
            "used_ids": []
        }]
    })
    .to_string();
    let provider = Arc::new(ScriptedModelProvider::from_replies([
        ScriptedReply::text(soul_speak),
        ScriptedReply::failure(ProviderFailureClass::Timeout, "simulated idle timeout"),
        ScriptedReply::text(coding_speak),
    ]));
    let env = boot_from_toml(
        ollama_config("http://127.0.0.1:9", ""),
        "proptest-http-merge-",
        Some(provider),
    )
    .await;

    // Create secondary `coding` soul via HTTP API.
    let (status, _, create_body) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            "/api/souls",
            &json!({ "name": "Coding" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{create_body}");
    let created_soul: Value = serde_json::from_str(&create_body).expect("soul json");
    let coding_id = created_soul["soul_id"].as_str().expect("coding soul_id");
    let coding_real_place = format!("web:{coding_id}:p1");

    // 1) Successful turn on `soul_place`.
    let (status, _, sse_ok) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            &format!("/api/sessions/{soul_place}/chat"),
            &json!({ "text": "Hello Mono" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sse_ok}");

    // 2) Failed turn on `soul_place` streams the error event to the client.
    let (status, _, sse_err) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            &format!("/api/sessions/{soul_place}/chat"),
            &json!({ "text": "Fail this turn" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sse_err}");
    assert!(sse_err.contains("provider_timeout"), "{sse_err}");

    // 3) Separate turn on `coding_real_place` (must never leak into `soul_place`).
    let (status, _, sse_coding) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            &format!("/api/sessions/{coding_real_place}/chat"),
            &json!({ "text": "Coding secret prompt" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sse_coding}");

    // Rebuild AppState on the same data_dir to simulate a full process/page reload.
    let reloaded_state = monoharness_web::AppState::new(
        Arc::clone(&env.state.owner),
        Arc::clone(&env.state.auth),
        env.dir.path().to_path_buf(),
        None,
    );
    let reloaded_app = monoharness_web::build_app(reloaded_state);

    let (status, _, body) = call_with_headers(
        &reloaded_app,
        json_req(
            "GET",
            &format!("/api/sessions/{soul_place}/messages"),
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("messages json");
    let msgs = parsed["messages"].as_array().expect("messages array");

    assert_eq!(msgs.iter().filter(|m| m["role"] == "user").count(), 2);
    assert_eq!(msgs.iter().filter(|m| m["role"] == "assistant").count(), 2);
    assert_eq!(msgs[0]["text"], "Hello Mono");
    assert_eq!(msgs[1]["text"], "Single reply");
    assert_eq!(msgs[2]["text"], "Fail this turn");
    // The failed turn answers with its error, and with nothing else.
    assert_eq!(msgs[3]["role"], "assistant");
    assert_eq!(msgs[3]["text"], "");
    assert_eq!(msgs[3]["meta"]["error"]["code"], "provider_timeout");
    assert!(
        !env.dir.path().join("web_turn_traces.json").exists(),
        "server must not persist folded web_turn_traces.json"
    );
    assert!(
        !body.contains("Coding secret prompt") && !body.contains("Coding reply"),
        "INV-SOUL-01 violated: coding messages leaked into soul_place"
    );
}
