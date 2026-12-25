//! A turn that waits for a person does not stand in the way of the conversation.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use monoharness_reason::{
    ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ScriptedModelProvider,
    ScriptedReply,
};
use serde_json::{Value, json};

use crate::common::{
    self, Env, LiveSse, call_with_headers, json_req, parts_and_status, sse_envelopes,
    terminal_status,
};

const PLACE: &str = "web:soul:waits";
const ASKED: &str = "I need your permission for that.";
const SECOND: &str = "Here is the answer to your second message.";
const AFTER: &str = "The assistant is there now.";

/// Streams the scripted replies in order; chat titles do not use them up.
struct Conversation(ScriptedModelProvider);

impl Conversation {
    fn new<const N: usize>(replies: [String; N], delay_ms: u64) -> Arc<Self> {
        let replies = replies.map(ScriptedReply::text);
        Arc::new(Self(
            ScriptedModelProvider::from_replies(replies).with_stream_pacing(8, delay_ms),
        ))
    }

    fn is_title(request: &ModelRequest) -> bool {
        request.purpose != monoharness_core::ModelPurpose::Reason
    }
}

impl ModelProvider for Conversation {
    fn provider_name(&self) -> &str {
        self.0.provider_name()
    }
    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        if Self::is_title(request) {
            return ScriptedModelProvider::from_replies([ScriptedReply::text("Title")])
                .invoke(request);
        }
        self.0.invoke(request)
    }
    fn invoke_streaming(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        if Self::is_title(request) {
            return self.invoke(request);
        }
        self.0.invoke_streaming(request, on_text)
    }
}

fn act(capability: &str, place: &str, payload: &str) -> Value {
    json!({"act": "act", "capability_id": capability, "places": [place], "people": [],
        "motivation": 5, "confidence_0_20": 18, "used_ids": [], "payload": payload})
}

fn speak(text: &str) -> String {
    json!({"acts": [act("chat.speak", PLACE, text)]}).to_string()
}

/// Asks for an action that the guardrails hold.
fn held() -> String {
    let assistant = json!({"action": "create", "display_name": "Checker"});
    json!({"acts": [
        act("system.soul_manage", "system:gateway", &assistant.to_string()),
        act("chat.speak", PLACE, ASKED),
    ]})
    .to_string()
}

async fn say(env: &Env, text: &str) -> LiveSse {
    let path = format!("/api/sessions/{PLACE}/chat");
    let live = LiveSse::open(
        &env.app,
        json_req("POST", &path, &json!({ "text": text }), env, true),
    )
    .await;
    assert_eq!(live.status, StatusCode::OK);
    live
}

async fn get(env: &Env, path: &str) -> Value {
    let (status, _, body) =
        call_with_headers(&env.app, json_req("GET", path, &json!({}), env, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).expect("json")
}

fn waits(body: &str) -> bool {
    parts_and_status(&sse_envelopes(body)).1["status"] == "requires_action"
}

fn ended(body: &str) -> bool {
    matches!(
        terminal_status(body).as_deref(),
        Some("completed" | "failed" | "interrupted")
    )
}

fn turn_of(body: &str) -> String {
    sse_envelopes(body)
        .iter()
        .filter_map(|e| e["turn_id"].as_str())
        .find(|id| !id.is_empty())
        .expect("a turn")
        .to_owned()
}

/// Everything a turn said, its drafts included, and its statuses in order.
fn said_and_statuses(events: &[Value]) -> (String, Vec<String>) {
    let mut said = String::new();
    let mut statuses = Vec::new();
    for ev in events.iter().map(|e| &e["ev"]) {
        for text in [&ev["part"]["text"], &ev["delta"]] {
            said.push_str(text.as_str().unwrap_or_default());
            said.push('\n');
        }
        if let Some(status) = ev["status"].as_str() {
            statuses.push(status.to_owned());
        }
    }
    (said, statuses)
}

/// What a reload shows: the role, the turn and the status of each message.
async fn reloaded(env: &Env) -> Vec<(String, String, String)> {
    let history = get(env, &format!("/api/sessions/{PLACE}/messages")).await;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    history["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| {
            let events = m["events"].as_array().cloned().unwrap_or_default();
            let status = text(&parts_and_status(&events).1["status"]);
            (text(&m["role"]), text(&m["turn_id"]), status)
        })
        .collect()
}

async fn reloads_as(env: &Env, turns: [(&str, &str); 2]) {
    let order = turns
        .into_iter()
        .flat_map(|(turn, status)| [("user", turn, ""), ("assistant", turn, status)]);
    reloads_in_order(env, order.collect()).await;
}

async fn reloads_in_order(env: &Env, order: Vec<(&str, &str, &str)>) {
    let expected: Vec<_> = order
        .into_iter()
        .map(|(role, turn, status)| (role.to_owned(), turn.to_owned(), status.to_owned()))
        .collect();
    let mut shown = Vec::new();
    for _ in 0..200 {
        shown = reloaded(env).await;
        if shown == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(shown, expected);
}

/// The answer of a turn that waited is news: it stands last and quotes its question.
async fn comes_last(env: &Env, turn: &str, beside: &str) {
    let order = vec![
        ("user", turn, ""),
        ("user", beside, ""),
        ("assistant", beside, "completed"),
        ("assistant", turn, "completed"),
    ];
    reloads_in_order(env, order).await;
    let history = get(env, &format!("/api/sessions/{PLACE}/messages")).await;
    let last = history["messages"].as_array().and_then(|m| m.last());
    let quoted = &last.expect("an answer")["reply_to"]["text"];
    assert_eq!(quoted, "Remind me every day");
}

async fn approve(env: &Env) {
    resolve(env, &json!({ "approved": true })).await;
}

async fn resolve(env: &Env, answer: &Value) {
    let list = get(env, "/api/approvals").await;
    let id = list["approvals"][0]["action_id"]
        .as_str()
        .unwrap_or_else(|| panic!("a pending approval: {list}"));
    let path = format!("/api/approvals/{id}/resolve");
    let request = json_req("POST", &path, answer, env, true);
    let (status, _, body) = call_with_headers(&env.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The whole stream of `turn`, as a browser gets it that opens the chat later.
async fn follow(env: &Env, turn: &str) -> LiveSse {
    let path = format!("/api/turns/{turn}/stream");
    LiveSse::open(&env.app, json_req("GET", &path, &json!({}), env, false)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_beside_a_turn_that_waits_for_approval_is_answered_at_once() {
    for browser_left in [false, true] {
        let replies = Conversation::new([held(), speak(SECOND), speak(AFTER)], 1);
        let dir = common::test_dir("web-waits-");
        let env = common::boot_with_approvals(dir, Vec::new(), replies).await;
        let first = say(&env, "Remind me every day").await;
        let turn = turn_of(&first.wait_for("a held action", waits).await);
        if browser_left {
            first.close();
        }

        let second = say(&env, "And what is new?").await;
        let answered = second.wait_for("the second answer", ended).await;
        assert_eq!(terminal_status(&answered).as_deref(), Some("completed"));
        assert!(answered.contains(SECOND), "{answered}");
        assert!(!answered.contains(ASKED), "{answered}");
        let beside = turn_of(&answered);
        assert_ne!(beside, turn);

        // The first one still waits, also for a browser that loads the page now.
        let first = follow(&env, &turn).await;
        let body = first.wait_for("the waiting turn", waits).await;
        let (said, statuses) = said_and_statuses(&sse_envelopes(&body));
        assert!(!said.contains("second message"), "{said}");
        assert_eq!(statuses.last().map(String::as_str), Some("requires_action"));
        assert_eq!(
            statuses.iter().filter(|s| *s == "requires_action").count(),
            1,
            "it never stopped waiting: {statuses:?}"
        );
        let now = [(turn.as_str(), "requires_action"), (&beside, "completed")];
        reloads_as(&env, now).await;

        approve(&env).await;
        let body = first.wait_for("the first answer", ended).await;
        assert_eq!(terminal_status(&body).as_deref(), Some("completed"));
        assert!(body.contains(AFTER), "{body}");
        comes_last(&env, &turn, &beside).await;
        env.rt.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turns_beside_each_other_do_not_show_each_others_drafts() {
    let replies = Conversation::new([held(), speak(SECOND), speak(AFTER)], 15);
    let dir = common::test_dir("web-beside-");
    let env = common::boot_with_approvals(dir, Vec::new(), replies).await;
    let first = say(&env, "Remind me every day").await;
    first.wait_for("a held action", waits).await;
    let second = say(&env, "And what is new?").await;
    second
        .wait_for("a draft of the second answer", |b| b.contains("part.delta"))
        .await;
    approve(&env).await;

    let second = second.wait_for("the second answer", ended).await;
    let first = first.wait_for("the first answer", ended).await;
    for (body, own, other) in [(&first, AFTER, SECOND), (&second, SECOND, AFTER)] {
        assert_eq!(terminal_status(body).as_deref(), Some("completed"));
        let parts = parts_and_status(&sse_envelopes(body)).0;
        let spoken: Vec<_> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
        assert!(spoken.contains(&own), "{spoken:?}");
        let drafts: String = sse_envelopes(body)
            .iter()
            .filter_map(|e| e["ev"]["delta"].as_str().map(str::to_owned))
            .collect();
        assert!(!spoken.contains(&other), "{spoken:?}");
        assert!(drafts.contains(own), "{drafts}");
        assert!(!drafts.contains(&other[..12]), "{drafts}");
    }
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_that_waits_for_approval_waits_on_after_a_restart() {
    let replies = Conversation::new([held(), speak(SECOND)], 1);
    let env = common::boot_with_approvals(common::test_dir("web-kept-"), Vec::new(), replies).await;
    let first = say(&env, "Remind me every day").await;
    let turn = turn_of(&first.wait_for("a held action", waits).await);
    let second = say(&env, "And what is new?").await;
    let answered = second.wait_for("the second answer", ended).await;
    let beside = turn_of(&answered);
    let now = [(turn.as_str(), "requires_action"), (&beside, "completed")];
    reloads_as(&env, now).await;
    let log = env.rt.handle().read_events().await.expect("events");
    env.rt.shutdown().await;

    let env = common::boot_with_approvals(env.dir, log, Conversation::new([speak(AFTER)], 1)).await;
    monoharness_web::routes::resume_interrupted_turns(env.state.clone()).await;
    reloads_as(&env, now).await;
    approve(&env).await;
    comes_last(&env, &turn, &beside).await;
    env.rt.shutdown().await;
}

/// Who writes in place of pressing a button sees their words in the chat, and one answer to them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn words_in_place_of_a_press_are_a_message_of_the_waiting_turn() {
    let replies = Conversation::new([held(), speak(AFTER), speak(SECOND)], 1);
    let env =
        common::boot_with_approvals(common::test_dir("web-words-"), Vec::new(), replies).await;
    let first = say(&env, "Remind me every day").await;
    let turn = turn_of(&first.wait_for("a held action", waits).await);

    let words = "Not every day, only on Monday";
    let denied = json!({ "approved": false, "reason": words });
    resolve(&env, &denied).await;
    let body = first.wait_for("the answer", ended).await;
    assert_eq!(terminal_status(&body).as_deref(), Some("completed"));
    assert!(body.contains(AFTER) && !body.contains(SECOND), "{body}");
    let parts = parts_and_status(&sse_envelopes(&body)).0;
    let shown: Vec<_> = (parts.iter())
        .filter(|part| part["kind"] == "message")
        .map(|part| part["text"].clone())
        .collect();
    assert_eq!(shown, [words]);

    let log = env.rt.handle().read_events().await.expect("events");
    let asked = (log.iter()).filter(|e| e.kind == monoharness_core::EventKind::Percept);
    assert_eq!(asked.count(), 2);
    reloads_in_order(
        &env,
        vec![("user", &turn, ""), ("assistant", &turn, "completed")],
    )
    .await;
    env.rt.shutdown().await;
}

/// Asks the person for a key with a card of its own.
fn asks_for_a_key() -> String {
    let card = json!({"kind": "secret_input", "key": "env.SEARCH_API_KEY", "title": "Search key",
        "prompt": "Paste the key here."});
    json!({"acts": [act("system.interaction_request", "system:gateway", &card.to_string())]})
        .to_string()
}

async fn answer(env: &Env, id: &str, text: &str) -> (StatusCode, String) {
    let path = format!("/api/questions/{id}/reply");
    let request = json_req("POST", &path, &json!({ "answers": [text] }), env, true);
    let (status, _, body) = call_with_headers(&env.app, request).await;
    (status, body)
}

/// Everything the log keeps, and what the chat shows.
async fn kept(env: &Env) -> String {
    let log = env.rt.handle().read_events().await.expect("events");
    let mut text: String = log
        .iter()
        .map(|e| {
            format!(
                "{:?}{}",
                e.detail,
                String::from_utf8_lossy(e.payload.as_bytes())
            )
        })
        .collect();
    text += &get(env, &format!("/api/sessions/{PLACE}/messages"))
        .await
        .to_string();
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_the_person_types_goes_to_the_secrets_and_nowhere_else() {
    const KEY: &str = "sk-only-for-the-secrets-file";
    let replies = Conversation::new([asks_for_a_key(), speak(AFTER)], 1);
    let env =
        common::boot_with_approvals(common::test_dir("web-secret-"), Vec::new(), replies).await;
    let turn = say(&env, "I want to use another search").await;
    turn.wait_for("the card", waits).await;
    let questions = get(&env, "/api/questions").await;
    let card = &questions["questions"][0];
    assert_eq!(card["secret"], true, "{questions}");
    let id = card["id"].as_str().expect("an id");

    let (status, body) = answer(&env, id, KEY).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(KEY), "{body}");
    let shown = turn.wait_for("the answer", ended).await;
    assert!(shown.contains(AFTER), "{shown}");
    assert!(!shown.contains(KEY), "{shown}");
    let secrets = std::fs::read_to_string(env.dir.path().join("secrets.toml")).expect("secrets");
    assert!(secrets.contains(&format!("SEARCH_API_KEY = \"{KEY}\"")));
    let kept = kept(&env).await;
    assert!(kept.contains("The secret is saved."), "the turn goes on");
    assert!(!kept.contains(KEY), "the key is in the log or the chat");
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answered_card_is_still_there_after_a_restart() {
    let replies = Conversation::new([asks_for_a_format(), held()], 1);
    let env = common::boot_with_approvals(common::test_dir("web-card-"), Vec::new(), replies).await;
    let turn = say(&env, "Export the report").await;
    turn.wait_for("the card", waits).await;
    let questions = get(&env, "/api/questions").await;
    let id = questions["questions"][0]["id"].as_str().expect("an id");
    let (status, body) = answer(&env, id, "PDF").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    turn.wait_for("a held action", |b| waits(b) && b.contains("approval:"))
        .await;
    let log = env.rt.handle().read_events().await.expect("events");
    env.rt.shutdown().await;

    let env = common::boot_with_approvals(env.dir, log, Conversation::new([speak(AFTER)], 1)).await;
    monoharness_web::routes::resume_interrupted_turns(env.state.clone()).await;
    let mut card = Value::Null;
    for _ in 0..200 {
        let history = get(&env, &format!("/api/sessions/{PLACE}/messages")).await;
        let events = history["messages"]
            .as_array()
            .and_then(|m| m.last())
            .and_then(|m| m["events"].as_array().cloned())
            .unwrap_or_default();
        let parts = parts_and_status(&events).0;
        card = parts
            .into_iter()
            .find(|p| p["kind"] == "question")
            .unwrap_or_default();
        if card["question"]["answered"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(card["question"]["answers"], json!(["PDF"]), "{card}");
    env.rt.shutdown().await;
}

fn asks_for_a_format() -> String {
    let card = json!({"kind": "form", "title": "Format", "prompt": "Which format?",
        "options": ["PDF", "CSV"]});
    json!({"acts": [act("system.interaction_request", "system:gateway", &card.to_string())]})
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_beside_a_card_stays_a_message_and_skips_a_field_for_a_key() {
    for (card, closed) in [
        (asks_for_a_key(), "dismissed"),
        (asks_for_a_format(), "answered"),
    ] {
        let dir = common::test_dir("web-beside-card-");
        let env = common::boot_with_approvals(
            dir,
            Vec::new(),
            Conversation::new([card, speak(AFTER)], 1),
        )
        .await;
        let turn = say(&env, "Export the report").await;
        turn.wait_for("the card", waits).await;
        let _second = say(&env, "Take the second one").await;
        let body = turn.wait_for("the answer", ended).await;
        let parts = parts_and_status(&sse_envelopes(&body)).0;
        let of_kind = |kind: &str| parts.iter().find(|p| p["kind"] == kind).cloned();
        let message = of_kind("message").unwrap_or_else(|| panic!("no message: {parts:?}"));
        assert_eq!(message["text"], "Take the second one");
        let question = of_kind("question").expect("the card");
        assert_eq!(question["question"][closed], true, "{question}");
        env.rt.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_for_a_card_from_before_a_restart_is_not_taken_as_an_answer() {
    const KEY: &str = "sk-too-late";
    let replies = Conversation::new([asks_for_a_key()], 1);
    let env = common::boot_with_approvals(common::test_dir("web-late-"), Vec::new(), replies).await;
    let turn = say(&env, "I want to use another search").await;
    turn.wait_for("the card", waits).await;
    let questions = get(&env, "/api/questions").await;
    let id = questions["questions"][0]["id"].as_str().expect("an id");
    let log = env.rt.handle().read_events().await.expect("events");
    env.rt.shutdown().await;

    let env = common::boot_with_approvals(env.dir, log, Conversation::new([speak(AFTER)], 1)).await;
    let (status, body) = answer(&env, id, KEY).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!kept(&env).await.contains(KEY));
    env.rt.shutdown().await;
}
