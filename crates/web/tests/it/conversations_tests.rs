//! Integration tests for conversations: contacts, channels, pairs, merged message list,
//! last_message, from-message, volatile channel prompt context, and full-text shard search.

use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use monoharness_core::{EventKind, EventRecord, NoopDoors, NumericFeatures, Store as _};
use monoharness_gateway::{
    GatewayConfig, SystemClock, parse_config_str,
};
use monoharness_protocol::{
    ActorId, Audience, OpaquePayload, OriginActor, PlaceId, Taint, Time,
};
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
                monoharness_reason::model::MessagePart::Text(t) => {
                    t.split("place=")
                        .nth(1)
                        .and_then(|rest| rest.split_whitespace().next())
                        .map(ToOwned::to_owned)
                }
                _ => None,
            })
            .unwrap_or_else(|| place.to_owned());
        let act = monoharness_protocol::ThoughtAct::Act {
            capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
            places: vec![PlaceId::new(&target_place)],
            people: vec![ActorId::new("per_owner")],
            payload: OpaquePayload::from_bytes(
                serde_json::json!({ "text": self.reply }).to_string().as_bytes(),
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
    let mut cfg: GatewayConfig =
        parse_config_str(&cfg_toml, std::path::Path::new("monoharness.toml"), std::path::Path::new("."))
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
            .map(|e| (e.seq.as_u64(), format!("{:?}", e.kind), format!("{:?}", e.detail)))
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
        .body(Body::from(json!({ "text": "Review the design doc" }).to_string()))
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
    assert!(
        scout_events
            .iter()
            .any(|e| e.place.as_str() == ch_place
                && e.kind == EventKind::Percept
                && e.actor == ActorId::new("per_owner"))
    );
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
    assert!(msgs.iter().all(|m| m.get("soul_id").and_then(Value::as_str).is_some()));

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
    let cookie = format!("mono_session={}", env.state.auth.session_id());
    let csrf = env.state.auth.csrf_token().to_owned();
    let env = common::Env { cookie, csrf, ..env };

    let (st, conv) = send_json(&env, "GET", "/api/conversations", None).await;
    assert_eq!(st, StatusCode::OK);
    let contact = &conv["contacts"][0];
    let lm_text = contact["last_message"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing last_message text in conv={conv}"));
    assert!(!lm_text.contains('*'), "markdown marks must be stripped: {lm_text}");
    assert_eq!(lm_text.chars().count(), 120);
    assert!(lm_text.ends_with('🎉'), "cut must preserve full emoji scalar: {lm_text}");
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
    let cookie = format!("mono_session={}", state.auth.session_id());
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
    assert_eq!(hits.len(), 1, "must find only owner's archived message: {hits:?}");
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
        .body(Body::from(json!({ "text": "@Scout check metrics" }).to_string()))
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
        .body(Body::from(json!({ "text": "Who can take this?" }).to_string()))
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
    assert_eq!(ambig["route"]["sure"], false);
    assert_eq!(ambig["route"]["to"], json!(["soul"]));

    env.rt.shutdown().await;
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

    // Re-enable peers and seed a durable prior answer in the pair log -> reused with zero model call!
    let new_epoch = upd["epoch"].as_u64().unwrap();
    let (st, _) = send_json(
        &env,
        "PATCH",
        &format!("/api/souls/{helper_id}"),
        Some(json!({ "expected_epoch": new_epoch, "peers": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pair = env
        .state
        .owner
        .channel_ensure_pair("soul", &helper_id, "Mono & Helper".to_owned())
        .unwrap();
    env.state
        .owner
        .session_seed_messages(
            &helper_id,
            &pair.place,
            vec![monoharness_gateway::runtime::SeedSessionMessage {
                role: "assistant".to_owned(),
                text: r#"{"answer":"deployment region is ap-southeast-1","durable":true}"#.to_owned(),
                timestamp_ms: 1_000,
                untrusted: true,
                source: Some(helper_id.clone()),
            }],
        )
        .await
        .unwrap();
    let before = provider.captured().len();
    let (outcome, _, detail) = monoharness_gateway::execute_concierge_action(
        &env.state.owner,
        monoharness_gateway::CAP_ASSISTANT_ASK,
        ask_payload.as_bytes(),
    )
    .await;
    assert_eq!(outcome, monoharness_protocol::ReceiptOutcome::Done, "{detail}");
    assert_eq!(detail["reused"], true, "expected reused hit: {detail}");
    assert_eq!(provider.captured().len(), before, "reused answer must wake nobody");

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
    let env = common::finish_boot(cfg, dir, Some(provider)).await;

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
    assert!(first["look"]["icon"].is_string());
    assert!(first["peers"].is_boolean());
    assert!(first["usage"]["today"].is_number());
    assert!(first.get("trouble").is_some());

    // GET /api/delegations returns 200 with list shape.
    let (st, del_list) = send_json(&env, "GET", "/api/delegations", None).await;
    assert_eq!(st, StatusCode::OK, "delegations: {del_list}");

    env.rt.shutdown().await;
}
