//! Regression tests for the backend audit findings (HIGH #2/#4/#5):
//! model discovery refresh, structured SSE errors, `web:soul` streaming,
//! and artifact revision numbering. Offline: fake HTTP provider + scripted
//! model provider, no paid calls.

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::StatusCode;
use monoharness_core::MemStore;
use monoharness_gateway::{GatewayConfig, GatewayOwner, SystemClock, parse_config_str};
use monoharness_protocol::ActorId;
use monoharness_reason::{ProviderFailureClass, ScriptedModelProvider, ScriptedReply};
use serde_json::{Value, json};

use common::{
    Env, boot_from_toml, boot_on_dir_with, call_with_headers, json_req,
    ollama_config as base_ollama_config, register_fake_workspace_body,
    serve_fake as common_serve_fake,
};

const CHAT_REPLY: &str = r#"{"model":"m","choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;

fn serve_fake() -> String {
    common_serve_fake(CHAT_REPLY)
}

fn ollama_config(base: &str) -> String {
    base_ollama_config(base, "")
}

async fn boot() -> Env {
    let base = serve_fake();
    boot_from_toml(ollama_config(&base), "web-audit-", None).await
}

async fn boot_scripted(provider: Arc<ScriptedModelProvider>) -> Env {
    boot_from_toml(
        ollama_config("http://127.0.0.1:9"),
        "web-audit-scripted-",
        Some(provider),
    )
    .await
}

async fn call(app: &Router, r: axum::http::Request<Body>) -> (StatusCode, String) {
    let (status, _, body) = call_with_headers(app, r).await;
    (status, body)
}

/// Provider wrapper that sleeps before delegating, modelling real LLM
/// latency (3–10s). Regression guard for the live-SSE flush window: the
/// old hardcoded 2s window dropped/cross-attributed every such reply.
struct DelayedProvider {
    inner: Arc<ScriptedModelProvider>,
    delay: std::time::Duration,
}

impl monoharness_reason::ModelProvider for DelayedProvider {
    fn provider_name(&self) -> &str {
        self.inner.provider_name()
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        std::thread::sleep(self.delay);
        self.inner.invoke(request)
    }

    fn invoke_streaming(
        &self,
        request: &monoharness_reason::ModelRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        std::thread::sleep(self.delay);
        self.inner.invoke_streaming(request, on_text)
    }
}

async fn boot_delayed(provider: Arc<DelayedProvider>) -> Env {
    boot_from_toml(
        ollama_config("http://127.0.0.1:9"),
        "web-audit-delayed-",
        Some(provider),
    )
    .await
}

fn speak_reply(place: &str, text: &str) -> ScriptedReply {
    ScriptedReply::text(
        json!({
            "acts": [
                {"act": "think", "thought": "x", "motivation": 3, "confidence_0_20": 10, "used_ids": []},
                {"act": "act", "capability_id": "chat.speak", "places": [place], "people": [], "payload": text, "motivation": 4, "confidence_0_20": 10, "used_ids": []}
            ]
        })
        .to_string(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn models_empty_cache_refresh_and_test_warming() {
    // Empty cache: a plain GET must discover live instead of returning [].
    let env = boot().await;
    let r = json_req(
        "GET",
        "/api/providers/ollama/models",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["models"][0]["id"], json!("alpha"), "{body}");
    assert!(v["fetched_at_ms"].as_u64().is_some_and(|n| n > 0), "{body}");

    // Explicit refresh also discovers live.
    let r = json_req(
        "GET",
        "/api/providers/ollama/models?refresh=1",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["models"][0]["id"], json!("alpha"), "{body}");
    assert_eq!(v["cached"], json!(false), "{body}");
    drop(env.rt);

    // Fresh boot: connection test reports model_count and warms the cache,
    // so the next plain GET is served from cache (cached=true).
    let env = boot().await;
    let r = json_req("POST", "/api/providers/ollama/test", &json!({}), &env, true);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["ok"], json!(true), "{body}");
    assert_eq!(v["model_count"], json!(1), "{body}");

    let r = json_req(
        "GET",
        "/api/providers/ollama/models",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["cached"], json!(true), "{body}");
    assert_eq!(v["models"][0]["id"], json!("alpha"), "{body}");

    // Providers list carries configured/current/key_set/logged_in/model_count.
    let r = json_req("GET", "/api/providers", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let row = v["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|p| p["id"] == json!("ollama"))
        .expect("ollama row");
    assert_eq!(row["configured"], json!(true), "{body}");
    assert_eq!(row["current"], json!(true), "{body}");
    assert_eq!(row["logged_in"], json!(true), "{body}");
    assert!(row.get("key_set").is_some(), "{body}");
    assert_eq!(row["model_count"], json!(1), "{body}");
    drop(env.rt);
}

fn register_workspace_artifact_body(owner: Arc<GatewayOwner>) {
    register_fake_workspace_body(
        owner,
        &[
            "artifact.list",
            "artifact.get",
            "artifact.write",
            "artifact.version",
        ],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn artifact_revise_increments_version_to_v2() {
    let env = boot().await;
    register_workspace_artifact_body(Arc::clone(&env.state.owner));
    let r = json_req(
        "POST",
        "/api/artifacts",
        &json!({ "title": "Note", "kind": "markdown", "content": "v1 body" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("json");
    let aid = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["current_version"], json!(1), "{body}");
    assert_eq!(created["versions"][0]["version"], json!(1), "{body}");

    let r = json_req(
        "POST",
        &format!("/api/artifacts/{aid}/versions"),
        &json!({ "content": "v2 body" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let art = if v.get("artifact").is_some() {
        &v["artifact"]
    } else {
        &v
    };
    assert_eq!(art["id"], json!(aid), "{body}");
    assert_eq!(art["content"], json!("v2 body"), "{body}");
    assert_eq!(art["current_version"], json!(2), "{body}");
    let versions = art["versions"].as_array().expect("versions");
    assert_eq!(versions.len(), 2, "{body}");
    assert_eq!(versions[0]["version"], json!(1), "{body}");
    assert_eq!(versions[1]["version"], json!(2), "{body}");
    assert_eq!(versions[1]["content"], json!("v2 body"), "{body}");

    // A second revise keeps incrementing from the max, never duplicating.
    let r = json_req(
        "POST",
        &format!("/api/artifacts/{aid}/versions"),
        &json!({ "content": "v3 body" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let art = if v.get("artifact").is_some() {
        &v["artifact"]
    } else {
        &v
    };
    assert_eq!(art["current_version"], json!(3), "{body}");
    assert_eq!(
        art["versions"].as_array().expect("versions").len(),
        3,
        "{body}"
    );

    let r = json_req(
        "GET",
        &format!("/api/artifacts/{aid}"),
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"current_version\":3"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_soul_chat_streams_scripted_reply() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(speak_reply("web:soul", "hello from web"));
    provider.push(speak_reply("cli:terminal", "misaddressed hello"));
    let env = boot_scripted(provider).await;

    // Correctly-addressed reply at web:soul streams and completes.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "say hello" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("hello from web"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    assert!(!body.contains("event: error"), "{body}");

    // Mis-addressed reply (model echoes cli:terminal from prompt examples):
    // still delivered to the originating web:soul turn.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "say hello again" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("misaddressed hello"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    assert!(!body.contains("event: error"), "{body}");

    // History resolves the mis-addressed act to the web:soul conversation.
    let r = json_req(
        "GET",
        "/api/sessions/web:soul/messages",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("misaddressed hello"), "{body}");
    assert!(body.contains("\"role\":\"assistant\""), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_failure_emits_structured_error_and_runlog() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(ScriptedReply::failure(
        ProviderFailureClass::RateLimit,
        "HTTP 429: quota exceeded",
    ));
    let env = boot_scripted(provider).await;

    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "hello" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("event: error"), "{body}");
    assert!(body.contains("\"code\":\"rate_limited\""), "{body}");
    assert!(body.contains("\"upstream_status\":429"), "{body}");
    assert!(body.contains("\"user_message\""), "{body}");
    assert!(body.contains("\"technical_detail\""), "{body}");
    assert!(body.contains("429"), "{body}");
    assert!(body.contains("event: done"), "{body}");

    // The failure is recorded in the runlog backing System & Status.
    let entries = env.state.owner.runlog().snapshot();
    assert!(
        entries
            .iter()
            .any(|e| e.message.contains("rate_limited") || e.message.contains("429")),
        "runlog missing structured failure: {:?}",
        entries.iter().map(|e| &e.message).collect::<Vec<_>>()
    );

    // Activity endpoint exposes rows under the UI aliases.
    let r = json_req("GET", "/api/activity", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert!(v["activity"].is_array(), "{body}");
    assert!(v["items"].is_array(), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_slow_model_reply_streams_on_same_turn_without_leak() {
    // >2.5s model latency: the pre-fix 2s flush window emitted
    // `empty_reply` here and the real reply leaked into the NEXT turn.
    let scripted = Arc::new(ScriptedModelProvider::new());
    scripted.push(speak_reply("web:soul", "slow answer one"));
    scripted.push(speak_reply("web:soul", "slow answer two"));
    let provider = Arc::new(DelayedProvider {
        inner: scripted,
        delay: std::time::Duration::from_millis(2600),
    });
    let env = boot_delayed(provider).await;

    let started = std::time::Instant::now();
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "slow question one" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(2500),
        "turn returned before the delayed model answered: {:?}",
        started.elapsed()
    );
    assert!(body.contains("slow answer one"), "{body}");
    assert!(!body.contains("slow answer two"), "{body}");
    assert!(!body.contains("event: error"), "{body}");
    assert!(body.contains("event: done"), "{body}");

    // Second turn gets its own reply only — no cross-turn misattribution.
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "slow question two" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("slow answer two"), "{body}");
    assert!(!body.contains("event: error"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn soul_create_persists_name_and_instructions_and_patch_needs_no_epoch() {
    let env = boot().await;

    // Create with the WebUI's flat profile shape: name must not be dropped,
    // instructions must persist into the soul config section.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "name": "E2E Soul", "instructions": "Be terse.", "timezone": "Asia/Jakarta" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(created["display_name"], json!("E2E Soul"), "{body}");
    assert_eq!(
        created["config"]["soul"]["instructions"],
        json!("Be terse."),
        "{body}"
    );
    let soul_id = created["soul_id"].as_str().expect("soul_id").to_owned();

    // Edit without expected_epoch: the handler injects the current epoch.
    let r = json_req(
        "PATCH",
        &format!("/api/souls/{soul_id}"),
        &json!({ "name": "Renamed Soul", "instructions": "Be kind." }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(updated["display_name"], json!("Renamed Soul"), "{body}");
    assert_eq!(
        updated["config"]["soul"]["instructions"],
        json!("Be kind."),
        "{body}"
    );

    // A stale client epoch is refreshed and retried once, not a raw 400/500.
    let r = json_req(
        "PATCH",
        &format!("/api/souls/{soul_id}"),
        &json!({ "display_name": "Again Soul", "expected_epoch": 999 }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(updated["display_name"], json!("Again Soul"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_presets_nested_valve_patches_all_ok_and_reflect() {
    let env = boot().await;

    // Create a soul to patch in soul scope.
    let r = json_req(
        "POST",
        "/api/souls",
        &json!({ "name": "Preset Soul" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let soul_id = serde_json::from_str::<Value>(&body).expect("json")["soul_id"]
        .as_str()
        .expect("soul_id")
        .to_owned();

    // The four WebUI presets, as nested `valve.*` patches (the shape the
    // server allowlist accepts). None may 400.
    let presets: [(&str, &str, bool, bool); 4] = [
        ("yolo", "off", false, false),
        ("auto", "partial", false, false),
        ("request", "enforcing", true, false),
        ("strict", "enforcing", true, true),
    ];
    for (name, mode, pending, chain_brake) in presets {
        let patch = json!({ "valve": {
            "mode": mode,
            "pending_approval": pending,
            "chain_brake": chain_brake,
        }});
        let r = json_req(
            "PATCH",
            &format!("/api/config?soul_id={soul_id}"),
            &patch,
            &env,
            true,
        );
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "preset {name}: {body}");

        let r = json_req(
            "GET",
            &format!("/api/config?soul_id={soul_id}"),
            &json!({}),
            &env,
            false,
        );
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let cfg: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(cfg["valve"]["mode"], json!(mode), "preset {name}: {body}");
        assert_eq!(
            cfg["valve"]["pending_approval"],
            json!(pending),
            "preset {name}: {body}"
        );
        assert_eq!(
            cfg["valve"]["chain_brake"],
            json!(chain_brake),
            "preset {name}: {body}"
        );
    }

    // Global scope accepts the same nested shape.
    let r = json_req(
        "PATCH",
        "/api/config",
        &json!({ "valve": { "mode": "partial", "pending_approval": false } }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "global valve patch: {body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn promises_and_jobs_endpoints_return_arrays() {
    let env = boot().await;
    for uri in ["/api/promises", "/api/promises?soul_id=soul", "/api/jobs"] {
        let r = json_req("GET", uri, &json!({}), &env, false);
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let v: Value = serde_json::from_str(&body).expect("json");
        let key = if uri.contains("jobs") {
            "jobs"
        } else {
            "promises"
        };
        assert!(v[key].is_array(), "{uri}: {body}");
    }
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn plugin_ui_visibility_roundtrip_and_validation() {
    let env = boot().await;
    let r = json_req("GET", "/api/plugins/ui-visibility", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["hidden"], json!([]), "{body}");

    let key = "plugin-workspace:sidebar_views:ws-explorer";
    let r = json_req(
        "PUT",
        "/api/plugins/ui-visibility",
        &json!({ "hidden": [key] }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let r = json_req("GET", "/api/plugins/ui-visibility", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["hidden"], json!([key]), "{body}");

    // Unknown surface / malformed keys are rejected, not persisted.
    let r = json_req(
        "PUT",
        "/api/plugins/ui-visibility",
        &json!({ "hidden": ["no-colon-shape"] }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Persisted file exists under the data dir.
    assert!(env.state.data_dir.join("web_plugin_ui.json").exists());
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn active_turns_and_reattach_stream_replay_running_and_tombstone() {
    let env = boot().await;
    let (turn_id, _rx) = env.state.turns.start_turn(
        "soul".to_owned(),
        "web:soul:reload".to_owned(),
        1_700_000_000_000,
        Some("Reload Test".to_owned()),
    );
    env.state.turns.publish(
        &turn_id,
        monoharness_web::turn_registry::TurnEvent::Thinking {
            text: "Checking steps".to_owned(),
        },
        1_700_000_000_100,
    );
    env.state.turns.publish(
        &turn_id,
        monoharness_web::turn_registry::TurnEvent::Delta {
            text: "Partial reply".to_owned(),
        },
        1_700_000_000_200,
    );

    let r = json_req("GET", "/api/turns/active", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let turns = v["turns"].as_array().expect("turns array");
    assert_eq!(turns.len(), 1, "{body}");
    assert_eq!(turns[0]["turn_id"], json!(turn_id));
    assert_eq!(turns[0]["status"], json!("running"));
    assert_eq!(turns[0]["draft_text"], json!("Partial reply"));

    // Finish turn (keeps 60s tombstone so re-attach replays snapshot + done).
    env.state.turns.publish(
        &turn_id,
        monoharness_web::turn_registry::TurnEvent::Done { ok: true },
        1_700_000_000_300,
    );

    let r = json_req(
        "GET",
        &format!("/api/turns/{turn_id}/stream"),
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Partial reply"), "{body}");
    assert!(body.contains("Checking steps"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_resolve_endpoint_signs_oob_and_succeeds() {
    use monoharness_core::{EventDetail, EventKind, EventRecord, NumericFeatures, Store};
    use monoharness_gateway::governance::{build_valve_config, build_valve_snapshot};
    use monoharness_gateway::{
        Clock, ValveDoorController, load_approval_secrets, resolve_approval_mac_key,
    };
    use monoharness_protocol::{
        Action, ActionId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityId, OpaquePayload,
        OriginActor, PlaceId, ReceiptOutcome, Taint, TerminationReason, Time,
    };
    use monoharness_valve::{Valve, compute_h_act};

    let text = format!(
        "{}\n[valve]\nmode = \"enforcing\"\npending_approval = true\n",
        ollama_config("http://127.0.0.1:9")
    );
    let dir = tempfile::Builder::new()
        .prefix("web-approval-oob-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &text).unwrap();
    std::fs::write(
        &secrets_path,
        "approval_attestation_key = \"test-secret-key\"\n",
    )
    .unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, &config_path, &secrets_path).expect("parse");

    let clock = Arc::new(SystemClock::new());
    let now = clock.now();
    let owner_actor = ActorId::new("per_owner");
    let approval_secrets =
        load_approval_secrets(Some(&secrets_path), |_| None).expect("approval secrets");
    let mac_key = resolve_approval_mac_key(&approval_secrets);
    let valve_cfg = build_valve_config(&cfg);
    let mut snap = build_valve_snapshot(&cfg, &owner_actor, now);
    snap.known_actors.insert(ActorId::new("soul"));
    let mut valve = tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
        .expect("build valve");
    valve.set_approval_attestation_key(mac_key);

    let action_id = ActionId::new("act-web-oob-1");
    let cap_id = CapabilityId::new("shell.exec");
    let payload_bytes = br#"{"command":"echo hi","human_prompt":"May I run echo hi?"}"#.to_vec();
    let places = vec![PlaceId::new("web:soul:main")];
    let act = Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: action_id.clone(),
        capability_id: cap_id.clone(),
        places,
        audience: Audience::new([owner_actor.clone()]),
        origin_actor: OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(payload_bytes.clone()),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: now,
    };
    let h_act = compute_h_act(&act, 0);
    let seeded_action = EventRecord::new_root(
        EventKind::Action,
        now,
        ActorId::new("soul"),
        PlaceId::new("web:soul:main"),
        Audience::new([owner_actor.clone()]),
        OriginActor::new(ActorId::new("soul")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(payload_bytes),
        Vec::new(),
        Some(EventDetail::Action {
            action_id: action_id.clone(),
            capability_id: cap_id.clone(),
            h_act: Some(h_act.clone()),
            correlation_id: None,
        }),
    );
    let seeded_receipt = EventRecord::new_root(
        EventKind::Receipt,
        Time::from_millis(now.as_millis() + 1),
        ActorId::new("soul"),
        PlaceId::new("web:soul:main"),
        Audience::new([owner_actor.clone()]),
        OriginActor::new(ActorId::new("soul")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id,
            capability_id: cap_id,
            outcome: ReceiptOutcome::Held,
            reason_code: None,
            detail: None,
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(0.0),
            delivered_units: Some(0),
            h_act: Some(h_act),
        }),
    );

    let (rt, state, app) = boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        clock.clone(),
        None,
        ValveDoorController::new(valve),
        move || {
            let mut store = MemStore::new();
            store.append(seeded_action.clone()).expect("append action");
            store
                .append(seeded_receipt.clone())
                .expect("append receipt");
            Ok(store)
        },
    )
    .await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = format!("mono_session={}", state.auth.session_id());
    let env = Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    };

    // Verify GET /api/approvals lists it.
    let r = json_req("GET", "/api/approvals", &json!({}), &env, false);
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("act-web-oob-1"), "{body}");

    // Resolve with { decision: "approve" } (must sign with keyed-BLAKE3 + out_of_band_channel: true).
    let r = json_req(
        "POST",
        "/api/approvals/act-web-oob-1/resolve",
        &json!({ "decision": "approve" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["applied"], json!(true), "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stale_or_expired_approvals_filtered_from_list_and_resolve() {
    use monoharness_core::{EventDetail, EventKind, EventRecord, NumericFeatures, Store as _};
    use monoharness_gateway::{
        Clock as _, ValveDoorController, build_valve_config, build_valve_snapshot,
        load_approval_secrets, resolve_approval_mac_key,
    };
    use monoharness_protocol::{
        Action, ActionId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityId, OpaquePayload,
        OriginActor, PlaceId, ReceiptOutcome, Taint, TerminationReason, Time,
    };
    use monoharness_valve::{Valve, compute_h_act};

    let dir = tempfile::Builder::new()
        .prefix("web-stale-approval-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let config_path = dir.path().join("monoharness.toml");
    let text = ollama_config("http://127.0.0.1:9");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &text).unwrap();
    std::fs::write(
        &secrets_path,
        "approval_attestation_key = \"test-secret-key\"\n",
    )
    .unwrap();
    let cfg: GatewayConfig = parse_config_str(&text, &config_path, &secrets_path).expect("parse");

    let clock = Arc::new(SystemClock::new());
    let now = clock.now();
    // 1,000,000 ms (~16.6 min) ago exceeds the 900s chat approval TTL.
    let expired_ts = Time::from_millis(now.as_millis().saturating_sub(1_000_000));
    let owner_actor = ActorId::new("per_owner");
    let approval_secrets =
        load_approval_secrets(Some(&secrets_path), |_| None).expect("approval secrets");
    let mac_key = resolve_approval_mac_key(&approval_secrets);
    let valve_cfg = build_valve_config(&cfg);
    let mut snap = build_valve_snapshot(&cfg, &owner_actor, now);
    snap.known_actors.insert(ActorId::new("soul"));
    let mut valve = tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
        .expect("build valve");
    valve.set_approval_attestation_key(mac_key);

    let action_id = ActionId::new("act-stale-expired");
    let cap_id = CapabilityId::new("plugins.enable");
    let payload_bytes =
        br#"{"plugin":"whatsapp","human_prompt":"Bolehkah saya mengaktifkan plugin WhatsApp?"}"#
            .to_vec();
    let act = Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: action_id.clone(),
        capability_id: cap_id.clone(),
        places: vec![PlaceId::new("web:soul:main")],
        audience: Audience::new([owner_actor.clone()]),
        origin_actor: OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(payload_bytes.clone()),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: expired_ts,
    };
    let h_act = compute_h_act(&act, 0);
    let seeded_action = EventRecord::new_root(
        EventKind::Action,
        expired_ts,
        ActorId::new("soul"),
        PlaceId::new("web:soul:main"),
        Audience::new([owner_actor.clone()]),
        OriginActor::new(ActorId::new("soul")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(payload_bytes),
        Vec::new(),
        Some(EventDetail::Action {
            action_id: action_id.clone(),
            capability_id: cap_id.clone(),
            h_act: Some(h_act.clone()),
            correlation_id: None,
        }),
    );
    let seeded_receipt = EventRecord::new_root(
        EventKind::Receipt,
        Time::from_millis(expired_ts.as_millis() + 1),
        ActorId::new("soul"),
        PlaceId::new("web:soul:main"),
        Audience::new([owner_actor]),
        OriginActor::new(ActorId::new("soul")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id,
            capability_id: cap_id,
            outcome: ReceiptOutcome::Held,
            reason_code: None,
            detail: None,
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(0.0),
            delivered_units: Some(0),
            h_act: Some(h_act),
        }),
    );

    let (rt, state, app) = boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        clock,
        None,
        ValveDoorController::new(valve),
        move || {
            let mut store = MemStore::new();
            store.append(seeded_action.clone()).expect("append action");
            store
                .append(seeded_receipt.clone())
                .expect("append receipt");
            Ok(store)
        },
    )
    .await;
    let csrf = state.auth.csrf_token().to_owned();
    let cookie = format!("mono_session={}", state.auth.session_id());
    let env = Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    };

    // Expired/stale approval MUST NOT appear in GET /api/approvals.
    let (status, body) = call(
        &env.app,
        json_req("GET", "/api/approvals", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("act-stale-expired"),
        "stale approval leaked: {body}"
    );

    // Resolving a stale/expired approval fails cleanly with 404 approval_not_found.
    let (status, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/approvals/act-stale-expired/resolve",
            &json!({ "decision": "approve" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn system_and_status_endpoints_return_expected_shapes() {
    let env = boot().await;
    let endpoints = [
        ("/api/doctor", "checks"),
        ("/api/usage", "purposes"),
        ("/api/people", "configured_persons"),
        ("/api/promises", "promises"),
        ("/api/activity", "activity"),
        ("/api/policy", "rules"),
        ("/api/update/check", "current_version"),
    ];
    for (uri, expected_key) in endpoints {
        let r = json_req("GET", uri, &json!({}), &env, false);
        let (status, body) = call(&env.app, r).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let v: Value = serde_json::from_str(&body).expect("json");
        assert!(
            v.get(expected_key).is_some(),
            "{uri} missing '{expected_key}': {body}"
        );
    }
    drop(env.rt);
}
