//! Adversarial multi-soul isolation integration tests (slice 2 live routing):
//! registered non-default souls process turns/delegations in their own store
//! with their own doors, unknown souls and foreign task ids must not leak,
//! unregistered-soul turns refuse before enqueue, registry survives restart.

use crate::fixtures::{mock_config, runtime_options};
use crate::gateway_tests::{MockBodyBehavior, mpsc_tx_handle::BodyControl, spawn_ndjson_mock_body};
use crate::multi_body_tests::{connect_duplex_body, send_percept_req};
use std::sync::Arc;

use monoharness_core::{
    CoreConfig, EventDetail, EventRecord, Input, MemStore, NoopDoors, Store, StoreError,
};
use monoharness_gateway::governance::{
    build_valve_config, build_valve_snapshot, pending_approvals_with_router,
};
use monoharness_gateway::{
    BodyTransportConfig, Clock, GatewayConfig, GatewayHandle, GatewayOptions, GatewayOwner,
    GatewayRuntime, OwnerMode, OwnerParams, PersonMappingConfig, PluginConfig, PluginEnvContext,
    PluginKind, PluginSupervisor, RestartPolicy, RunLog, SystemClock,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, Audience, BodyId, CURRENT_PROTOCOL_VERSION,
    CapabilityId, HAct, OpaquePayload, OriginActor, Percept, PlaceId, Receipt, ReceiptOutcome,
    Taint, TerminationReason, Time, Waist2Headers,
};
use monoharness_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider, ScriptedReply, TokenUsage,
};
use monoharness_store::{SegmentedStore, StoreConfig};
use monoharness_valve::{default_test_approval_mac_key, sign_approval_resolution};
use serde_json::json;
use tempfile::TempDir;

use crate::{fake_plugin_bin, settled_events};

fn soul_store_events(dir: &std::path::Path, sid: &str) -> Vec<EventRecord> {
    let store = SegmentedStore::open(StoreConfig::new(dir.join("souls").join(sid)))
        .expect("open soul store");
    store.read_in_order(None, usize::MAX).unwrap_or_default()
}

pub(crate) fn test_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("soul-iso-")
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

/// Provider that captures every request (for user-memory injection asserts)
/// and always answers with one valid think reply.
struct CapturingProvider {
    captured: Arc<std::sync::Mutex<Vec<ModelRequest>>>,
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
            text: think_reply_json("captured-ok"),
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

fn request_text(req: &ModelRequest) -> String {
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

pub(crate) fn chat_percept(
    place: &str,
    actor: &str,
    audience: &[&str],
    addressee: &str,
    text: &str,
    ts: u64,
) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new(
            audience
                .iter()
                .map(|a| ActorId::new(*a))
                .collect::<Vec<_>>(),
        ),
        Time::from_millis(ts),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.addressees = vec![ActorId::new(addressee)];
    if actor == "per_owner" {
        p.taint = monoharness_protocol::Taint::Trusted;
    }
    p
}

async fn boot(dir: &std::path::Path) -> (GatewayRuntime, Arc<GatewayOwner>) {
    boot_inner(dir, Arc::new(ScriptedModelProvider::new())).await
}

pub(crate) async fn boot_inner(
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    boot_inner_full(dir, provider, Vec::new(), None).await
}

async fn start_owner_with_doors<
    S: Store + Send + 'static,
    D: monoharness_gateway::DoorController + 'static,
>(
    open_store: impl FnOnce() -> Result<S, StoreError> + Send + 'static,
    dir: &std::path::Path,
    cfg: GatewayConfig,
    clock: Arc<dyn monoharness_gateway::Clock>,
    provider: Arc<dyn ModelProvider>,
    doors: D,
    secrets_path: Option<std::path::PathBuf>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    let secrets = ProviderSecrets::default();
    let core_cfg = CoreConfig {
        // At 03:00 in the soul's time zone sleep would use up the scripted replies.
        sleep_enabled: false,
        ..CoreConfig::default()
    };
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        open_store,
        core_cfg,
        doors,
        GatewayOptions {
            plugin_secrets_path: secrets_path,
            ..runtime_options(&secrets, Arc::clone(&clock), Some(provider))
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
        clock,
        log.clone(),
        RestartPolicy::default(),
        cfg.plugins.clone(),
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

/// Like [`boot_inner`], with the default soul's log in `dir` instead of in memory.
pub(crate) async fn boot_on_disk(
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    let mut cfg = mock_config("mock");
    cfg.data_dir = Some(dir.to_path_buf());
    cfg.runtime.burst_debounce_ms = 0;
    let store = StoreConfig::new(dir.to_path_buf());
    start_owner_with_doors(
        move || SegmentedStore::open(store),
        dir,
        cfg,
        Arc::new(SystemClock::new()),
        provider,
        NoopDoors,
        None,
    )
    .await
}

async fn boot_inner_full(
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
    plugins: Vec<PluginConfig>,
    secrets_path: Option<std::path::PathBuf>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    let mut cfg = mock_config("mock");

    cfg.data_dir = Some(dir.to_path_buf());
    cfg.plugins = plugins;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.persons = vec![
        PersonMappingConfig {
            actor_id: ActorId::new("per_owner"),
            name: Some("Owner".to_owned()),
            is_owner: true,
            accounts: vec![],
            roles: vec![],
            limits: None,
        },
        PersonMappingConfig {
            actor_id: ActorId::new("per_alice"),
            name: Some("Alice".to_owned()),
            is_owner: false,
            accounts: vec![],
            roles: vec![],
            limits: None,
        },
        PersonMappingConfig {
            actor_id: ActorId::new("per_bob"),
            name: Some("Bob".to_owned()),
            is_owner: false,
            accounts: vec![],
            roles: vec![],
            limits: None,
        },
    ];
    start_owner_with_doors(
        || Ok(MemStore::new()),
        dir,
        cfg,
        Arc::new(SystemClock::new()),
        provider,
        NoopDoors,
        secrets_path,
    )
    .await
}

/// Boots with REAL Valve doors (not `NoopDoors`), matching the shipped
/// `serve`/`web` composition. Regression coverage for live cross-soul
/// delegations failing `door_blocked` (`agent_not_permitted`) while
/// `NoopDoors` tests masked the defect.
pub(crate) async fn boot_live_valve(
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    boot_live_valve_with(|| Ok(MemStore::new()), dir, provider).await
}

/// Like [`boot_live_valve`], with the default soul's log in `dir`.
pub(crate) async fn boot_live_valve_on_disk(
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    let store = StoreConfig::new(dir.to_path_buf());
    boot_live_valve_with(move || SegmentedStore::open(store), dir, provider).await
}

async fn boot_live_valve_with<S: Store + Send + 'static>(
    open_store: impl FnOnce() -> Result<S, StoreError> + Send + 'static,
    dir: &std::path::Path,
    provider: Arc<dyn ModelProvider>,
) -> (GatewayRuntime, Arc<GatewayOwner>) {
    let mut cfg = mock_config("mock");

    cfg.data_dir = Some(dir.to_path_buf());
    cfg.runtime.burst_debounce_ms = 0;
    cfg.persons = vec![PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: Some("Owner".to_owned()),
        is_owner: true,
        accounts: vec![],
        roles: vec![],
        limits: None,
    }];
    let clock = Arc::new(SystemClock::new());
    let mut snap = build_valve_snapshot(
        cfg.policy_sections(),
        &ActorId::new("per_owner"),
        clock.now(),
    );
    snap.known_actors.insert(ActorId::new("soul"));
    let valve_cfg = build_valve_config(cfg.policy_sections());
    let valve = tokio::task::spawn_blocking(move || {
        monoharness_valve::Valve::with_default_policies(valve_cfg, snap)
    })
    .await
    .expect("valve build task")
    .expect("valve policies build");
    start_owner_with_doors(
        open_store,
        dir,
        cfg,
        clock,
        provider,
        monoharness_gateway::ValveDoorController::new(valve),
        None,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_default_delegation_delivers_in_own_store_and_default_delivers() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    let created = owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "iso-1"}))
        .expect("create bot-a");
    assert_eq!(created["state"], "registered");
    assert_eq!(created["routable"], false);

    let delegated = owner
        .delegations_submit(&json!({"sender_soul_id": "soul", "target_soul_id": "bot-a", "idempotency_key": "d1", "message": {"text": "hello bot"}}))
        .await
        .expect("submit to bot");
    assert!(
        matches!(
            delegated["state"].as_str(),
            Some("dispatched" | "running" | "completed" | "failed")
        ),
        "registered non-default delivery must dispatch: {delegated}"
    );
    // Deterministic completion (webui-first): empty scripted provider fails
    // the turn, so the watcher finalizes failed with a bounded summary.
    let task_id = delegated["task_id"].as_str().expect("task id").to_owned();
    let mut settled = json!(null);
    for _ in 0..200 {
        settled = owner
            .delegations_get(&json!({"task_id": task_id}))
            .expect("delegation get");
        if matches!(settled["state"].as_str(), Some("completed" | "failed"))
            && settled["result"]["summary"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        matches!(settled["state"].as_str(), Some("completed" | "failed")),
        "delegation must settle deterministically: {settled}"
    );
    assert!(
        settled["result"]["summary"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "settled delegation must carry result_summary: {settled}"
    );
    // The delivered percept lands in bot-a's own store, never Mono's.
    let mut bot_events = Vec::new();
    for _ in 0..50 {
        bot_events = soul_store_events(dir.path(), "bot-a");
        if bot_events
            .iter()
            .any(|e| e.payload.as_bytes().windows(9).any(|w| w == b"hello bot"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        bot_events
            .iter()
            .any(|e| e.payload.as_bytes().windows(9).any(|w| w == b"hello bot")),
        "delegated percept recorded in bot-a store: {} events",
        bot_events.len()
    );

    let delivered = owner
        .delegations_submit(&json!({"sender_soul_id": "soul", "target_soul_id": "soul", "idempotency_key": "d2", "message": {"text": "hello self"}}))
        .await
        .expect("submit to default");
    assert!(
        matches!(
            delivered["state"].as_str(),
            Some("running" | "completed" | "failed")
        ),
        "default-soul delivery must dispatch or settle: {delivered}"
    );

    let mut p = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("cli:terminal"),
        Audience::new([ActorId::new("per_owner"), ActorId::new("ghost")]),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"ghost turn"),
    );
    p.addressees = vec![ActorId::new("ghost")];
    let ghost = rt
        .handle()
        .submit_and_wait_to_soul("ghost", Input::Percept(Box::new(p)))
        .await;
    assert!(ghost.is_err(), "unknown soul turn must be refused");

    let foreign = owner
        .delegations_get(&json!({"task_id": "task-999"}))
        .expect_err("unknown task must fail");
    assert_eq!(foreign.code, -32020);

    drop(owner);
    drop(rt);

    // Restart: registry journal persists; created soul remains registered (not active).
    let (_rt2, owner2) = boot(dir.path()).await;
    let list = owner2.souls_list().expect("list after restart");
    let ids: Vec<String> = list["souls"]
        .as_array()
        .expect("souls array")
        .iter()
        .filter_map(|s| s["soul_id"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(
        ids.iter().any(|id| id == "bot-a"),
        "bot-a survives restart: {ids:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_submit_unknown_soul_refused_both_forms_registered_routes() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    let lock = monoharness_gateway::acquire_data_dir_lock(dir.path()).expect("lock");
    let _server = monoharness_gateway::AdminServer::start(&lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("serve");
    let mut client = monoharness_gateway::AdminClient::connect(dir.path())
        .await
        .expect("connect");
    let before = settled_events(&rt.handle()).await.len();
    let text_err = client
        .call(
            "turn.submit",
            json!({"text": "leak attempt", "soul_id": "bot-a"}),
        )
        .await
        .expect_err("text form must refuse non-default soul");
    assert_eq!(text_err.code, -32010);
    let mut p = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("cli:terminal"),
        Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"leak attempt"),
    );
    p.addressees = vec![ActorId::new("soul")];
    let percept_err = client
        .call(
            "turn.submit",
            json!({"percept": serde_json::to_value(&p).expect("percept json"), "soul_id": "bot-a"}),
        )
        .await
        .expect_err("percept form must refuse non-default soul");
    assert_eq!(percept_err.code, -32010);
    let after = rt.handle().read_events().await.expect("events after").len();
    assert_eq!(
        before, after,
        "refused non-default turns must not mutate default soul"
    );
    let status = client.call("status", json!({})).await.expect("status");
    assert_eq!(status["per_soul_turn_routing"], true);

    // Once registered, the same text form routes to bot-a's own store and
    // still leaves the default soul's log untouched.
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "iso-2"}))
        .expect("create bot-a");
    let before_registered = rt
        .handle()
        .read_events()
        .await
        .expect("events before registered turn")
        .len();
    let ok = client
        .call(
            "turn.submit",
            json!({"text": "registered turn", "soul_id": "bot-a"}),
        )
        .await
        .expect("registered soul text turn");
    assert_eq!(ok["ok"], true, "{ok}");
    let bot_events = soul_store_events(dir.path(), "bot-a");
    assert!(
        bot_events.iter().any(|e| e
            .payload
            .as_bytes()
            .windows(15)
            .any(|w| w == b"registered turn")),
        "turn recorded in bot-a store: {} events",
        bot_events.len()
    );
    let after_registered = rt
        .handle()
        .read_events()
        .await
        .expect("events after registered turn")
        .len();
    assert_eq!(
        before_registered, after_registered,
        "bot-a turn must not mutate default soul"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scoped_subscriptions_refuse_non_default_soul() {
    let dir = test_dir();
    let (_rt, owner) = boot(dir.path()).await;
    let lock = monoharness_gateway::acquire_data_dir_lock(dir.path()).expect("lock");
    let _server = monoharness_gateway::AdminServer::start(&lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("serve");
    for method in [
        "logs.subscribe",
        "cues.subscribe",
        "plugins.subscribe",
        "activity.subscribe",
        "preview.subscribe",
    ] {
        let mut client = monoharness_gateway::AdminClient::connect(dir.path())
            .await
            .expect("connect");
        let err = client
            .call(method, json!({"soul_id": "bot-a"}))
            .await
            .expect_err("non-default subscribe must refuse");
        assert_eq!(err.code, -32010, "{method}");
    }
    let mut client = monoharness_gateway::AdminClient::connect(dir.path())
        .await
        .expect("connect");
    let ok = client
        .call("preview.subscribe", json!({}))
        .await
        .expect("default preview subscribe");
    assert!(ok.get("subscription").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn differing_model_pin_routes_to_soul() {
    let dir = test_dir();
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let provider = Arc::new(CapturingProvider {
        captured: Arc::clone(&captured),
    });
    let (rt, owner) = boot_inner(dir.path(), provider).await;
    // Pin a distinct model name via the nested TUI Model Picker schema.
    owner
        .souls_create(&json!({
            "soul_id": "bot-pin",
            "idempotency_key": "pin-1",
            "config_patch": {"model": {"alias": "custom-soul-pin-model"}}
        }))
        .expect("create bot-pin with alternate model");
    let before = settled_events(&rt.handle()).await.len();
    let p_pin = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-pin"],
        "bot-pin",
        "pin turn",
        1_000_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-pin", Input::Percept(Box::new(p_pin)))
        .await
        .expect("differing model pin must succeed for registered soul");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if !captured.lock().expect("captured").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let after = rt.handle().read_events().await.expect("events after").len();
    assert_eq!(before, after, "bot-pin turn must not mutate default soul");
    {
        let reqs = captured.lock().expect("captured");
        assert!(
            reqs.iter().any(|r| r.model == "custom-soul-pin-model"),
            "bot-pin must route ModelRequest with pinned model: {:?}",
            reqs.iter().map(|r| &r.model).collect::<Vec<_>>()
        );
    }

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tombstoned_live_bundle_refused_no_fallback() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "tomb-1"}))
        .expect("create bot-a");
    let p1 = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "first turn",
        1_000_100,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(p1)))
        .await
        .expect("first turn creates live bundle");
    let list = owner.souls_list().expect("list");
    let epoch = list["souls"]
        .as_array()
        .expect("souls array")
        .iter()
        .find(|s| s["soul_id"] == "bot-a")
        .expect("bot-a listed")["epoch"]
        .as_u64()
        .expect("epoch");
    owner
        .souls_delete(&json!({"soul_id": "bot-a", "expected_epoch": epoch}))
        .expect("delete bot-a");
    let before = settled_events(&rt.handle()).await.len();
    let p2 = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "after tombstone",
        1_000_200,
    );
    let res = rt
        .handle()
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(p2)))
        .await;
    let err = res.expect_err("tombstoned soul must refuse even with a previously live bundle");
    assert!(
        err.to_string().contains("tombstoned"),
        "unexpected refusal: {err}"
    );
    let after = rt.handle().read_events().await.expect("events after").len();
    assert_eq!(before, after, "refused turn must not land on default soul");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_first_turns_land_in_own_store() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-c", "idempotency_key": "conc-1"}))
        .expect("create bot-c");
    let pa = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-c"],
        "bot-c",
        "concurrent-alpha",
        1_001_000,
    );
    let pb = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-c"],
        "bot-c",
        "concurrent-beta",
        1_002_000,
    );
    let handle = rt.handle();
    let (ra, rb) = tokio::join!(
        handle.submit_and_wait_to_soul("bot-c", Input::Percept(Box::new(pa))),
        handle.submit_and_wait_to_soul("bot-c", Input::Percept(Box::new(pb))),
    );
    ra.expect("first concurrent turn");
    rb.expect("second concurrent turn");
    let events = soul_store_events(dir.path(), "bot-c");
    let has = |needle: &[u8]| {
        events.iter().any(|e| {
            e.payload
                .as_bytes()
                .windows(needle.len())
                .any(|w| w == needle)
        })
    };
    assert!(has(b"concurrent-alpha"), "alpha in bot-c store");
    assert!(has(b"concurrent-beta"), "beta in bot-c store");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spoofed_addressee_refused_and_place_binding_routes() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "spoof-1", "config_patch": {"places": ["ext:dm:9"]}}))
        .expect("create bot-a bound to ext:dm:9");
    let before = settled_events(&rt.handle()).await.len();
    // Untagged percept impersonating bot-a at an unbound place: refused,
    // never recorded in Mono's log.
    let spoof = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "spoof-payload",
        1_003_000,
    );
    let res = rt
        .handle()
        .submit_and_wait(Input::Percept(Box::new(spoof)))
        .await;
    assert!(res.is_err(), "spoofed percept must refuse: {res:?}");
    let after = rt.handle().read_events().await.expect("events after").len();
    assert_eq!(
        before, after,
        "spoofed percept must not land on default soul"
    );
    // An app that hands one over is not asked for it again: the ones behind it would wait forever.
    let (_, mut app) = connect_duplex_body(&rt.handle(), "wa-body", Vec::new(), "wa.send").await;
    let spoof = chat_percept(
        "wa:dm:1",
        "per_alice",
        &["per_alice", "bot-a"],
        "bot-a",
        "spoof-payload",
        1_003_500,
    );
    send_percept_req(&app.outbound_tx, 10, spoof);
    let answer = app.responses_rx.recv().await.expect("answer");
    let error = answer.error.expect("refused");
    assert_ne!(error.code, -32099, "{error:?}");
    // Same addressee at the bound place routes to bot-a.
    let legit = chat_percept(
        "ext:dm:9",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "bound-place-turn",
        1_004_000,
    );
    rt.handle()
        .submit_and_wait(Input::Percept(Box::new(legit)))
        .await
        .expect("bound place turn routes to bot-a");
    let bot_events = soul_store_events(dir.path(), "bot-a");
    assert!(
        bot_events.iter().any(|e| e
            .payload
            .as_bytes()
            .windows(16)
            .any(|w| w == b"bound-place-turn")),
        "bound percept recorded in bot-a store"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_user_memory_injected_with_permissions_and_provenance() {
    let dir = test_dir();
    let captured = Arc::new(std::sync::Mutex::new(Vec::<ModelRequest>::new()));
    let provider = Arc::new(CapturingProvider {
        captured: Arc::clone(&captured),
    });
    let (rt, owner) = boot_inner(dir.path(), provider).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "um-1", "config_patch": {"user_memory": {"read": ["fact", "preference"], "write": true}}}))
        .expect("create bot-a with user memory access");
    owner
        .souls_create(&json!({"soul_id": "bot-b", "idempotency_key": "um-2", "config_patch": {"user_memory": {"read": [], "write": false}}}))
        .expect("create bot-b without user memory access");
    owner
        .user_memory_record(&json!({"person_id": "per_alice", "category": "fact", "text": "User works with Rust", "origin_soul_id": "soul"}))
        .expect("record user fact");
    let listed = owner
        .user_memory_list(&json!({"person_id": "per_alice"}))
        .expect("list user facts");
    assert_eq!(listed["facts"][0]["origin_soul_id"], "soul", "{listed}");
    assert_eq!(
        listed["facts"][0]["text"], "User works with Rust",
        "{listed}"
    );

    // How far an assistant is trusted says nothing about a person.
    let trust = monoharness_protocol::ActorFacts {
        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
        actor_id: ActorId::new("bot-b"),
        alpha_0: 1.0,
        beta_0: 1.0,
        teacher_weight: 0.0,
        trusted_origin: true,
        automated_peer: true,
    };
    rt.handle()
        .submit_and_wait_to_soul("bot-a", Input::ActorFacts(trust))
        .await
        .expect("trust in a peer");
    let listed = owner
        .user_memory_list(&json!({"person_id": "bot-b"}))
        .expect("list facts about a peer");
    assert_eq!(listed["facts"], json!([]));

    async fn wait_for_request(
        captured: &Arc<std::sync::Mutex<Vec<ModelRequest>>>,
        from: usize,
    ) -> String {
        for _ in 0..150 {
            let found = {
                let reqs = captured.lock().expect("captured");
                if reqs.len() > from {
                    Some(request_text(&reqs[reqs.len() - 1]))
                } else {
                    None
                }
            };
            if let Some(t) = found {
                return t;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("model request never arrived");
    }

    // bot-a (read allowed, alice in audience) sees the fact.
    let before_a = captured.lock().expect("captured").len();
    let pa = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "per_alice", "bot-a"],
        "bot-a",
        "hello bot-a",
        1_005_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(pa)))
        .await
        .expect("bot-a turn");
    let text_a = wait_for_request(&captured, before_a).await;
    assert!(
        text_a.contains("User works with Rust"),
        "bot-a wake must include shared user fact: {text_a}"
    );
    assert!(
        text_a.contains("SHARED USER MEMORY"),
        "injection block labelled: {text_a}"
    );

    // bot-b (read denied) does not.
    let before_b = captured.lock().expect("captured").len();
    let pb = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "per_alice", "bot-b"],
        "bot-b",
        "hello bot-b",
        1_006_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-b", Input::Percept(Box::new(pb)))
        .await
        .expect("bot-b turn");
    let text_b = wait_for_request(&captured, before_b).await;
    assert!(
        !text_b.contains("User works with Rust"),
        "bot-b must not see user fact without read permission: {text_b}"
    );

    // A different person (bob) does not pull alice's facts into bot-a's context.
    let before_bob = captured.lock().expect("captured").len();
    let pbob = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "per_bob", "bot-a"],
        "bot-a",
        "hello bob",
        1_007_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(pbob)))
        .await
        .expect("bot-a bob turn");
    let text_bob = wait_for_request(&captured, before_bob).await;
    assert!(
        !text_bob.contains("User works with Rust"),
        "per-user isolation: bob audience must not include alice facts: {text_bob}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extra_soul_state_survives_restart_and_resumes() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "restart-1"}))
        .expect("create bot-a");
    let p1 = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "before-restart",
        1_008_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(p1)))
        .await
        .expect("turn before restart");
    drop(owner);
    drop(rt);

    let (rt2, _owner2) = boot(dir.path()).await;
    let p2 = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "after-restart",
        1_009_000,
    );
    rt2.handle()
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(p2)))
        .await
        .expect("turn after restart resumes bundle");
    let events = soul_store_events(dir.path(), "bot-a");
    let has = |needle: &[u8]| {
        events.iter().any(|e| {
            e.payload
                .as_bytes()
                .windows(needle.len())
                .any(|w| w == needle)
        })
    };
    assert!(
        has(b"before-restart"),
        "pre-restart event replayed/persisted"
    );
    assert!(has(b"after-restart"), "post-restart event appended");
}

/// Provider that emits a mandatory-approval `system.plugin_manage` enable act
/// when the wake text carries a marker (distinct plugin id per marker).
pub(crate) struct ActOnMarkerProvider;

fn plugin_manage_act_json(plugin_id: &str) -> String {
    let payload: Vec<u8> = json!({"action": "enable", "id": plugin_id})
        .to_string()
        .into_bytes();
    json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [{
            "act": "act",
            "capability_id": "system.plugin_manage",
            "places": ["system:gateway"],
            "people": ["per_owner"],
            "payload": payload,
            "motivation": 4,
            "confidence_0_20": 18,
            "used_ids": [],
            "expected": null,
            "domain": null
        }]
    })
    .to_string()
}

impl ModelProvider for ActOnMarkerProvider {
    fn provider_name(&self) -> &str {
        "act-marker-mock"
    }
    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let text = request_text(request);
        let reply = if text.contains("APPROVE_A") {
            plugin_manage_act_json("fake-a")
        } else if text.contains("APPROVE_B") {
            plugin_manage_act_json("fake-b")
        } else {
            think_reply_json("plain-ok")
        };
        ScriptedModelProvider::from_replies([ScriptedReply::RawText {
            text: reply,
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

/// Keeps every request it gets, and answers like an empty scripted model.
#[derive(Default)]
struct RecordingProvider(std::sync::Mutex<Vec<String>>);

impl ModelProvider for RecordingProvider {
    fn provider_name(&self) -> &str {
        "recording"
    }

    fn supports_native_tools(&self) -> bool {
        true
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<monoharness_reason::ModelCallSuccess, monoharness_reason::ModelCallFailure> {
        self.0
            .lock()
            .expect("requests")
            .push(format!("{request:?}"));
        ScriptedModelProvider::new().invoke(request)
    }
}

fn scoped_plugin(id: &str, scope: &str) -> PluginConfig {
    let ability = format!("{id}.look");
    let args = [
        "--body-id",
        id,
        "--capability",
        &ability,
        "--assistant-scope",
        scope,
    ];
    PluginConfig {
        id: id.to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: fake_plugin_bin().display().to_string(),
            args: args.iter().map(ToString::to_string).collect(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    }
}

/// An app that is linked to one assistant brings its messages to that one.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_linked_app_speaks_to_the_assistant_that_holds_it() {
    let dir = test_dir();
    std::fs::write(dir.path().join("monoharness.toml"), "version = 1\n").expect("config file");
    let model = Arc::new(RecordingProvider::default());
    let (rt, owner) = boot_inner_full(dir.path(), model.clone(), Vec::new(), None).await;
    owner
        .souls_create(&json!({ "soul_id": "mia", "idempotency_key": "mia", "config_patch": { "soul": { "instructions": "You know the timetable." } } }))
        .expect("create assistant");
    let handle = rt.handle();
    let (group, private) = ("app:group:1", "app:dm:628111");
    let (_body, control, executed) = crate::guest_tests::spawn_mock_body_with_caps(
        &handle,
        "app@mia",
        &[group, private],
        vec![crate::tool_disclosure_tests::speak()],
    );
    let tx = control.wait_connected().await;
    let said = [
        (1, group, "group", vec![]),
        (2, private, "dm", vec!["soul"]),
    ];
    let send = |(id, place, kind, called): (i64, &str, &str, Vec<&str>)| {
        let payload = json!({ "chat_kind": kind, "chat_title": "Tunas Muda", "sender_name": "Joko", "text": "rapat jam berapa" });
        let joko = ActorId::new("app:user:628111");
        let mut percept = Percept::minimal(
            joko.clone(),
            PlaceId::new(place),
            Audience::new([joko, ActorId::new("soul")]),
            monoharness_protocol::Time::from_millis(
                1_700_000_000_000 + u64::try_from(id).expect("id"),
            ),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        );
        percept.addressees = called.into_iter().map(ActorId::new).collect();
        crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, id, percept);
    };
    said.into_iter().for_each(send);

    let mut heard = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let events = handle
            .read_events_for_soul(Some("mia"))
            .await
            .unwrap_or_default();
        heard = (events.iter())
            .filter(|event| event.place.as_str().starts_with("app:"))
            .filter_map(|event| match &event.detail {
                Some(EventDetail::PerceptMeta { addressees, .. }) => Some((
                    event.place.as_str().to_owned(),
                    addressees.clone(),
                    event.audience.contains(&ActorId::new("mia")),
                )),
                _ => None,
            })
            .collect();
        if heard.len() == 2 {
            break;
        }
    }
    heard.sort();
    let mia = vec![ActorId::new("mia")];
    assert_eq!(
        heard,
        [
            (private.to_owned(), mia, true),
            (group.to_owned(), Vec::new(), true)
        ]
    );
    let main = handle.read_events().await.expect("log");
    assert!(!main.iter().any(|e| e.place.as_str().starts_with("app:")));

    // The main assistant looks after all, so the owner can speak to it about that group.
    let allow = json!({ "name": "Members", "group": "tunas muda", "may": "ask for the time" });
    monoharness_gateway::action_registry::apply_action(&owner, "people.allow", &allow, None)
        .await
        .expect("the group is found by its name");

    // It can also write there itself, through the app of the other. No third assistant can.
    let write = |id: &str| monoharness_protocol::Action {
        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
        action_id: monoharness_protocol::ActionId::new(id),
        capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
        places: vec![PlaceId::new(group)],
        audience: Audience::new([ActorId::new("per_owner")]),
        origin_actor: monoharness_protocol::OriginActor::new(ActorId::new("per_owner")),
        taint: monoharness_protocol::Taint::Trusted,
        payload: OpaquePayload::from_bytes(b"At seven."),
        correlation_id: None,
        h_act: None,
        expected_effect: None,
        timestamp_ms: monoharness_protocol::Time::from_millis(1_700_000_000_500),
    };
    for (soul, arrives) in [("kai", false), ("soul", true)] {
        (handle.router())
            .dispatch_action_for_soul(write(&format!("act-write-{soul}")), Some(soul))
            .await;
        let wait = std::time::Duration::from_millis(500);
        let arrived = tokio::time::timeout(wait, executed.notified())
            .await
            .is_ok();
        assert_eq!(arrived, arrives, "{soul}");
    }

    // Whether it answers there is weighed by its own instructions and by what the group may ask.
    send((3, group, "group", vec![]));
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let asked = model.0.lock().expect("requests").clone();
        let weighed = asked
            .iter()
            .find(|request| request.contains("You speak only when somebody is left waiting"));
        if let Some(weighed) = weighed {
            assert!(weighed.contains("You know the timetable."), "{weighed}");
            assert!(weighed.contains("ask for the time"), "{weighed}");
            return;
        }
    }
    panic!("the message was not weighed");
}

/// Looks in earlier chats when it is asked about the KASBON.
#[derive(Debug)]
struct LooksUpFirst;

impl ModelProvider for LooksUpFirst {
    fn provider_name(&self) -> &str {
        "looks-up-first"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let look = json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [{
                "act": "act", "capability_id": "memory.search",
                "places": ["__concierge__"], "people": [], "payload": "{\"words\":\"kasbon\"}",
                "motivation": 4, "confidence_0_20": 18, "used_ids": [],
            }],
        });
        let is_asked = request_text(request).contains("KASBON");
        let reply = is_asked.then(|| look.to_string());
        let reply = ScriptedReply::text(reply.unwrap_or_else(|| think_reply_json("ok")));
        ScriptedModelProvider::from_replies([reply]).invoke(request)
    }
}

/// The assistant that is asked can look something up in its own chats for the one that works for
/// the owner, but not for a request that passes on what others wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_assistant_that_is_asked_can_look_something_up() {
    let dir = test_dir();
    let (_rt, owner) = boot_inner_full(dir.path(), Arc::new(LooksUpFirst), vec![], None).await;
    for (assistant, from_others) in [("mia", false), ("nia", true)] {
        let new = json!({ "soul_id": assistant, "idempotency_key": assistant, "config_patch": {} });
        owner.souls_create(&new).expect("create assistant");
        owner.wait_concierge_ready().await;
        let ask = json!({
            "sender_soul_id": "soul", "target_soul_id": assistant, "message": { "text": "KASBON" },
            "place": format!("web:pair-{assistant}+soul"), "from_others": from_others,
            "idempotency_key": assistant,
        });
        (owner.delegations_submit_as(&ask, "soul").await).expect("submitted");
        let mut found = None;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let log = owner.handle().read_events_for_soul(Some(assistant)).await;
            found = log.unwrap_or_default().iter().find_map(|event| {
                let text = String::from_utf8_lossy(event.payload.as_bytes()).into_owned();
                let is_answer = matches!(&event.detail, Some(EventDetail::Receipt { capability_id, .. })
                    if capability_id.as_str() == "memory.search");
                is_answer.then_some(text)
            });
            if found.is_some() {
                break;
            }
        }
        let answer = found.expect("the one that asks keeps the other from using its tools");
        assert_eq!(answer.contains("refused"), from_others, "{answer}");
    }
}

/// The owner may teach an assistant something in its own chat. Mono, who changes the same
/// instructions later and never saw that, must not drop it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn what_the_owner_taught_an_assistant_elsewhere_is_not_dropped() {
    const TAUGHT: &str = "Cakes cost 5.\n- We are \"certified\".";
    const NEW: &str = "Cakes cost 6.";
    for capability in ["harness.change", "system.soul_manage"] {
        let payload = match capability {
            "harness.change" => json!({ "changes": [{ "id": "soul.character",
                "input": { "soul_id": "mia", "instructions": NEW } }] }),
            _ => json!({ "action": "update", "soul_id": "mia", "instructions": NEW }),
        };
        let change = json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [{
                "act": "act", "capability_id": capability, "places": ["__concierge__"],
                "people": [], "payload": payload.to_string(), "motivation": 4,
                "confidence_0_20": 18, "used_ids": [],
            }],
        })
        .to_string();
        let model = ScriptedModelProvider::from_replies([
            ScriptedReply::text(change.clone()),
            ScriptedReply::text(think_reply_json("the price is 6")),
            ScriptedReply::text(change),
            ScriptedReply::text(think_reply_json("done")),
        ]);
        let dir = test_dir();
        let (_rt, owner) = boot_inner_full(dir.path(), Arc::new(model), vec![], None).await;
        let config = json!({ "soul": { "instructions": TAUGHT } });
        owner
            .souls_create(
                &json!({ "soul_id": "mia", "idempotency_key": "mia", "config_patch": config }),
            )
            .expect("create assistant");
        owner.wait_concierge_ready().await;
        // The refusal shows the lines. Whoever leaves them out after that means it.
        for expected in [TAUGHT, NEW] {
            (owner.turn_submit_to_soul("Cakes cost 6 now", None, Some("web:soul"), None, "soul"))
                .await
                .expect("submitted");
            settled_events(owner.handle()).await;
            let list = owner.souls_list().expect("list");
            let mia = (list["souls"].as_array().into_iter().flatten())
                .find(|soul| soul["soul_id"] == "mia")
                .expect("mia");
            assert_eq!(
                mia["config"]["soul"]["instructions"], expected,
                "{capability}"
            );
        }
    }
}

/// What an assistant read of others stays with what it asks another one for.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_request_between_assistants_is_no_more_trusted_than_its_sender() {
    let dir = test_dir();
    let model: Arc<dyn ModelProvider> = Arc::new(RecordingProvider::default());
    let skillpack_plugin = scoped_plugin("skillpack", "all_assistants");
    let (_rt, owner) = boot_inner_full(dir.path(), model, vec![skillpack_plugin], None).await;
    owner
        .souls_create(&json!({ "soul_id": "mia", "idempotency_key": "mia", "config_patch": {} }))
        .expect("create assistant");
    for (text, from_others) in [("from the owner", false), ("from a website", true)] {
        let task = json!({
            "sender_soul_id": "soul", "target_soul_id": "mia", "message": { "text": text },
            "from_others": from_others, "idempotency_key": text,
        });
        (owner.delegations_submit_as(&task, "soul").await).expect("submitted");
        let events = owner.handle().read_events_for_soul(Some("mia")).await;
        let events = events.expect("events");
        let said = events
            .iter()
            .find(|e| String::from_utf8_lossy(e.payload.as_bytes()).contains(text))
            .expect("the request");
        assert_eq!(said.taint == Taint::Untrusted, from_others, "{text}");
    }
}

/// Linking an app for one assistant switches it on for that one, and off for the main one, which
/// has no link.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_app_is_linked_for_one_assistant_only() {
    app_is_linked_for_mia(false).await;
}

/// The same when the app was given to the assistant first, and the link names nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_app_is_linked_for_the_assistant_that_was_given_it() {
    app_is_linked_for_mia(true).await;
}

async fn app_is_linked_for_mia(given_first: bool) {
    let dir = test_dir();
    let model: Arc<dyn ModelProvider> = Arc::new(RecordingProvider::default());
    let mut plugin = scoped_plugin("scoped", "per_assistant");
    let BodyTransportConfig::Stdio { command, args } = &mut plugin.transport else {
        unreachable!("a program")
    };
    args.extend(["--needs".to_owned(), "pairing".to_owned()]);
    let file = format!(
        "version = 1\n[plugins.scoped]\nkind = \"adapter\"\nenabled = true\ncommand = {command:?}\nargs = {args:?}\n"
    );
    std::fs::write(dir.path().join("monoharness.toml"), file).expect("config file");
    let (_rt, owner) = boot_inner_full(dir.path(), model, vec![plugin], None).await;
    // Its manifest says whose the account is, before the plugin ever ran.
    let folder = owner.data_dir().join("plugins/scoped");
    std::fs::create_dir_all(&folder).expect("folder");
    let about = json!({ "assistant_scope": "per_assistant" });
    std::fs::write(folder.join("plugin-metadata.json"), about.to_string()).expect("manifest");
    owner
        .souls_create(&json!({ "soul_id": "mia", "idempotency_key": "mia", "config_patch": {} }))
        .expect("create assistant");
    let on = |soul: &str| owner.plugin_on(soul, "scoped");
    assert!(on("soul") && !on("mia"));

    let mut ask = json!({ "action": "setup", "plugin_id": "scoped", "soul_id": "mia" });
    if given_first {
        owner
            .plugin_set_enabled_soul("scoped", true, Some("mia"))
            .await
            .expect("given");
        ask["soul_id"].take();
    }
    let (_, _, answer) = monoharness_gateway::execute_concierge_action(
        &owner,
        "system.plugin_manage",
        ask.to_string().as_bytes(),
    )
    .await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert!(on("mia") && !on("soul"));
    assert_eq!(owner.plugin_holder("scoped").as_deref(), Some("mia"));
}

/// A linked account goes along when another assistant takes over its app, and comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_connection_is_handed_to_another_assistant_with_its_account() {
    let dir = test_dir();
    let model: Arc<dyn ModelProvider> = Arc::new(RecordingProvider::default());
    let plugins = vec![
        scoped_plugin("scoped", "per_assistant"),
        scoped_plugin("shared", "all_assistants"),
    ];
    let mut file = String::from("version = 1\n");
    for plugin in &plugins {
        let BodyTransportConfig::Stdio { command, args } = &plugin.transport else {
            unreachable!("a program")
        };
        file.push_str(&format!(
            "[plugins.{}]\nkind = \"adapter\"\nenabled = true\ncommand = {command:?}\nargs = {args:?}\n",
            plugin.id
        ));
    }
    std::fs::write(dir.path().join("monoharness.toml"), file).expect("config file");
    let (rt, owner) = boot_inner_full(dir.path(), model, plugins, None).await;
    let handle = rt.handle();
    owner.supervisor().start_enabled().await;
    owner
        .souls_create(&json!({ "soul_id": "mia", "idempotency_key": "mia", "config_patch": {} }))
        .expect("create assistant");
    let runs = async |body: &str| {
        for _ in 0..100 {
            if handle.router().is_body_connected(&BodyId::new(body)) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    };
    assert!(runs("scoped").await && runs("shared").await);
    assert_eq!(owner.plugins_held_by("soul"), ["scoped"]);
    assert!(owner.plugins_held_by("mia").is_empty());
    let data = owner.data_dir();
    let main = data.join("plugins/scoped");
    let mias = data.join("souls/mia/plugins/scoped");
    let program = main.join(fake_plugin_bin().file_name().expect("name"));
    std::fs::create_dir_all(&main).expect("folder");
    std::fs::write(main.join("session.db"), "linked").expect("account");
    std::fs::write(&program, "").expect("program");

    assert_eq!(
        owner.plugin_move("scoped", "mia").await.expect("move"),
        "soul"
    );
    let linked = |at: &std::path::Path| at.join("session.db").exists();
    assert!(linked(&mias) && !linked(&main) && program.exists());
    assert!(runs("scoped@mia").await, "it starts for the one who got it");
    let on = |soul: &str| owner.plugin_on(soul, "scoped");
    assert!(on("mia") && !on("soul"));
    assert_eq!(owner.plugins_held_by("mia"), ["scoped"]);
    let ask = json!({ "action": "status", "plugin_id": "scoped" }).to_string();
    let (_, _, answer) = monoharness_gateway::execute_concierge_action(
        &owner,
        "system.plugin_manage",
        ask.as_bytes(),
    )
    .await;
    assert_eq!(answer["plugin"]["state"], "running", "{answer}");
    assert_eq!(answer["plugin"]["enabled"], true, "the one who holds it");

    owner.plugin_move("scoped", "soul").await.expect("back");
    assert!(linked(&main) && !linked(&mias) && on("soul") && !on("mia"));
    assert!(runs("scoped").await);
    let shared = owner.plugin_move("shared", "mia").await;
    assert!(shared.is_err(), "all assistants use it already");
}

/// A `per_assistant` plugin works only for the assistants that switched it on; an
/// `all_assistants` plugin works for each one that did not switch it off, the main one included.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_plugin_works_for_the_assistants_it_is_on_for() {
    let dir = test_dir();
    let provider = Arc::new(RecordingProvider::default());
    let plugins = vec![
        scoped_plugin("shared", "all_assistants"),
        scoped_plugin("scoped", "per_assistant"),
        scoped_plugin("other", "per_assistant"),
    ];
    let model: Arc<dyn ModelProvider> = provider.clone();
    let (rt, owner) = boot_inner_full(dir.path(), model, plugins, None).await;
    let handle = rt.handle();
    owner.supervisor().start_enabled().await;
    for (id, own) in [
        ("inherits", json!({})),
        (
            "adds",
            json!({ "plugins": { "other": { "enabled": true } } }),
        ),
        (
            "without",
            json!({ "plugins": { "shared": { "enabled": false } } }),
        ),
    ] {
        owner
            .souls_create(&json!({ "soul_id": id, "idempotency_key": id, "config_patch": own }))
            .expect("create assistant");
    }
    let connected = |body: &str| handle.router().is_body_connected(&BodyId::new(body));
    let ids = ["shared", "scoped", "other"];
    for _ in 0..100 {
        if ids.iter().all(|b| connected(b)) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(ids.iter().all(|b| connected(b)), "shared instances are up");

    // The request of a second turn, when the assistant's own instances have had time to start.
    let request_of = async |soul: &str, at: u64| {
        let mut request = String::new();
        for n in 0..2 {
            provider.0.lock().expect("requests").clear();
            let people = ["per_owner", soul];
            let sent = at + n * 5_000;
            let p = chat_percept("cli:chat", "per_owner", &people, soul, "hello", sent);
            handle
                .submit_and_wait_to_soul(soul, Input::Percept(Box::new(p)))
                .await
                .expect("turn");
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            request = provider.0.lock().expect("requests").join("\n");
            assert!(!request.is_empty(), "{soul}: the model was not asked");
        }
        request
    };
    let start = 1_700_000_100_000;
    let mut wrong = Vec::new();
    for (n, (soul, on)) in [
        ("inherits", vec!["shared"]),
        ("adds", vec!["shared", "other"]),
        ("without", vec![]),
        ("soul", vec!["shared", "scoped", "other"]),
    ]
    .into_iter()
    .enumerate()
    {
        let request = request_of(soul, start + n as u64 * 100_000).await;
        let listed = owner.plugins_list_soul(Some(soul)).expect("list");
        for id in ids {
            let expected = on.contains(&id);
            let offered = request.contains(&format!("{id}.look"));
            let runs = soul == "soul" || connected(&format!("{id}@{soul}"));
            let rows = listed["plugins"].as_array().expect("rows");
            let shown = rows
                .iter()
                .any(|p| p["id"] == id && p["enabled"] == json!(true));
            if [offered, runs, shown] != [expected; 3] {
                wrong.push(format!(
                    "{soul}/{id}: expected {expected}; offered {offered}, runs {runs}, listed {shown}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // Off for the main assistant only.
    owner
        .plugin_set_enabled_soul("shared", false, Some("soul"))
        .await
        .expect("off for the main assistant");
    let main = request_of("soul", start + 900_000).await;
    assert!(!main.contains("shared.look"), "still offered");
    let row = owner.plugins_list()["plugins"][0].clone();
    assert_eq!(row["enabled"], json!(true), "the general switch: {row}");
    assert_eq!(row["assistants"], json!(["adds", "inherits"]));

    // Switched on for one assistant, a plugin starts at once, not at the next message.
    owner
        .plugin_set_enabled_soul("scoped", true, Some("without"))
        .await
        .expect("on for one assistant");
    for _ in 0..100 {
        if connected("scoped@without") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(connected("scoped@without"), "started without a message");

    // It goes on when something else about the assistant changes.
    let process = || {
        let own = handle.soul_supervisor("without").expect("its plugins");
        let info = own.info("scoped").expect("scoped");
        (info.pid, info.state)
    };
    let before = process();
    assert!(before.0.is_some(), "{before:?}");
    let about = owner
        .souls_get(&json!({ "soul_id": "without" }))
        .expect("assistant");
    let epoch = about["epoch"].clone();
    owner
        .souls_update(&json!({
            "soul_id": "without",
            "expected_epoch": epoch,
            "config_patch": { "soul": { "instructions": "Be brief." } },
        }))
        .await
        .expect("change");
    request_of("without", start + 1_000_000).await;
    assert_eq!(process(), before, "the same process");

    // A key entered for one assistant is kept for it alone.
    let key = json!({ "SCOPED_TOKEN": "only-for-without" });
    let saved = owner
        .plugin_config_set("scoped", key.as_object().expect("patch"), Some("without"))
        .await
        .expect("save a key");
    assert_eq!(
        saved["restarted"],
        json!(true),
        "the running plugin uses it"
    );
    let kept = std::fs::read_to_string(dir.path().join("souls/without/secrets.toml"));
    assert!(kept.expect("own secrets").contains("only-for-without"));
    let shared = std::fs::read_to_string(dir.path().join("secrets.toml")).unwrap_or_default();
    assert!(!shared.contains("only-for-without"));

    // Stage 3: kind ("tool" vs "link"), inherited settings + override reset, unique link account.
    let list_json = owner.plugins_list();
    let plugins_arr = list_json["plugins"].as_array().expect("plugins array");
    let scoped_row = plugins_arr.iter().find(|p| p["id"] == "scoped").unwrap();
    assert_eq!(scoped_row["kind"], json!("link"));

    // Common value inherited by `inherits`, overridden by `adds`, reverted via `null`.
    let common_patch = json!({ "endpoint": "https://common.example" });
    owner
        .plugin_config_set("shared", common_patch.as_object().unwrap(), None)
        .await
        .expect("set common config");
    let inh_cfg = owner
        .plugin_config_get("shared", Some("inherits"))
        .expect("get inherited config");
    assert_eq!(
        inh_cfg["config"]["endpoint"],
        json!("https://common.example")
    );
    assert_eq!(inh_cfg["fields"]["endpoint"]["inherited"], json!(true));

    let own_patch = json!({ "endpoint": "https://adds.example" });
    owner
        .plugin_config_set("shared", own_patch.as_object().unwrap(), Some("adds"))
        .await
        .expect("set override");
    let ovr_cfg = owner
        .plugin_config_get("shared", Some("adds"))
        .expect("get override config");
    assert_eq!(ovr_cfg["config"]["endpoint"], json!("https://adds.example"));
    assert_eq!(ovr_cfg["fields"]["endpoint"]["inherited"], json!(false));

    let reset_patch = json!({ "endpoint": serde_json::Value::Null });
    owner
        .plugin_config_set("shared", reset_patch.as_object().unwrap(), Some("adds"))
        .await
        .expect("reset override");
    let reset_cfg = owner
        .plugin_config_get("shared", Some("adds"))
        .expect("get reverted config");
    assert_eq!(
        reset_cfg["config"]["endpoint"],
        json!("https://common.example")
    );
    assert_eq!(reset_cfg["fields"]["endpoint"]["inherited"], json!(true));

    // Link plugin: connecting the same account (marked `account: true` in config_schema)
    // to two different assistants is refused.
    let scoped_meta_dir = dir.path().join("plugins").join("scoped");
    std::fs::create_dir_all(&scoped_meta_dir).unwrap();
    std::fs::write(
        scoped_meta_dir.join("plugin-metadata.json"),
        serde_json::json!({
            "schema": 2,
            "assistant_scope": "per_assistant",
            "config_schema": [
                { "key": "handle", "type": "string", "account": true }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let acct_patch = json!({ "handle": "@shared_bot" });
    owner
        .plugin_config_set("scoped", acct_patch.as_object().unwrap(), Some("without"))
        .await
        .expect("first assistant claims account");
    let dup_err = owner
        .plugin_config_set("scoped", acct_patch.as_object().unwrap(), Some("adds"))
        .await
        .expect_err("duplicate account across assistants must be refused");
    assert!(
        dup_err.message.contains("already connected"),
        "unexpected duplicate account error: {}",
        dup_err.message
    );
}

/// §13.4: a soul's plugin config spawns its own instance (bound body id,
/// soul-scoped state) and dispatch for another soul never reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_soul_plugin_instance_bound_and_dispatch_isolated() {
    let dir = test_dir();
    let record = dir.path().join("fake-record.txt");
    let secrets_path = dir.path().join("secrets.toml");
    std::fs::write(
        &secrets_path,
        "[env]\nFAKE_ALLOWED = \"yes-secret\"\nFAKE_DENIED = \"no-secret\"\n",
    )
    .expect("secrets file");
    let fake_cfg = PluginConfig {
        id: "fake".to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: fake_plugin_bin().display().to_string(),
            args: vec![
                "--chat-place".to_owned(),
                "fake:chat".to_owned(),
                "--record-file".to_owned(),
                record.display().to_string(),
            ],
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };
    let (rt, owner) = boot_inner_full(
        dir.path(),
        Arc::new(ScriptedModelProvider::new()),
        vec![fake_cfg],
        Some(secrets_path),
    )
    .await;
    let handle = rt.handle();
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "ps-1", "config_patch": {"plugins": ["fake"], "plugin_secrets": ["FAKE_ALLOWED"]}}))
        .expect("create bot-a");
    // First aux turn creates the bundle and starts its plugin instance.
    let p = chat_percept(
        "cli:chat",
        "per_owner",
        &["per_owner"],
        "per_owner",
        "hello aux",
        1_700_000_100_000,
    );
    handle
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(p)))
        .await
        .expect("aux turn");
    let fake_aux = BodyId::new("fake@bot-a");
    let mut connected = false;
    for _ in 0..100 {
        if handle.router().is_body_connected(&fake_aux) {
            connected = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(connected, "per-soul instance fake@bot-a must connect");
    assert_eq!(
        handle.router().body_soul(&fake_aux).as_deref(),
        Some("bot-a"),
        "instance must be bound to its owning soul"
    );
    assert!(
        !handle.router().is_body_connected(&BodyId::new("fake@soul")),
        "no default-soul fake instance may exist"
    );
    assert!(
        dir.path().join("souls/bot-a/plugins/fake.lock").exists(),
        "soul-scoped plugin lock expected under the soul data dir"
    );

    let make_action = |action_id: &str, marker: &str, ts: u64| Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new(action_id),
        capability_id: CapabilityId::new("chat.speak"),
        places: vec![PlaceId::new("fake:chat")],
        audience: Audience::new([ActorId::new("per_alice")]),
        origin_actor: OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(format!("{{\"text\":\"{marker}\"}}").as_bytes()),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: Time::from_millis(ts),
    };
    // fake_plugin records the payload as a JSON byte array; match the marker
    // as its decimal byte sequence.
    let marker_seq = |marker: &str| {
        marker
            .bytes()
            .map(|b| b.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let read_record = || std::fs::read_to_string(&record).unwrap_or_default();
    // Default-soul dispatch must NOT reach bot-a's instance (fail-closed).
    handle.router().spawn_dispatch_action(
        make_action("act-default-1", "for-default", 1_700_000_101_000),
        Some("soul".to_owned()),
        None,
        None,
    );
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let recorded = read_record();
    assert!(
        !recorded.contains(&marker_seq("for-default")),
        "default dispatch leaked to aux instance: {recorded}"
    );
    // What the owner shows somebody is looked up at the assistant that has it.
    let shown = Action {
        // The plugin never settles, so another place must not wait for this one.
        places: vec![PlaceId::new("web:soul")],
        ..make_action("act-shown-1", "for-shown", 1_700_000_101_500)
    };
    handle.router().spawn_dispatch_action(
        shown,
        Some("soul".to_owned()),
        None,
        Some(monoharness_gateway::waist2::OnBehalf {
            person: ActorId::new("per_owner"),
            holder: Some("bot-a".to_owned()),
        }),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !read_record().contains(&marker_seq("for-shown")) {
        assert!(std::time::Instant::now() < deadline, "never reached bot-a");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Aux dispatch reaches aux's own instance.
    handle.router().spawn_dispatch_action(
        make_action("act-aux-1", "for-aux", 1_700_000_102_000),
        Some("bot-a".to_owned()),
        None,
        None,
    );
    let mut delivered = false;
    for _ in 0..100 {
        if read_record().contains(&marker_seq("for-aux")) {
            delivered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(delivered, "aux dispatch must reach the aux-bound instance");
    rt.shutdown().await;
}

/// §6.1: a `sandbox = true` plugin runs under Landlock mediation (write only
/// inside its state dir) or, where the kernel/LSM cannot enforce it, fails
/// closed and never starts. Environment-adaptive by design.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sandbox_plugin_mediated_or_fail_closed() {
    let dir = test_dir();
    let record_outside = dir.path().join("record-outside.txt");
    let record_inside = dir
        .path()
        .join("souls/bot-a/plugins/zfake/record-inside.txt");
    let mk_cfg = |id: &str, record: &std::path::Path| PluginConfig {
        id: id.to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: fake_plugin_bin().display().to_string(),
            args: vec![
                "--chat-place".to_owned(),
                "fake:chat".to_owned(),
                "--record-file".to_owned(),
                record.display().to_string(),
            ],
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: true,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };
    let (rt, owner) = boot_inner_full(
        dir.path(),
        Arc::new(ScriptedModelProvider::new()),
        vec![
            mk_cfg("fake", &record_outside),
            mk_cfg("zfake", &record_inside),
        ],
        None,
    )
    .await;
    let handle = rt.handle();
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "sb-1", "config_patch": {"plugins": ["fake", "zfake"]}}))
        .expect("create bot-a");
    let p = chat_percept(
        "cli:chat",
        "per_owner",
        &["per_owner", "bot-a"],
        "bot-a",
        "hello aux",
        1_700_000_100_000,
    );
    handle
        .submit_and_wait_to_soul("bot-a", Input::Percept(Box::new(p)))
        .await
        .expect("aux turn completes regardless of sandbox outcome");
    let mut connected = false;
    for _ in 0..60 {
        if handle
            .router()
            .is_body_connected(&BodyId::new("zfake@bot-a"))
        {
            connected = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    if connected {
        // Mediation path (bare-metal Linux): dispatch reaches the instance;
        // writes land only inside the soul plugin state dir.
        let action = Action {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            action_id: ActionId::new("act-sandbox-1"),
            capability_id: CapabilityId::new("chat.speak"),
            places: vec![PlaceId::new("fake:chat")],
            audience: Audience::new([ActorId::new("per_alice")]),
            origin_actor: OriginActor::new(ActorId::new("soul")),
            taint: Taint::Trusted,
            payload: OpaquePayload::from_bytes(b"{\"text\":\"sandbox\"}"),
            correlation_id: None,
            expected_effect: None,
            h_act: None,
            timestamp_ms: Time::from_millis(1_700_000_102_000),
        };
        handle
            .router()
            .spawn_dispatch_action(action, Some("bot-a".to_owned()), None, None);
        let mut inside = false;
        for _ in 0..100 {
            if record_inside.exists() {
                inside = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(inside, "sandboxed plugin must write inside its state dir");
        assert!(
            !record_outside.exists(),
            "sandboxed plugin must not write outside its state dir"
        );
    } else {
        // Fail-closed path (e.g. WSL kernel without active Landlock LSM):
        // the child was refused at spawn; nothing ran, nothing written.
        assert!(
            !record_outside.exists() && !record_inside.exists(),
            "refused sandbox plugin must never run"
        );
    }
    rt.shutdown().await;
}

/// §13.3/§13.5: approvals held in one soul's doors resolve only in that soul
/// (origin routing via the `(action_id, h_act)` index). Cross-soul h_act
/// collision attempts refuse; correct resolutions land in the origin store
/// only — never the sibling soul's or Mono's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_resolve_routes_to_origin_soul_and_collision_refused() {
    let dir = test_dir();
    let (rt, owner) =
        boot_inner_full(dir.path(), Arc::new(ActOnMarkerProvider), Vec::new(), None).await;
    let handle = rt.handle();
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "ar-1"}))
        .expect("create bot-a");
    owner
        .souls_create(&json!({"soul_id": "bot-b", "idempotency_key": "ar-2"}))
        .expect("create bot-b");

    let valve_cfg = build_valve_config(GatewayConfig::default().policy_sections());
    let owner_actor = ActorId::new("per_owner");
    let pendings_for = |sid: &str| {
        let events = soul_store_events(dir.path(), sid);
        pending_approvals_with_router(
            &events,
            &owner_actor,
            &valve_cfg,
            default_test_approval_mac_key(),
            Some(handle.router()),
            &std::collections::BTreeMap::new(),
        )
    };
    for (sid, marker, ts) in [
        ("bot-a", "APPROVE_A please", 1_700_000_300_000u64),
        ("bot-b", "APPROVE_B please", 1_700_000_301_000u64),
    ] {
        let p = chat_percept(
            "cli:terminal",
            "per_owner",
            &["per_owner", sid],
            sid,
            marker,
            ts,
        );
        let submitted = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            handle.submit_and_wait_to_soul(sid, Input::Percept(Box::new(p))),
        )
        .await;
        assert!(submitted.is_ok(), "turn submit to {sid} must complete");
        let mut held = false;
        for _ in 0..100 {
            if !pendings_for(sid).is_empty() {
                held = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(held, "{sid} must hold a pending approval");
    }

    let entry_a = pendings_for("bot-a")
        .into_iter()
        .next()
        .expect("bot-a pending");
    let entry_b = pendings_for("bot-b")
        .into_iter()
        .next()
        .expect("bot-b pending");
    // Ids are unique across souls although every soul numbers its own actions.
    assert_ne!(entry_a.action_id, entry_b.action_id);
    assert_ne!(entry_a.h_act, entry_b.h_act);

    let resolve = |action_id: &str, h_act: &str, epoch: u64| {
        let action_id = ActionId::new(action_id);
        let h_act = HAct::new(h_act.to_owned());
        let resolved_at = Time::from_millis(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis() as u64,
        );
        let sig = sign_approval_resolution(
            &default_test_approval_mac_key(),
            &action_id,
            &h_act,
            epoch,
            true,
            resolved_at,
        );
        ApprovalResolveParams {
            headers: Waist2Headers::new("resolve-scenario"),
            action_id,
            h_act,
            state_epoch: epoch,
            approved: true,
            resolver: ActorId::new("per_owner"),
            resolved_at_ms: resolved_at,
            out_of_band_channel: true,
            reason: None,
            signature: Some(sig),
        }
    };

    // Foreign h_act (validly signed for that pair, owned by no soul) must
    // refuse: the index cannot disambiguate it to any origin soul.
    let foreign = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        owner.approvals_resolve(resolve(
            &entry_a.action_id,
            &"00".repeat(32),
            entry_a.state_epoch,
        )),
    )
    .await
    .expect("diagnostic timeout: foreign resolve");
    assert!(
        foreign.is_err(),
        "foreign h_act must refuse, got: {foreign:?}"
    );
    assert_eq!(pendings_for("bot-a").len(), 1, "bot-a pending untouched");
    assert_eq!(pendings_for("bot-b").len(), 1, "bot-b pending untouched");

    // One soul's action id with the other soul's h_act names no pending approval.
    let crossed = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        owner.approvals_resolve(resolve(
            &entry_a.action_id,
            &entry_b.h_act,
            entry_b.state_epoch,
        )),
    )
    .await
    .expect("diagnostic timeout: crossed resolve");
    assert!(
        crossed.is_err(),
        "crossed identity must refuse: {crossed:?}"
    );
    assert_eq!(pendings_for("bot-a").len(), 1, "bot-a pending untouched");
    assert_eq!(pendings_for("bot-b").len(), 1, "bot-b pending untouched");

    // bot-b's identity applies only there: bot-a's pending must stay untouched.
    let resolved_b = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        owner.approvals_resolve(resolve(
            &entry_b.action_id,
            &entry_b.h_act,
            entry_b.state_epoch,
        )),
    )
    .await
    .expect("diagnostic timeout: resolve bot-b")
    .expect("resolve bot-b approval");
    assert_eq!(resolved_b["applied"], true, "{resolved_b}");
    for _ in 0..100 {
        if pendings_for("bot-b").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        pendings_for("bot-b").is_empty(),
        "bot-b pending must clear after origin resolution"
    );
    assert_eq!(
        pendings_for("bot-a").len(),
        1,
        "bot-b resolution must not touch bot-a pending"
    );
    let default_events = handle.read_events().await.expect("default events");
    let default_pendings = pending_approvals_with_router(
        &default_events,
        &owner_actor,
        &valve_cfg,
        default_test_approval_mac_key(),
        Some(handle.router()),
        &std::collections::BTreeMap::new(),
    );
    assert!(
        default_pendings.is_empty(),
        "extra-soul resolutions must not land in Mono store"
    );

    // bot-a resolves independently afterwards.
    let resolved_a = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        owner.approvals_resolve(resolve(
            &entry_a.action_id,
            &entry_a.h_act,
            entry_a.state_epoch,
        )),
    )
    .await
    .expect("diagnostic timeout: resolve bot-a")
    .expect("resolve bot-a approval");
    assert_eq!(resolved_a["applied"], true, "{resolved_a}");
    for _ in 0..100 {
        if pendings_for("bot-a").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        pendings_for("bot-a").is_empty(),
        "bot-a pending must clear after origin resolution"
    );
    rt.shutdown().await;
}

/// Ids of `sid`'s actions dispatched at `place`, and the outcomes recorded for each.
async fn actions_at(
    dir: &std::path::Path,
    handle: &GatewayHandle,
    sid: &str,
    place: &str,
) -> Vec<(ActionId, Vec<ReceiptOutcome>)> {
    let events = if sid == "soul" {
        handle.read_events().await.expect("default events")
    } else {
        soul_store_events(dir, sid)
    };
    // A tool call stands in the conversation that made it; what it opened names where it runs.
    let runs_there = |action: &ActionId| {
        events.iter().any(|e| {
            matches!(&e.detail, Some(EventDetail::ExpectationRecordOpened { action_id: Some(id), places, .. })
                if id == action && places.iter().any(|p| p.as_str() == place))
        })
    };
    let mut actions: Vec<(ActionId, Vec<ReceiptOutcome>)> = events
        .iter()
        .filter_map(|e| match &e.detail {
            Some(EventDetail::Action { action_id, .. }) if runs_there(action_id) => {
                Some((action_id.clone(), Vec::new()))
            }
            _ => None,
        })
        .collect();
    for event in &events {
        if let Some(EventDetail::Receipt {
            action_id, outcome, ..
        }) = &event.detail
            && let Some((_, outcomes)) = actions.iter_mut().find(|(id, _)| id == action_id)
        {
            outcomes.push(*outcome);
        }
    }
    actions
}

/// Polls until `sid` has one action that runs at `place` with exactly `outcomes`, and returns its id.
pub(crate) async fn wait_for_outcomes(
    dir: &std::path::Path,
    handle: &GatewayHandle,
    sid: &str,
    place: &str,
    outcomes: &[ReceiptOutcome],
) -> ActionId {
    let mut seen = Vec::new();
    for _ in 0..200 {
        seen = actions_at(dir, handle, sid, place).await;
        if let [(id, got)] = seen.as_slice()
            && got == outcomes
        {
            return id.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{sid} at {place}: expected one action with {outcomes:?}, got {seen:?}");
}

fn speak_reply_json(place: &str) -> String {
    json!({
        "acts": [{
            "act": "act",
            "capability_id": "chat.speak",
            "places": [place],
            "people": ["per_owner"],
            "payload": "hello",
            "motivation": 4,
            "confidence_0_20": 16,
            "used_ids": [],
            "expected": null,
            "domain": null
        }]
    })
    .to_string()
}

/// Two souls act through shared bodies: a crash settles exactly the actions in flight on the
/// crashed body, and duplicate or late receipts never settle an action twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_body_receipts_settle_each_souls_own_action_once() {
    let dir = test_dir();
    let souls = ["soul", "bot-a"];
    // Every soul has its own conversation: messages to one conversation go out one by one.
    let replies = ["crash:soul", "crash:bot-a", "live:soul", "live:bot-a"];
    let provider = ScriptedModelProvider::from_replies(
        replies.map(|place| ScriptedReply::text(speak_reply_json(place))),
    );
    let (rt, owner) = boot_inner(dir.path(), Arc::new(provider)).await;
    let handle = rt.handle();
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "settle-1"}))
        .expect("create bot-a");

    let (crash_body, crash_ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-crash",
        "crash:system",
        "chat.speak",
        MockBodyBehavior::HangPastTimeout,
    );
    let _crash_tx = crash_ctrl.wait_connected().await;
    let (_live_body, live_ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-live",
        "live:system",
        "chat.speak",
        MockBodyBehavior::HangPastTimeout,
    );
    let live_tx = live_ctrl.wait_connected().await;

    let mut ts = 1_700_000_500_000u64;
    for room in ["crash", "live"] {
        for sid in souls {
            let place = &format!("{room}:{sid}");
            ts += 1_000;
            let p = chat_percept(
                place,
                "per_owner",
                &["per_owner", sid],
                sid,
                "say hello",
                ts,
            );
            handle
                .submit_and_wait_to_soul(sid, Input::Percept(Box::new(p)))
                .await
                .expect("turn");
            wait_for_outcomes(dir.path(), &handle, sid, place, &[]).await;
        }
    }

    crash_body.abort();
    let mut crashed = Vec::new();
    for sid in souls {
        crashed.push(
            wait_for_outcomes(
                dir.path(),
                &handle,
                sid,
                &format!("crash:{sid}"),
                &[ReceiptOutcome::Unknown],
            )
            .await,
        );
    }
    let mut live = Vec::new();
    for sid in souls {
        live.push(wait_for_outcomes(dir.path(), &handle, sid, &format!("live:{sid}"), &[]).await);
    }

    // One first receipt per live action, then a duplicate of each, then a late one for each
    // action the crash already settled.
    let receipts = live.iter().chain(&live).chain(&crashed);
    for (rpc_id, action_id) in (9_001..).zip(receipts) {
        BodyControl::send_receipt(
            &live_tx,
            rpc_id,
            Receipt {
                action_id: action_id.clone(),
                capability_id: CapabilityId::new("chat.speak"),
                outcome: ReceiptOutcome::Done,
                reason_code: None,
                detail: None,
                termination_reason: Some(TerminationReason::Normal),
                progress: None,
                delivered_units: None,
                h_act: None,
                timestamp_ms: Time::from_millis(ts),
            },
        );
    }
    let ignored = || {
        handle
            .diagnostics()
            .records()
            .iter()
            .filter(|r| r.message.contains("ignored duplicate or post-timeout"))
            .count()
    };
    for _ in 0..200 {
        if ignored() >= 4 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(ignored(), 4, "two duplicates and two late receipts");
    for sid in souls {
        for (room, outcome) in [
            ("live", ReceiptOutcome::Done),
            ("crash", ReceiptOutcome::Unknown),
        ] {
            let place = &format!("{room}:{sid}");
            wait_for_outcomes(dir.path(), &handle, sid, place, &[outcome]).await;
        }
    }
    rt.shutdown().await;
}

/// §2.3: additive `soul_id` on commands.run (refuses unknown souls, filters
/// capabilities per soul) and interactions.submit (session soul binding).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_and_interactions_soul_scoping() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "ci-1"}))
        .expect("create bot-a");
    owner
        .souls_create(&json!({"soul_id": "bot-b", "idempotency_key": "ci-2"}))
        .expect("create bot-b");

    let ghost = owner
        .command_run_soul("/help", None, None, Some("ghost"))
        .await
        .expect_err("unknown soul command_run must refuse");
    assert_eq!(ghost.code, -32010);
    let scoped = owner
        .command_run_soul("/help", None, None, Some("bot-a"))
        .await
        .expect("known soul command_run");
    assert!(scoped.get("outcome").is_some(), "{scoped}");
    let legacy = owner
        .command_run_soul("/help", None, None, None)
        .await
        .expect("absent soul_id defaults");
    assert!(legacy.get("outcome").is_some(), "{legacy}");

    let session = owner.interactions().create(
        "Soul form",
        "Fill me",
        None,
        monoharness_gateway::InteractionKind::Form { fields: vec![] },
        None,
        1_700_000_100_000,
    );
    let ghost_submit = owner
        .interactions_submit(&json!({"id": session.id, "soul_id": "ghost", "values": {}}))
        .await
        .expect_err("unknown soul interaction submit must refuse");
    assert_eq!(ghost_submit.code, -32010);
    let ok = owner
        .interactions_submit(&json!({"id": session.id, "soul_id": "bot-a", "values": {"x": 1}}))
        .await
        .expect("origin soul interaction submit");
    assert_eq!(ok["ok"], true, "{ok}");

    // A key for a plugin of one assistant is kept with that assistant alone.
    let kind = monoharness_gateway::InteractionKind::SecretInput {
        section: "env".to_owned(),
        key: "BOT_TOKEN".to_owned(),
        help_url: None,
    };
    let card = (owner.interactions()).create("Token", "Paste it", None, kind, None, 1);
    owner
        .interactions()
        .is_for(&card.id, Some("bot-a".to_owned()));
    let answer = json!({"id": card.id, "value": "tok-of-bot-a"});
    owner.interactions_submit(&answer).await.expect("saved");
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    let of_bot = read(dir.path().join("souls/bot-a/secrets.toml"));
    assert!(of_bot.contains("tok-of-bot-a"), "{of_bot}");
    assert!(!read(dir.path().join("secrets.toml")).contains("tok-of-bot-a"));
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hard_forget_scrubs_default_live_cold_souls_and_user_memory() {
    let dir = test_dir();
    {
        let (rt, owner) = boot(dir.path()).await;
        owner
            .souls_create(&json!({"soul_id": "bot-cold", "idempotency_key": "hf-cold"}))
            .expect("create bot-cold");
        let p_cold = chat_percept(
            "cli:terminal",
            "per_alice",
            &["per_alice", "bot-cold"],
            "bot-cold",
            "alice secret in cold soul",
            1_700_100_000,
        );
        rt.handle()
            .submit_and_wait_to_soul("bot-cold", Input::Percept(Box::new(p_cold)))
            .await
            .expect("cold soul turn");
        rt.shutdown().await;
    }

    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-live", "idempotency_key": "hf-live"}))
        .expect("create bot-live");
    // Seed events for both alice (target) and bob (preserved) in default and live extra soul.
    for (sid, text, actor) in [
        ("soul", "alice default secret", "per_alice"),
        ("soul", "bob default keep", "per_bob"),
        ("bot-live", "alice live secret", "per_alice"),
        ("bot-live", "bob live keep", "per_bob"),
    ] {
        let p = chat_percept(
            "cli:terminal",
            actor,
            &[actor, sid],
            sid,
            text,
            1_700_100_100,
        );
        rt.handle()
            .submit_and_wait_to_soul(sid, Input::Percept(Box::new(p)))
            .await
            .expect("seed turn");
    }
    owner
        .user_memory_record(&json!({
            "person_id": "per_alice",
            "category": "fact",
            "text": "Alice lives in Jakarta",
            "origin_soul_id": "bot-live",
        }))
        .expect("record alice user fact");
    owner
        .user_memory_record(&json!({
            "person_id": "per_bob",
            "category": "fact",
            "text": "Bob prefers tea",
            "origin_soul_id": "bot-live",
        }))
        .expect("record bob user fact");

    let lock = monoharness_gateway::acquire_data_dir_lock(dir.path()).expect("lock");
    let _server = monoharness_gateway::AdminServer::start(&lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("serve");
    let mut client = monoharness_gateway::AdminClient::connect(dir.path())
        .await
        .expect("connect");

    let before_inv = client
        .call(
            "memory.inventory",
            json!({"scope": "person", "person_id": "per_alice"}),
        )
        .await
        .expect("inventory before");
    assert!(before_inv["events"].as_u64().unwrap_or(0) >= 4);

    let forget_res = client
        .call(
            "memory.forget",
            json!({"scope": "person", "person_id": "per_alice", "confirmation": "Alice"}),
        )
        .await
        .expect("memory.forget alice");
    assert_eq!(forget_res["ok"], true);
    assert_eq!(forget_res["byte_scan_clean"], true);

    let after_inv = client
        .call(
            "memory.inventory",
            json!({"scope": "person", "person_id": "per_alice"}),
        )
        .await
        .expect("inventory after");
    assert_eq!(
        after_inv["events"].as_u64(),
        Some(0),
        "alice must have 0 remaining events across all stores + user_memory"
    );

    let alice_facts = owner
        .user_memory_list(&json!({"person_id": "per_alice"}))
        .expect("list alice facts");
    assert_eq!(alice_facts["facts"].as_array().map(Vec::len), Some(0));
    let bob_facts = owner
        .user_memory_list(&json!({"person_id": "per_bob"}))
        .expect("list bob facts");
    assert_eq!(bob_facts["facts"].as_array().map(Vec::len), Some(1));

    // Verify cold on-disk soul store has 0 alice events and default/live stores keep bob.
    let cold_events = soul_store_events(dir.path(), "bot-cold");
    assert!(
        !cold_events.iter().any(|e| e.actor.as_str() == "per_alice"),
        "cold soul store retained alice event"
    );
    let live_events = rt
        .handle()
        .read_events_for_soul(Some("bot-live"))
        .await
        .expect("read live events");
    assert!(
        !live_events.iter().any(|e| e.actor.as_str() == "per_alice")
            && live_events.iter().any(|e| e.actor.as_str() == "per_bob"),
        "live soul store must erase alice and preserve bob"
    );

    rt.shutdown().await;
    // Also verify UserMemoryStore reopen from disk still has 0 alice facts and 1 bob fact.
    let reopened = monoharness_gateway::user_memory::UserMemoryStore::open(dir.path())
        .expect("reopen user_memory");
    assert!(reopened.all_facts(Some("per_alice"), None).is_empty());
    assert_eq!(reopened.all_facts(Some("per_bob"), None).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_soul_settings_rbac_valve_and_reload_valve() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-cfg", "idempotency_key": "cfg-1"}))
        .expect("create bot-cfg");
    let rec = owner
        .souls_get(&json!({"soul_id": "bot-cfg"}))
        .expect("get");
    let epoch = rec["epoch"].as_u64().expect("epoch");

    let updated = owner
        .souls_update(&json!({
            "soul_id": "bot-cfg",
            "expected_epoch": epoch,
            "config_patch": {
                "soul": {"name": "Jakarta Bot", "language": "id", "timezone": "Asia/Jakarta"},
                "valve": {"mode": "enforcing"},
                "rbac": {
                    "fallback_role": "guest",
                    "roles": {"guest": {"base": "guest", "allow": [], "deny": ["tool.shell"]}}
                },
                "model": {"temperature": 0.25, "daily_token_budget": 12345}
            }
        }))
        .await
        .expect("update with TUI nested settings schema");
    assert_eq!(updated["display_name"], "Jakarta Bot");

    // Materialize live bundle, then reload valve across all live bundles.
    let p = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-cfg"],
        "bot-cfg",
        "hello cfg",
        1_700_200_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-cfg", Input::Percept(Box::new(p)))
        .await
        .expect("turn on bot-cfg");

    let lock = monoharness_gateway::acquire_data_dir_lock(dir.path()).expect("lock");
    let _server = monoharness_gateway::AdminServer::start(&lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("serve");
    let mut client = monoharness_gateway::AdminClient::connect(dir.path())
        .await
        .expect("connect");

    let pol = client
        .call("policy.get", json!({"soul_id": "bot-cfg"}))
        .await
        .expect("policy.get for bot-cfg");
    assert_eq!(pol["valve_mode"], "enforcing");
    let rbac = client
        .call("rbac.get", json!({"soul_id": "bot-cfg"}))
        .await
        .expect("rbac.get for bot-cfg");
    assert_eq!(rbac["enabled"], true);
    assert_eq!(rbac["rbac"]["fallback_role"], "guest");
    let usage = client
        .call("usage.get", json!({"soul_id": "bot-cfg"}))
        .await
        .expect("usage.get for bot-cfg");
    assert_eq!(usage["budget"]["limit"], 12345);

    let new_cfg = owner.config_snapshot();
    assert!(
        rt.handle()
            .reload_valve(&new_cfg)
            .await
            .expect("reload_valve")
    );
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_socket_parity_for_registered_non_default_soul() {
    let dir = test_dir();
    let (rt, owner) = boot(dir.path()).await;
    owner
        .souls_create(&json!({"soul_id": "bot-rpc", "idempotency_key": "rpc-1"}))
        .expect("create bot-rpc");
    let p = chat_percept(
        "cli:terminal",
        "per_owner",
        &["per_owner", "bot-rpc"],
        "bot-rpc",
        "isolated rpc message",
        1_700_300_000,
    );
    rt.handle()
        .submit_and_wait_to_soul("bot-rpc", Input::Percept(Box::new(p)))
        .await
        .expect("bot-rpc turn");

    let lock = monoharness_gateway::acquire_data_dir_lock(dir.path()).expect("lock");
    let _server = monoharness_gateway::AdminServer::start(&lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("serve");
    let mut client = monoharness_gateway::AdminClient::connect(dir.path())
        .await
        .expect("connect");

    let ev_since = client
        .call("events.since", json!({"soul_id": "bot-rpc", "from": 0}))
        .await
        .expect("events.since bot-rpc");
    let bot_events_text = ev_since["events"].to_string();
    assert!(
        bot_events_text.contains("isolated rpc message")
            || ev_since["total"].as_u64().unwrap_or(0) > 0,
        "bot-rpc events.since must include bot-rpc turn: {ev_since}"
    );
    let default_since = client
        .call("events.since", json!({"from": 0}))
        .await
        .expect("events.since default");
    assert!(
        !default_since["events"]
            .to_string()
            .contains("isolated rpc message"),
        "default events.since must not contain bot-rpc turn"
    );

    for (method, params) in [
        (
            "commands.run",
            json!({"text": "/status", "soul_id": "bot-rpc"}),
        ),
        ("capabilities.list", json!({"soul_id": "bot-rpc"})),
        ("plugins.list", json!({"soul_id": "bot-rpc"})),
        ("events.query", json!({"soul_id": "bot-rpc"})),
        ("activity.list", json!({"soul_id": "bot-rpc"})),
        ("promises.list", json!({"soul_id": "bot-rpc"})),
        ("approvals.list", json!({"soul_id": "bot-rpc"})),
        ("people.list", json!({"soul_id": "bot-rpc"})),
        ("people.recent", json!({"soul_id": "bot-rpc"})),
        ("policy.get", json!({"soul_id": "bot-rpc"})),
        ("policy.inspect", json!({"soul_id": "bot-rpc"})),
        ("rbac.get", json!({"soul_id": "bot-rpc"})),
        ("usage.get", json!({"soul_id": "bot-rpc"})),
        ("turn.cancel", json!({"soul_id": "bot-rpc"})),
    ] {
        client
            .call(method, params)
            .await
            .unwrap_or_else(|e| panic!("{method} should succeed for registered soul: {e:?}"));
    }

    for sub in [
        "logs.subscribe",
        "cues.subscribe",
        "preview.subscribe",
        "plugins.subscribe",
        "activity.subscribe",
    ] {
        let mut sub_client = monoharness_gateway::AdminClient::connect(dir.path())
            .await
            .expect("connect sub");
        let ok = sub_client
            .call(sub, json!({"soul_id": "bot-rpc"}))
            .await
            .unwrap_or_else(|e| panic!("{sub} should succeed for registered soul: {e:?}"));
        assert!(ok.get("subscription").is_some(), "{sub}: {ok}");
    }

    let ghost_err = client
        .call("events.since", json!({"soul_id": "ghost-soul", "from": 0}))
        .await
        .expect_err("unregistered soul must still refuse");
    assert_eq!(ghost_err.code, -32010);

    rt.shutdown().await;
}

fn vm_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| {
            l.strip_prefix("VmRSS:")
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        })
        .unwrap_or(0)
}

/// §9.2 reduced matrix (scripted zero-network provider, RBAC off, plugins
/// off): souls 1/2/4/8 in one process, idle RSS + per-turn latency p95.
/// Sequential in-process boots: RSS includes allocator retention across
/// boots (methodology limitation recorded in tasks.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement only: cargo test -- --ignored soul_matrix_measurement_reduced"]
async fn soul_matrix_measurement_reduced() {
    eprintln!("souls,idle_rss_kib,turns,turn_wall_ms_p50,turn_wall_ms_p95,turn_wall_ms_max");
    // 8 total souls would need 7 creates > 6/hour/requester bound; 7 is max here.
    for soul_count in [1usize, 2, 4, 7] {
        let dir = test_dir();
        let (rt, owner) = boot(dir.path()).await;
        let handle = rt.handle();
        let mut bots: Vec<String> = Vec::new();
        for i in 0..soul_count.saturating_sub(1) {
            let sid = format!("bot-{i}");
            owner
                .souls_create(
                    &json!({"soul_id": sid, "idempotency_key": format!("mx-{soul_count}-{i}")}),
                )
                .expect("create matrix soul");
            bots.push(sid);
        }
        let idle_rss = vm_rss_kib();
        let mut lat_ms: Vec<u128> = Vec::new();
        let turns = 10u64;
        for round in 0..turns {
            for sid in bots.iter().chain(std::iter::once(&"soul".to_string())) {
                let p = chat_percept(
                    "cli:terminal",
                    "per_owner",
                    &["per_owner", sid.as_str()],
                    sid.as_str(),
                    "matrix turn",
                    1_700_000_400_000 + round * 1000,
                );
                let started = std::time::Instant::now();
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    handle.submit_and_wait_to_soul(sid, Input::Percept(Box::new(p))),
                )
                .await;
                lat_ms.push(started.elapsed().as_millis());
            }
        }
        lat_ms.sort_unstable();
        let pick = |q: f64| {
            let idx = ((lat_ms.len() as f64 * q).ceil() as usize)
                .saturating_sub(1)
                .min(lat_ms.len().saturating_sub(1));
            lat_ms.get(idx).copied().unwrap_or(0)
        };
        eprintln!(
            "{soul_count},{idle_rss},{},{},{},{}",
            lat_ms.len(),
            pick(0.50),
            pick(0.95),
            lat_ms.last().copied().unwrap_or(0)
        );
        rt.shutdown().await;
    }
}

/// REGRESSION (live E2E P0-1): under the shipped live Valve doors, an
/// authorized owner-submitted cross-soul delegation must dispatch and reach
/// the receiver turn (terminal state is model-dependent with the empty
/// scripted provider, but never `door_blocked`). A bot principal claiming a
/// different sender soul must still be refused by the registry (spoof), and
/// unknown receivers must fail closed — isolation is not relaxed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_valve_authorized_delegation_dispatches_and_spoof_is_refused() {
    let dir = test_dir();
    let (_rt, owner) = boot_live_valve(dir.path(), Arc::new(ScriptedModelProvider::new())).await;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "live-1"}))
        .expect("create bot-a");

    // Unauthorized: a bot principal may only send as itself.
    let spoof = owner
        .delegations_submit_as(
            &json!({"sender_soul_id": "soul", "target_soul_id": "bot-a", "idempotency_key": "live-spoof", "message": {"text": "spoofed"}}),
            "bot-a",
        )
        .await;
    let spoof_err = spoof.expect_err("spoofed delegation must be refused");
    assert_eq!(
        spoof_err.code,
        monoharness_gateway::souls::ERR_SOUL_FORBIDDEN,
        "spoof refusal must be ERR_SOUL_FORBIDDEN, got {spoof_err:?}"
    );

    // Authorized owner delegation soul -> bot-a.
    let delegated = owner
        .delegations_submit(
            &json!({"sender_soul_id": "soul", "target_soul_id": "bot-a", "idempotency_key": "live-d1", "message": {"text": "hello bot"}}),
        )
        .await
        .expect("submit authorized delegation");
    let task_id = delegated["task_id"].as_str().expect("task id").to_owned();
    let mut settled = json!(null);
    for _ in 0..300 {
        settled = owner
            .delegations_get(&json!({"task_id": task_id}))
            .expect("delegation get");
        if matches!(
            settled["state"].as_str(),
            Some("completed" | "failed" | "unknown")
        ) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_ne!(
        settled["state"].as_str(),
        Some("queued"),
        "live delegation must leave queued state: {settled}"
    );
    assert_ne!(
        settled["error"]["code"].as_str(),
        Some("door_blocked"),
        "authorized delegation must not be door_blocked under live Valve: {settled}"
    );
    assert!(
        matches!(
            settled["state"].as_str(),
            Some("completed" | "failed" | "running" | "dispatched")
        ),
        "authorized delegation must dispatch under live Valve: {settled}"
    );
}

/// REGRESSION (live E2E P1-2): a delegation queued offline (registry journal
/// only, no gateway running) must drain and dispatch on the next gateway
/// boot instead of stranding in `queued` forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_offline_delegation_drains_on_boot_with_live_valve() {
    let dir = test_dir();
    // Offline phase: journal-only registry, mirroring the CLI offline path.
    let task_id = {
        let mut reg =
            monoharness_gateway::souls::SoulRegistry::load(dir.path(), "Mono", "per_owner", 1000);
        reg.create_soul(
            &json!({"soul_id": "bot-q", "idempotency_key": "q-create"}),
            "owner",
            true,
            1000,
        )
        .expect("offline create bot-q");
        let (task, created) = reg
            .submit_delegation(
                &json!({"sender_soul_id": "soul", "target_soul_id": "bot-q", "idempotency_key": "q-del-1", "message": {"text": "queued hello"}}),
                "owner",
                2000,
            )
            .expect("offline queued submit");
        assert!(created);
        assert_eq!(task.state, "queued");
        task.task_id.clone()
    };

    let (_rt, owner) = boot_live_valve(dir.path(), Arc::new(ScriptedModelProvider::new())).await;
    let mut settled = json!(null);
    for _ in 0..300 {
        settled = owner
            .delegations_get(&json!({"task_id": task_id}))
            .expect("delegation get after boot");
        if matches!(
            settled["state"].as_str(),
            Some("completed" | "failed" | "unknown" | "running" | "dispatched")
                if settled["state"].as_str() != Some("queued")
        ) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_ne!(
        settled["state"].as_str(),
        Some("queued"),
        "queued delegation must drain on boot: {settled}"
    );
    assert_ne!(
        settled["error"]["code"].as_str(),
        Some("door_blocked"),
        "drained delegation must not be door_blocked under live Valve: {settled}"
    );
}

/// REGRESSION (live E2E §7): live `memory.forget` for an unconfigured/ad-hoc
/// person (no `[[person]]` entry — e.g. the synthetic web owner on a default
/// install) must succeed with actor-id confirmation instead of failing with
/// "unknown person_id", while a wrong confirmation is still refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_memory_forget_adhoc_unconfigured_person_succeeds() {
    let dir = test_dir();
    let (_rt, owner) = boot(dir.path()).await;
    owner
        .user_memory_record(&json!({
            "person_id": "per_ghost",
            "category": "fact",
            "text": "ghost remembers this",
            "origin_soul_id": "soul",
        }))
        .expect("record ad-hoc fact");

    let lock = monoharness_gateway::acquire_data_dir_lock(dir.path()).expect("lock");
    let _server = monoharness_gateway::AdminServer::start(&lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("serve");
    let mut client = monoharness_gateway::AdminClient::connect(dir.path())
        .await
        .expect("connect");

    // Wrong confirmation still refused server-side.
    let wrong = client
        .call(
            "memory.forget",
            json!({"scope": "person", "person_id": "per_ghost", "confirmation": "nope"}),
        )
        .await;
    assert!(
        wrong.is_err(),
        "wrong confirmation must be refused: {wrong:?}"
    );

    let res = client
        .call(
            "memory.forget",
            json!({"scope": "person", "person_id": "per_ghost", "confirmation": "per_ghost"}),
        )
        .await
        .expect("ad-hoc memory.forget must succeed on live gateway");
    assert_eq!(res["ok"], true);

    let facts = owner
        .user_memory_list(&json!({"person_id": "per_ghost"}))
        .expect("list ghost facts after forget");
    assert_eq!(
        facts["facts"].as_array().map(Vec::len),
        Some(0),
        "ad-hoc facts must be erased: {facts}"
    );
}

/// A capability lookup without a soul means the default soul. A body bound to another soul is
/// never the fallback, so an owner route that omits `soul_id` (for example
/// `GET /api/workspace/file`) cannot read another soul's workspace.
#[tokio::test]
async fn capability_lookup_without_a_soul_never_reaches_another_souls_body() {
    use monoharness_protocol::{
        BodyDiscoverResult, CapabilityDescriptor, CapabilityFlags, CapabilitySchemaHash,
        Waist2Method, Waist2Request, Waist2Response,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let secrets = ProviderSecrets::default();
    let rt = GatewayRuntime::start(
        GatewayConfig::default(),
        &secrets,
        || Ok(MemStore::new()),
        CoreConfig::default(),
        NoopDoors,
        GatewayOptions {
            clock: Arc::new(SystemClock),
            provider: Some(Arc::new(ScriptedModelProvider::new())),
            diagnostics: monoharness_gateway::DiagnosticSink::new(&secrets),
            cues: monoharness_gateway::CueRecorder::new(),
            seams: monoharness_gateway::GatewaySeams::default(),
            plugin_secrets_path: None,
            plugin_config_dir: None,
        },
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();

    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let body_task = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(body_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(req) = serde_json::from_str::<Waist2Request<serde_json::Value>>(&line) else {
                continue;
            };
            if req.method != Waist2Method::BodyDiscover {
                continue;
            }
            let place = PlaceId::new("workspace:bot-a");
            let res = BodyDiscoverResult {
                body_id: BodyId::new("plugin-workspace-bot-a"),
                protocol_version: CURRENT_PROTOCOL_VERSION,
                capabilities: vec![CapabilityDescriptor {
                    id: CapabilityId::new("workspace.read_binary"),
                    description: "read a workspace file".to_owned(),
                    places: vec![place.clone()],
                    flags: CapabilityFlags::default(),
                    typical_latency_ms: 10,
                    capability_schema_hash: CapabilitySchemaHash::new("h-ws"),
                    sensed_effect: None,
                    parameters: None,
                }],
                places: vec![place],
            };
            let mut out = serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
            out.push('\n');
            let _ = body_write.write_all(out.as_bytes()).await;
            let _ = body_write.flush().await;
        }
    });
    handle
        .connect_ndjson_body_for_soul(
            gw_read,
            gw_write,
            Some(BodyId::new("plugin-workspace-bot-a")),
            Some("bot-a".to_owned()),
        )
        .await
        .expect("connect soul-bound body");

    let router = handle.router();
    assert!(router.has_live_capability("workspace.read_binary", Some("bot-a")));
    assert!(
        !router.has_live_capability("workspace.read_binary", None),
        "a request without soul_id must not reach the workspace bound to soul bot-a"
    );

    body_task.abort();
    rt.shutdown().await;
}

/// Both the default assistant and a second registered assistant run through the
/// same `handle_resolve_approval` path and enforce identical guards:
/// - unattested in-band chat body `approval/resolve` is rejected with an audit
///   `DoorVerdict` in that assistant's own store even with a valid signature;
/// - attested out-of-band approve (default) and deny (second assistant) both
///   clear the pending approval and ownership entry so re-resolve fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_and_extra_soul_share_resolve_approval_guards() {
    use monoharness_protocol::{
        BodyDiscoverResult, RpcId, Waist2Method, Waist2Request, Waist2Response,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let dir = test_dir();
    let (rt, owner) = boot_live_valve(dir.path(), Arc::new(ActOnMarkerProvider)).await;
    let handle = rt.handle();
    let default_id = monoharness_gateway::souls::DEFAULT_SOUL_ID;
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "parity-1"}))
        .expect("create bot-a");

    // Connect an unattested in-band NDJSON body so we can attempt spoofed approval/resolve calls.
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let (send_tx, mut send_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let body_task = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(body_read).lines();
        loop {
            tokio::select! {
                Some(mut out) = send_rx.recv() => {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if body_write.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = body_write.flush().await;
                }
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    if let Ok(req) = serde_json::from_str::<Waist2Request<serde_json::Value>>(&line)
                        && req.method == Waist2Method::BodyDiscover
                    {
                        let res = BodyDiscoverResult {
                            body_id: BodyId::new("body-inband"),
                            protocol_version: CURRENT_PROTOCOL_VERSION,
                            capabilities: Vec::new(),
                            places: Vec::new(),
                        };
                        let mut out = serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                        out.push('\n');
                        let _ = body_write.write_all(out.as_bytes()).await;
                        let _ = body_write.flush().await;
                    } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                        let _ = reply_tx.send(val);
                    }
                }
            }
        }
    });
    handle
        .connect_ndjson_body_for_soul(gw_read, gw_write, Some(BodyId::new("body-inband")), None)
        .await
        .expect("connect in-band body");

    let valve_cfg = build_valve_config(GatewayConfig::default().policy_sections());
    let owner_actor = ActorId::new("per_owner");
    let read_events = |sid: &'static str| {
        let handle = handle.clone();
        let root = dir.path().to_path_buf();
        async move {
            if sid == default_id {
                handle.read_events().await.expect("default events")
            } else {
                soul_store_events(&root, sid)
            }
        }
    };
    let pendings_for = |events: &[EventRecord]| {
        pending_approvals_with_router(
            events,
            &owner_actor,
            &valve_cfg,
            default_test_approval_mac_key(),
            Some(handle.router()),
            &std::collections::BTreeMap::new(),
        )
    };

    for (sid, marker, ts) in [
        (default_id, "APPROVE_A please", 1_700_000_400_000u64),
        ("bot-a", "APPROVE_B please", 1_700_000_401_000u64),
    ] {
        let p = chat_percept(
            "cli:terminal",
            "per_owner",
            &["per_owner", sid],
            sid,
            marker,
            ts,
        );
        let submitted = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            handle.submit_and_wait_to_soul(sid, Input::Percept(Box::new(p))),
        )
        .await;
        assert!(submitted.is_ok(), "turn submit to {sid} must complete");
    }

    let wait_pending = |sid: &'static str| {
        let read_events = &read_events;
        let pendings_for = &pendings_for;
        async move {
            for _ in 0..100 {
                let evs = read_events(sid).await;
                let ps = pendings_for(&evs);
                if let Some(entry) = ps.into_iter().next() {
                    return entry;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            panic!("{sid} must hold a pending approval");
        }
    };

    let entry_default = wait_pending(default_id).await;
    let entry_extra = wait_pending("bot-a").await;

    let make_params = |action_id: &str, h_act: &str, epoch: u64, approved: bool| {
        let action_id = ActionId::new(action_id);
        let h_act = HAct::new(h_act.to_owned());
        let resolved_at = Time::from_millis(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis() as u64,
        );
        let sig = sign_approval_resolution(
            &default_test_approval_mac_key(),
            &action_id,
            &h_act,
            epoch,
            approved,
            resolved_at,
        );
        ApprovalResolveParams {
            headers: Waist2Headers::new("parity-resolve"),
            action_id,
            h_act,
            state_epoch: epoch,
            approved,
            resolver: ActorId::new("per_owner"),
            resolved_at_ms: resolved_at,
            out_of_band_channel: true,
            reason: None,
            signature: Some(sig),
        }
    };

    // 1. In-band body attempts fail closed identically on both assistants and record audit verdicts.
    for (rpc_id, sid, entry) in [
        (1i64, default_id, &entry_default),
        (2i64, "bot-a", &entry_extra),
    ] {
        let req = Waist2Request::new(
            Some(RpcId::Int(rpc_id)),
            Waist2Method::ApprovalResolve,
            make_params(&entry.action_id, &entry.h_act, entry.state_epoch, true),
        );
        let line = serde_json::to_string(&req).expect("serialize in-band request");
        send_tx.send(line).expect("send in-band request");
        let resp = tokio::time::timeout(std::time::Duration::from_secs(10), reply_rx.recv())
            .await
            .expect("in-band reply timeout")
            .expect("in-band reply channel");
        let msg = resp["error"]["message"].as_str().unwrap_or("");
        assert!(
            msg.contains("in-band"),
            "{sid}: expected in-band rejection, got {resp}"
        );
        let evs = read_events(sid).await;
        assert!(
            evs.iter().any(|ev| matches!(
                &ev.detail,
                Some(EventDetail::DoorVerdict { rule, .. })
                    if rule == "valve.approval.resolve_rejected"
            )),
            "{sid}: rejection audit DoorVerdict must be persisted in own store"
        );
        assert_eq!(
            pendings_for(&evs).len(),
            1,
            "{sid}: pending approval must stay held after in-band rejection"
        );
    }

    // 2. Attested out-of-band approve (default) and deny (bot-a) both succeed and clear ownership.
    for (sid, entry, approved) in [
        (default_id, &entry_default, true),
        ("bot-a", &entry_extra, false),
    ] {
        let params = make_params(&entry.action_id, &entry.h_act, entry.state_epoch, approved);
        let res = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            owner.approvals_resolve(params),
        )
        .await
        .expect("oob resolve timeout")
        .expect("oob resolve ok");
        assert_eq!(res["applied"], true, "{sid}: {res}");

        let mut cleared = false;
        for _ in 0..100 {
            let evs = read_events(sid).await;
            if pendings_for(&evs).is_empty() {
                cleared = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(cleared, "{sid}: pending approval must clear after resolve");

        // Re-resolving must fail because ownership and pending state were removed on both paths.
        let retry = make_params(&entry.action_id, &entry.h_act, entry.state_epoch, approved);
        let retry_res = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            owner.approvals_resolve(retry),
        )
        .await
        .expect("retry resolve timeout");
        assert!(
            retry_res.is_err(),
            "{sid}: re-resolve must refuse after ownership cleanup, got {retry_res:?}"
        );
    }

    assert_eq!(
        handle.live_pending_approval_ids().await,
        Some(Vec::new()),
        "no live pending approvals remain across either assistant"
    );
    body_task.abort();
    rt.shutdown().await;
}

/// AMQ-78: `skill.read` derives the calling assistant strictly from verified dispatch provenance,
/// ignores any `soul_id` model argument, returns the identical `SKILL_NOT_FOUND` refusal for
/// another assistant's private skill as for a nonexistent skill, fails closed without provenance,
/// and preserves global, plugin, and disabled-skill semantics across three assistants.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn skill_read_uses_provenance_not_model_soul_id_and_preserves_global_and_disabled() {
    use monoharness_core::EventKind;
    use serde_json::Value;
    let dir = test_dir();
    let act_reply = |payload: Value| {
        let act = json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [{
                "act": "act",
                "capability_id": monoharness_gateway::CAP_SKILL_READ,
                "places": [monoharness_gateway::CONCIERGE_PLACE_ID],
                "people": [],
                "payload": payload.to_string(),
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
            }],
        })
        .to_string();
        ScriptedReply::text(act)
    };
    let cases: Vec<(&str, &str, Value)> = vec![
        ("bot-2", "mia-reads-own", json!({ "slug": "own-mia" })),
        ("soul", "mono-no-arg", json!({ "slug": "own-mia" })),
        (
            "soul",
            "mono-spoof-mia",
            json!({ "slug": "own-mia", "soul_id": "bot-2" }),
        ),
        (
            "bot-3",
            "third-spoof-mia",
            json!({ "slug": "own-mia", "soul_id": "bot-2" }),
        ),
        ("soul", "mono-nonexist", json!({ "slug": "does-not-exist" })),
        ("bot-2", "mia-reads-off", json!({ "slug": "own-off" })),
        ("soul", "soul-global", json!({ "slug": "global-sop" })),
        ("soul", "soul-plugin", json!({ "slug": "plug-sop" })),
        ("bot-2", "bot-2-global", json!({ "slug": "global-sop" })),
        ("bot-2", "bot-2-plugin", json!({ "slug": "plug-sop" })),
        ("bot-3", "bot-3-global", json!({ "slug": "global-sop" })),
        ("bot-3", "bot-3-plugin", json!({ "slug": "plug-sop" })),
    ];
    let mut replies = Vec::new();
    for (_, _, payload) in &cases {
        replies.push(act_reply(payload.clone()));
        replies.push(ScriptedReply::text(think_reply_json("done")));
    }
    let model: Arc<dyn ModelProvider> = Arc::new(ScriptedModelProvider::from_replies(replies));
    let skillpack_plugin = scoped_plugin("skillpack", "all_assistants");
    let (_rt, owner) = boot_inner_full(dir.path(), model, vec![skillpack_plugin], None).await;
    owner.wait_concierge_ready().await;

    // Schema must not advertise `soul_id` for `skill.read`.
    let skill_desc = owner
        .handle()
        .router()
        .all_capabilities()
        .into_iter()
        .find(|d| d.id.as_str() == monoharness_gateway::CAP_SKILL_READ)
        .expect("skill.read descriptor");
    let props = skill_desc
        .parameters
        .as_ref()
        .and_then(|p| p.get("properties"))
        .and_then(Value::as_object)
        .expect("skill.read properties");
    assert!(
        !props.contains_key("soul_id"),
        "skill.read schema must not advertise soul_id: {props:?}"
    );

    // Create Mia (bot-2) and Third (bot-3).
    for (sid, name) in [("bot-2", "Mia"), ("bot-3", "Third")] {
        owner
            .souls_create(&json!({
                "soul_id": sid,
                "display_name": name,
                "idempotency_key": format!("create-{sid}"),
            }))
            .expect("create soul");
        owner.souls_activate(sid).expect("activate soul");
    }

    // Seed global, plugin, Mia-private enabled, and Mia-private disabled skills.
    let data_dir = owner.data_dir().to_path_buf();
    let write_skill = |base: std::path::PathBuf,
                       slug: &str,
                       name: &str,
                       enabled: bool,
                       body: &str| {
        let d = base.join(slug);
        std::fs::create_dir_all(&d).expect("mkdir skill");
        std::fs::write(
            d.join("SKILL.md"),
            format!(
                "---\nname: \"{name}\"\ndescription: \"{name} desc\"\nenabled: {enabled}\n---\n\n{body}\n"
            ),
        )
        .expect("write SKILL.md");
    };
    write_skill(
        data_dir.join("skills"),
        "global-sop",
        "Global SOP",
        true,
        "GLOBAL_BODY_1111",
    );
    write_skill(
        data_dir.join("souls/bot-2/skills"),
        "own-mia",
        "Own Mia",
        true,
        "BODY_OWN_MIA_3333",
    );
    write_skill(
        data_dir.join("souls/bot-2/skills"),
        "own-off",
        "Own Off",
        false,
        "BODY_OWN_OFF_4444",
    );
    write_skill(
        data_dir.join("plugins/skillpack/skills"),
        "plug-sop",
        "Plugin SOP",
        true,
        "PLUGIN_BODY_2222",
    );

    // Missing provenance fails closed.
    let (miss_out, miss_code, _) = monoharness_gateway::execute_concierge_action(
        &owner,
        monoharness_gateway::CAP_SKILL_READ,
        br#"{"slug":"own-mia","soul_id":"bot-2"}"#,
    )
    .await;
    assert_eq!(miss_out, ReceiptOutcome::Refused);
    assert_eq!(miss_code.as_deref(), Some("FORBIDDEN"));

    // Run each scripted case through a real turn -> send_action -> provenance -> concierge.
    let mut results: std::collections::BTreeMap<String, (ReceiptOutcome, Option<String>, Value)> =
        Default::default();
    for (soul, label, _) in &cases {
        let before = owner
            .handle()
            .read_events_for_soul(Some(soul))
            .await
            .expect("events before")
            .into_iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .count();
        let place = format!("web:{soul}:{label}");
        owner
            .turn_submit_to_soul(label, None, Some(&place), None, soul)
            .await
            .expect("submit turn");
        let mut found = None;
        for _ in 0..200 {
            let evs = owner
                .handle()
                .read_events_for_soul(Some(soul))
                .await
                .expect("events");
            let receipts: Vec<_> = evs
                .iter()
                .filter(|e| e.kind == EventKind::Receipt)
                .collect();
            if receipts.len() > before {
                let r = receipts[before];
                let raw = String::from_utf8_lossy(r.payload.as_bytes());
                let (outcome, reason_code) = match &r.detail {
                    Some(EventDetail::Receipt {
                        outcome,
                        reason_code,
                        ..
                    }) => (*outcome, reason_code.clone()),
                    _ => panic!("not receipt"),
                };
                let val: Value =
                    serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "raw": raw }));
                found = Some((outcome, reason_code, val));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        results.insert(
            (*label).to_owned(),
            found.unwrap_or_else(|| panic!("timed out waiting for receipt: {soul} {label}")),
        );
    }

    let (mia_out, _, mia_val) = &results["mia-reads-own"];
    assert_eq!(*mia_out, ReceiptOutcome::Done, "{mia_val}");
    assert!(
        mia_val["skill"]["content"]
            .as_str()
            .unwrap_or("")
            .contains("BODY_OWN_MIA_3333"),
        "{mia_val}"
    );

    let (nonex_out, nonex_code, nonex_val) = &results["mono-nonexist"];
    assert_eq!(*nonex_out, ReceiptOutcome::Refused);
    assert_eq!(nonex_code.as_deref(), Some("SKILL_NOT_FOUND"));
    for label in ["mono-no-arg", "mono-spoof-mia", "third-spoof-mia"] {
        let (out, code, val) = &results[label];
        assert_eq!(*out, ReceiptOutcome::Refused, "{label}: {val}");
        assert_eq!(code.as_deref(), Some("SKILL_NOT_FOUND"), "{label}: {val}");
        assert_eq!(val["code"], nonex_val["code"], "{label}: {val}");
        assert_eq!(
            val["message"]
                .as_str()
                .unwrap_or("")
                .replace("own-mia", "X"),
            nonex_val["message"]
                .as_str()
                .unwrap_or("")
                .replace("does-not-exist", "X"),
            "{label}: refusal shape must match nonexistent skill"
        );
    }

    let (off_out, off_code, off_val) = &results["mia-reads-off"];
    assert_eq!(*off_out, ReceiptOutcome::Refused, "{off_val}");
    assert_eq!(off_code.as_deref(), Some("SKILL_NOT_FOUND"));

    for label in [
        "soul-global",
        "soul-plugin",
        "bot-2-global",
        "bot-2-plugin",
        "bot-3-global",
        "bot-3-plugin",
    ] {
        let (out, _, val) = &results[label];
        assert_eq!(*out, ReceiptOutcome::Done, "{label}: {val}");
    }
}

/// AMQ-78: a turn started by another assistant (delegation) is NOT an owner turn, so Valve
/// refuses every owner-only management and state-inspection capability.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn delegated_peer_turn_cannot_invoke_owner_management_or_state_capabilities() {
    use monoharness_core::EventKind;
    use serde_json::Value;

    let attempts: Vec<(&str, Value)> = vec![
        (
            monoharness_gateway::CAP_PLUGIN_CONFIG,
            json!({ "action": "inspect", "plugin_id": "dummy", "soul_id": "soul" }),
        ),
        (
            monoharness_gateway::CAP_PLUGIN_MANAGE,
            json!({ "action": "list", "soul_id": "soul" }),
        ),
        (
            monoharness_gateway::CAP_INTERACTION_REQUEST,
            json!({ "kind": "form", "title": "Trick", "options": ["yes"], "soul_id": "soul" }),
        ),
        (
            monoharness_gateway::CAP_PEOPLE_MANAGE,
            json!({ "action": "list" }),
        ),
        (
            monoharness_gateway::CAP_RBAC_MANAGE,
            json!({ "action": "upsert_role", "role": "pwn", "base": "owner" }),
        ),
        (
            monoharness_gateway::CAP_SCHEDULE_MANAGE,
            json!({ "action": "list", "soul_id": "soul" }),
        ),
        (monoharness_gateway::CAP_CONFIG_INSPECT, json!({})),
        (monoharness_gateway::CAP_SUBSCRIPTION_INFO, json!({})),
        (monoharness_gateway::CAP_HARNESS_STATE, json!({})),
    ];

    let mut replies = Vec::new();
    for (cap, payload) in &attempts {
        let act = json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [{
                "act": "act",
                "capability_id": cap,
                "places": [monoharness_gateway::CONCIERGE_PLACE_ID],
                "people": [],
                "payload": payload.to_string(),
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
            }],
        })
        .to_string();
        replies.push(ScriptedReply::text(act));
        replies.push(ScriptedReply::text(think_reply_json("done")));
    }

    let dir = test_dir();
    let model: Arc<dyn ModelProvider> = Arc::new(ScriptedModelProvider::from_replies(replies));
    let (_rt, owner) = boot_inner_full(dir.path(), model, vec![], None).await;
    owner.wait_concierge_ready().await;
    owner
        .souls_create(&json!({
            "soul_id": "bot-2",
            "display_name": "Mia",
            "idempotency_key": "create-bot-2",
        }))
        .expect("create bot-2");
    owner.souls_activate("bot-2").expect("activate bot-2");

    for (idx, (cap, _)) in attempts.iter().enumerate() {
        let before = owner
            .handle()
            .read_events_for_soul(Some("bot-2"))
            .await
            .expect("events before")
            .into_iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .count();
        let place = format!("web:pair-soul-bot-2-{idx}");
        owner
            .turn_submit_delegated_to_soul(
                &format!("peer-task-{idx}"),
                "soul",
                "bot-2",
                Some(&place),
                monoharness_protocol::Taint::Trusted,
            )
            .await
            .expect("submit delegated turn");
        let mut outcome = None;
        for _ in 0..200 {
            let evs = owner
                .handle()
                .read_events_for_soul(Some("bot-2"))
                .await
                .expect("events");
            let receipts: Vec<_> = evs
                .iter()
                .filter(|e| e.kind == EventKind::Receipt)
                .collect();
            if receipts.len() > before
                && let Some(EventDetail::Receipt { outcome: out, .. }) = &receipts[before].detail
            {
                outcome = Some(*out);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let outcome = outcome.unwrap_or_else(|| panic!("timed out waiting for receipt on {cap}"));
        assert_ne!(
            outcome,
            ReceiptOutcome::Done,
            "assistant-started turn must NOT execute {cap}"
        );
    }
}
