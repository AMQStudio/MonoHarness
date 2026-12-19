//! WebUI-first Track 1 integration tests: per-bot full config round-trip,
//! deterministic delegation completion, instructions wiring, multimodal
//! attachment pass-through, and owner chat place/history helpers.

use std::sync::Arc;

use monoharness_core::{CoreConfig, MemStore, NoopDoors};
use monoharness_gateway::{
    CueRecorder, DiagnosticSink, GatewayConfig, GatewayOptions, GatewayOwner, GatewayRuntime,
    GatewaySeams, OwnerMode, OwnerParams, PersonMappingConfig, PluginEnvContext, PluginSupervisor,
    RestartPolicy, RunLog, SystemClock, open_attachment_seam,
};
use monoharness_protocol::ActorId;
use monoharness_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider, ScriptedReply, TokenUsage,
};
use serde_json::json;
use tempfile::TempDir;

fn test_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("webui-first-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target")
}

fn think_reply_json(thought: &str) -> String {
    json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [{
            "act": "think",
            "thought": thought,
            "motivation": 4,
            "confidence_0_20": 16,
            "used_ids": [],
            "importance": 0.5,
            "basis": "observed",
            "value": null,
            "cost": null,
            "domain": null
        }]
    })
    .to_string()
}

fn speak_reply_json(text: &str) -> String {
    json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [
            {
                "act": "think",
                "thought": "Answer the delegation",
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
                "importance": 0.5,
                "basis": "observed",
                "value": null,
                "cost": null,
                "domain": null
            },
            {
                "act": "act",
                "capability_id": "chat.speak",
                "places": ["cli:terminal"],
                "people": ["soul"],
                "payload": text.bytes().collect::<Vec<u8>>(),
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
                "expected": null,
                "domain": null
            }
        ]
    })
    .to_string()
}

/// Provider that captures every request and replies with a fixed script.
struct CapturingProvider {
    captured: Arc<std::sync::Mutex<Vec<ModelRequest>>>,
    reply: String,
}

impl CapturingProvider {
    fn new(reply: String) -> (Self, Arc<std::sync::Mutex<Vec<ModelRequest>>>) {
        let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
        (
            Self {
                captured: Arc::clone(&captured),
                reply,
            },
            captured,
        )
    }
}

impl ModelProvider for CapturingProvider {
    fn provider_name(&self) -> &str {
        "capture-mock"
    }
    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.captured
            .lock()
            .expect("captured")
            .push(request.clone());
        ScriptedModelProvider::from_replies([ScriptedReply::RawText {
            text: self.reply.clone(),
            usage: TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cached_tokens: None,
                reasoning_tokens: None,
                total_tokens: 15,
            },
            latency_ms: 1,
        }])
        .invoke(request)
    }
}

fn request_texts(req: &ModelRequest) -> String {
    req.messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            MessagePart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn boot(
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    let mut cfg = GatewayConfig::default();

    cfg.model.model = "mock".to_owned();
    cfg.data_dir = Some(dir.to_path_buf());
    cfg.runtime.burst_debounce_ms = 0;
    // Bot-to-bot delegation percepts arrive with the sender soul as actor;
    // grant it a member role so the receiver valve permits agent.converse.
    {
        use std::collections::BTreeMap;
        let mut rbac = monoharness_valve::RbacConfig::default();
        rbac.roles.insert(
            "member".to_owned(),
            monoharness_valve::RoleDefinition {
                name: "member".to_owned(),
                base: monoharness_valve::RoleTier::Member,
                allow: vec!["agent.converse".to_owned(), "chat.speak".to_owned()],
                deny: Vec::new(),
                approval: None,
                label: None,
                context: None,
                settings: BTreeMap::new(),
            },
        );
        rbac.actor_roles
            .insert(ActorId::new("soul"), vec!["member".to_owned()]);
        rbac.actor_roles
            .insert(ActorId::new("per_alice"), vec!["member".to_owned()]);
        rbac.fallback_role = Some("member".to_owned());
        cfg.rbac = Some(rbac);
    }
    cfg.persons = vec![
        PersonMappingConfig {
            actor_id: ActorId::new("per_owner"),
            name: Some("Owner".to_owned()),
            is_owner: true,
            accounts: vec![],
            roles: vec![],
        },
        PersonMappingConfig {
            actor_id: ActorId::new("per_alice"),
            name: Some("Alice".to_owned()),
            is_owner: false,
            accounts: vec![],
            roles: vec![],
        },
    ];
    let secrets = ProviderSecrets::default();
    let core_cfg = CoreConfig {
        sleep_idle_ms: 10,
        ..CoreConfig::default()
    };
    let clock: Arc<dyn monoharness_gateway::Clock> = Arc::new(SystemClock::new());
    let attachments = open_attachment_seam(dir, None, Arc::clone(&clock)).expect("attachment seam");
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        || Ok(MemStore::new()),
        core_cfg,
        NoopDoors,
        GatewayOptions {
            clock,
            provider: Some(provider),
            diagnostics: DiagnosticSink::new(&secrets),
            cues: CueRecorder::new(),
            seams: GatewaySeams {
                attachments: Some(attachments),
                ..GatewaySeams::default()
            },
            plugin_secrets_path: None,
            plugin_config_dir: None,
        },
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();
    let log = RunLog::new(
        Arc::clone(handle.clock()),
        handle.diagnostics().clone(),
        None,
    );
    log.attach_diagnostics(handle.diagnostics());
    let sup = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        Arc::new(SystemClock::new()),
        log.clone(),
        RestartPolicy::default(),
        vec![],
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle,
        supervisor: sup,
        runlog: log,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path: dir.join("monoharness.toml"),
        secrets_path: dir.join("secrets.toml"),
        data_dir: dir.to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    }));
    (rt, owner)
}

async fn wait_for<F: FnMut() -> bool>(what: &str, mut check: F) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webui_first_full_config_roundtrip_and_secret_rejection() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path(), Arc::new(ScriptedModelProvider::new())).await;
    let created = owner
        .souls_create(&json!({
            "soul_id": "bot-ui",
            "idempotency_key": "w1",
            "config_patch": {
                "soul": { "instructions": "Be concise.\nPrefer short answers." },
                "limits": { "daily_token_budget": 5000, "max_output_tokens": 800, "max_concurrent_turns": 2 },
                "rbac": { "allow": ["chat.*"], "deny": ["tool.shell"] },
                "plugins": { "docs": { "enabled": true, "config": { "locale": "en" } } }
            }
        }))
        .expect("create with full config");
    assert_eq!(
        created["config"]["soul"]["instructions"],
        "Be concise.\nPrefer short answers."
    );
    assert_eq!(created["config"]["limits"]["max_concurrent_turns"], 2);
    assert_eq!(created["config"]["rbac"]["deny"], json!(["tool.shell"]));
    assert_eq!(
        created["config"]["plugins"]["docs"]["config"]["locale"],
        "en"
    );

    let epoch = created["epoch"].as_u64().expect("epoch");
    let rejected = owner
        .souls_update(&json!({
            "soul_id": "bot-ui",
            "expected_epoch": epoch,
            "config_patch": { "plugins": { "docs": { "config": { "api_key": "x" } } } }
        }))
        .expect_err("secret-like plugin config key must reject");
    assert_eq!(rejected.code, -32602);

    let fetched = owner
        .souls_get(&json!({"soul_id": "bot-ui"}))
        .expect("get after rejected patch");
    assert_eq!(
        fetched["config"]["plugins"]["docs"]["config"]["locale"],
        "en"
    );
    assert!(
        fetched["config"]["plugins"]["docs"]["config"]
            .get("api_key")
            .is_none()
    );

    drop(owner);
    drop(rt);
    let (_rt2, owner2) = boot(dir.path(), Arc::new(ScriptedModelProvider::new())).await;
    let reloaded = owner2
        .souls_get(&json!({"soul_id": "bot-ui"}))
        .expect("get after restart");
    assert_eq!(reloaded["config"]["limits"]["daily_token_budget"], 5000);
    assert_eq!(
        reloaded["config"]["soul"]["instructions"],
        "Be concise.\nPrefer short answers."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delegation_completes_with_deterministic_result_summary() {
    let dir = test_dir();
    let provider = ScriptedModelProvider::from_replies([
        ScriptedReply::text(speak_reply_json("hello from bot-a")),
        ScriptedReply::text(speak_reply_json("hello from bot-a")),
        ScriptedReply::text(speak_reply_json("hello from bot-a")),
    ]);
    let (_rt, owner) = boot(dir.path(), Arc::new(provider)).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "d1"}))
        .expect("create bot-a");
    let submitted = owner
        .delegations_submit(&json!({
            "sender_soul_id": "soul",
            "target_soul_id": "bot-a",
            "idempotency_key": "del-1",
            "message": {"text": "say hello"}
        }))
        .await
        .expect("submit delegation");
    // Submit returns while the delegation is still in flight. If the boot-time drain of queued
    // delegations claims the new task first, submit sees it as "dispatched" (claimed, turn not yet
    // handed over); otherwise it has already moved on to "running".
    assert!(
        matches!(submitted["state"].as_str(), Some("dispatched" | "running")),
        "submit returns promptly: {submitted}"
    );
    let task_id = submitted["task_id"].as_str().expect("task id").to_owned();

    let mut final_view = json!(null);
    for _ in 0..200 {
        final_view = owner
            .delegations_get(&json!({"task_id": task_id}))
            .expect("delegation get");
        if final_view["state"] == "completed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(final_view["state"], "completed", "final view: {final_view}");
    assert_eq!(final_view["result"]["summary"], "hello from bot-a");

    let listed = owner
        .delegations_list(&json!({"soul_id": "bot-a"}))
        .expect("delegation list");
    let tasks = listed["tasks"].as_array().expect("tasks array");
    let found = tasks
        .iter()
        .find(|t| t["task_id"] == task_id)
        .expect("task in list");
    assert_eq!(found["state"], "completed");
    assert_eq!(found["result"]["summary"], "hello from bot-a");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instructions_reach_provider_request_for_soul() {
    let dir = test_dir();
    let (provider, captured) = CapturingProvider::new(think_reply_json("ok"));
    let (_rt, owner) = boot(dir.path(), Arc::new(provider)).await;
    owner
        .souls_create(&json!({
            "soul_id": "bot-a",
            "idempotency_key": "i1",
            "config_patch": { "soul": { "instructions": "Always answer briefly and politely." } }
        }))
        .expect("create bot-a with instructions");
    owner
        .turn_submit_to_soul("hello bot", Some("per_owner"), None, None, "bot-a")
        .await
        .expect("submit turn");
    wait_for("instructions in captured request", || {
        captured
            .lock()
            .expect("captured")
            .iter()
            .any(|req| request_texts(req).contains("Always answer briefly and politely."))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachment_staged_via_owner_reaches_provider_request() {
    let dir = test_dir();
    let (provider, captured) = CapturingProvider::new(think_reply_json("seen"));
    let (_rt, owner) = boot(dir.path(), Arc::new(provider)).await;

    let rejected = owner
        .chat_attachment_stage("soul", b"empty mime", "")
        .expect_err("empty mime must reject");
    assert_eq!(rejected.code, -32602);

    let clock: Arc<dyn monoharness_gateway::Clock> = Arc::new(SystemClock::new());
    let _ = open_attachment_seam(dir.path(), None, clock.clone()).expect("re-register seam");
    let pptx = owner
        .chat_attachment_stage(
            "soul",
            b"fake pptx bytes",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        )
        .expect("non-PDF office upload stages as sensor_blob");
    assert_eq!(pptx["modality_slot"], "sensor_blob");

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    png.extend_from_slice(&[0u8; 64]);
    let staged = owner
        .chat_attachment_stage("soul", &png, "image/png")
        .expect("stage png");
    assert_eq!(staged["mime_type"], "image/png");
    assert_eq!(staged["modality_slot"], "image");
    let handle_id = staged["handle_id"].as_str().expect("handle id").to_owned();
    assert!(handle_id.starts_with("att:"));

    let unknown = owner
        .chat_turn_submit(
            "soul",
            "cli:terminal",
            "look",
            &["att:soul:nope".to_owned()],
        )
        .await
        .expect_err("unknown handle must refuse");
    assert_eq!(unknown.code, -32602);

    owner
        .chat_turn_submit(
            "soul",
            "cli:terminal",
            "look at this",
            std::slice::from_ref(&handle_id),
        )
        .await
        .expect("chat turn with attachment");
    wait_for("attachment part in captured request", || {
        captured.lock().expect("captured").iter().any(|req| {
            req.messages.iter().flat_map(|m| &m.parts).any(
                |p| matches!(p, MessagePart::Attachment(att) if att.mime_type() == "image/png"),
            )
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_places_lifecycle_and_history() {
    let dir = test_dir();
    let (provider, _captured) = CapturingProvider::new(think_reply_json("ok"));
    let (_rt, owner) = boot(dir.path(), Arc::new(provider)).await;

    let created = owner
        .chat_places_create("soul", "web:general", Some("General"))
        .expect("create place");
    assert_eq!(created["title"], "General");
    owner
        .chat_places_rename("soul", "web:general", "Lobby")
        .expect("rename place");
    let listed = owner.chat_places_list("soul").await.expect("list places");
    let places = listed["places"].as_array().expect("places array");
    let place = places
        .iter()
        .find(|p| p["place_id"] == "web:general")
        .expect("place listed");
    assert_eq!(place["title"], "Lobby");

    owner
        .chat_turn_submit("soul", "web:general", "hello web", &[])
        .await
        .expect("chat turn");
    let mut found = false;
    for _ in 0..200 {
        let history = owner
            .chat_history("soul", "web:general", 0, 50)
            .await
            .expect("history");
        let messages = history["messages"].as_array().expect("messages");
        if messages
            .iter()
            .any(|m| m["role"] == "user" && m["text"] == "hello web")
        {
            found = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(found, "user message must appear in ordered history");

    owner
        .chat_places_delete("soul", "web:general")
        .expect("delete place");
    let listed = owner
        .chat_places_list("soul")
        .await
        .expect("list after delete");
    let places = listed["places"].as_array().expect("places array");
    assert!(
        !places.iter().any(|p| p["place_id"] == "web:general"),
        "deleted place must leave listings: {places:?}"
    );
    let history = owner
        .chat_history("soul", "web:general", 0, 50)
        .await
        .expect("history stays readable after delete");
    assert!(history["total"].as_u64().expect("total") >= 1);
}
