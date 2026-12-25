//! Regression tests for the backend audit findings (HIGH #2/#4/#5):
//! model discovery refresh, structured SSE errors, `web:soul` streaming,
//! and artifact revision numbering. Offline: fake HTTP provider + scripted
//! model provider, no paid calls.

use crate::common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::StatusCode;
use monoharness_core::MemStore;
use monoharness_gateway::{GatewayConfig, SystemClock, parse_config_str};
use monoharness_protocol::ActorId;
use monoharness_reason::{
    ModelProvider, ProviderFailureClass, ScriptedModelProvider, ScriptedReply,
};
use serde_json::{Value, json};

use common::{
    Env, LiveSse, boot_from_toml, boot_on_dir_with, call_with_headers, json_req,
    ollama_config as base_ollama_config, parts_and_status, serve_fake as common_serve_fake,
    sse_envelopes, terminal_status,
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

async fn boot_scripted(provider: Arc<dyn ModelProvider>) -> Env {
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
async fn whoever_arrives_is_greeted_once_in_their_language_and_time_zone() {
    let env = boot().await;
    let welcome = |place: &str| {
        json_req(
            "POST",
            &format!("/api/sessions/{place}/welcome"),
            &json!({ "locale": "id", "timezone": "Asia/Jakarta" }),
            &env,
            true,
        )
    };
    let (_, elsewhere) = call(&env.app, welcome("web:ch-1")).await;
    assert!(elsewhere.contains(r#""welcomed":false"#), "{elsewhere}");
    let (both, again) = tokio::join!(
        call(&env.app, welcome("web:soul")),
        call(&env.app, welcome("web:soul"))
    );
    let greeted = [both.1, again.1].concat();
    assert_eq!(
        greeted.matches(r#""welcomed":true"#).count(),
        1,
        "{greeted}"
    );

    let get = |path: &str| json_req("GET", path, &json!({}), &env, false);
    let (_, messages) = call(&env.app, get("/api/sessions/web:soul/messages")).await;
    assert_eq!(
        messages.matches(r#""text":"Halo, aku"#).count(),
        1,
        "{messages}"
    );
    let (_, config) = call(&env.app, get("/api/config")).await;
    assert!(config.contains(r#""timezone":"Asia/Jakarta""#), "{config}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn models_endpoint_lists_aliases_and_never_upstream_ids() {
    let env = boot().await;
    let (status, body) = call(
        &env.app,
        json_req("GET", "/api/models", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The list's shape and values are locked by tests/golden_api.rs; this test proves that no
    // upstream model id or provider URL leaks and that selecting an alias updates `current`.
    assert!(
        !body.contains("up-alpha") && !body.contains("127.0.0.1"),
        "upstream leaked: {body}"
    );

    // Selecting an alias goes through config.apply and is reflected as `current`.
    let patch = json_req(
        "PATCH",
        "/api/config",
        &json!({ "model": { "alias": "beta" } }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, patch).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = call(
        &env.app,
        json_req("GET", "/api/models", &json!({}), &env, false),
    )
    .await;
    let v: Value = serde_json::from_str(&body).expect("json");
    let current: Vec<&str> = v["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["current"] == true)
        .filter_map(|m| m["alias"].as_str())
        .collect();
    assert_eq!(current, vec!["beta"], "{body}");

    // A retired alias is refused and the previous selection stays live.
    let bad = json_req(
        "PATCH",
        "/api/config",
        &json!({ "model": { "alias": "retired-model" } }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, bad).await;
    assert_ne!(status, StatusCode::OK, "{body}");

    // Providers: the registry's provider with key state, never key material.
    let (status, body) = call(
        &env.app,
        json_req("GET", "/api/providers", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let row = v["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "ollama")
        .expect("row");
    assert_eq!(row["keyless"], json!(true), "{body}");
    assert_eq!(row["logged_in"], json!(true), "{body}");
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
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );
    assert!(!body.contains("\"level\":\"error\""), "{body}");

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
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );
    assert!(!body.contains("\"level\":\"error\""), "{body}");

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
async fn web_chat_ordered_turn_parts_and_history_identity() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(speak_reply("web:soul", "hello ordered"));
    let env = boot_scripted(provider).await;

    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "say hello ordered" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("event: turn.status"), "{body}");
    assert!(body.contains("\"type\":\"part.upsert\""), "{body}");
    assert!(body.contains("\"kind\":\"speech\""), "{body}");
    assert!(body.contains("\"role\":\"final\""), "{body}");
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );
    assert_eq!(
        body.matches("\"status\":\"completed\"").count(),
        1,
        "exactly one terminal status event: {body}"
    );
    assert!(!body.contains("\"level\":\"error\""), "{body}");

    let r = json_req(
        "GET",
        "/api/sessions/web:soul/messages",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let msgs = v["messages"].as_array().expect("messages");
    let assistants: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "assistant").collect();
    assert_eq!(
        assistants.len(),
        1,
        "one assistant message per prompt: {body}"
    );
    assert!(
        assistants[0]["turn_id"]
            .as_str()
            .is_some_and(|t| t.starts_with("turn-")),
        "assistant message must carry the turn id: {body}"
    );
    // Under client-only-turn-fold, /messages returns the stored reply text without
    // server-folded `parts` or `web_turn_traces.json`.
    assert_eq!(assistants[0]["text"], "hello ordered");
    assert!(
        assistants[0].get("parts").is_none(),
        "server must not attach folded parts: {body}"
    );
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_working_memory_update_emits_task_card_part() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(ScriptedReply::text(
        json!({
            "acts": [
                {
                    "act": "act",
                    "capability_id": "working_memory.update",
                    "places": ["web:soul"],
                    "people": [],
                    "payload": "{\"plan_steps\":[{\"step\":\"Tulis laporan\",\"status\":\"completed\"},{\"step\":\"Verifikasi\",\"status\":\"completed\"}]}",
                    "motivation": 4,
                    "confidence_0_20": 16,
                    "used_ids": []
                },
                {
                    "act": "act",
                    "capability_id": "chat.speak",
                    "places": ["web:soul"],
                    "people": [],
                    "payload": "Selesai dan terverifikasi.",
                    "motivation": 4,
                    "confidence_0_20": 16,
                    "used_ids": []
                }
            ]
        })
        .to_string(),
    ));
    let env = boot_scripted(provider).await;
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "kerjakan tugas panjang" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"type\":\"part.upsert\""), "{body}");
    assert!(body.contains("\"kind\":\"tasks\""), "{body}");
    assert!(body.contains("Tulis laporan"), "{body}");
    assert!(body.contains("\"kind\":\"speech\""), "{body}");
    assert!(body.contains("\"role\":\"final\""), "{body}");
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );
    assert!(!body.contains("\"level\":\"error\""), "{body}");

    let r = json_req(
        "GET",
        "/api/sessions/web:soul/messages",
        &json!({}),
        &env,
        false,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let assistants: Vec<&Value> = v["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["role"] == "assistant")
        .collect();
    assert_eq!(assistants.len(), 1, "{body}");
    // Under client-only-turn-fold, /messages does not include server-folded `parts`.
    assert!(
        assistants[0].get("parts").is_none(),
        "server must not attach folded parts: {body}"
    );
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_speak_with_pending_plan_update_is_not_empty_reply() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(ScriptedReply::text(
        json!({
            "acts": [
                {
                    "act": "act",
                    "capability_id": "chat.speak",
                    "places": ["web:soul"],
                    "people": [],
                    "payload": "Siap, saya mulai riset.",
                    "motivation": 4,
                    "confidence_0_20": 16,
                    "used_ids": []
                },
                {
                    "act": "act",
                    "capability_id": "working_memory.update",
                    "places": ["web:soul"],
                    "people": [],
                    "payload": "{\"plan_steps\":[{\"step\":\"Cari berita\",\"status\":\"in_progress\"},{\"step\":\"Rangkum\",\"status\":\"pending\"}]}",
                    "motivation": 4,
                    "confidence_0_20": 16,
                    "used_ids": []
                }
            ]
        })
        .to_string(),
    ));
    provider.push(ScriptedReply::text(
        json!({
            "acts": [
                {
                    "act": "act",
                    "capability_id": "working_memory.update",
                    "places": ["web:soul"],
                    "people": [],
                    "payload": "{\"plan_steps\":[{\"step\":\"Cari berita\",\"status\":\"completed\"},{\"step\":\"Rangkum\",\"status\":\"completed\"}]}",
                    "motivation": 4,
                    "confidence_0_20": 16,
                    "used_ids": []
                },
                {
                    "act": "act",
                    "capability_id": "chat.speak",
                    "places": ["web:soul"],
                    "people": [],
                    "payload": "Riset selesai.",
                    "motivation": 4,
                    "confidence_0_20": 16,
                    "used_ids": []
                }
            ]
        })
        .to_string(),
    ));
    let env = boot_scripted(provider).await;
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "riset berita" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("empty_reply"), "{body}");
    assert!(!body.contains("\"level\":\"error\""), "{body}");
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );
    assert!(body.contains("Riset selesai."), "{body}");
    let final_speeches = body.matches("\"role\":\"final\"").count();
    assert_eq!(final_speeches, 1, "exactly one final speech: {body}");
    drop(env.rt);
}

/// Streams one reasoning chunk before every scripted reply.
#[derive(Debug)]
struct ReasoningProvider(ScriptedModelProvider);

impl ModelProvider for ReasoningProvider {
    fn provider_name(&self) -> &str {
        self.0.provider_name()
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        self.0.invoke(request)
    }

    fn invoke_streaming_with_activity(
        &self,
        request: &monoharness_reason::ModelRequest,
        on_text: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
        _on_activity: &mut dyn FnMut(Option<&str>),
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        on_reasoning("weighing the options");
        self.0.invoke_streaming(request, on_text)
    }
}

/// The one assistant message `GET …/messages` returns for `place`.
async fn reloaded_answer(app: &axum::Router, env: &Env, place: &str) -> Value {
    let path = format!("/api/sessions/{place}/messages");
    let (status, body) = call(app, json_req("GET", &path, &json!({}), env, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let history: Value = serde_json::from_str(&body).expect("history json");
    let answers: Vec<&Value> = history["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["role"] == "assistant")
        .collect();
    assert_eq!(answers.len(), 1, "{place}: {history}");
    answers[0].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_ended_turn_reloads_as_it_was_shown_also_after_a_restart() {
    let speak = |place: &str, text: &str| {
        ScriptedReply::text(
            json!({"acts": [{"act": "act", "capability_id": "chat.speak", "places": [place], "people": [],
                "motivation": 4, "confidence_0_20": 18, "used_ids": [], "payload": text}]})
            .to_string(),
        )
    };
    for (place, reply, ends) in [
        (
            "web:soul:done",
            speak("web:soul:done", "All good."),
            "completed",
        ),
        (
            "web:soul:limit",
            ScriptedReply::failure(ProviderFailureClass::RateLimit, "HTTP 429: quota exceeded"),
            "failed",
        ),
        (
            "web:soul:stop",
            speak("web:soul:stop", &"word ".repeat(400)),
            "interrupted",
        ),
    ] {
        let scripted = ScriptedModelProvider::from_replies([reply]).with_stream_pacing(16, 25);
        let env = boot_scripted(Arc::new(ReasoningProvider(scripted))).await;
        let path = format!("/api/sessions/{place}/chat");
        let ask = json_req("POST", &path, &json!({ "text": "hello" }), &env, true);
        let live = LiveSse::open(&env.app, ask).await;
        if ends == "interrupted" {
            live.wait_for("streamed text", |b| b.contains("speech:draft"))
                .await;
            let path = format!("/api/sessions/{place}/cancel");
            call(&env.app, json_req("POST", &path, &json!({}), &env, true)).await;
        }
        let body = live
            .wait_for("the end of the turn", |b| {
                terminal_status(b).is_some_and(|s| s == ends)
            })
            .await;
        let shown = parts_and_status(&sse_envelopes(&body));
        assert!(shown.0.iter().any(|p| p["text"] == "weighing the options"));
        assert_eq!(shown.1.get("error").is_some(), ends == "failed", "{body}");

        // At once, from the turn that just ended.
        let now = reloaded_answer(&env.app, &env, place).await;
        assert_eq!(
            parts_and_status(now["events"].as_array().expect("events")),
            shown
        );

        // From the event log alone: this web state never saw the turn.
        let restarted = monoharness_web::AppState::new(
            Arc::clone(&env.state.owner),
            Arc::clone(&env.state.auth),
            env.dir.path().to_path_buf(),
            None,
        );
        let app = monoharness_web::build_app(restarted);
        let mut stored = Value::Null;
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let path = format!("/api/sessions/{place}/messages");
            let (_, body) = call(&app, json_req("GET", &path, &json!({}), &env, false)).await;
            if body.contains("\"events\"") {
                stored = reloaded_answer(&app, &env, place).await;
                break;
            }
        }
        assert_eq!(
            parts_and_status(stored["events"].as_array().expect("stored events")),
            shown
        );
        for field in ["text", "meta", "events"] {
            assert_eq!(now[field], stored[field], "{place}: {field}");
        }
        assert_eq!(
            stored["meta"]["error"]["upstream_status"],
            if ends == "failed" {
                json!(429)
            } else {
                Value::Null
            }
        );
        if ends == "interrupted" {
            assert!(stored["text"].as_str().expect("text").starts_with("word"));
        }
        env.rt.shutdown().await;
    }
}

/// The next process of a web server that was killed with `events` in its log.
async fn boot_after_kill(
    events: Vec<monoharness_core::EventRecord>,
    provider: ScriptedModelProvider,
) -> Env {
    use monoharness_core::Store as _;
    let dir = tempfile::Builder::new()
        .prefix("web-audit-restart-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    let text = ollama_config("http://127.0.0.1:9");
    std::fs::write(dir.path().join("monoharness.toml"), &text).expect("config");
    let cfg: GatewayConfig = parse_config_str(
        &text,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .expect("parse config");
    let (rt, state, app) = boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        Arc::new(SystemClock::new()),
        Some(Arc::new(provider)),
        monoharness_core::NoopDoors,
        move || {
            let mut store = MemStore::new();
            for event in events {
                store.append(event)?;
            }
            Ok(store)
        },
    )
    .await;
    Env {
        csrf: state.auth.csrf_token().to_owned(),
        cookie: state.auth.cookie_value_for(state.auth.session_id()),
        rt,
        state,
        app,
        dir,
    }
}

/// A turn killed during its model call goes on in the next process as the same turn of the same
/// chat. Killed again before it got anything done, it ends with a reason the chat shows.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_turn_killed_during_its_model_call_goes_on_after_the_restart() {
    const PLACE: &str = "web:soul:killed";
    let thinking = |reply: &str| {
        let speak = json!({"acts": [{"act": "act", "capability_id": "chat.speak",
            "places": [PLACE], "people": [], "motivation": 4, "confidence_0_20": 18,
            "used_ids": [], "payload": reply}]});
        ScriptedModelProvider::from_replies([ScriptedReply::text(speak.to_string())])
            .with_stream_pacing(16, 25)
    };
    let long = "word ".repeat(400);
    let first = boot_scripted(Arc::new(thinking(&long))).await;
    let path = format!("/api/sessions/{PLACE}/chat");
    let ask = json_req("POST", &path, &json!({ "text": "hello" }), &first, true);
    let live = LiveSse::open(&first.app, ask).await;
    let seen = live
        .wait_for("streamed text", |b| b.contains("speech:draft"))
        .await;
    let turn_id = sse_envelopes(&seen)[0]["turn_id"].clone();
    assert!(turn_id.is_string(), "{seen}");
    let killed_once = first.rt.handle().read_events().await.expect("events");
    first.rt.shutdown().await;

    let answer_when = async |env: &Env, status: &str| {
        let mut shown = String::new();
        for _ in 0..400 {
            let path = format!("/api/sessions/{PLACE}/messages");
            let (_, body) = call(&env.app, json_req("GET", &path, &json!({}), env, false)).await;
            let history: Value = serde_json::from_str(&body).expect("history");
            let answer = history["messages"].as_array().and_then(|m| m.last());
            let events = answer.and_then(|a| a["events"].as_array());
            if events.is_some_and(|e| parts_and_status(e).1["status"] == status) {
                return reloaded_answer(&env.app, env, PLACE).await;
            }
            shown = body;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the turn never was {status}: {shown}");
    };

    // It answers.
    let second = boot_after_kill(killed_once.clone(), thinking("Here I am again.")).await;
    monoharness_web::routes::resume_interrupted_turns(second.state.clone()).await;
    let answer = answer_when(&second, "completed").await;
    assert_eq!(answer["text"], "Here I am again.", "{answer}");
    assert_eq!(answer["turn_id"], turn_id, "{answer}");
    second.rt.shutdown().await;

    // Killed before the message was handled: it is answered now.
    let mut only_recorded = killed_once.clone();
    let message = only_recorded
        .iter()
        .position(|e| e.payload.as_bytes() == b"hello")
        .expect("message");
    only_recorded.truncate(message + 1);
    let second = boot_after_kill(only_recorded, thinking("Now I see it.")).await;
    monoharness_web::routes::resume_interrupted_turns(second.state.clone()).await;
    let answer = answer_when(&second, "completed").await;
    assert_eq!(answer["text"], "Now I see it.", "{answer}");
    assert_eq!(answer["turn_id"], turn_id, "{answer}");
    second.rt.shutdown().await;

    // It is killed again while it thinks.
    let second = boot_after_kill(killed_once, thinking(&long)).await;
    monoharness_web::routes::resume_interrupted_turns(second.state.clone()).await;
    let answer = answer_when(&second, "running").await;
    assert_eq!(answer["turn_id"], turn_id, "{answer}");
    let killed_twice = second.rt.handle().read_events().await.expect("events");
    second.rt.shutdown().await;

    let third = boot_after_kill(killed_twice, thinking("never asked")).await;
    monoharness_web::routes::resume_interrupted_turns(third.state.clone()).await;
    let answer = answer_when(&third, "failed").await;
    assert!(answer.to_string().contains("restart_loop"), "{answer}");
    third.rt.shutdown().await;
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
    assert!(body.contains("\"level\":\"error\""), "{body}");
    assert!(body.contains("\"code\":\"rate_limited\""), "{body}");
    assert!(body.contains("\"upstream_status\":429"), "{body}");
    assert!(body.contains("\"message\""), "{body}");
    assert!(body.contains("\"detail\""), "{body}");
    assert!(body.contains("429"), "{body}");
    assert_eq!(terminal_status(&body).as_deref(), Some("failed"), "{body}");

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
    assert!(!body.contains("\"level\":\"error\""), "{body}");
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );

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
    assert!(!body.contains("\"level\":\"error\""), "{body}");
    assert_eq!(
        terminal_status(&body).as_deref(),
        Some("completed"),
        "{body}"
    );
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
    let (turn_id, _rx) = env.state.turns.start_turn_with_prompt(
        "soul".to_owned(),
        "web:soul:reload".to_owned(),
        1_700_000_000_000,
        Some("Reload Test".to_owned()),
        String::new(),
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
    assert!(body.contains("\"status\":\"completed\""), "{body}");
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
    let valve_cfg = build_valve_config(cfg.policy_sections());
    let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner_actor, now);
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
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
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
    // Longer ago than a question in a chat waits.
    let expired_ts = Time::from_millis(
        now.as_millis()
            .saturating_sub((monoharness_valve::APPROVAL_TTL_CHAT_S + 60) * 1_000),
    );
    let owner_actor = ActorId::new("per_owner");
    let approval_secrets =
        load_approval_secrets(Some(&secrets_path), |_| None).expect("approval secrets");
    let mac_key = resolve_approval_mac_key(&approval_secrets);
    let valve_cfg = build_valve_config(cfg.policy_sections());
    let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner_actor, now);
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
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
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

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn web_chat_interaction_question_card_parks_and_resumes_same_turn() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(ScriptedReply::text(
        json!({
            "acts": [{
                "act": "act",
                "capability_id": "system.interaction_request",
                "places": ["system:gateway"],
                "people": [],
                "payload": "{\"kind\":\"form\",\"title\":\"Pilih format\",\"prompt\":\"Mau dibuatkan apa?\",\"fields\":[{\"key\":\"format\",\"label\":\"Format\",\"options\":[\"laporan\",\"ringkasan\",\"ide\"],\"required\":true}]}",
                "motivation": 4,
                "confidence_0_20": 16,
                "used_ids": []
            }]
        })
        .to_string(),
    ));
    provider.push(ScriptedReply::text(
        json!({
            "acts": [{
                "act": "act",
                "capability_id": "chat.speak",
                "places": ["web:soul"],
                "people": [],
                "payload": "Baik, saya buat laporan.",
                "motivation": 4,
                "confidence_0_20": 16,
                "used_ids": []
            }]
        })
        .to_string(),
    ));
    let env = boot_scripted(provider).await;
    let r = json_req(
        "POST",
        "/api/sessions/web:soul/chat",
        &json!({ "text": "Aku bingung mau dibuatkan apa, tanyakan dulu." }),
        &env,
        true,
    );
    let live = LiveSse::open(&env.app, r).await;
    assert_eq!(live.status, StatusCode::OK);
    let body = live
        .wait_for("parked question", |b| {
            b.contains("\"status\":\"requires_action\"") && b.contains("Mau dibuatkan apa?")
        })
        .await;
    assert!(body.contains("\"reason\":\"question\""), "{body}");
    assert!(!live.finished(), "a parked turn keeps its stream open");
    assert_eq!(terminal_status(&body), Some("requires_action".to_owned()));
    assert!(body.contains("laporan"), "{body}");
    let turn_id = body
        .lines()
        .find_map(|line| {
            line.strip_prefix("data: ")
                .and_then(|d| serde_json::from_str::<Value>(d).ok())
                .and_then(|v| {
                    v.get("turn_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
        })
        .expect("turn_id in stream");

    let (st, qbody) = call(
        &env.app,
        json_req(
            "GET",
            "/api/questions?place=web%3Asoul",
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{qbody}");
    let qv: Value = serde_json::from_str(&qbody).expect("questions json");
    let qid = qv["questions"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|q| q["id"].as_str())
        .expect("open question card")
        .to_owned();

    let (st, rbody) = call(
        &env.app,
        json_req(
            "POST",
            &format!("/api/questions/{qid}/reply"),
            &json!({ "answers": ["laporan"] }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rbody}");
    let rv: Value = serde_json::from_str(&rbody).expect("reply json");
    assert_eq!(rv["turn_id"], turn_id.as_str(), "{rbody}");
    let stream_url = rv["stream_url"].as_str().expect("stream_url").to_owned();

    // Answered interaction cards must not remain open/pending in the questions API.
    let (st, qafter) = call(
        &env.app,
        json_req(
            "GET",
            "/api/questions?place=web%3Asoul",
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{qafter}");
    let qav: Value = serde_json::from_str(&qafter).expect("questions json");
    assert!(
        qav["questions"]
            .as_array()
            .is_some_and(|items| !items.iter().any(|q| q["id"] == qid.as_str())),
        "answered interaction must not remain open: {qafter}"
    );

    // The same open stream resumes and finishes; no second stream is needed.
    assert!(stream_url.contains(&turn_id));
    let sbody = live
        .wait_for("resumed completion", |b| {
            terminal_status(b).as_deref() == Some("completed")
        })
        .await;
    assert!(sbody.contains("Baik, saya buat laporan."), "{sbody}");
    assert!(sbody.contains("\"state\":\"answered\""), "{sbody}");
    assert!(sbody.matches("\"turn.status\"").count() >= 3, "{sbody}");

    let (st, mbody) = call(
        &env.app,
        json_req(
            "GET",
            "/api/sessions/web:soul/messages",
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mbody}");
    let mv: Value = serde_json::from_str(&mbody).expect("messages json");
    let assistants: Vec<&Value> = mv["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["role"] == "assistant")
        .collect();
    assert_eq!(assistants.len(), 1, "same turn/message: {mbody}");
    assert_eq!(assistants[0]["turn_id"], turn_id.as_str(), "{mbody}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn sessions_create_uses_unique_places_and_hides_empty_duplicates() {
    let provider = Arc::new(ScriptedModelProvider::new());
    let env = boot_scripted(provider).await;
    let first = call(
        &env.app,
        json_req("POST", "/api/souls/soul/sessions", &json!({}), &env, true),
    )
    .await;
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    let first_v: Value = serde_json::from_str(&first.1).expect("json");
    let first_place = first_v["place"].as_str().expect("place").to_owned();

    // Parallel tabs creating a chat at the same time must get distinct places.
    let second = call(
        &env.app,
        json_req("POST", "/api/souls/soul/sessions", &json!({}), &env, true),
    )
    .await;
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    let second_v: Value = serde_json::from_str(&second.1).expect("json");
    let second_place = second_v["place"].as_str().expect("place").to_owned();
    assert_ne!(second_place, first_place, "{}", second.1);

    let (status, body) = call(
        &env.app,
        json_req("GET", "/api/souls/soul/sessions", &json!({}), &env, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let places: Vec<&str> = v["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .filter_map(|s| s["place"].as_str())
        .collect();
    assert!(places.contains(&"web:soul"), "{body}");
    assert_eq!(
        places.iter().filter(|p| p.starts_with("web:soul:")).count(),
        0,
        "empty untitled sessions must not appear as duplicate New chat rows: {body}"
    );
    drop(env.rt);
}

fn frames_of(body: &str) -> Vec<(Vec<String>, Value)> {
    body.split("\n\n")
        .filter_map(|block| {
            let lines: Vec<String> = block.lines().map(ToOwned::to_owned).collect();
            let data = lines.iter().find_map(|l| l.strip_prefix("data: "))?;
            Some((lines.clone(), serde_json::from_str::<Value>(data).ok()?))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn sse_event_sets_id_for_durable_only_and_reattach_folds_to_the_same_view() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(speak_reply("web:soul", "hello cursor"));
    let env = boot_scripted(provider).await;
    let (status, _, body) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            "/api/sessions/web:soul/chat",
            &json!({ "text": "say hello" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let frames = frames_of(&body);
    assert!(!frames.is_empty(), "{body}");
    let mut last_seq = 0;
    for (lines, data) in &frames {
        let ty = data["ev"]["type"].as_str().expect("type");
        assert_eq!(data["v"], json!(2));
        let has_id = lines.iter().any(|l| l.starts_with("id: "));
        let durable = ty == "turn.status" || ty == "part.upsert";
        assert_eq!(has_id, durable, "id: only on durable frames ({ty})");
        if durable {
            let seq = data["seq"].as_u64().expect("seq");
            assert_eq!(seq, last_seq + 1, "durable seq is dense and monotonic");
            last_seq = seq;
        }
    }
    let turn_id = frames[0].1["turn_id"].as_str().expect("turn_id").to_owned();
    // Positions are fixed by each id's first upsert; later upserts replace in place.
    let mut live_ids: Vec<String> = Vec::new();
    for (_, d) in frames
        .iter()
        .filter(|(_, d)| d["ev"]["type"] == "part.upsert")
    {
        let id = d["ev"]["part"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if !live_ids.contains(&id) {
            live_ids.push(id);
        }
    }

    // Reattach with a cursor inside the buffer replays exactly the durable tail.
    let (_, _, tail) = call_with_headers(
        &env.app,
        json_req(
            "GET",
            &format!("/api/turns/{turn_id}/stream?after=1"),
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    let tail_seqs: Vec<u64> = frames_of(&tail)
        .iter()
        .filter_map(|(_, d)| d["seq"].as_u64())
        .collect();
    assert_eq!(tail_seqs, (2..=last_seq).collect::<Vec<_>>(), "{tail}");

    // Reattach without a cursor sends one resync that folds to the same parts as the live stream.
    let (_, _, resync) = call_with_headers(
        &env.app,
        json_req(
            "GET",
            &format!("/api/turns/{turn_id}/stream"),
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    let frames = frames_of(&resync);
    assert!(
        frames.len() >= 2,
        "replay without cursor returns full durable envelope log: {resync}"
    );
    assert!(
        frames
            .iter()
            .any(|(_, v)| v["ev"]["type"] == json!("turn.status")
                && v["ev"]["status"] == json!("completed")),
        "replayed log includes terminal status: {resync}"
    );
    assert!(
        frames
            .windows(2)
            .all(|w| w[1].1["seq"].as_u64() == w[0].1["seq"].as_u64().map(|s| s + 1)),
        "replayed seq must be dense: {resync}"
    );
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn messages_include_parts_for_running_turn() {
    use monoharness_web::turn_fold::{PartBody, PartStatus, QuestionState};
    use monoharness_web::turn_registry::TurnEvent;
    use monoharness_web::working_context::TurnQuestionItem;
    let env = boot().await;
    let (turn_id, _rx) = env.state.turns.start_turn_with_prompt(
        "soul".to_owned(),
        "web:soul:running".to_owned(),
        1_700_000_000_000,
        None,
        "ask me twice".to_owned(),
    );
    let question = |id: &str| {
        TurnEvent::Part(monoharness_web::turn_fold::Part::new(
            format!("question:{id}"),
            PartStatus::Running,
            PartBody::Question {
                question: TurnQuestionItem {
                    id: id.to_owned(),
                    header: "h".to_owned(),
                    question: format!("{id}?"),
                    options: Vec::new(),
                    fields: Vec::new(),
                    multiple: false,
                    custom: true,
                    secret: false,
                    connects: None,
                    answered: false,
                    dismissed: false,
                    answers: None,
                },
                state: QuestionState::Pending,
            },
        ))
    };
    env.state
        .turns
        .publish(&turn_id, question("q1"), 1_700_000_000_100);
    env.state.turns.publish(
        &turn_id,
        TurnEvent::QuestionResolved {
            id: "q1".into(),
            dismissed: false,
            answers: Some(vec!["a".into()]),
        },
        1_700_000_000_200,
    );
    env.state
        .turns
        .publish(&turn_id, question("q2"), 1_700_000_000_300);
    let (status, _, body) = call_with_headers(
        &env.app,
        json_req(
            "GET",
            "/api/sessions/web:soul:running/messages",
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let assistant = v["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["role"] == "assistant")
        .expect("assistant message for the running turn");
    assert_eq!(assistant["turn_id"], json!(turn_id));
    assert!(
        assistant.get("parts").is_none(),
        "server must not emit folded parts: {body}"
    );
    let events = assistant["events"]
        .as_array()
        .expect("durable events for running turn");
    assert!(
        events
            .iter()
            .any(|e| e["ev"]["type"] == json!("turn.status")
                && e["ev"]["status"] == json!("requires_action")),
        "events include requires_action status: {body}"
    );
    let question_ids: std::collections::BTreeSet<&str> = events
        .iter()
        .filter(|e| {
            e["ev"]["type"] == json!("part.upsert") && e["ev"]["part"]["kind"] == json!("question")
        })
        .filter_map(|e| e["ev"]["part"]["id"].as_str())
        .collect();
    assert_eq!(question_ids.len(), 2, "both Ask cards in events: {body}");
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn turn_metrics_export_ndjson_since() {
    use monoharness_web::turn_registry::{ModelCallSample, TurnEvent};
    let env = boot().await;
    for (i, place) in ["web:soul:m1", "web:soul:m2"].iter().enumerate() {
        let t0 = 1_700_000_000_000 + (i as u64) * 10_000;
        let (turn_id, _rx) = env.state.turns.start_turn_with_prompt(
            "soul".to_owned(),
            (*place).to_owned(),
            t0,
            None,
            "p".to_owned(),
        );
        env.state.turns.publish(
            &turn_id,
            TurnEvent::ModelCall(ModelCallSample {
                input_tokens: Some(100),
                cached_tokens: Some(60),
                output_tokens: Some(10),
                latency_ms: 50,
                model_alias: "alpha".to_owned(),
                provider_route: "custom".to_owned(),
                ..ModelCallSample::default()
            }),
            t0 + 100,
        );
        env.state
            .turns
            .publish(&turn_id, TurnEvent::Done { ok: true }, t0 + 500);
    }
    let get = |q: &str| {
        json_req(
            "GET",
            &format!("/api/turns/metrics{q}"),
            &json!({}),
            &env,
            false,
        )
    };
    let (status, headers, body) = call_with_headers(&env.app, get("?since=1700000000000")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["content-type"], "application/x-ndjson");
    let lines: Vec<Value> = body
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json line"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(
        lines[0]["finished_at"].as_u64() < lines[1]["finished_at"].as_u64(),
        "ordered by finish"
    );
    assert_eq!(lines[0]["metrics"]["model_calls"], json!(1));
    assert_eq!(lines[0]["metrics"]["cached_input_tokens"], json!(60));
    assert_eq!(lines[0]["metrics"]["cost_usd"], Value::Null);
    assert_eq!(lines[0]["status"], json!("completed"));
    // `since` after the first finish keeps only the second turn.
    let (_, _, later) = call_with_headers(&env.app, get("?since=1700000010000")).await;
    assert_eq!(later.lines().count(), 1);
    // Anonymous callers get nothing: the export is owner-only like the rest of /api.
    let anon = axum::http::Request::builder()
        .method("GET")
        .uri("/api/turns/metrics?since=0")
        .header("host", "127.0.0.1:4173")
        .body(Body::empty())
        .expect("request");
    let (anon_status, _, _) = call_with_headers(&env.app, anon).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);
    drop(env.rt);
}

/// Audit G12: when no prebuilt release exists, install fails clearly with 404 and never
/// clones or builds from source.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn plugin_install_without_a_release_never_builds_from_source() {
    use std::io::{Read, Write};

    // Run the handler in a fresh process so other tests never see the fake marketplace.
    const CHILD: &str = "MONO_TEST_PLUGIN_INSTALL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        check_plugin_install_response().await;
        return;
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let requests: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            seen.lock()
                .unwrap()
                .push(head.lines().next().unwrap_or_default().to_owned());
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let src_dir = tempfile::tempdir().expect("src dir");
    let status = tokio::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "audit_regression_tests::plugin_install_without_a_release_never_builds_from_source",
        ])
        .env(CHILD, "1")
        .env("MONO_PLUGIN_GITHUB_API_BASE", &base)
        .env("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &base)
        .status()
        .await
        .expect("run isolated plugin install test");
    assert!(status.success(), "isolated plugin install failed: {status}");
    let requests = requests.lock().unwrap().clone();
    assert!(!requests.is_empty(), "expected a release lookup");
    assert!(
        requests.iter().all(|line| !line.contains(".git")),
        "no clone may be attempted: {requests:?}"
    );
    let _ = src_dir;
}

async fn check_plugin_install_response() {
    let env = boot().await;
    let r = json_req(
        "POST",
        "/api/plugins/install",
        &json!({ "repo": "someone/mono-sample" }),
        &env,
        true,
    );
    let (status, body) = call(&env.app, r).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains("No matching prebuilt GitHub release asset was found"),
        "the 404 explains that no matching release asset was found: {body}"
    );
    drop(env.rt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn question_survives_web_restart_reply_and_dismiss_via_book() {
    use monoharness_protocol::{ExpectKind, PlaceId, Time};
    use monoharness_web::working_context::{
        BookQuestionRecord, QuestionOption, TurnQuestionItem, encode_question_condition,
    };

    let env = boot().await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let open_q = |id: &str, header: &str, prompt: &str| BookQuestionRecord {
        soul_id: "soul".to_owned(),
        place: "web:soul".to_owned(),
        turn_id: "turn-old".to_owned(),
        item: TurnQuestionItem {
            id: id.to_owned(),
            header: header.to_owned(),
            question: prompt.to_owned(),
            options: vec![QuestionOption {
                label: "Yes".to_owned(),
                description: String::new(),
            }],
            fields: Vec::new(),
            multiple: false,
            custom: true,
            secret: false,
            connects: None,
            answered: false,
            dismissed: false,
            answers: None,
        },
    };
    let q1 = open_q("q-book-1", "Confirm", "Deploy now?");
    let q2 = open_q("q-book-2", "Optional", "Send summary?");
    env.state
        .owner
        .handle()
        .open_commitment(
            None,
            PlaceId::new("web:soul"),
            ExpectKind::Response,
            Time::from_millis(now + 60_000),
            Time::from_millis(now + 3_600_000),
            encode_question_condition(&q1),
            None,
        )
        .await
        .expect("open q1");
    env.state
        .owner
        .handle()
        .open_commitment(
            None,
            PlaceId::new("web:soul"),
            ExpectKind::Response,
            Time::from_millis(now + 60_000),
            Time::from_millis(now + 3_600_000),
            encode_question_condition(&q2),
            None,
        )
        .await
        .expect("open q2");

    // Simulate a web restart with an empty ActiveTurnRegistry.
    let restarted = monoharness_web::AppState::new(
        Arc::clone(&env.state.owner),
        Arc::clone(&env.state.auth),
        env.dir.path().to_path_buf(),
        None,
    );
    let app = monoharness_web::build_app(restarted);

    let (st, list_body) = call(
        &app,
        json_req("GET", "/api/questions", &json!({}), &env, false),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_body}");
    let lv: Value = serde_json::from_str(&list_body).expect("json");
    let listed = lv["questions"].as_array().expect("questions array");
    assert!(
        listed
            .iter()
            .any(|q| q["id"] == "q-book-1" && q["question"] == "Deploy now?")
    );
    assert!(
        listed
            .iter()
            .any(|q| q["id"] == "q-book-2" && q["question"] == "Send summary?")
    );

    // Answer q1 after restart -> settles book record & rejects duplicate reply.
    let (st, rbody) = call(
        &app,
        json_req(
            "POST",
            "/api/questions/q-book-1/reply",
            &json!({ "answers": ["Yes"] }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rbody}");
    let rv: Value = serde_json::from_str(&rbody).expect("reply json");
    assert_eq!(rv["answered"], true);
    assert_eq!(rv["answers"], json!(["Yes"]));

    let (st, dup) = call(
        &app,
        json_req(
            "POST",
            "/api/questions/q-book-1/reply",
            &json!({ "answers": ["No"] }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{dup}");

    // Dismiss q2 -> settles book record as cancelled/dismissed.
    let (st, dbody) = call(
        &app,
        json_req(
            "POST",
            "/api/questions/q-book-2/dismiss",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{dbody}");
    let dv: Value = serde_json::from_str(&dbody).expect("dismiss json");
    assert_eq!(dv["dismissed"], true);

    let (st, after) = call(
        &app,
        json_req("GET", "/api/questions", &json!({}), &env, false),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{after}");
    let av: Value = serde_json::from_str(&after).expect("json");
    assert!(av["questions"].as_array().expect("questions").is_empty());

    drop(env.rt);
}
