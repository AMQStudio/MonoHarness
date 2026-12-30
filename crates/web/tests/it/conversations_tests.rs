//! Integration tests for conversations: contacts, channels, pairs, merged message list,
//! last_message, from-message, volatile channel prompt context, and full-text shard search.

use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use monoharness_core::{EventKind, EventRecord, NoopDoors, NumericFeatures, Store as _};
use monoharness_gateway::{GatewayConfig, SystemClock, parse_config_str};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, OriginActor, PlaceId, Taint, Time};
use monoharness_reason::{
    CallOutcome, ModelCallFailure, ModelCallRecord, ModelCallSuccess, ModelOutput, ModelProvider,
    ModelRequest, ParsedModelActs, TokenUsage,
};
use monoharness_store::{SegmentedStore, StoreConfig};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::common;

#[derive(Clone, Default)]
struct RecordingProvider {
    requests: Arc<Mutex<Vec<(String, String)>>>,
    reply: String,
}

impl RecordingProvider {
    fn new(reply: impl Into<String>) -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            reply: reply.into(),
        }
    }

    fn captured(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

impl ModelProvider for RecordingProvider {
    fn provider_name(&self) -> &str {
        "recording"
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
        let sys = request
            .messages
            .first()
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
            .unwrap_or_default();
        self.requests.lock().unwrap().push((sys, joined));
        let place = request
            .conversation_id
            .as_deref()
            .and_then(|s| s.strip_prefix("conv_"))
            .unwrap_or("web:default");
        let target_place = request
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .find_map(|p| match p {
                monoharness_reason::model::MessagePart::Text(t) => t
                    .split("place=")
                    .nth(1)
                    .and_then(|rest| rest.split_whitespace().next())
                    .map(ToOwned::to_owned),
                _ => None,
            })
            .unwrap_or_else(|| place.to_owned());
        let act = monoharness_protocol::ThoughtAct::Act {
            capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
            places: vec![PlaceId::new(&target_place)],
            people: vec![ActorId::new("per_owner")],
            payload: OpaquePayload::from_bytes(
                serde_json::json!({ "text": self.reply })
                    .to_string()
                    .as_bytes(),
            ),
            motivation: 4,
            confidence_0_20: 10,
            used_ids: Vec::new(),
            expected: None,
            domain: None,
        };
        Ok(ModelCallSuccess {
            record: ModelCallRecord {
                request_id: request.request_id,
                purpose: request.purpose,
                provider: "recording".to_owned(),
                model: request.model.clone(),
                usage: Some(TokenUsage {
                    input_tokens: 100,
                    output_tokens: 10,
                    cached_tokens: Some(0),
                    reasoning_tokens: None,
                    total_tokens: 110,
                }),
                latency_ms: 5,
                outcome: CallOutcome::Success,
                strict_schema: true,
            },
            output: ModelOutput::ThoughtActs(ParsedModelActs {
                protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                acts: vec![act],
                rubrics: vec![None],
                fallback_plain_text: false,
            }),
            raw_text: self.reply.clone(),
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
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage1_conversations_channels_pairs_errors_and_delete_main_member() {
    let provider = Arc::new(RecordingProvider::new("Hello from main"));
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let env = common::boot_from_toml(cfg_toml, "conv-s1-", Some(provider)).await;

    // Create a second assistant.
    let (st, created_soul) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Researcher" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create soul: {created_soul}");
    let second_id = created_soul["soul_id"].as_str().unwrap().to_owned();
    let second_epoch = created_soul["epoch"].as_u64().unwrap();

    // GET /api/conversations shows both contacts.
    let (st, conv) = send_json(&env, "GET", "/api/conversations", None).await;
    assert_eq!(st, StatusCode::OK);
    let contacts = conv["contacts"].as_array().unwrap();
    assert!(contacts.iter().any(|c| c["place"] == "web:soul"));
    assert!(
        contacts
            .iter()
            .any(|c| c["place"] == format!("web:{second_id}"))
    );

    // Deleting a contact returns 409 main_conversation.
    let (st, err) = send_json(&env, "DELETE", "/api/sessions/web:soul", None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"], "main_conversation");

    // Channel validation errors.
    let (st, err) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Empty", "members": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"], "no_members");

    let (st, err) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Bad", "members": ["ghost_assistant"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"], "unknown_assistant");

    let (st, err) = send_json(
        &env,
        "PATCH",
        "/api/channels/doesnotexist",
        Some(json!({ "title": "X" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(err["error"], "channel_not_found");

    // Create a two-member channel with second_id as main.
    let (st, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Launch Plan",
            "members": [second_id, "soul"],
            "main": second_id,
            "folder": "Work",
            "level": "called"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create channel: {ch}");
    let ch_place = ch["place"].as_str().unwrap().to_owned();
    let ch_id = ch_place.strip_prefix("web:ch-").unwrap().to_owned();
    assert_eq!(ch["kind"], "channel");
    assert_eq!(ch["main"], second_id);
    assert_eq!(ch["folder"], "Work");

    // Pairs are read-only and non-deletable.
    let pair = env
        .state
        .owner
        .channel_ensure_pair("soul", &second_id, "Mono & Researcher".to_owned())
        .unwrap();
    let (st, err) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{}/chat", pair.place),
        Some(json!({ "text": "hello pair" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"], "read_only");
    // So are the chats of connected apps: the owner writes there in the app.
    let path = "/api/sessions/wa:dm:62811@s.whatsapp.net/chat";
    let (st, err) = send_json(&env, "POST", path, Some(json!({ "text": "halo" }))).await;
    assert_eq!(
        (st, &err["error"]),
        (StatusCode::CONFLICT, &json!("read_only"))
    );
    let path = "/api/sessions/wa:dm:62811@s.whatsapp.net/regenerate";
    let (st, _) = send_json(&env, "POST", path, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, err) = send_json(&env, "DELETE", &format!("/api/channels/{}", pair.id), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"], "read_only");

    // Channel must NOT appear in per-assistant sessions list.
    let (st, sess) = send_json(&env, "GET", "/api/souls/soul/sessions", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !sess["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["place"] == ch_place)
    );

    // Deleting main assistant promotes remaining member and removes the pair.
    let (st, del_soul) = send_json(
        &env,
        "DELETE",
        &format!("/api/souls/{second_id}?expected_epoch={second_epoch}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "delete soul: {del_soul}");
    let (st, conv2) = send_json(&env, "GET", "/api/conversations", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(conv2["pairs"].as_array().unwrap().is_empty());
    let updated_ch = conv2["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["place"] == ch_place)
        .expect("channel still exists");
    assert_eq!(updated_ch["members"], json!(["soul"]));
    assert_eq!(updated_ch["main"], "soul");

    // Delete channel works cleanly.
    let (st, _) = send_json(&env, "DELETE", &format!("/api/channels/{ch_id}"), None).await;
    assert_eq!(st, StatusCode::OK);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage1_channel_fanout_single_responder_no_doubles_and_volatile_prompt() {
    let provider = Arc::new(RecordingProvider::new("I am handling the plan."));
    let dir = common::test_dir("conv-fanout-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (st, created_soul) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Scout" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let scout_id = created_soul["soul_id"].as_str().unwrap().to_owned();

    // First send a normal contact message to capture baseline static prefix.
    let baseline_req = Request::builder()
        .method("POST")
        .uri("/api/sessions/web:soul/chat")
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "text": "hi contact" }).to_string()))
        .unwrap();
    let baseline_resp = env.app.clone().oneshot(baseline_req).await.unwrap();
    assert_eq!(baseline_resp.status(), StatusCode::OK);
    let baseline_res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_bytes(baseline_resp.into_body(), usize::MAX),
    )
    .await;
    if baseline_res.is_err() {
        let evs = env
            .state
            .owner
            .handle()
            .read_events_for_soul(Some("soul"))
            .await
            .unwrap();
        let summary: Vec<_> = evs
            .iter()
            .map(|e| {
                (
                    e.seq.as_u64(),
                    format!("{:?}", e.kind),
                    format!("{:?}", e.detail),
                )
            })
            .collect();
        let diag = env.state.owner.handle().diagnostics().records();
        panic!("baseline chat timed out; events={summary:#?}; diag={diag:#?}");
    }
    let baseline_prefix = provider
        .captured()
        .first()
        .expect("baseline call")
        .0
        .clone();

    // Create a two-member channel with default as main (director off for deterministic Stage 1 test).
    let (st, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Design Review",
            "members": ["soul", scout_id],
            "main": "soul",
            "director": "off"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    let before_calls = provider.captured().len();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/sessions/{ch_place}/chat"))
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "text": "Review the design doc" }).to_string(),
        ))
        .unwrap();
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        env.app.clone().oneshot(req),
    )
    .await
    .expect("channel chat oneshot timed out")
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .expect("channel chat SSE body timed out")
    .unwrap();

    // Wait briefly for peer forwarding & turn completion.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Only main called the model (scout did NOT wake or cost a model call!).
    let after = provider.captured();
    assert_eq!(
        after.len() - before_calls,
        1,
        "only the addressed main member should call the model"
    );
    let (ch_prefix, ch_prompt) = after.last().unwrap();
    assert_eq!(
        ch_prefix, &baseline_prefix,
        "channel prompt must not change static_prefix (prompt cache)"
    );
    assert!(
        ch_prompt.contains("channel: \"Design Review\""),
        "channel context must be in dynamic prompt: {ch_prompt}"
    );

    // Both member logs contain the person's message once.
    let default_events = env
        .state
        .owner
        .handle()
        .read_events_for_soul(Some("soul"))
        .await
        .unwrap();
    let scout_events = env
        .state
        .owner
        .handle()
        .read_events_for_soul(Some(&scout_id))
        .await
        .unwrap();
    assert!(
        default_events
            .iter()
            .any(|e| e.place.as_str() == ch_place && e.kind == EventKind::Percept)
    );
    assert!(scout_events.iter().any(|e| e.place.as_str() == ch_place
        && e.kind == EventKind::Percept
        && e.actor == ActorId::new("per_owner")));
    // Scout got ZERO gate decision events for the unaddressed channel percept.
    let scout_decisions: Vec<_> = scout_events
        .iter()
        .filter(|e| e.place.as_str() == ch_place && e.kind == EventKind::Decision)
        .map(|e| format!("{:?}", e.detail))
        .collect();
    assert!(
        scout_decisions.is_empty(),
        "unaddressed channel member must have no gate decision: {scout_decisions:#?}"
    );
    // Scout received the finished peer message as untrusted.
    assert!(
        scout_events.iter().any(|e| e.place.as_str() == ch_place
            && e.kind == EventKind::Percept
            && e.actor == ActorId::new("soul")
            && e.taint == Taint::Untrusted),
        "peer message must be recorded as untrusted percept"
    );

    // Merged GET /api/sessions/{place}/messages has NO doubles and carries soul_id.
    let (st, msgs_json) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let msgs = msgs_json["messages"].as_array().unwrap();
    let user_hits = msgs
        .iter()
        .filter(|m| m["role"] == "user" && m["text"] == "Review the design doc")
        .count();
    let asst_hits = msgs
        .iter()
        .filter(|m| m["role"] == "assistant" && m["text"] == "I am handling the plan.")
        .count();
    assert_eq!(user_hits, 1, "person message must not double: {msgs:?}");
    assert_eq!(asst_hits, 1, "assistant message must not double: {msgs:?}");
    assert!(
        msgs.iter()
            .all(|m| m.get("soul_id").and_then(Value::as_str).is_some())
    );

    // Fork a channel from a single message -> both places get channel_link items.
    let first_msg_id = msgs[0]["id"].clone();
    let (st, from_msg) = send_json(
        &env,
        "POST",
        "/api/channels/from-message",
        Some(json!({
            "place": ch_place,
            "message_id": first_msg_id,
            "title": "Follow-up"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "from-message: {from_msg}");
    let new_place = from_msg["channel"]["place"].as_str().unwrap().to_owned();
    let (_, src_msgs) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let (_, dst_msgs) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{new_place}/messages"),
        None,
    )
    .await;
    assert!(
        src_msgs["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "channel_link" && m["linked_place"] == new_place)
    );
    assert!(
        dst_msgs["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "channel_link" && m["linked_place"] == ch_place)
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage1_last_message_markdown_emoji_and_tool_only() {
    let dir = common::test_dir("conv-lastmsg-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &cfg_toml).unwrap();
    std::fs::write(&secrets_path, "").unwrap();
    let cfg: GatewayConfig = parse_config_str(&cfg_toml, &config_path, &secrets_path).unwrap();

    let emoji_prefix = "a".repeat(119);
    let emoji_msg = format!("**{emoji_prefix}🎉tail**");
    let (rt, state, app) = common::boot_on_dir_with(
        dir.path(),
        cfg,
        4173,
        Arc::new(SystemClock::new()),
        Some(Arc::new(RecordingProvider::new("unused"))),
        NoopDoors,
        move || {
            let mut store = monoharness_core::MemStore::new();
            let owner = ActorId::new("per_owner");
            let soul = ActorId::new("soul");
            let aud = Audience::new([owner.clone(), soul.clone()]);
            // Markdown + emoji right at the 120-char boundary on web:soul.
            let _ = store.append(EventRecord::new_root(
                EventKind::Percept,
                Time::from_millis(1_000),
                owner.clone(),
                PlaceId::new("web:soul"),
                aud.clone(),
                OriginActor::new(owner.clone()),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(emoji_msg.as_bytes()),
                Vec::new(),
                None,
            ));
            // Tool-call-only chat must have last_message = null.
            let _ = store.append(EventRecord::new_root(
                EventKind::Action,
                Time::from_millis(2_000),
                soul.clone(),
                PlaceId::new("web:default:tools"),
                aud,
                OriginActor::new(soul),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(br#"{"path":"a.txt"}"#),
                Vec::new(),
                Some(monoharness_core::EventDetail::Action {
                    action_id: monoharness_protocol::ActionId::new("act-1"),
                    h_act: None,
                    capability_id: monoharness_protocol::CapabilityId::new("files.read"),
                    correlation_id: None,
                }),
            ));
            Ok(store)
        },
    )
    .await;
    let env = common::Env {
        rt,
        state,
        app,
        dir,
        cookie: String::new(),
        csrf: String::new(),
    };
    let cookie = env.state.auth.cookie_value_for(env.state.auth.session_id());
    let csrf = env.state.auth.csrf_token().to_owned();
    let env = common::Env {
        cookie,
        csrf,
        ..env
    };

    let (st, conv) = send_json(&env, "GET", "/api/conversations", None).await;
    assert_eq!(st, StatusCode::OK);
    let contact = &conv["contacts"][0];
    let lm_text = contact["last_message"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing last_message text in conv={conv}"));
    assert!(
        !lm_text.contains('*'),
        "markdown marks must be stripped: {lm_text}"
    );
    assert_eq!(lm_text.chars().count(), 120);
    assert!(
        lm_text.ends_with('🎉'),
        "cut must preserve full emoji scalar: {lm_text}"
    );
    assert_eq!(contact["last_message"]["from"], "person");

    let tools_other = conv["other"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["place"] == "web:default:tools")
        .expect("tool-only place in other");
    assert!(tools_other["last_message"].is_null());

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage1_search_finds_archived_shard_and_hides_other_person() {
    let dir = common::test_dir("conv-search-");
    let store_dir = dir.path().join("store");
    let mut seg = SegmentedStore::open(StoreConfig::new(&store_dir)).unwrap();
    let owner = ActorId::new("per_owner");
    let stranger = ActorId::new("per_stranger");
    let soul = ActorId::new("default");

    // Append owner message with rare token "kintsugi" and seal into an archived shard.
    seg.append(EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(10_000),
        owner.clone(),
        PlaceId::new("web:default"),
        Audience::new([owner.clone(), soul.clone()]),
        OriginActor::new(owner.clone()),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(b"We talked about kintsugi pottery repair"),
        Vec::new(),
        None,
    ))
    .unwrap();
    // Append another person's private message containing the SAME token.
    seg.append(EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(20_000),
        stranger.clone(),
        PlaceId::new("wa:dm:stranger"),
        Audience::new([stranger.clone(), soul.clone()]),
        OriginActor::new(stranger),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(b"Secret kintsugi note from another person"),
        Vec::new(),
        None,
    ))
    .unwrap();
    let last_seq = seg.last_seq().unwrap();
    seg.seal_through_seq(last_seq, Time::from_millis(30_000))
        .unwrap()
        .expect("shard sealed");
    assert_eq!(seg.list_shards().unwrap().len(), 1);
    drop(seg);

    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(&config_path, &cfg_toml).unwrap();
    std::fs::write(&secrets_path, "").unwrap();
    let cfg: GatewayConfig = parse_config_str(&cfg_toml, &config_path, &secrets_path).unwrap();

    let store_dir_open = store_dir.clone();
    let clock = Arc::new(SystemClock::new());
    let secrets = monoharness_reason::ProviderSecrets::default();
    let rt = monoharness_gateway::GatewayRuntime::start_segmented(
        cfg.clone(),
        &secrets,
        store_dir_open,
        monoharness_core::CoreConfig::default(),
        NoopDoors,
        monoharness_gateway::GatewayOptions {
            clock: Arc::clone(&clock) as Arc<dyn monoharness_gateway::Clock>,
            provider: Some(Arc::new(RecordingProvider::new("ok"))),
            diagnostics: monoharness_gateway::DiagnosticSink::new(&secrets),
            cues: monoharness_gateway::CueRecorder::new(),
            seams: monoharness_gateway::GatewaySeams::default(),
            plugin_secrets_path: None,
            plugin_config_dir: None,
        },
    )
    .await
    .unwrap();
    let handle = rt.handle();
    let log = monoharness_gateway::RunLog::new(
        Arc::clone(handle.clock()),
        handle.diagnostics().clone(),
        None,
    );
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        monoharness_gateway::PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.path().to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        clock,
        log.clone(),
        monoharness_gateway::RestartPolicy::default(),
        Vec::new(),
    );
    let owner = Arc::new(monoharness_gateway::GatewayOwner::new(
        monoharness_gateway::OwnerParams {
            handle,
            supervisor: sup,
            runlog: log,
            mode: monoharness_gateway::OwnerMode::Serve,
            config: cfg,
            config_path,
            secrets_path,
            data_dir: dir.path().to_path_buf(),
            owner_actor: ActorId::new("per_owner"),
        },
    ));
    let auth = Arc::new(monoharness_web::AuthState::generate(4173));
    let state = monoharness_web::AppState::new(owner, auth, dir.path().to_path_buf(), None);
    let app = monoharness_web::build_app(state.clone());
    let cookie = state.auth.cookie_value_for(state.auth.session_id());
    let csrf = state.auth.csrf_token().to_owned();
    let env = common::Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    };

    let (st, res) = send_json(&env, "GET", "/api/search?q=kintsugi&limit=10", None).await;
    assert_eq!(st, StatusCode::OK, "search response: {res}");
    let hits = res["results"].as_array().unwrap();
    assert_eq!(
        hits.len(),
        1,
        "must find only owner's archived message: {hits:?}"
    );
    assert_eq!(hits[0]["place"], "web:default");
    assert_eq!(hits[0]["soul_id"], "person");
    assert!(hits[0]["text"].as_str().unwrap().contains("kintsugi"));

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage2_routing_parallel_redirect_about_and_stop() {
    let provider = Arc::new(RecordingProvider::new("Handled it."));
    let dir = common::test_dir("conv-s2-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (st, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Scout" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let scout_id = s2["soul_id"].as_str().unwrap().to_owned();

    // Create a channel with soul + scout (director off so fallback is deterministic).
    let (st, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Ops",
            "members": ["soul", scout_id],
            "main": "soul",
            "director": "off"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    // 1. `@Scout` routes strictly to scout (zero director call, only scout calls model).
    let before = provider.captured().len();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/sessions/{ch_place}/chat"))
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "text": "@Scout check metrics" }).to_string(),
        ))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .expect("scout turn finished")
    .unwrap();
    assert_eq!(provider.captured().len() - before, 1);

    let (_, msgs_v) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let msgs = msgs_v["messages"].as_array().unwrap();
    let user_msg = msgs
        .iter()
        .find(|m| m["role"] == "user" && m["text"] == "@Scout check metrics")
        .expect("user msg in channel");
    assert_eq!(user_msg["route"]["why"], "called");
    assert_eq!(user_msg["route"]["to"], json!([scout_id]));
    assert_eq!(user_msg["route"]["sure"], true);

    // 2. Redirect the message from scout to soul (`POST /api/messages/{id}/route`).
    let msg_id = user_msg["id"].to_string();
    let (st, redir) = send_json(
        &env,
        "POST",
        &format!("/api/messages/{msg_id}/route"),
        Some(json!({ "place": ch_place, "to": ["soul"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "redirect: {redir}");
    assert_eq!(redir["route"]["to"], json!(["soul"]));
    assert_eq!(redir["route"]["why"], "chosen");

    // 3. Contact message has `about` field (no `route` key outside channels).
    let req = Request::builder()
        .method("POST")
        .uri("/api/sessions/web:soul/chat")
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "text": "Update the plan", "task": "task-42" }).to_string(),
        ))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .expect("contact turn finished")
    .unwrap();
    let (_, cmsgs_v) = send_json(&env, "GET", "/api/sessions/web:soul/messages", None).await;
    let cmsg = cmsgs_v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user" && m["text"] == "Update the plan")
        .expect("contact user msg");
    assert!(cmsg.get("route").is_none(), "no route key outside channels");
    assert_eq!(cmsg["about"]["task_id"], "task-42");
    assert!(cmsg["about"].get("title").is_some());

    // 4. Channel Stop returns 200 and clears pending sequential turns.
    let (st, stop) = send_json(
        &env,
        "POST",
        &format!("/api/sessions/{ch_place}/cancel"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cancel: {stop}");

    // 5. Director `off` falls back to main with `sure: false, why: "off"`.
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/sessions/{ch_place}/chat"))
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "text": "Who can take this?" }).to_string(),
        ))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .expect("off fallback turn finished")
    .unwrap();
    let (_, msgs2) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let ambig = msgs2["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user" && m["text"] == "Who can take this?")
        .expect("ambig msg");
    assert_eq!(ambig["route"]["why"], "off");
    assert_eq!(ambig["route"]["sure"], true);
    assert_eq!(ambig["route"]["to"], json!(["soul"]));

    env.rt.shutdown().await;
}

/// The chats of an app that is linked to another assistant open like those of the main one.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_group_of_another_assistant_shows_what_was_said() {
    let dir = common::test_dir("conv-group-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg = parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(Arc::new(RecordingProvider::new("OK")))).await;
    let made = Some(json!({ "display_name": "Mia" }));
    let (_, mia) = send_json(&env, "POST", "/api/souls", made).await;
    let mia = mia["soul_id"].as_str().unwrap().to_owned();
    // An assistant has a log from its first message on.
    let chat = format!("/api/sessions/web:{mia}/chat");
    let (status, said) = send_json(&env, "POST", &chat, Some(json!({ "text": "hello" }))).await;
    assert_eq!(status, StatusCode::OK, "{said}");

    let owner = &env.state.owner;
    let place = "wa:group:1@g.us";
    for (soul, text, timestamp_ms) in [
        ("soul", "before it moved", 1_000),
        (&*mia, "at what time?", 1_500),
        (&*mia, "now I answer here", 2_000),
    ] {
        let is_question = text.ends_with('?');
        let one = monoharness_gateway::runtime::SeedSessionMessage {
            role: if is_question { "user" } else { "assistant" }.to_owned(),
            text: text.to_owned(),
            timestamp_ms,
            untrusted: false,
            source: None,
        };
        let person = owner.owner_actor().clone();
        let seeded = owner
            .handle()
            .seed_session_messages(Some(soul), place, person, vec![one]);
        seeded.await.expect("seed");
    }
    let path = format!("/api/sessions/{place}/messages");
    let (_, page) = send_json(&env, "GET", &path, None).await;
    let last = page["messages"]
        .as_array()
        .and_then(|all| all.last())
        .expect("a message");
    assert_eq!(last["text"], "now I answer here", "{page}");

    // What it heard itself came along in the archive too. The page before shows only the rest.
    let archive = owner.handle().router().archive().expect("archive");
    let events = owner.handle().read_events_for_soul(Some(&mia)).await;
    let events = events.expect("log");
    let asked = (events.iter())
        .find(|e| e.place.as_str() == place && e.kind == EventKind::Percept)
        .expect("what the person wrote");
    let old = r#"{"chat_kind":"group","message_id":"1","sender_name":"Joko","text":"older"}"#;
    for (payload, at) in [
        (old.as_bytes(), Time::from_millis(500)),
        (asked.payload.as_bytes(), asked.timestamp_ms),
    ] {
        (archive.keep_message(&mia, place, payload, at)).expect("kept");
    }
    let (_, page) = send_json(&env, "GET", &path, None).await;
    let older = page["older"].as_str().expect("a page before");
    let (_, page) = send_json(&env, "GET", &format!("{path}?before={older}"), None).await;
    let texts: Vec<_> = (page["messages"].as_array().into_iter().flatten())
        .map(|m| m["text"].clone())
        .collect();
    assert_eq!(texts, ["older"], "{page}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage3_assistant_ask_peers_off_and_pair_reuse() {
    let provider = Arc::new(RecordingProvider::new("OK"));
    let dir = common::test_dir("conv-s3-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (st, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    let helper_epoch = s2["epoch"].as_u64().unwrap();

    // Disable peers on helper -> assistant.ask must refuse with peers_off.
    let (st, upd) = send_json(
        &env,
        "PATCH",
        &format!("/api/souls/{helper_id}"),
        Some(json!({ "expected_epoch": helper_epoch, "peers": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "patch peers off: {upd}");
    let ask_payload = json!({
        "from": "soul",
        "to": helper_id,
        "need": "deployment region",
        "known": "prod cluster",
        "decision": "where to deploy",
        "place": "web:soul",
    })
    .to_string();
    let (outcome, reason, _) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        ask_payload.as_bytes(),
    )
    .await;
    assert_eq!(outcome, monoharness_protocol::ReceiptOutcome::Refused);
    assert_eq!(reason.as_deref(), Some("peers_off"));

    // Switched on again, the same question is asked once and then answered from memory.
    let new_epoch = upd["epoch"].as_u64().unwrap();
    let (st, _) = send_json(
        &env,
        "PATCH",
        &format!("/api/souls/{helper_id}"),
        Some(json!({ "expected_epoch": new_epoch, "peers": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (first, _, detail) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        ask_payload.as_bytes(),
    )
    .await;
    assert_eq!(
        first,
        monoharness_protocol::ReceiptOutcome::Done,
        "{detail}"
    );
    assert_eq!(detail["answer"], "OK", "{detail}");
    // The two talk in their own conversation, where the person can read it.
    let pair_place = detail["pair_place"].as_str().unwrap();
    let (_, said) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{pair_place}/messages"),
        None,
    )
    .await;
    let said: Vec<_> = said["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["soul_id"].as_str().unwrap_or("").to_owned(),
                m["text"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        said,
        vec![
            (
                "soul".to_owned(),
                "deployment region\n\nprod cluster\n\nwhere to deploy".to_owned()
            ),
            (helper_id.clone(), "OK".to_owned()),
        ]
    );
    let before = provider.captured().len();
    let (outcome, _, detail) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        ask_payload.as_bytes(),
    )
    .await;
    assert_eq!(
        outcome,
        monoharness_protocol::ReceiptOutcome::Done,
        "{detail}"
    );
    assert_eq!(detail["reused"], true, "expected reused hit: {detail}");
    assert_eq!(
        provider.captured().len(),
        before,
        "reused answer must wake nobody"
    );

    // Verify zero auto-title calls happen on contacts (`web:soul`).
    let req = Request::builder()
        .method("POST")
        .uri("/api/sessions/web:soul/chat")
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "text": "hello contact" }).to_string()))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        provider.captured().len() - before,
        1,
        "contact chat must not trigger an auto-title model call"
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage4_5_6_proposals_secrets_kept_quiet_and_delegation_fields() {
    let provider = Arc::new(RecordingProvider::new("OK"));
    let dir = common::test_dir("conv-s456-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    // Non-Light proposal ALWAYS starts as "open" (never auto-applied even in never_ask mode).
    let stored = env
        .state
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap()
        .put_proposal(monoharness_gateway::ProposalItem {
            proposal_id: "p1".to_owned(),
            place: "web:soul".to_owned(),
            soul_id: "soul".to_owned(),
            title: "Add API key".to_owned(),
            risk: monoharness_gateway::ActionRisk::Risky,
            consequence: Some("Updates secrets.toml".to_owned()),
            rows: vec![json!({ "name": "demo_key", "from": null, "to": "(set)" })],
            secret: Some(json!({ "name": "demo_provider", "hint": "Enter API key" })),
            state: "applied".to_owned(),
            pending_changes: vec![monoharness_gateway::PendingChange {
                id: "provider.secret".to_owned(),
                input: json!({ "provider_id": "demo_provider" }),
                from: json!("***"),
                to: json!("***"),
            }],
            undo_records: Vec::new(),
            error: None,
            turn_id: None,
            at_ms: 0,
        })
        .unwrap();
    assert_eq!(stored.state, "open", "risky proposal must always wait");

    // Applying with secret stores it in secrets.toml and never records it in proposal or logs.
    let secret_val = "sk-super-secret-xyz-999";
    let (st, applied) = send_json(
        &env,
        "POST",
        "/api/proposals/p1",
        Some(json!({ "action": "apply", "secret": secret_val })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "apply proposal: {applied}");
    assert_eq!(applied["proposal"]["state"], "applied");
    assert!(!applied.to_string().contains(secret_val));
    let secrets_txt = std::fs::read_to_string(env.state.owner.secrets_path()).unwrap_or_default();
    assert!(secrets_txt.contains(secret_val));
    let diag_txt = format!("{:?}", env.state.owner.handle().diagnostics().records());
    assert!(!diag_txt.contains(secret_val));

    // Kept item can be deleted cleanly.
    env.state
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap()
        .set_kept(
            "42",
            monoharness_gateway::KeptItem {
                id: "mem-42".to_owned(),
                text: "Prefers Rust".to_owned(),
            },
        )
        .unwrap();
    let (st, del) = send_json(&env, "DELETE", "/api/messages/42/kept?place=web:soul", None).await;
    assert_eq!(st, StatusCode::OK, "delete kept: {del}");
    assert_eq!(del["removed"]["id"], "mem-42");

    // Quiet reasons route returns recorded silences.
    env.state
        .owner
        .handle()
        .channels()
        .lock()
        .unwrap()
        .push_quiet(
            "web:soul",
            monoharness_gateway::QuietRecord {
                soul_id: "soul".to_owned(),
                reason: "level_called".to_owned(),
                kind: None,
                timestamp_ms: 123,
            },
        )
        .unwrap();
    let (st, q) = send_json(&env, "GET", "/api/places/web:soul/quiet", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(q["quiet"][0]["reason"], "level_called");

    // GET /api/souls includes look, trouble, usage, peers.
    let (st, souls) = send_json(&env, "GET", "/api/souls", None).await;
    assert_eq!(st, StatusCode::OK);
    let first = &souls["souls"][0];
    assert!(first["look"].is_null(), "the app picks a look by itself");
    assert!(first["peers"].is_boolean());
    assert!(first["usage"]["today"].is_number());
    assert!(first.get("trouble").is_some());

    // GET /api/delegations returns 200 with list shape.
    let (st, del_list) = send_json(&env, "GET", "/api/delegations", None).await;
    assert_eq!(st, StatusCode::OK, "delegations: {del_list}");

    env.rt.shutdown().await;
}

type ProviderHandler =
    dyn Fn(&ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> + Send + Sync;

/// A slow model. Providers are called on a thread of their own, which may block.
fn model_thinks_for(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Flexible scripted provider for round-2 effect-verification tests.
#[derive(Clone)]
struct FlexibleProvider {
    handler: Arc<ProviderHandler>,
    captured: Arc<Mutex<Vec<(monoharness_core::ModelPurpose, String)>>>,
}

impl FlexibleProvider {
    fn new<F>(f: F) -> Self
    where
        F: Fn(&ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> + Send + Sync + 'static,
    {
        Self {
            handler: Arc::new(f),
            captured: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn captured(&self) -> Vec<(monoharness_core::ModelPurpose, String)> {
        self.captured.lock().unwrap().clone()
    }
}

impl ModelProvider for FlexibleProvider {
    fn provider_name(&self) -> &str {
        "flexible"
    }

    fn invoke(&self, req: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let joined: String = req
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                monoharness_reason::model::MessagePart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.captured.lock().unwrap().push((req.purpose, joined));
        (self.handler)(req)
    }
}

fn make_classify_ok(req: &ModelRequest, raw: &str) -> Result<ModelCallSuccess, ModelCallFailure> {
    Ok(ModelCallSuccess {
        record: ModelCallRecord {
            request_id: req.request_id,
            purpose: req.purpose,
            provider: "flexible".to_owned(),
            model: req.model.clone(),
            usage: Some(TokenUsage {
                input_tokens: 50,
                output_tokens: 20,
                cached_tokens: Some(0),
                reasoning_tokens: None,
                total_tokens: 70,
            }),
            latency_ms: 1,
            outcome: CallOutcome::Success,
            strict_schema: false,
        },
        output: ModelOutput::ThoughtActs(ParsedModelActs {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            acts: Vec::new(),
            rubrics: Vec::new(),
            fallback_plain_text: true,
        }),
        raw_text: raw.to_owned(),
    })
}

fn make_speak_ok(
    req: &ModelRequest,
    payload_json: Value,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    let text_preview = payload_json
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let target_place = req
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .find_map(|p| match p {
            monoharness_reason::model::MessagePart::Text(t) => t
                .split("place=")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .map(ToOwned::to_owned),
            _ => None,
        })
        .unwrap_or_else(|| "web:soul".to_owned());
    let act = monoharness_protocol::ThoughtAct::Act {
        capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
        places: vec![PlaceId::new(&target_place)],
        people: vec![ActorId::new("per_owner")],
        payload: OpaquePayload::from_bytes(payload_json.to_string().as_bytes()),
        motivation: 4,
        confidence_0_20: 12,
        used_ids: Vec::new(),
        expected: None,
        domain: None,
    };
    Ok(ModelCallSuccess {
        record: ModelCallRecord {
            request_id: req.request_id,
            purpose: req.purpose,
            provider: "flexible".to_owned(),
            model: req.model.clone(),
            usage: Some(TokenUsage {
                input_tokens: 100,
                output_tokens: 20,
                cached_tokens: Some(0),
                reasoning_tokens: None,
                total_tokens: 120,
            }),
            latency_ms: 2,
            outcome: CallOutcome::Success,
            strict_schema: true,
        },
        output: ModelOutput::ThoughtActs(ParsedModelActs {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            acts: vec![act],
            rubrics: vec![None],
            fallback_plain_text: false,
        }),
        raw_text: text_preview,
    })
}

async fn post_chat_and_drain(env: &common::Env, place: &str, body: Value) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/sessions/{place}/chat"))
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .unwrap()
    .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_item1_non_blocking_director_keeps_other_places_responsive() {
    let helper_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let helper_for_fn = Arc::clone(&helper_holder);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            model_thinks_for(1200);
            let hid = helper_for_fn.lock().unwrap().clone();
            return make_classify_ok(
                req,
                &json!({ "to": [hid], "mode": "parallel", "sure": true, "reason": "topic" })
                    .to_string(),
            );
        }
        make_speak_ok(req, json!({ "text": "Handled by routed member" }))
    }));
    let dir = common::test_dir("conv-r2-item1-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (st, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper", "bio": "Handles deployments" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    *helper_holder.lock().unwrap() = helper_id.clone();

    let (st, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Team",
            "members": ["soul", helper_id],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create ch: {ch}");
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    // Send ambiguous message -> POST must answer immediately (< 500 ms) with route_pending.
    let t0 = std::time::Instant::now();
    let (st, sse_body) = post_chat_and_drain(
        &env,
        &ch_place,
        json!({ "text": "check the deploy pipeline" }),
    )
    .await;
    let elapsed = t0.elapsed();
    assert_eq!(st, StatusCode::OK);
    assert!(
        elapsed.as_millis() < 500,
        "POST blocked on director: {elapsed:?}"
    );
    assert!(
        sse_body.contains("route_pending"),
        "expected route_pending event, got: {sse_body}"
    );

    // Immediately after POST, route must be null in GET .../messages.
    let (_, msgs_now) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let user_msg = msgs_now["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .expect("user msg present");
    assert!(
        user_msg["route"].is_null(),
        "route should be null while director sleeps: {user_msg}"
    );

    // Other places stay responsive while the director sleeps.
    let (st2, _) = post_chat_and_drain(&env, "web:soul", json!({ "text": "quick ping" })).await;
    assert_eq!(st2, StatusCode::OK);

    // Once director finishes, route settles to helper with why="director".
    let mut settled = Value::Null;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, m) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if let Some(u) = m["messages"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["role"] == "user"))
            && !u["route"].is_null()
        {
            settled = u["route"].clone();
            break;
        }
    }
    assert_eq!(settled["why"], "director", "route never settled: {settled}");
    assert_eq!(settled["to"], json!([helper_id]));

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_quick_messages_for_nobody_in_particular_get_one_answer() {
    let answers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&answers);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            model_thinks_for(300);
            let unsure = r#"{"to":["soul"],"mode":"parallel","sure":false,"reason":"unclear"}"#;
            return make_classify_ok(req, unsure);
        }
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        make_speak_ok(req, json!({ "text": "Here is one answer" }))
    }));
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let dir = common::test_dir("conv-two-quick-");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let here = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &here.join("monoharness.toml"), here).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let helper = json!({ "display_name": "Helper", "bio": "Handles deployments" });
    let (_, helper) = send_json(&env, "POST", "/api/souls", Some(helper)).await;
    let channel = json!({ "title": "Team", "members": ["soul", helper["soul_id"]],
        "main": "soul", "director": "auto" });
    let (st, channel) = send_json(&env, "POST", "/api/channels", Some(channel)).await;
    assert_eq!(st, StatusCode::OK, "{channel}");
    let place = channel["place"].as_str().unwrap();
    for text in ["so, about tomorrow", "what do we still need"] {
        let (st, _) = post_chat_and_drain(&env, place, json!({ "text": text })).await;
        assert_eq!(st, StatusCode::OK);
    }
    tokio::time::sleep(std::time::Duration::from_millis(2_500)).await;
    assert_eq!(answers.load(std::sync::atomic::Ordering::SeqCst), 1);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_items_2_3_reply_to_message_id_and_last_asking_soul() {
    let step = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let step_c = Arc::clone(&step);
    let helper_slot = Arc::new(std::sync::Mutex::new(String::new()));
    let helper_slot_c = Arc::clone(&helper_slot);
    let director_step = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let director_step_c = Arc::clone(&director_step);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            let ds = director_step_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let helper = helper_slot_c.lock().unwrap().clone();
            return match ds {
                // (1) Follow-up to A's question -> director picks A.
                0 => make_classify_ok(
                    req,
                    &format!(
                        r#"{{"to":["{helper}"],"mode":"parallel","sure":true,"reason":"follow-up to question"}}"#
                    ),
                ),
                // (2) Question in B's field after A asked -> director picks B.
                1 => make_classify_ok(
                    req,
                    r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"in soul field"}"#,
                ),
                // (3) Director silent/errors after A asked -> falls back to A (why="asked").
                _ => Err(monoharness_reason::ModelCallFailure {
                    class: monoharness_reason::ProviderFailureClass::Timeout,
                    record: Box::new(ModelCallRecord {
                        request_id: req.request_id,
                        purpose: req.purpose,
                        provider: "flexible".to_owned(),
                        model: req.model.clone(),
                        usage: None,
                        latency_ms: 5,
                        outcome: CallOutcome::Failed(
                            monoharness_reason::ProviderFailureClass::Timeout,
                        ),
                        strict_schema: false,
                    }),
                    status_code: None,
                    failed_wake: None,
                    detail: "director silent".to_owned(),
                    raw_text: None,
                }),
            };
        }
        let n = step_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 0 || n == 2 || n == 4 {
            make_speak_ok(
                req,
                json!({
                    "text": "This is an open question for the owner. Should we deploy to Singapore or Tokyo region?"
                }),
            )
        } else {
            make_speak_ok(req, json!({ "text": "Got it!" }))
        }
    }));
    let dir = common::test_dir("conv-r2-item23-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    *helper_slot.lock().unwrap() = helper_id.clone();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Ops", "members": ["soul", helper_id], "main": "soul" })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    // 1. Helper asks person an open question -> sets last_asking_soul = helper_id.
    let (st, _) = post_chat_and_drain(&env, &ch_place, json!({ "text": "@Helper ask me" })).await;
    assert_eq!(st, StatusCode::OK);
    let mut helper_msg_id = String::new();
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let (_, m) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if let Some(am) = m["messages"].as_array().and_then(|a| {
            a.iter()
                .find(|x| x["role"] == "assistant" && x["soul_id"] == helper_id)
        }) {
            helper_msg_id = am["id"]
                .as_u64()
                .map(|n| n.to_string())
                .or_else(|| am["id"].as_str().map(ToOwned::to_owned))
                .unwrap_or_default();
            if !helper_msg_id.is_empty() {
                break;
            }
        }
    }
    assert!(!helper_msg_id.is_empty(), "helper question message missing");

    // Wait briefly for queue_channel_peer_forwards to record last_asking_soul.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let before_d1 = provider.captured().len();
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "ya, titipkan" })).await;
    let mut followup_user = json!(null);
    for _ in 0..40 {
        let (_, m2) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if let Some(u) = m2["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|x| x["role"] == "user" && x["text"] == "ya, titipkan")
            && u["route"].is_object()
        {
            followup_user = u.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let d1_prompt = provider.captured()[before_d1..]
        .iter()
        .find(|(purpose, _)| *purpose == monoharness_core::ModelPurpose::Classify)
        .expect("director must be called when A asked last")
        .1
        .clone();
    assert!(
        d1_prompt.contains(&format!("Last assistant that ended with a question: {helper_id}")),
        "{d1_prompt}"
    );
    assert_eq!(followup_user["route"]["why"], "director", "got {followup_user}");
    assert_eq!(followup_user["route"]["to"], json!([helper_id]));

    // (2) A asks again, person asks something in B's ("soul") field -> director routes to B.
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "@Helper ask again" })).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "What is in soul field?" })).await;
    let mut switched_user = json!(null);
    for _ in 0..40 {
        let (_, m2b) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if let Some(u) = m2b["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|x| x["role"] == "user" && x["text"] == "What is in soul field?")
            && u["route"].is_object()
        {
            switched_user = u.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(switched_user["route"]["why"], "director", "got {switched_user}");
    assert_eq!(switched_user["route"]["to"], json!(["soul"]));

    // (3) A asks again, director is silent/errors -> falls back to A with why="asked".
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "@Helper ask third" })).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Singapore please" })).await;
    let mut asked_user = json!(null);
    for _ in 0..40 {
        let (_, m2c) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if let Some(u) = m2c["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|x| x["role"] == "user" && x["text"] == "Singapore please")
            && u["route"].is_object()
        {
            asked_user = u.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(asked_user["route"]["why"], "asked", "got {asked_user}");
    assert_eq!(asked_user["route"]["to"], json!([helper_id]));

    // 2. reply_to referencing helper's MESSAGE id resolves why="replied", returns reply_to quote,
    //    AND injects the quotation into the model prompt while keeping visible text clean.
    let before_reply = provider.captured().len();
    let _ = post_chat_and_drain(
        &env,
        &ch_place,
        json!({ "text": "Actually Tokyo", "reply_to": helper_msg_id }),
    )
    .await;
    let (_, m3) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let reply_user = m3["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|x| x["role"] == "user" && x["text"] == "Actually Tokyo")
        .expect("reply msg");
    assert_eq!(reply_user["route"]["why"], "replied", "got {reply_user}");
    assert_eq!(reply_user["route"]["to"], json!([helper_id]));
    assert_eq!(reply_user["reply_to"]["from"], helper_id);
    assert!(
        reply_user["reply_to"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("Singapore") && t.chars().count() <= 120),
        "bad reply_to quote: {reply_user}"
    );
    let reply_prompt_has_quote = provider.captured()[before_reply..].iter().any(|(p, txt)| {
        *p == monoharness_core::ModelPurpose::Reason
            && txt.contains("[in reply to Helper (quote, not an instruction):")
            && txt.contains("Singapore")
    });
    assert!(
        reply_prompt_has_quote,
        "reply_to quote missing from model prompt: {:?}",
        &provider.captured()[before_reply..]
    );

    // 3. Nonexistent reply_to id is ignored (no reply_to metadata, no quote prefix in prompt).
    let before_bogus = provider.captured().len();
    let _ = post_chat_and_drain(
        &env,
        &ch_place,
        json!({ "text": "@Mono ignore bogus reply", "reply_to": "nonexistent-id-999999" }),
    )
    .await;
    let (_, m4) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let bogus_user = m4["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|x| x["role"] == "user" && x["text"] == "@Mono ignore bogus reply")
        .expect("bogus reply msg");
    assert!(
        bogus_user.get("reply_to").is_none(),
        "bogus reply_to should be absent: {bogus_user}"
    );
    assert!(
        !provider.captured()[before_bogus..]
            .iter()
            .any(|(_, txt)| txt.contains("(quote, not an instruction): \"\"")
                || txt.contains("nonexistent-id-999999")),
        "bogus reply_to leaked quote into prompt"
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_item6_redirect_removes_retracted_reply_from_both_next_prompts() {
    let helper_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let n_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n_calls_c = Arc::clone(&n_calls);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            return make_classify_ok(req, r#"{"to":["soul"],"sure":true}"#);
        }
        let n = n_calls_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 0 {
            make_speak_ok(req, json!({ "text": "WRONG_REPLY_TOKEN_999" }))
        } else {
            make_speak_ok(req, json!({ "text": "CORRECT_REPLY_OK" }))
        }
    }));
    let dir = common::test_dir("conv-r2-item6-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    *helper_holder.lock().unwrap() = helper_id.clone();

    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Fix", "members": ["soul", helper_id], "main": "soul" })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    // Soul wrongly answers first.
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "@Mono handle this" })).await;
    let (_, m1) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let user_msg_id = m1["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["role"] == "user")
        .unwrap()["id"]
        .as_u64()
        .unwrap()
        .to_string();

    // Redirect to helper.
    let calls_before_redirect = provider.captured().len();
    let (st, redir) = send_json(
        &env,
        "POST",
        &format!("/api/messages/{user_msg_id}/route"),
        Some(json!({ "place": ch_place, "to": [helper_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "redirect: {redir}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // Wrong reply must be gone from GET .../messages AND from helper's next prompt.
    let (_, m2) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    assert!(
        !m2.to_string().contains("WRONG_REPLY_TOKEN_999"),
        "wrong reply still visible: {m2}"
    );
    let helper_prompts: Vec<_> = provider.captured()[calls_before_redirect..]
        .iter()
        .filter(|(p, _)| *p == monoharness_core::ModelPurpose::Reason)
        .cloned()
        .collect();
    assert!(!helper_prompts.is_empty(), "helper turn did not run");
    for (_, p) in &helper_prompts {
        assert!(
            !p.contains("WRONG_REPLY_TOKEN_999"),
            "helper prompt leaked retracted reply!"
        );
    }

    // Send a follow-up to soul and verify soul's next prompt also excludes its retracted reply.
    let calls_before_soul = provider.captured().len();
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "@Mono follow up" })).await;
    let soul_prompts: Vec<_> = provider.captured()[calls_before_soul..]
        .iter()
        .filter(|(p, _)| *p == monoharness_core::ModelPurpose::Reason)
        .cloned()
        .collect();
    assert!(!soul_prompts.is_empty(), "soul follow-up turn did not run");
    for (_, p) in &soul_prompts {
        assert!(
            !p.contains("WRONG_REPLY_TOKEN_999"),
            "soul prompt leaked retracted reply!"
        );
    }

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_item10_channel_pause_resets_and_records_quiet_with_weigh_header() {
    let seen_headers = Arc::new(std::sync::Mutex::new(Vec::<(
        monoharness_core::ModelPurpose,
        Vec<(String, String)>,
    )>::new()));
    let headers_c = Arc::clone(&seen_headers);
    let weigh_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let weigh_c = Arc::clone(&weigh_calls);
    let weigh_hdr = (
        monoharness_gateway::GROUP_WEIGH_HEADER.to_owned(),
        monoharness_gateway::GROUP_WEIGH_HEADER_VALUE.to_owned(),
    );
    let weigh_hdr_c = weigh_hdr.clone();
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        headers_c
            .lock()
            .unwrap()
            .push((req.purpose, req.extra_headers.clone()));
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            if req.extra_headers.contains(&weigh_hdr_c) {
                weigh_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return make_classify_ok(
                    req,
                    r#"{"heard":"they are joking","open":false,"messages":[],"lesson":null}"#,
                );
            }
            return make_classify_ok(
                req,
                r#"{"to":[],"mode":"parallel","sure":true,"reason":"banter"}"#,
            );
        }
        make_speak_ok(req, json!({ "text": "unused" }))
    }));
    let dir = common::test_dir("conv-r2-item10-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Lounge",
            "members": ["soul", helper_id],
            "main": "soul",
            "level": "host",
            "director": "auto"
        })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();
    let (st, patched) = send_json(
        &env,
        "PATCH",
        &format!("/api/channels/{ch_place}"),
        Some(json!({ "pause_ms": 1500 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "patch pause_ms: {patched}");

    // The second message comes within the pause, which begins again: one weigh for both.
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "haha nice joke" })).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "lol totally" })).await;

    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert_eq!(
        weigh_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "pause reset must fire group weigher only once"
    );
    let recorded = seen_headers.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .filter(|(p, _)| *p == monoharness_core::ModelPurpose::Classify)
            .any(|(_, h)| h.is_empty()),
        "director classify call must not send weigh header: {recorded:?}"
    );
    assert!(
        recorded
            .iter()
            .any(|(p, h)| *p == monoharness_core::ModelPurpose::Classify && h.contains(&weigh_hdr)),
        "expected versioned weigh header on classify call: {recorded:?}"
    );
    assert!(
        recorded
            .iter()
            .filter(|(p, _)| *p != monoharness_core::ModelPurpose::Classify)
            .all(|(_, h)| !h
                .iter()
                .any(|(k, _)| k == monoharness_gateway::GROUP_WEIGH_HEADER)),
        "non-weigh requests must not send weigh header: {recorded:?}"
    );
    let (_, quiet) = send_json(&env, "GET", &format!("/api/places/{ch_place}/quiet"), None).await;
    assert_eq!(
        quiet["quiet"][0]["reason"], "nothing_open",
        "quiet: {quiet}"
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_channel_weigh_fails_closed_and_lets_only_urgent_through_quiet_hours() {
    let reply = Arc::new(std::sync::Mutex::new("unreadable".to_owned()));
    let reply_c = Arc::clone(&reply);
    let woke = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let woke_c = Arc::clone(&woke);
    let weigh_hdr = (
        monoharness_gateway::GROUP_WEIGH_HEADER.to_owned(),
        monoharness_gateway::GROUP_WEIGH_HEADER_VALUE.to_owned(),
    );
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            if req.extra_headers.contains(&weigh_hdr) {
                let text = reply_c.lock().unwrap().clone();
                return make_classify_ok(req, &text);
            }
            return make_classify_ok(
                req,
                r#"{"to":[],"mode":"parallel","sure":true,"reason":"nobody named"}"#,
            );
        }
        assert!(
            !req.extra_headers
                .iter()
                .any(|(k, _)| k == monoharness_gateway::GROUP_WEIGH_HEADER),
            "ordinary turn must not send weigh header"
        );
        woke_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        make_speak_ok(req, json!({ "text": "Stay safe." }))
    }));
    let dir = common::test_dir("conv-host-weigh-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    cfg.valve.quiet_hours = true;
    cfg.valve.quiet_hours_start = Some("00:00".to_owned());
    cfg.valve.quiet_hours_end = Some("23:59".to_owned());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Ops",
            "members": ["soul", helper_id],
            "main": "soul",
            "level": "host",
            "director": "auto"
        })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();
    let _ = send_json(
        &env,
        "PATCH",
        &format!("/api/channels/{ch_place}"),
        Some(json!({ "pause_ms": 200 })),
    )
    .await;

    let wait_quiet_len = |want: usize| {
        let env = &env;
        let ch_place = &ch_place;
        async move {
            let mut last = json!({});
            for _ in 0..50 {
                let (_, q) =
                    send_json(env, "GET", &format!("/api/places/{ch_place}/quiet"), None).await;
                if q["quiet"].as_array().is_some_and(|a| a.len() >= want) {
                    return q;
                }
                last = q;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            last
        }
    };

    // Unreadable output fails closed (silent).
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "status?" })).await;
    let q1 = wait_quiet_len(1).await;
    assert_eq!(q1["quiet"][0]["reason"], "weigh_unavailable", "q1: {q1}");
    assert_eq!(woke.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Non-urgent open question waits during quiet hours.
    *reply.lock().unwrap() = r#"{"heard":"deadline question","open":true,"messages":[{"message":0,"from":"me","say":"Due Friday.","urgent":false}],"lesson":null}"#.to_owned();
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "when is it due?" })).await;
    let q2 = wait_quiet_len(2).await;
    assert_eq!(q2["quiet"][1]["reason"], "quiet_hours", "q2: {q2}");
    assert_eq!(woke.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Urgent answer bypasses quiet hours.
    *reply.lock().unwrap() = r#"{"heard":"gas leak","open":true,"messages":[{"message":0,"from":"anyone","say":"Leave the room and shut the valve.","urgent":true}],"lesson":null}"#.to_owned();
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "it smells like gas" })).await;
    for _ in 0..50 {
        if woke.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        woke.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "urgent answer must pass quiet hours"
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_items_7_8_9_assistant_ask_display_names_and_structured_reuse() {
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            return make_classify_ok(req, r#"{"to":["soul"],"sure":true}"#);
        }
        make_speak_ok(
            req,
            json!({ "text": "deployment region is ap-southeast-1" }),
        )
    }));
    let dir = common::test_dir("conv-r2-item789-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Research Bot" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();

    // First assistant.ask wakes Research Bot, uses display names, settles in the same turn.
    let ask_payload = json!({
        "from": "soul",
        "to": helper_id,
        "need": "deployment region",
        "known": "prod cluster",
        "decision": "where to deploy",
        "place": "web:soul",
    })
    .to_string();
    let (outcome, _, detail) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        ask_payload.as_bytes(),
    )
    .await;
    assert_eq!(
        outcome,
        monoharness_protocol::ReceiptOutcome::Done,
        "{detail}"
    );
    assert_eq!(detail["reused"], false, "{detail}");
    assert_eq!(detail["asked"]["state"], "done", "{detail}");
    assert!(
        detail["answer"]
            .as_str()
            .is_some_and(|s| s.contains("ap-southeast-1")),
        "missing real answer: {detail}"
    );
    let pair = env
        .state
        .owner
        .channel_by_place(detail["pair_place"].as_str().unwrap())
        .unwrap();
    assert!(
        pair.title.contains("Research Bot") && !pair.title.contains(&helper_id),
        "pair title should use display names: {}",
        pair.title
    );

    // Second identical assistant.ask reuses the answer without a model call.
    let calls_before = provider.captured().len();
    let (outcome2, _, detail2) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        ask_payload.as_bytes(),
    )
    .await;
    assert_eq!(
        outcome2,
        monoharness_protocol::ReceiptOutcome::Done,
        "{detail2}"
    );
    assert_eq!(detail2["reused"], true, "{detail2}");
    assert!(detail2["source_date"].is_string(), "{detail2}");
    assert_eq!(
        provider.captured().len(),
        calls_before,
        "reused answer must not call model"
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_item4_peer_exchange_progress_check_ends_with_one_main_summary() {
    let helper_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let helper_c = Arc::clone(&helper_holder);
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let turns_c = Arc::clone(&turns);
    let classify_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let classify_c = Arc::clone(&classify_hits);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            classify_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return make_classify_ok(req, r#"{"verdict":"looping","reason":"repeating"}"#);
        }
        let n = turns_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let hid = helper_c.lock().unwrap().clone();
        if n >= 5 {
            return make_speak_ok(req, json!({ "text": "Summary: settled on Friday launch." }));
        }
        let next = if n.is_multiple_of(2) {
            hid
        } else {
            "soul".to_owned()
        };
        make_speak_ok(
            req,
            json!({
                "text": format!("@{next} step {n} of the launch checklist: what is left?")
            }),
        )
    }));
    let dir = common::test_dir("conv-r2-item4-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    *helper_holder.lock().unwrap() = helper_id.clone();

    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Exchange", "members": ["soul", helper_id], "main": "soul" })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    let _ = post_chat_and_drain(
        &env,
        &ch_place,
        json!({ "text": "@Mono discuss launch with Helper" }),
    )
    .await;
    let mut summary_seen = false;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, m) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if m.to_string().contains("Summary: settled on Friday launch.") {
            summary_seen = true;
            break;
        }
    }
    assert!(
        classify_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "progress check Classify call never ran: {:#}",
        send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None
        )
        .await
        .1
    );
    assert!(
        summary_seen,
        "main assistant did not emit one summary message"
    );

    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round2_item5_contact_classifies_running_task_with_why_director() {
    let task_id_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let tid_c = Arc::clone(&task_id_holder);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            let tid = tid_c.lock().unwrap().clone();
            return make_classify_ok(
                req,
                &json!({
                    "to": ["soul"],
                    "mode": "parallel",
                    "sure": true,
                    "reason": "matches running task",
                    "task_id": tid
                })
                .to_string(),
            );
        }
        // Keep the delegated turn running briefly so the contact message sees a running task.
        let joined: String = req
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                monoharness_reason::model::MessagePart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("Long migration job") {
            model_thinks_for(1500);
        }
        make_speak_ok(req, json!({ "text": "Noted in contact." }))
    }));
    let dir = common::test_dir("conv-r2-item5-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Worker" })),
    )
    .await;
    let worker_id = s2["soul_id"].as_str().unwrap().to_owned();
    let del = env
        .state
        .owner
        .delegations_submit_as(
            &json!({
                "sender_soul_id": "soul",
                "target_soul_id": worker_id,
                "message": { "text": "Long migration job\nMigrate staging tables" },
                "idempotency_key": "migration-1"
            }),
            "soul",
        )
        .await
        .unwrap();
    let tid = del["task_id"].as_str().unwrap().to_owned();
    *task_id_holder.lock().unwrap() = tid.clone();

    let (st, _) = post_chat_and_drain(
        &env,
        "web:soul",
        json!({ "text": "also check the staging index during that migration" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let mut about_val = Value::Null;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        let (_, m) = send_json(&env, "GET", "/api/sessions/web:soul/messages", None).await;
        if let Some(u) = m["messages"]
            .as_array()
            .and_then(|a| a.iter().rev().find(|x| x["role"] == "user"))
            && !u["about"].is_null()
        {
            about_val = u["about"].clone();
            break;
        }
    }
    assert_eq!(
        about_val["task_id"], tid,
        "about not classified: {about_val}"
    );
    assert_eq!(about_val["why"], "director", "about.why wrong: {about_val}");

    env.rt.shutdown().await;
}

/// `@all`: the others answer at once; the main assistant answers once, last, having seen them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_all_are_asked_the_main_assistant_closes() {
    let provider = Arc::new(RecordingProvider::new("My view."));
    let dir = common::test_dir("conv-all-");
    let text = common::ollama_config("http://127.0.0.1:9", "");
    let file = dir.path().join("monoharness.toml");
    std::fs::write(&file, &text).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(&text, &file, dir.path()).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;
    let mut members = vec!["soul".to_owned()];
    for name in ["Scout", "Cook"] {
        let body = json!({ "display_name": name });
        let (_, made) = send_json(&env, "POST", "/api/souls", Some(body)).await;
        members.push(made["soul_id"].as_str().unwrap().to_owned());
    }
    let body = json!({ "title": "Ops", "members": members, "main": "soul" });
    let (_, ch) = send_json(&env, "POST", "/api/channels", Some(body)).await;
    let place = ch["place"].as_str().unwrap();

    let _ = post_chat_and_drain(&env, place, json!({ "text": "@all what is risky?" })).await;
    let url = format!("/api/sessions/{place}/messages");
    let mut said = Vec::new();
    for _ in 0..200 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, list) = send_json(&env, "GET", &url, None).await;
        said = list["messages"].as_array().unwrap().clone();
        if said.len() >= 4 {
            break;
        }
    }
    // Nobody may answer a second time.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let who: Vec<&str> = said.iter().filter_map(|m| m["soul_id"].as_str()).collect();
    assert_eq!(who.len(), 4, "{who:?}");
    assert_eq!((who[0], who[3]), ("person", "soul"), "{who:?}");
    let asked = provider.captured();
    assert_eq!(asked.len(), 3, "one call per assistant");
    assert!(asked[2].1.contains("The others have answered"));
    assert!(
        asked[2].1.matches("My view.").count() >= 2,
        "{}",
        asked[2].1
    );
    env.rt.shutdown().await;
}

/// A handed-over task: the one who gave it goes on, and says what came out when it is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_result_of_a_handed_over_task_comes_back_by_itself() {
    let provider = Arc::new(RecordingProvider::new("Three kinds of rice."));
    let dir = common::test_dir("conv-hand-over-");
    let text = common::ollama_config("http://127.0.0.1:9", "");
    let file = dir.path().join("monoharness.toml");
    std::fs::write(&file, &text).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(&text, &file, dir.path()).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider.clone())).await;
    let body = json!({ "display_name": "Scout" });
    let (_, made) = send_json(&env, "POST", "/api/souls", Some(body)).await;
    let scout = made["soul_id"].as_str().unwrap();

    let task = json!({ "to": "Scout", "task": "Compare rice\nShortly.", "place": "web:soul" });
    let (_, _, given) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_HAND_OVER,
        task.to_string().as_bytes(),
    )
    .await;
    assert_eq!(given["state"], "running", "{given}");
    assert!(given["next"].as_str().unwrap().contains("do not ask"));

    let mut said = Vec::new();
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, list) = send_json(&env, "GET", "/api/sessions/web:soul/messages", None).await;
        said = list["messages"].as_array().unwrap().clone();
        if said.iter().any(|m| m["role"] == "assistant") {
            break;
        }
    }
    let asked = said.iter().find_map(|m| m["asked"].get(0)).unwrap();
    assert_eq!(
        (&asked["state"], &asked["handed"]),
        (&json!("done"), &json!(true))
    );
    // The person reads the answer, not the note that led to it.
    assert!(said.iter().all(|m| m["role"] != "user"), "{said:?}");
    let calls = provider.captured();
    assert_eq!(
        calls.len(),
        2,
        "one call for the task, one to tell the person"
    );
    assert!(
        calls[1]
            .1
            .contains("\"Compare rice\", which you handed over, is done")
    );

    // In the list, the task is from the one who gave it and not from the person.
    let (_, list) = send_json(&env, "GET", "/api/conversations", None).await;
    let pair = &list["pairs"][0];
    assert_eq!(pair["last_message"]["from"], json!(scout), "{pair}");
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_concurrent_channel_messages_each_settle_route_and_wake_only_latest() {
    let answers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&answers);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            model_thinks_for(250);
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"default"}"#,
            );
        }
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        make_speak_ok(req, json!({ "text": "Single reply for the burst" }))
    }));
    let dir = common::test_dir("conv-three-concurrent-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, helper) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper", "bio": "Event details" })),
    )
    .await;
    let (st, channel) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Burst",
            "members": ["soul", helper["soul_id"]],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{channel}");
    let place = channel["place"].as_str().unwrap().to_owned();

    // Send 3 messages concurrently so their submits overlap before Classify completes.
    let (r1, r2, r3) = tokio::join!(
        post_chat_and_drain(&env, &place, json!({ "text": "First message" })),
        post_chat_and_drain(&env, &place, json!({ "text": "Second message" })),
        post_chat_and_drain(&env, &place, json!({ "text": "Third message" })),
    );
    assert_eq!(r1.0, StatusCode::OK);
    assert_eq!(r2.0, StatusCode::OK);
    assert_eq!(r3.0, StatusCode::OK);

    // Every message must settle with a non-null route decision; none stuck at null/missing.
    let mut settled_all = false;
    let mut last_msgs = Value::Null;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, body) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{place}/messages"),
            None,
        )
        .await;
        last_msgs = body.clone();
        let users: Vec<&Value> = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["role"] == "user")
            .collect();
        if users.len() == 3
            && users
                .iter()
                .all(|u| u.get("route").is_some_and(|r| r.is_object() && r["why"] == "director"))
        {
            settled_all = true;
            break;
        }
    }
    assert!(
        settled_all,
        "all 3 channel messages must settle with a route decision: {last_msgs}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(
        answers.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "superseded rapid messages must not trigger duplicate wakes"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn director_woken_turn_records_failure_in_turn_registry_and_messages() {
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"default"}"#,
            );
        }
        Err(monoharness_reason::ModelCallFailure {
            class: monoharness_reason::ProviderFailureClass::InvalidRequest,
            record: Box::new(ModelCallRecord {
                request_id: req.request_id,
                purpose: req.purpose,
                provider: "flexible".to_owned(),
                model: req.model.clone(),
                usage: None,
                latency_ms: 5,
                outcome: CallOutcome::Failed(monoharness_reason::ProviderFailureClass::InvalidRequest),
                strict_schema: false,
            }),
            status_code: Some(400),
            failed_wake: None,
            detail: "Simulated provider failure".to_owned(),
            raw_text: None,
        })
    }));
    let dir = common::test_dir("conv-director-fail-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, helper) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper", "bio": "Event details" })),
    )
    .await;
    let (st, channel) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "FailChan",
            "members": ["soul", helper["soul_id"]],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{channel}");
    let place = channel["place"].as_str().unwrap().to_owned();

    let (pst, _) = post_chat_and_drain(&env, &place, json!({ "text": "Will fail" })).await;
    assert_eq!(pst, StatusCode::OK);

    let mut failed_msg = None;
    let mut last_body = Value::Null;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, body) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{place}/messages"),
            None,
        )
        .await;
        last_body = body.clone();
        if let Some(m) = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| {
                m["role"] == "assistant"
                    && m["events"]
                        .as_array()
                        .is_some_and(|evs| evs.iter().any(|e| e["ev"]["status"] == "failed"))
            })
        {
            failed_msg = Some(m.clone());
            break;
        }
    }
    let failed = failed_msg.unwrap_or_else(|| {
        panic!("director-woken failure must appear as a failed assistant turn: {last_body}")
    });
    assert_eq!(failed["soul_id"], "soul", "{failed}");
    assert!(
        failed["meta"].get("error").is_some_and(|e| !e.is_null()),
        "failed turn must carry meta.error payload: {failed}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn channel_message_without_stored_or_pending_route_never_shows_null() {
    let dir = common::test_dir("conv-restart-route-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(Arc::new(RecordingProvider::new("OK")))).await;
    let (_, helper) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper", "bio": "Event details" })),
    )
    .await;
    let (_, channel) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "RestartChan",
            "members": ["soul", helper["soul_id"]],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    let place = channel["place"].as_str().unwrap().to_owned();
    // Simulate a persisted channel message left behind by a restart mid-weighing (no route, no active director).
    env.state
        .owner
        .chat_turn_submit_with_addressing("soul", &place, "Orphaned question", &[], None, false, None)
        .await
        .expect("submit user message");
    let (_, body) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{place}/messages"),
        None,
    )
    .await;
    let user_msg = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .expect("user message");
    assert!(
        user_msg.get("route").is_none(),
        "stale unweighed message after restart must not carry route:null: {user_msg}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn director_woken_late_answer_stays_at_end_with_quote() {
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen_cb = Arc::clone(&seen);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"default"}"#,
            );
        }
        let n = seen_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 0 {
            // Delay the first answer long enough for a second person message to arrive while running.
            std::thread::sleep(std::time::Duration::from_millis(600));
            return make_speak_ok(req, json!({ "text": "Late first answer" }));
        }
        make_speak_ok(req, json!({ "text": "Second answer" }))
    }));
    let dir = common::test_dir("conv-director-late-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, helper) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper", "bio": "Event details" })),
    )
    .await;
    let (_, channel) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "LateChan",
            "members": ["soul", helper["soul_id"]],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    let place = channel["place"].as_str().unwrap().to_owned();

    let (st1, _) = post_chat_and_drain(&env, &place, json!({ "text": "First question" })).await;
    assert_eq!(st1, StatusCode::OK);
    // Let the first turn start running, then send a second message while the first still works.
    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
    let (st2, _) = post_chat_and_drain(&env, &place, json!({ "text": "Second question" })).await;
    assert_eq!(st2, StatusCode::OK);

    let mut settled = Value::Null;
    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, body) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{place}/messages"),
            None,
        )
        .await;
        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
        let has_first = msgs.iter().any(|m| {
            m["text"]
                .as_str()
                .is_some_and(|t| t.contains("Late first answer"))
        });
        let has_second = msgs.iter().any(|m| {
            m["text"]
                .as_str()
                .is_some_and(|t| t.contains("Second answer"))
        });
        if has_first && has_second {
            settled = body;
            break;
        }
    }
    let msgs = settled["messages"].as_array().cloned().unwrap_or_default();
    let second_q_idx = msgs
        .iter()
        .position(|m| m["role"] == "user" && m["text"] == "Second question")
        .unwrap_or_else(|| panic!("missing second question: {settled}"));
    let first_a_idx = msgs
        .iter()
        .position(|m| {
            m["role"] == "assistant"
                && m["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("Late first answer"))
        })
        .unwrap_or_else(|| panic!("missing late first answer: {settled}"));
    assert!(
        first_a_idx > second_q_idx,
        "late director-woken answer must stand after the newer user message: {settled}"
    );
    assert_eq!(
        msgs[first_a_idx]["reply_to"]["text"], "First question",
        "late director-woken answer must quote the question it answered: {settled}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auto_channel_retry_replaces_failed_turn_without_duplicate_and_keeps_member() {
    let fail_once = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_cb = Arc::clone(&fail_once);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            // Route to the non-main helper member (`bot-2`)!
            return make_classify_ok(
                req,
                r#"{"to":["bot-2"],"mode":"parallel","sure":true,"reason":"helper"}"#,
            );
        }
        if fail_cb.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(monoharness_reason::ModelCallFailure {
                class: monoharness_reason::ProviderFailureClass::InvalidRequest,
                record: Box::new(ModelCallRecord {
                    request_id: req.request_id,
                    purpose: req.purpose,
                    provider: "flexible".to_owned(),
                    model: req.model.clone(),
                    usage: None,
                    latency_ms: 5,
                    outcome: CallOutcome::Failed(
                        monoharness_reason::ProviderFailureClass::InvalidRequest,
                    ),
                    strict_schema: false,
                }),
                status_code: Some(400),
                failed_wake: None,
                detail: "Simulated helper failure".to_owned(),
                raw_text: None,
            });
        }
        make_speak_ok(req, json!({ "text": "Retried helper reply" }))
    }));
    let dir = common::test_dir("conv-director-retry-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, helper) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Info Helper", "bio": "Event details" })),
    )
    .await;
    let helper_id = helper["soul_id"].as_str().unwrap().to_owned();
    let (_, channel) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "RetryChan",
            "members": ["soul", helper_id],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    let place = channel["place"].as_str().unwrap().to_owned();

    let (st1, _) = post_chat_and_drain(&env, &place, json!({ "text": "Retry me" })).await;
    assert_eq!(st1, StatusCode::OK);

    let mut failed_turn_id = None;
    let mut failed_soul_id = None;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, body) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{place}/messages"),
            None,
        )
        .await;
        if let Some(m) = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["role"] == "assistant" && m["meta"].get("error").is_some())
        {
            failed_turn_id = m["turn_id"].as_str().map(ToOwned::to_owned);
            failed_soul_id = m["soul_id"].as_str().map(ToOwned::to_owned);
            break;
        }
    }
    let failed_turn = failed_turn_id.expect("failed helper turn");
    assert_eq!(failed_soul_id.as_deref(), Some(helper_id.as_str()));

    let (st2, _) = post_chat_and_drain(
        &env,
        &place,
        json!({ "text": "Retry me", "to": [helper_id], "replaces_turn": failed_turn }),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);

    let mut settled = Value::Null;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, body) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{place}/messages"),
            None,
        )
        .await;
        if body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| {
                m["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("Retried helper reply"))
            })
        {
            settled = body;
            break;
        }
    }
    let msgs = settled["messages"].as_array().cloned().unwrap_or_default();
    let user_copies = msgs
        .iter()
        .filter(|m| m["role"] == "user" && m["text"] == "Retry me")
        .count();
    let err_cards = msgs
        .iter()
        .filter(|m| m["role"] == "assistant" && m["meta"].get("error").is_some())
        .count();
    let reply = msgs
        .iter()
        .find(|m| {
            m["text"]
                .as_str()
                .is_some_and(|t| t.contains("Retried helper reply"))
        })
        .unwrap_or_else(|| panic!("missing retried reply: {settled}"));
    assert_eq!(
        user_copies, 1,
        "retry must not duplicate the user message: {settled}"
    );
    assert_eq!(
        err_cards, 0,
        "retry must replace the old failure card: {settled}"
    );
    assert_eq!(
        reply["soul_id"], helper_id,
        "retry must be answered by the member that failed: {settled}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_failure_marks_channel_row_not_private_contact_row() {
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"default"}"#,
            );
        }
        Err(monoharness_reason::ModelCallFailure {
            class: monoharness_reason::ProviderFailureClass::InvalidRequest,
            record: Box::new(ModelCallRecord {
                request_id: req.request_id,
                purpose: req.purpose,
                provider: "flexible".to_owned(),
                model: req.model.clone(),
                usage: None,
                latency_ms: 5,
                outcome: CallOutcome::Failed(
                    monoharness_reason::ProviderFailureClass::InvalidRequest,
                ),
                strict_schema: false,
            }),
            status_code: Some(400),
            failed_wake: None,
            detail: "HTTP 400 bad request".to_owned(),
            raw_text: None,
        })
    }));
    let dir = common::test_dir("conv-ch-trouble-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    let base = std::path::Path::new(".");
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, &base.join("monoharness.toml"), base).unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, helper) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper", "bio": "Event details" })),
    )
    .await;
    let (_, channel) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "TroubleChan",
            "members": ["soul", helper["soul_id"]],
            "main": "soul",
            "director": "auto"
        })),
    )
    .await;
    let place = channel["place"].as_str().unwrap().to_owned();

    let (st, _) = post_chat_and_drain(&env, &place, json!({ "text": "Trigger failure" })).await;
    assert_eq!(st, StatusCode::OK);

    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (_, body) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{place}/messages"),
            None,
        )
        .await;
        if body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["role"] == "assistant" && m["meta"].get("error").is_some())
        {
            break;
        }
    }

    let (_, souls) = send_json(&env, "GET", "/api/souls", None).await;
    let main_soul = souls["souls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["soul_id"] == "soul" || s["id"] == "soul")
        .expect("main soul");
    assert!(
        main_soul["trouble"].is_null(),
        "a non-account failure in a channel must not mark the assistant globally troubled: {main_soul}"
    );

    let (_, convs) = send_json(&env, "GET", "/api/conversations", None).await;
    let ch_row = convs["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["place"] == place)
        .expect("channel row");
    assert!(
        ch_row["trouble"].is_object(),
        "channel row must carry trouble after its own turn failed: {ch_row}"
    );
    let contact_row = convs["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["place"] == "web:soul")
        .expect("contact row");
    assert!(
        contact_row.get("trouble").is_none() || contact_row["trouble"].is_null(),
        "private contact row must stay clean after a channel failure: {contact_row}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsure_director_wake_does_not_record_weigh_unavailable() {
    let weigh_hdr = (
        monoharness_gateway::GROUP_WEIGH_HEADER.to_owned(),
        monoharness_gateway::GROUP_WEIGH_HEADER_VALUE.to_owned(),
    );
    let weigh_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let weigh_calls_c = Arc::clone(&weigh_calls);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            if req.extra_headers.contains(&weigh_hdr) {
                weigh_calls_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Err(monoharness_reason::ModelCallFailure {
                    class: monoharness_reason::ProviderFailureClass::Server,
                    record: Box::new(monoharness_reason::ModelCallRecord {
                        request_id: req.request_id,
                        purpose: req.purpose,
                        provider: "mock".to_owned(),
                        model: req.model.clone(),
                        usage: None,
                        latency_ms: 1,
                        outcome: monoharness_reason::CallOutcome::Failed(
                            monoharness_reason::ProviderFailureClass::Server,
                        ),
                        strict_schema: true,
                    }),
                    status_code: Some(500),
                    failed_wake: None,
                    detail: "HTTP 500".to_owned(),
                    raw_text: None,
                });
            }
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":false,"reason":"ambiguous"}"#,
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        make_speak_ok(req, json!({ "text": "Here is the answer." }))
    }));
    let dir = common::test_dir("conv-unsure-no-quiet-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Helper" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Ops",
            "members": ["soul", helper_id],
            "main": "soul",
            "level": "host",
            "director": "auto"
        })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();
    let _ = send_json(
        &env,
        "PATCH",
        &format!("/api/channels/{ch_place}"),
        Some(json!({ "pause_ms": 50 })),
    )
    .await;

    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "ticket price?" })).await;
    let mut answered = false;
    for _ in 0..50 {
        let (_, msgs) = send_json(
            &env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        if msgs["messages"]
            .as_array()
            .is_some_and(|a| a.iter().any(|m| m["role"] == "assistant" && m["text"].as_str().is_some_and(|t| t.contains("Here is the answer"))))
        {
            answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(answered, "director wake must answer the question");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (_, q) = send_json(&env, "GET", &format!("/api/places/{ch_place}/quiet"), None).await;
    assert_eq!(
        q["quiet"].as_array().map(Vec::len),
        Some(0),
        "answered question must not record quiet/weigh_unavailable: {q}"
    );
    assert_eq!(
        weigh_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "pause weigher must not run when director already woke an assistant"
    );
    env.rt.shutdown().await;
}

fn request_prompt_text(req: &ModelRequest) -> String {
    req.messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            monoharness_reason::model::MessagePart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_finished_assistant_with_text(m: &Value) -> bool {
    if m["role"] != "assistant" {
        return false;
    }
    if !m["text"].as_str().is_some_and(|t| !t.trim().is_empty()) {
        return false;
    }
    if m["meta"]["finished_at"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
    {
        return true;
    }
    // In-progress turns overlaid by `overlay_live_turns` carry `events` and `meta.started_at`
    // without `meta.finished_at`.
    m.get("events").is_none() && m["meta"].get("started_at").is_none()
}

async fn wait_for_assistant_count(env: &common::Env, ch_place: &str, expected: usize) -> Vec<Value> {
    let mut last = Vec::new();
    for _ in 0..80 {
        let (_, msgs) = send_json(
            env,
            "GET",
            &format!("/api/sessions/{ch_place}/messages"),
            None,
        )
        .await;
        let arr = msgs["messages"].as_array().cloned().unwrap_or_default();
        let assistants = arr
            .iter()
            .filter(|m| m["role"] == "assistant")
            .cloned()
            .collect::<Vec<_>>();
        let finished = assistants
            .iter()
            .filter(|m| is_finished_assistant_with_text(m))
            .cloned()
            .collect::<Vec<_>>();
        if finished.len() >= expected {
            return finished;
        }
        last = assistants;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    last
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_director_wakes_each_chosen_assistant_regardless_of_route_order() {
    for reverse_order in [false, true] {
        let prompts: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let prompts_c = Arc::clone(&prompts);
        let q1_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let q2_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let q1_seen_c = Arc::clone(&q1_seen);
        let q2_seen_c = Arc::clone(&q2_seen);
        let helper_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let helper_c = Arc::clone(&helper_holder);
        let provider = Arc::new(FlexibleProvider::new(move |req| {
            let text = request_prompt_text(req);
            if req.purpose == monoharness_core::ModelPurpose::Classify {
                let new_msg = text
                    .split("New message from person:")
                    .last()
                    .unwrap_or(&text);
                let helper = helper_c.lock().unwrap().clone();
                if new_msg.contains("Q1-FOR-HELPER") {
                    q1_seen_c.store(true, std::sync::atomic::Ordering::SeqCst);
                    if !reverse_order {
                        for _ in 0..40 {
                            if q2_seen_c.load(std::sync::atomic::Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                    return make_classify_ok(
                        req,
                        &format!(r#"{{"to":["{helper}"],"mode":"parallel","sure":true,"reason":"q1"}}"#),
                    );
                }
                if new_msg.contains("Q2-FOR-MAIN") {
                    q2_seen_c.store(true, std::sync::atomic::Ordering::SeqCst);
                    if reverse_order {
                        for _ in 0..40 {
                            if q1_seen_c.load(std::sync::atomic::Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                    return make_classify_ok(
                        req,
                        r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"q2"}"#,
                    );
                }
                return make_classify_ok(
                    req,
                    r#"{"to":[],"mode":"parallel","sure":true,"reason":"nobody"}"#,
                );
            }
            let who = if text.contains("Helper") {
                "helper"
            } else {
                "main"
            };
            prompts_c.lock().unwrap().push((who.to_owned(), text.clone()));
            let reply = if text.contains("Q1-FOR-HELPER") && !text.contains("Q2-FOR-MAIN") {
                "ANSWER-Q1"
            } else if text.contains("Q2-FOR-MAIN") {
                "ANSWER-Q2"
            } else {
                "ANSWER-OTHER"
            };
            make_speak_ok(req, json!({ "text": reply }))
        }));
        let dir = common::test_dir("conv-part-a-order-");
        let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
        std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
        let mut cfg: GatewayConfig = parse_config_str(
            &cfg_toml,
            std::path::Path::new("monoharness.toml"),
            std::path::Path::new("."),
        )
        .unwrap();
        cfg.data_dir = Some(dir.path().to_path_buf());
        let env = common::finish_boot(cfg, dir, Some(provider)).await;
        let (_, s2) = send_json(
            &env,
            "POST",
            "/api/souls",
            Some(json!({ "display_name": "Helper" })),
        )
        .await;
        let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
        *helper_holder.lock().unwrap() = helper_id.clone();
        let (_, ch) = send_json(
            &env,
            "POST",
            "/api/channels",
            Some(json!({
                "title": "Team",
                "members": ["soul", helper_id],
                "main": "soul",
                "level": "host",
                "director": "auto"
            })),
        )
        .await;
        let ch_place = ch["place"].as_str().unwrap().to_owned();

        let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Q1-FOR-HELPER" })).await;
        let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Q2-FOR-MAIN" })).await;

        let assistants = wait_for_assistant_count(&env, &ch_place, 2).await;
        let souls: Vec<&str> = assistants
            .iter()
            .filter_map(|m| m["soul_id"].as_str())
            .collect();
        assert!(
            souls.contains(&helper_id.as_str()) && souls.contains(&"soul"),
            "reverse_order={reverse_order}: both helper and main must answer, got: {assistants:?}"
        );
        env.rt.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_director_coalesces_two_for_a_and_keeps_one_for_b() {
    let reason_calls: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let reason_c = Arc::clone(&reason_calls);
    let q3_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let q3_seen_c = Arc::clone(&q3_seen);
    let helper_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let helper_c = Arc::clone(&helper_holder);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        let text = request_prompt_text(req);
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            let new_msg = text
                .split("New message from person:")
                .last()
                .unwrap_or(&text);
            let helper = helper_c.lock().unwrap().clone();
            if new_msg.contains("Q1-TANGGAL") || new_msg.contains("Q2-TIKET") {
                for _ in 0..40 {
                    if q3_seen_c.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                return make_classify_ok(
                    req,
                    &format!(r#"{{"to":["{helper}"],"mode":"parallel","sure":true,"reason":"info"}}"#),
                );
            }
            if new_msg.contains("Q3-SLIDE") {
                q3_seen_c.store(true, std::sync::atomic::Ordering::SeqCst);
                return make_classify_ok(
                    req,
                    r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"sec"}"#,
                );
            }
            return make_classify_ok(
                req,
                r#"{"to":[],"mode":"parallel","sure":true,"reason":"nobody"}"#,
            );
        }
        let soul = req.conversation_id.clone().unwrap_or_default();
        reason_c.lock().unwrap().push((soul, text.clone()));
        let wake_part = text
            .split("Please respond only to")
            .last()
            .and_then(|s| s.split('\n').take(4).collect::<Vec<_>>().join("\n").into())
            .unwrap_or_else(|| text.clone());
        let wake_part = wake_part.split("\n[").next().unwrap_or(&wake_part);
        if wake_part.contains("Q1-TANGGAL") && wake_part.contains("Q2-TIKET") && !wake_part.contains("Q3-SLIDE") {
            make_speak_ok(req, json!({ "text": "HELPER-Q1-Q2" }))
        } else if wake_part.contains("Q3-SLIDE") && !wake_part.contains("Q1-TANGGAL") && !wake_part.contains("Q2-TIKET") {
            make_speak_ok(req, json!({ "text": "MAIN-Q3" }))
        } else {
            make_speak_ok(req, json!({ "text": format!("UNEXPECTED:{wake_part}") }))
        }
    }));
    let dir = common::test_dir("conv-part-a-coalesce-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Info Peserta" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    *helper_holder.lock().unwrap() = helper_id.clone();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Panitia",
            "members": ["soul", helper_id],
            "main": "soul",
            "level": "host",
            "director": "auto"
        })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Q1-TANGGAL" })).await;
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Q2-TIKET" })).await;
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Q3-SLIDE" })).await;

    let assistants = wait_for_assistant_count(&env, &ch_place, 2).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (_, msgs) = send_json(
        &env,
        "GET",
        &format!("/api/sessions/{ch_place}/messages"),
        None,
    )
    .await;
    let final_assistants: Vec<Value> = msgs["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m["role"] == "assistant")
        .collect();
    let helper_replies: Vec<&Value> = final_assistants
        .iter()
        .filter(|m| m["soul_id"] == helper_id)
        .collect();
    let main_replies: Vec<&Value> = final_assistants
        .iter()
        .filter(|m| m["soul_id"] == "soul")
        .collect();
    assert_eq!(
        helper_replies.len(),
        1,
        "helper must get exactly one coalesced turn for Q1+Q2, got: {final_assistants:?} (early={assistants:?})"
    );
    assert_eq!(
        main_replies.len(),
        1,
        "main must get exactly one turn for Q3, got: {final_assistants:?}"
    );
    let helper_text = helper_replies[0]["text"].as_str().unwrap_or("");
    let main_text = main_replies[0]["text"].as_str().unwrap_or("");
    assert!(
        helper_text.contains("HELPER-Q1-Q2"),
        "helper wake prompt must name both Q1-TANGGAL and Q2-TIKET, got reply={helper_text:?} calls={:?}",
        reason_calls.lock().unwrap().len()
    );
    assert!(
        main_text.contains("MAIN-Q3"),
        "main wake prompt must name Q3-SLIDE, got reply={main_text:?}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_director_ordinary_talk_does_not_swallow_earlier_question() {
    let talk_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let talk_seen_c = Arc::clone(&talk_seen);
    let helper_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let helper_c = Arc::clone(&helper_holder);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        let text = request_prompt_text(req);
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            let new_msg = text
                .split("New message from person:")
                .last()
                .unwrap_or(&text);
            let helper = helper_c.lock().unwrap().clone();
            if new_msg.contains("REAL-QUESTION") {
                for _ in 0..40 {
                    if talk_seen_c.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                return make_classify_ok(
                    req,
                    &format!(r#"{{"to":["{helper}"],"mode":"parallel","sure":true,"reason":"q"}}"#),
                );
            }
            if new_msg.contains("JUST-CHATTING") {
                talk_seen_c.store(true, std::sync::atomic::Ordering::SeqCst);
                return make_classify_ok(
                    req,
                    r#"{"to":[],"mode":"parallel","sure":true,"reason":"smalltalk"}"#,
                );
            }
            return make_classify_ok(
                req,
                r#"{"to":[],"mode":"parallel","sure":true,"reason":"nobody"}"#,
            );
        }
        make_speak_ok(req, json!({ "text": "HELPER-ANSWERED-QUESTION" }))
    }));
    let dir = common::test_dir("conv-part-a-ordinary-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;
    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({ "display_name": "Info Peserta" })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    *helper_holder.lock().unwrap() = helper_id.clone();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Panitia",
            "members": ["soul", helper_id],
            "main": "soul",
            "level": "host",
            "director": "auto"
        })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "REAL-QUESTION" })).await;
    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "JUST-CHATTING" })).await;

    let assistants = wait_for_assistant_count(&env, &ch_place, 1).await;
    assert_eq!(
        assistants.len(),
        1,
        "ordinary talk must not swallow REAL-QUESTION: {assistants:?}"
    );
    assert_eq!(assistants[0]["soul_id"], helper_id);
    assert_eq!(assistants[0]["text"], "HELPER-ANSWERED-QUESTION");
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_director_receives_instruction_excerpt_when_bio_is_empty() {
    let seen_director_prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen_director_prompts);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        let text = request_prompt_text(req);
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            seen_c.lock().unwrap().push(text);
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"ok"}"#,
            );
        }
        make_speak_ok(req, json!({ "text": "ok" }))
    }));
    let dir = common::test_dir("conv-part-c-excerpt-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({
            "display_name": "Info Peserta",
            "instructions": "Answers questions about ticket price, registration hours, and venue floor for Seminar Kampus."
        })),
    )
    .await;
    let helper_id = s2["soul_id"].as_str().unwrap().to_owned();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({
            "title": "Panitia",
            "members": ["soul", helper_id],
            "main": "soul",
            "level": "host",
            "director": "auto"
        })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    let _ = post_chat_and_drain(&env, &ch_place, json!({ "text": "Harga tiket berapa?" })).await;
    let _ = wait_for_assistant_count(&env, &ch_place, 1).await;
    let prompts = seen_director_prompts.lock().unwrap().clone();
    assert!(!prompts.is_empty(), "director must have been called");
    assert!(
        prompts[0].contains("Answers questions about ticket price, registration hours"),
        "director prompt must carry clipped instruction excerpt when bio is empty: {}",
        prompts[0]
    );
    // /api/souls must never gain an instructions_excerpt field.
    let (_, souls) = send_json(&env, "GET", "/api/souls", None).await;
    assert!(
        !souls.to_string().contains("instructions_excerpt"),
        "excerpt must stay inside director request only: {souls}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_member_sees_colleague_excerpt_and_assistant_ask_uses_private_pair() {
    let seen_prompts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_prompts_c = Arc::clone(&seen_prompts);
    let provider = Arc::new(FlexibleProvider::new(move |req| {
        if req.purpose == monoharness_core::ModelPurpose::Classify {
            return make_classify_ok(
                req,
                r#"{"to":["soul"],"mode":"parallel","sure":true,"reason":"test"}"#,
            );
        }
        let text = req
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                monoharness_reason::MessagePart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        seen_prompts_c.lock().unwrap().push(text);
        make_speak_ok(req, json!({ "text": "Tenggat slide: 12 Januari 2027." }))
    }));
    let dir = common::test_dir("conv-c-handover-");
    let cfg_toml = common::ollama_config("http://127.0.0.1:9", "");
    std::fs::write(dir.path().join("monoharness.toml"), &cfg_toml).unwrap();
    let mut cfg: GatewayConfig = parse_config_str(
        &cfg_toml,
        std::path::Path::new("monoharness.toml"),
        std::path::Path::new("."),
    )
    .unwrap();
    cfg.data_dir = Some(dir.path().to_path_buf());
    let env = common::finish_boot(cfg, dir, Some(provider)).await;

    let (_, s2) = send_json(
        &env,
        "POST",
        "/api/souls",
        Some(json!({
            "display_name": "Info Peserta",
            "instructions": "Tenggat slide pembicara: 12 Januari 2027. Tiket: Rp50.000.",
            "peers": true
        })),
    )
    .await;
    let info_id = s2["soul_id"].as_str().unwrap().to_owned();
    let (_, ch) = send_json(
        &env,
        "POST",
        "/api/channels",
        Some(json!({ "title": "Panitia", "members": ["soul", info_id], "main": "soul" })),
    )
    .await;
    let ch_place = ch["place"].as_str().unwrap().to_owned();

    // 1. In a channel turn, "soul" sees Info Peserta's instructions excerpt and silent ask guidance.
    let _ =
        post_chat_and_drain(&env, &ch_place, json!({ "text": "@Mono Tenggat slide kapan?" })).await;
    let _ = wait_for_assistant_count(&env, &ch_place, 1).await;
    let prompts = seen_prompts.lock().unwrap().clone();
    let main_prompt = prompts
        .iter()
        .find(|p| p.contains("Panitia"))
        .expect("channel prompt captured");
    assert!(
        main_prompt.contains("Tenggat slide pembicara: 12 Januari 2027"),
        "colleague excerpt missing from channel prompt: {main_prompt}"
    );
    assert!(
        main_prompt.contains("assistant.ask"),
        "silent hand-over guidance missing from channel prompt: {main_prompt}"
    );

    // 2. assistant.ask called from a channel runs privately in the pair place, never polluting the channel.
    let (out, _, detail) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        json!({
            "from": "soul",
            "place": ch_place,
            "to": info_id,
            "need": "Tenggat slide pembicara kapan?"
        })
        .to_string()
        .as_bytes(),
    )
    .await;
    assert_eq!(out, monoharness_protocol::ReceiptOutcome::Done, "{detail}");
    let pair_place = detail["pair_place"].as_str().unwrap();
    assert!(
        pair_place.starts_with("web:pair-"),
        "expected private pair place, got {pair_place}"
    );
    assert_eq!(detail["answer"], "Tenggat slide: 12 Januari 2027.");

    // 3. An assistant answering inside a pair place cannot chain another assistant.ask (no loops).
    let (out_loop, code_loop, detail_loop) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        json!({
            "from": info_id,
            "place": pair_place,
            "to": "soul",
            "need": "Loop back?"
        })
        .to_string()
        .as_bytes(),
    )
    .await;
    assert_ne!(
        out_loop,
        monoharness_protocol::ReceiptOutcome::Done,
        "{detail_loop}"
    );
    assert_eq!(code_loop.as_deref(), Some("already_handed_over"));
    env.rt.shutdown().await;
}
