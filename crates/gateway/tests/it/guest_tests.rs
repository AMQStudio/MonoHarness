//! Guest access end to end: an unregistered adapter sender is admitted as a guest, RBAC decides
//! whether the agent wakes, gateway slash commands answer without the model, and guests are
//! recognised again after a restart because they are rebuilt from the event log.

use crate::fixtures::{mock_config, runtime_options, start_runtime};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use monoharness_core::{Doors as _, EventDetail, EventKind};
use monoharness_gateway::{
    AdminClient, AdminServer, BodyTransportConfig, CapabilityCache, CueRecorder, DiagnosticSink,
    DoorController as _, EmbedBackendKind, GatewayConfig, GatewayHandle, GatewayOptions,
    GatewayOwner, GatewayRuntime, GatewaySeams, OwnerMode, OwnerParams, PluginConfig,
    PluginEnvContext, PluginKind, PluginSupervisor, PreQueueService, RestartPolicy, RunLog,
    SystemClock, ValveDoorController, VirtualClock, acquire_data_dir_lock,
    build_embedder_from_config, load_config_file,
};
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActorId, Audience, BodyDiscoverParams,
    BodyDiscoverResult, BodyId, BodyShutdownResult, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, CapabilitySchemaHash, OpaquePayload, Percept, PlaceId, Receipt,
    ReceiptOutcome, TerminationReason, Time, Waist2Method, Waist2Request, Waist2Response,
};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider};
use monoharness_valve::{
    PERMISSION_AGENT_CONVERSE, RbacConfig, RoleDefinition, RoleTier, Valve, ValveConfig,
    ValveSnapshot,
};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
use tokio::sync::Notify;

use crate::gateway_tests::{MockBodyBehavior, mpsc_tx_handle, spawn_ndjson_mock_body};

const SENDER: &str = "wa:user:6280000000960@s.whatsapp.net";
const PLACE: &str = "wa:dm:6280000000960@s.whatsapp.net";

pub(crate) fn guest_rbac(guest_allow: &[&str]) -> RbacConfig {
    let mut cfg = RbacConfig {
        fallback_role: Some("guest".to_owned()),
        ..RbacConfig::default()
    };
    cfg.roles.insert(
        "guest".to_owned(),
        RoleDefinition {
            name: "guest".to_owned(),
            base: RoleTier::Guest,
            allow: guest_allow.iter().map(|s| (*s).to_owned()).collect(),
            deny: Vec::new(),
            approval: None,
            label: None,
            context: None,
        },
    );
    cfg
}

async fn controller(rbac: &RbacConfig) -> ValveDoorController {
    let rbac = rbac.clone();
    tokio::task::spawn_blocking(move || build_controller(&rbac))
        .await
        .expect("valve task")
}

fn build_controller(rbac: &RbacConfig) -> ValveDoorController {
    let mut snap = ValveSnapshot::new(monoharness_core::LogSeq::ZERO, Time::from_millis(1_000_000));
    snap.owner_actor_id = Some(ActorId::new("per_owner"));
    snap.known_actors.insert(ActorId::new("per_owner"));
    snap.known_actors.insert(ActorId::new("soul"));
    let cfg = ValveConfig {
        answer_everyone: true,
        rbac: Some(rbac.clone()),
        ..ValveConfig::default()
    };
    ValveDoorController::new(Valve::with_default_policies(cfg, snap).expect("valve"))
}

fn percept(text: &str) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new(SENDER),
        PlaceId::new(PLACE),
        Audience::new([ActorId::new(SENDER), ActorId::new("soul")]),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.addressees = vec![ActorId::new("soul")];
    p
}

async fn start(rbac: &RbacConfig) -> (GatewayRuntime, GatewayHandle) {
    let mut cfg = mock_config("mock");

    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg,
        &secrets,
        controller(rbac).await,
        runtime_options(
            &secrets,
            clock,
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();
    (rt, handle)
}

async fn wait_for<F: Fn(&[monoharness_core::EventRecord]) -> bool>(handle: &GatewayHandle, f: F) {
    for _ in 0..400 {
        let events = handle.read_events().await.expect("events");
        if f(&events) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not reached within 10 s");
}

fn reply_texts(executed: &[monoharness_protocol::ActionExecuteParams]) -> Vec<String> {
    executed
        .iter()
        .map(|e| {
            serde_json::from_slice::<serde_json::Value>(e.payload.as_bytes())
                .ok()
                .and_then(|v| v.get("text").and_then(|t| t.as_str().map(str::to_owned)))
                .unwrap_or_default()
        })
        .collect()
}

#[tokio::test]
async fn guest_commands_are_answered_without_the_model_and_halo_is_refused() {
    let mut rbac = guest_rbac(&[]);
    // The owner keeps the assistant to registered people.
    rbac.permission_bases.insert(
        "agent.converse".to_owned(),
        Some(monoharness_valve::RoleTier::Member),
    );
    let (rt, handle) = start(&rbac).await;
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;

    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("/whoami"));
    mpsc_tx_handle::BodyControl::send_percept(&tx, 2, percept("/help"));
    mpsc_tx_handle::BodyControl::send_percept(&tx, 3, percept("halo"));

    // `halo` is refused for lack of `agent.converse`, recorded in the event log.
    wait_for(&handle, |events| {
        events.iter().any(|e| {
            matches!(
                &e.detail,
                Some(EventDetail::DoorVerdict { verdict, .. }) if verdict == "refuse: agent_not_permitted"
            )
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let events = handle.read_events().await.expect("events");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, EventKind::ModelCall | EventKind::WakeStarted)),
        "no model call may happen for a guest without agent.converse"
    );
    // All three messages (including `/whoami` and `/help`) are kept as ordinary percepts because
    // the sender lacks `agent.converse`, with zero model calls and zero replies.
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::Percept)
            .count(),
        3
    );

    rt.shutdown().await;
    let executed = body_task.await.expect("body task");
    let texts = reply_texts(&executed);
    assert!(
        texts.is_empty(),
        "blocked guest must receive zero replies even for /whoami and /help: {texts:?}"
    );
}

#[tokio::test]
async fn guest_facts_are_rebuilt_from_events_after_a_restart() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE]);
    let (rt, handle) = start(&rbac).await;
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;
    let expected_guest =
        monoharness_gateway::derive_guest_actor_id(&BodyId::new("body-whatsapp"), SENDER);
    assert!(expected_guest.as_str().starts_with("guest_"));
    assert_eq!(expected_guest.as_str().len(), "guest_".len() + 16);
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("halo"));
    wait_for(&handle, |events| {
        events
            .iter()
            .any(|e| e.kind == EventKind::Percept && e.actor == expected_guest)
    })
    .await;
    let events = handle.read_events().await.expect("events");
    assert!(
        !events.iter().any(|e| e.actor.as_str() == SENDER),
        "raw WhatsApp phone number must never be persisted in events.actor"
    );
    assert_eq!(
        handle
            .seams()
            .identity
            .as_ref()
            .and_then(|id| id.lookup_guest_alias(&expected_guest)),
        Some((BodyId::new("body-whatsapp"), SENDER.to_owned())),
        "gateway local guest alias map must reverse-resolve guest_<hex16> for /people"
    );
    rt.shutdown().await;
    let _ = body_task.await;

    // A fresh controller (a restart) knows no guest until the log is replayed.
    let mut restarted = controller(&rbac).await;
    assert!(restarted.valve().snapshot().guest_actors.is_empty());
    restarted.replay_from_store_events(&events);
    assert!(
        restarted
            .valve()
            .snapshot()
            .guest_actors
            .contains(&expected_guest)
    );
    assert!(
        !restarted
            .valve()
            .snapshot()
            .guest_actors
            .contains(&ActorId::new(SENDER))
    );
    let mut p = percept("halo again");
    p.actor = expected_guest.clone();
    p.audience = Audience::new([expected_guest, ActorId::new("soul")]);
    assert_eq!(
        restarted.inbound(&mut p),
        monoharness_core::DoorDecision::Allow
    );
}

#[tokio::test]
async fn guest_with_agent_converse_wakes_the_agent_and_gets_a_reply() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE, "chat.speak"]);
    let mut cfg = mock_config("mock");

    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());
    let reply = serde_json::json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [
            {
                "act": "think", "thought": "greet the guest", "motivation": 4,
                "confidence_0_20": 18, "used_ids": [], "importance": 0.6,
                "basis": "observed", "value": null, "cost": null, "domain": null
            },
            {
                "act": "act", "capability_id": "chat.speak", "places": [PLACE],
                "people": [SENDER], "payload": [104, 105], "motivation": 4,
                "confidence_0_20": 18, "used_ids": [], "expected": null, "domain": null
            }
        ]
    })
    .to_string();
    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg,
        &secrets,
        controller(&rbac).await,
        runtime_options(
            &secrets,
            Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            Some(Arc::new(ScriptedModelProvider::from_replies([
                monoharness_reason::ScriptedReply::text(reply),
            ]))),
        ),
    )
    .await;
    let handle = rt.handle();
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("halo"));
    wait_for(&handle, |events| {
        events.iter().any(|e| {
            matches!(
                &e.detail,
                Some(EventDetail::Receipt { capability_id, outcome: monoharness_protocol::ReceiptOutcome::Done, .. })
                    if capability_id.as_str() == "chat.speak"
            )
        })
    })
    .await;
    rt.shutdown().await;
    let executed = body_task.await.expect("body task");
    assert_eq!(executed.len(), 1);
    assert_eq!(executed[0].capability_id.as_str(), "chat.speak");
}

fn make_cap(
    id: &str,
    description: &str,
    places: &[&str],
    communicative: bool,
    identity_changing: bool,
    irreversible: bool,
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: description.to_owned(),
        places: places.iter().map(|p| PlaceId::new(*p)).collect(),
        flags: CapabilityFlags {
            communicative,
            identity_changing,
            irreversible,
            pin_static_core: id == "chat.speak",
            gateway_internal: id == "approval.prompt",
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 10,
        capability_schema_hash: CapabilitySchemaHash::new(format!("hash:{id}")),
        sensed_effect: None,
        parameters: None,
    }
}

pub(crate) fn spawn_mock_body_with_caps(
    handle: &GatewayHandle,
    body_id: &str,
    places: &[&str],
    caps: Vec<CapabilityDescriptor>,
) -> (
    tokio::task::JoinHandle<Vec<ActionExecuteParams>>,
    mpsc_tx_handle::BodyControl,
    Arc<Notify>,
) {
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let bid = BodyId::new(body_id);
    let pids: Vec<PlaceId> = places.iter().map(|p| PlaceId::new(*p)).collect();
    let executed_notify = Arc::new(Notify::new());
    let notify_clone = Arc::clone(&executed_notify);

    let body_task = tokio::spawn(async move {
        let mut reader = TokioBufReader::new(body_read);
        let mut line = String::new();
        let mut executed = Vec::new();
        loop {
            line.clear();
            tokio::select! {
                biased;
                maybe_outbound = cmd_rx.recv() => {
                    if let Some(json_line) = maybe_outbound {
                        let _ = body_write.write_all(json_line.as_bytes()).await;
                        let _ = body_write.write_all(b"\n").await;
                        let _ = body_write.flush().await;
                    }
                }
                read_res = reader.read_line(&mut line) => {
                    let Ok(n) = read_res else { break; };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let raw_val: serde_json::Value =
                        serde_json::from_str(trimmed).expect("valid json line");
                    if raw_val.get("method").is_none() {
                        continue;
                    }
                    let req: Waist2Request<serde_json::Value> =
                        serde_json::from_value(raw_val).expect("valid waist2 req");
                    match req.method {
                        Waist2Method::BodyDiscover => {
                            let _params: BodyDiscoverParams =
                                serde_json::from_value(req.params).expect("discover params");
                            let res = BodyDiscoverResult {
                                body_id: bid.clone(),
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                capabilities: caps.clone(),
                                places: pids.clone(),
                            };
                            let resp =
                                serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                            let _ = body_write.write_all(resp.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                        }
                        Waist2Method::ActionExecute => {
                            let params: ActionExecuteParams =
                                serde_json::from_value(req.params).expect("exec params");
                            executed.push(params.clone());
                            let receipt = Receipt {
                                action_id: params.action_id.clone(),
                                capability_id: params.capability_id.clone(),
                                outcome: ReceiptOutcome::Done,
                                reason_code: None,
                                detail: Some("completed".to_owned()),
                                termination_reason: Some(TerminationReason::Normal),
                                progress: Some(1.0),
                                delivered_units: Some(1),
                                h_act: params.h_act.clone(),
                                timestamp_ms: Time::from_millis(1_000_050),
                            };
                            let res = ActionExecuteResult {
                                accepted: true,
                                receipt: Some(receipt),
                            };
                            let resp =
                                serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                            let _ = body_write.write_all(resp.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                            notify_clone.notify_one();
                        }
                        Waist2Method::BodyShutdown => {
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                BodyShutdownResult { accepted: true },
                            ))
                            .unwrap();
                            let _ = body_write.write_all(resp.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }
        executed
    });

    let h = handle.clone();
    let expected_bid = BodyId::new(body_id);
    let ctrl = mpsc_tx_handle::BodyControl {
        cmd_tx,
        connect_fut: tokio::spawn(async move {
            h.connect_ndjson_body(gw_read, gw_write, Some(expected_bid))
                .await
                .expect("connect ndjson body")
        }),
    };
    (body_task, ctrl, executed_notify)
}

#[tokio::test]
async fn guest_dm_with_28_capabilities_and_no_embed_model_wakes_and_delivers_reply() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE, "chat.speak"]);
    let mut cfg = mock_config("mock");

    cfg.embed.backend = EmbedBackendKind::Hash;
    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());

    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let diagnostics = DiagnosticSink::new(&secrets);
    let embedder = build_embedder_from_config(&cfg.embed, &secrets).expect("hash embedder");
    let pre_queue = Arc::new(PreQueueService::new(
        embedder,
        None,
        diagnostics.clone(),
        clock.clone(),
        2_000,
    ));

    let reply = serde_json::json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "acts": [
            {
                "act": "think", "thought": "reply to guest DM", "motivation": 4,
                "confidence_0_20": 18, "used_ids": [], "importance": 0.6,
                "basis": "observed", "value": null, "cost": null, "domain": null
            },
            {
                "act": "act", "capability_id": "chat.speak", "places": [PLACE],
                "people": [SENDER], "payload": [111, 107], "motivation": 4,
                "confidence_0_20": 18, "used_ids": [], "expected": null, "domain": null
            }
        ]
    })
    .to_string();

    let rt = start_runtime(
        cfg,
        &secrets,
        controller(&rbac).await,
        GatewayOptions {
            diagnostics,
            seams: GatewaySeams {
                pre_queue_service: Some(pre_queue),
                ..Default::default()
            },
            ..runtime_options(
                &secrets,
                clock,
                Some(Arc::new(ScriptedModelProvider::from_replies([
                    monoharness_reason::ScriptedReply::text(reply),
                ]))),
            )
        },
    )
    .await;
    let handle = rt.handle();

    let mut caps = vec![make_cap(
        "chat.speak",
        "Send chat messages",
        &[PLACE],
        true,
        false,
        false,
    )];
    for i in 0..27 {
        caps.push(make_cap(
            &format!("mcp.tools.op_{i:02}"),
            &format!("Extra tool operation {i}"),
            &[PLACE],
            false,
            false,
            false,
        ));
    }
    assert_eq!(caps.len(), 28);

    let (body_task, ctrl, _) = spawn_mock_body_with_caps(&handle, "body-whatsapp", &[PLACE], caps);
    let tx = ctrl.wait_connected().await;

    let dm = percept("testtt");
    assert_eq!(dm.addressees, vec![ActorId::new("soul")]);
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, dm);

    wait_for(&handle, |events| {
        events.iter().any(|e| {
            matches!(
                &e.detail,
                Some(EventDetail::Receipt { capability_id, outcome: ReceiptOutcome::Done, .. })
                    if capability_id.as_str() == "chat.speak"
            )
        })
    })
    .await;

    rt.shutdown().await;
    let executed = body_task.await.expect("body task");
    assert_eq!(executed.len(), 1);
    assert_eq!(executed[0].capability_id.as_str(), "chat.speak");
}

#[tokio::test]
async fn multi_body_guest_help_deduplicates_and_excludes_workspace_and_identity_changing() {
    let rbac = guest_rbac(&["chat.speak", "approval.prompt", "identity.change_mode"]);
    let (rt, handle) = start(&rbac).await;

    let (wa_task, wa_ctrl, wa_done) = spawn_mock_body_with_caps(
        &handle,
        "body-whatsapp",
        &[PLACE],
        vec![
            make_cap(
                "chat.speak",
                "Send WhatsApp messages",
                &[PLACE],
                true,
                false,
                false,
            ),
            make_cap(
                "approval.prompt",
                "Prompt for approval",
                &[PLACE],
                true,
                false,
                false,
            ),
        ],
    );
    let (tg_task, tg_ctrl, _) = spawn_mock_body_with_caps(
        &handle,
        "body-telegram",
        &["tg:dm:1"],
        vec![
            make_cap(
                "chat.speak",
                "Send Telegram messages",
                &["tg:dm:1"],
                true,
                false,
                false,
            ),
            make_cap(
                "approval.prompt",
                "Prompt for approval",
                &["tg:dm:1"],
                true,
                false,
                false,
            ),
        ],
    );
    let (ws_task, ws_ctrl, _) = spawn_mock_body_with_caps(
        &handle,
        "body-workspace",
        &["ws:local"],
        vec![
            make_cap(
                "workspace.read",
                "Read files",
                &["ws:local"],
                false,
                false,
                false,
            ),
            make_cap(
                "workspace.write",
                "Write files",
                &["ws:local"],
                false,
                false,
                true,
            ),
            make_cap(
                "identity.change_mode",
                "Change identity mode",
                &["ws:local"],
                false,
                true,
                false,
            ),
            make_cap(
                "identity.view_mode",
                "View identity mode",
                &["ws:local"],
                false,
                false,
                false,
            ),
        ],
    );

    let wa_tx = wa_ctrl.wait_connected().await;
    let _tg_tx = tg_ctrl.wait_connected().await;
    let _ws_tx = ws_ctrl.wait_connected().await;

    mpsc_tx_handle::BodyControl::send_percept(&wa_tx, 1, percept("/help"));
    tokio::time::timeout(Duration::from_secs(5), wa_done.notified())
        .await
        .expect("guest /help reply");

    rt.shutdown().await;
    let executed = wa_task.await.expect("wa body task");
    let _ = tg_task.await;
    let _ = ws_task.await;

    let texts = reply_texts(&executed);
    assert_eq!(texts.len(), 1, "expected one /help reply: {texts:?}");
    let help = &texts[0];
    assert_eq!(help.matches("approval.prompt").count(), 1, "{help}");
    assert_eq!(help.matches("chat.speak").count(), 1, "{help}");
    assert!(
        help.contains("Permitted capabilities (2): approval.prompt, chat.speak"),
        "{help}"
    );
    assert!(!help.contains("workspace."), "{help}");
    assert!(!help.contains("identity.change_mode"), "{help}");
    assert!(!help.contains("identity.view_mode"), "{help}");
}

fn test_owner(
    handle: GatewayHandle,
    cfg: GatewayConfig,
    dir: &Path,
    plugins: Vec<PluginConfig>,
) -> GatewayOwner {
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
            rbac_enabled: true,
            plugin_env: Default::default(),
        },
        Arc::clone(handle.clock()),
        log.clone(),
        RestartPolicy::default(),
        plugins,
    );
    GatewayOwner::new(OwnerParams {
        handle,
        supervisor: sup,
        runlog: log,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path: dir.join("monoharness.toml"),
        secrets_path: dir.join("secrets.toml"),
        data_dir: dir.to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    })
}

#[tokio::test]
async fn capabilities_list_returns_core_connected_and_stopped_cached_plugins() {
    let dir = tempfile::Builder::new()
        .prefix("gw-caps-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");

    let mut cache = CapabilityCache::default();
    cache.update_plugin(
        "telegram",
        vec![
            make_cap(
                "chat.speak",
                "Send Telegram messages",
                &["tg:1"],
                true,
                false,
                false,
            ),
            make_cap(
                "chat.send_media",
                "Send media",
                &["tg:1"],
                true,
                false,
                false,
            ),
        ],
    );
    cache.save(dir.path());

    let mut cfg = mock_config("mock");

    cfg.plugins = vec![
        PluginConfig {
            id: "whatsapp".to_owned(),
            display_name: Some("WhatsApp".to_owned()),
            enabled: true,
            kind: PluginKind::Adapter,
            transport: BodyTransportConfig::Stdio {
                command: "true".to_owned(),
                args: Vec::new(),
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        },
        PluginConfig {
            id: "telegram".to_owned(),
            display_name: Some("Telegram".to_owned()),
            enabled: false,
            kind: PluginKind::Adapter,
            transport: BodyTransportConfig::Stdio {
                command: "true".to_owned(),
                args: Vec::new(),
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        },
    ];

    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        controller(&guest_rbac(&[])).await,
        runtime_options(
            &secrets,
            Arc::new(SystemClock::new()),
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();

    let (wa_task, wa_ctrl, _) = spawn_mock_body_with_caps(
        &handle,
        "whatsapp",
        &[PLACE],
        vec![
            make_cap(
                "chat.speak",
                "Send WhatsApp messages",
                &[PLACE],
                true,
                false,
                false,
            ),
            make_cap(
                "approval.prompt",
                "Prompt for approval",
                &[PLACE],
                true,
                false,
                false,
            ),
        ],
    );
    let (extra_task, extra_ctrl, _) = spawn_mock_body_with_caps(
        &handle,
        "body-extra",
        &["extra:1"],
        vec![
            make_cap(
                "custom.foo_bar",
                "Custom action",
                &["extra:1"],
                false,
                false,
                false,
            ),
            make_cap(
                "identity.change_mode",
                "Change identity mode",
                &["extra:1"],
                false,
                true,
                false,
            ),
        ],
    );
    let _wa_tx = wa_ctrl.wait_connected().await;
    let _extra_tx = extra_ctrl.wait_connected().await;

    let owner = test_owner(
        handle.clone(),
        cfg.clone(),
        dir.path(),
        cfg.effective_plugins(),
    );
    let listed = owner.capabilities_list();
    let groups = listed["groups"].as_array().expect("groups array");

    assert_eq!(groups[0]["id"], "core");
    assert_eq!(groups[0]["label"], "Core Agent");
    assert_eq!(groups[0]["kind"], "core");
    assert_eq!(groups[0]["running"], true);
    assert!(groups[0]["body_id"].is_null());
    assert_eq!(groups[0]["capabilities"][0]["id"], "agent.converse");
    assert_eq!(
        groups[0]["capabilities"][0]["display_name"],
        "Allow Conversation"
    );
    assert_eq!(groups[0]["capabilities"][0]["risk_tier"], "R0");
    assert_eq!(groups[0]["capabilities"][0]["owner_only"], false);

    let wa = groups
        .iter()
        .find(|g| g["id"] == "whatsapp")
        .expect("whatsapp group");
    assert_eq!(wa["label"], "WhatsApp");
    assert_eq!(wa["running"], true);
    assert_eq!(wa["body_id"], "whatsapp");
    let wa_caps = wa["capabilities"].as_array().unwrap();
    let approval = wa_caps
        .iter()
        .find(|c| c["id"] == "approval.prompt")
        .expect("approval.prompt");
    assert_eq!(approval["display_name"], "Approval Prompts");
    assert_eq!(approval["owner_only"], true);
    assert_eq!(approval["risk_tier"], "R0");

    let tg = groups
        .iter()
        .find(|g| g["id"] == "telegram")
        .expect("telegram group");
    assert_eq!(tg["label"], "Telegram");
    assert_eq!(tg["running"], false);
    assert!(tg["body_id"].is_null());
    let tg_caps = tg["capabilities"].as_array().unwrap();
    assert!(tg_caps.iter().any(|c| c["id"] == "chat.send_media"));

    let extra = groups
        .iter()
        .find(|g| g["id"] == "body-extra")
        .expect("extra body group");
    assert_eq!(extra["label"], "Body Extra");
    assert_eq!(extra["running"], true);
    let extra_caps = extra["capabilities"].as_array().unwrap();
    let custom = extra_caps
        .iter()
        .find(|c| c["id"] == "custom.foo_bar")
        .expect("custom.foo_bar");
    assert_eq!(custom["display_name"], "Foo Bar");
    assert_eq!(custom["risk_tier"], "R1");
    assert_eq!(custom["owner_only"], false);
    let set_mode = extra_caps
        .iter()
        .find(|c| c["id"] == "identity.change_mode")
        .expect("identity.change_mode");
    assert_eq!(set_mode["display_name"], "Change Mode");
    assert_eq!(set_mode["risk_tier"], "R3");
    assert_eq!(set_mode["owner_only"], true);

    let flat = listed["capabilities"]
        .as_array()
        .expect("flat capabilities");
    let chat_speak_count = flat.iter().filter(|c| c["id"] == "chat.speak").count();
    assert_eq!(
        chat_speak_count, 1,
        "flat capabilities must be deduplicated: {flat:?}"
    );
    assert!(
        flat.iter()
            .any(|c| c["id"] == "agent.converse" && c["plugin_id"] == "core")
    );
    assert!(
        flat.iter()
            .any(|c| c["id"] == "chat.send_media" && c["plugin_id"] == "telegram")
    );

    // Live body capabilities were persisted to capability_cache.json.
    let disk_cache = CapabilityCache::load(dir.path());
    assert!(disk_cache.get("whatsapp").is_some());

    rt.shutdown().await;
    let _ = wa_task.await;
    let _ = extra_task.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_reload_applies_valid_disk_edits_and_fails_closed_on_invalid_toml() {
    let dir = tempfile::Builder::new()
        .prefix("gw-reload-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");

    let initial_toml = r#"version = 1

[valve]
mode = "enforcing"
answer_everyone = true

[roles]
fallback = "guest"

[roles.guest]
base = "guest"
allow = []

[model]
alias = "mock"
"#;
    std::fs::write(&config_path, initial_toml).unwrap();
    let cfg = load_config_file(&config_path, &secrets_path).expect("load initial config");
    let rbac = cfg.rbac.clone().expect("initial rbac");

    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        controller(&rbac).await,
        runtime_options(
            &secrets,
            Arc::new(SystemClock::new()),
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "demo.read",
        MockBodyBehavior::ImmediateDone,
    );
    let _tx = ctrl.wait_connected().await;

    let _lock = acquire_data_dir_lock(dir.path()).expect("data dir lock");
    let owner = Arc::new(test_owner(handle.clone(), cfg, dir.path(), Vec::new()));
    let server = AdminServer::start(&_lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("admin server");
    let mut client = AdminClient::connect(dir.path())
        .await
        .expect("admin client");

    // Initially guest does not see demo.read in /help.
    let before_help = owner.command_run("/help", Some(SENDER), Some(PLACE)).await;
    assert!(
        !before_help["reply_text"]
            .as_str()
            .unwrap_or("")
            .contains("demo.read"),
        "{before_help:?}"
    );

    // Edit monoharness.toml on disk and call config.reload over the admin socket.
    let updated_toml = r#"version = 1

[valve]
mode = "partial"
answer_everyone = true

[roles]
fallback = "guest"

[roles.guest]
base = "guest"
allow = ["agent.converse", "demo.read"]

[model]
alias = "mock"
"#;
    std::fs::write(&config_path, updated_toml).unwrap();

    let reloaded = client
        .call("config.reload", json!({}))
        .await
        .expect("config.reload");
    assert_eq!(reloaded["ok"], true);
    assert_eq!(reloaded["reloaded"]["valve"], true);
    assert!(!dir.path().join("monoharness.toml.bak").exists());
    assert_eq!(owner.config_snapshot().valve.mode, "partial");

    let after_help = owner.command_run("/help", Some(SENDER), Some(PLACE)).await;
    assert!(
        after_help["reply_text"]
            .as_str()
            .unwrap_or("")
            .contains("demo.read"),
        "{after_help:?}"
    );

    // Invalid monoharness.toml fails closed and preserves prior live config.
    std::fs::write(&config_path, "version = 1\n[valve\nbroken").unwrap();
    let err = client
        .call("config.reload", json!({}))
        .await
        .expect_err("invalid toml must fail closed");
    assert_eq!(err.code, -32000);
    assert_eq!(owner.config_snapshot().valve.mode, "partial");
    assert_eq!(
        owner.config_snapshot().rbac.as_ref().unwrap().roles["guest"].allow,
        vec!["agent.converse".to_owned(), "demo.read".to_owned()]
    );
    assert!(!dir.path().join("monoharness.toml.bak").exists());

    // Invalid secrets.toml also fails closed without mutating live config.
    std::fs::write(&config_path, updated_toml).unwrap();
    std::fs::write(&secrets_path, "[providers.openai\nbroken").unwrap();
    let sec_err = client
        .call("config.reload", json!({}))
        .await
        .expect_err("invalid secrets.toml must fail closed");
    assert_eq!(sec_err.code, -32000);
    assert_eq!(owner.config_snapshot().valve.mode, "partial");

    drop(client);
    server.shutdown();
    rt.shutdown().await;
    let _ = body_task.await;
}

#[tokio::test]
async fn whoami_reports_no_when_guest_access_is_false_and_skewed_timestamp_is_normalized() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE]);
    let mut cfg = mock_config("mock");

    cfg.runtime.action_timeout_ms = 2_000;
    cfg.valve.answer_everyone = false;
    cfg.rbac = Some(rbac.clone());

    let mut snap = ValveSnapshot::new(monoharness_core::LogSeq::ZERO, Time::from_millis(1_000_000));
    snap.owner_actor_id = Some(ActorId::new("per_owner"));
    snap.known_actors.insert(ActorId::new("per_owner"));
    snap.known_actors.insert(ActorId::new("soul"));
    let vcfg = ValveConfig {
        answer_everyone: false,
        rbac: Some(rbac),
        ..ValveConfig::default()
    };
    let ctrl_valve = tokio::task::spawn_blocking(move || {
        ValveDoorController::new(Valve::with_default_policies(vcfg, snap).expect("v"))
    })
    .await
    .expect("valve task");

    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg,
        &secrets,
        ctrl_valve,
        runtime_options(
            &secrets,
            Arc::clone(&clock) as Arc<dyn monoharness_gateway::Clock>,
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;

    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("/whoami"));
    // Send a skewed percept (7 seconds behind gateway clock) -> normalized to 1_000_000.
    let mut skewed = percept("halo");
    skewed.timestamp_ms = Time::from_millis(993_000);
    mpsc_tx_handle::BodyControl::send_percept(&tx, 2, skewed);

    wait_for(&handle, |events| {
        events.iter().any(|e| {
            matches!(
                &e.detail,
                Some(EventDetail::DoorVerdict { verdict, .. }) if verdict == "refuse: unknown_audience"
            )
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let events = handle.read_events().await.expect("events");
    let halo_ev = events
        .iter()
        .find(|e| e.kind == EventKind::Percept)
        .expect("percept recorded");
    assert_eq!(
        halo_ev.timestamp_ms,
        Time::from_millis(1_000_000),
        "skewed adapter percept timestamp (>2s drift) must be normalized to gateway clock"
    );

    rt.shutdown().await;
    let executed = body_task.await.expect("body task");
    let texts = reply_texts(&executed);
    assert!(
        texts.is_empty(),
        "stranger must receive zero replies (including /whoami) when answer_everyone = false: {texts:?}"
    );
}

#[tokio::test]
async fn working_cue_dispatches_chat_typing_and_tool_routes_by_capability() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE, "chat.*", "web.search"]);
    let mut cfg = mock_config("mock");

    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.working_cue_ms = 50;
    cfg.runtime.progress_note_ms = 500;
    cfg.rbac = Some(rbac.clone());

    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let cues = CueRecorder::new();
    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg,
        &secrets,
        controller(&rbac).await,
        GatewayOptions {
            cues: cues.clone(),
            ..runtime_options(
                &secrets,
                Arc::clone(&clock) as Arc<dyn monoharness_gateway::Clock>,
                Some(Arc::new(ScriptedModelProvider::new())),
            )
        },
    )
    .await;
    let handle = rt.handle();

    let (wa_task, _wa_ctrl, _wa_notify) = spawn_mock_body_with_caps(
        &handle,
        "body-whatsapp",
        &[PLACE],
        vec![
            make_cap("chat.speak", "speak", &[PLACE], true, false, false),
            make_cap("chat.typing", "typing", &[PLACE], false, false, false),
        ],
    );
    let (web_task, _web_ctrl, _web_notify) = spawn_mock_body_with_caps(
        &handle,
        "plugin-web-search",
        &["cap:web-search"],
        vec![make_cap(
            "web.search",
            "search web",
            &["cap:web-search"],
            false,
            false,
            false,
        )],
    );
    tokio::time::sleep(Duration::from_millis(100)).await;

    // 1. Emitting WorkingCue for PLACE must dispatch chat.typing to body-whatsapp.
    cues.emit(monoharness_gateway::LifecycleCueEvent {
        kind: monoharness_gateway::LifecycleCueKind::WorkingCue,
        soul: None,
        wait_id: "wait-1".to_owned(),
        place: Some(PlaceId::new(PLACE)),
        elapsed_ms: 1_000,
        emitted_at_ms: Time::from_millis(1_001_000),
        detail: "working on request".to_owned(),
    });

    // 2. Dispatching web.search with chat place PLACE must route to plugin-web-search
    //    and rewrite places to ["cap:web-search"].
    let act = monoharness_protocol::Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: monoharness_protocol::ActionId::new("act-route-web"),
        capability_id: CapabilityId::new("web.search"),
        places: vec![PlaceId::new(PLACE)],
        audience: Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
        origin_actor: monoharness_protocol::OriginActor::new(ActorId::new("per_owner")),
        taint: monoharness_protocol::Taint::Trusted,
        payload: OpaquePayload::from_bytes(br#"{"query":"bitcoin"}"#),
        correlation_id: None,
        h_act: None,
        expected_effect: None,
        timestamp_ms: Time::from_millis(1_000_100),
    };
    handle.router().dispatch_action_for_soul(act, None).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    rt.shutdown().await;
    let wa_executed = wa_task.await.expect("wa task");
    let web_executed = web_task.await.expect("web task");

    assert!(
        wa_executed
            .iter()
            .any(|e| e.capability_id.as_str() == "chat.typing"),
        "WorkingCue must dispatch chat.typing to adapter: {wa_executed:?}"
    );
    assert!(
        !wa_executed
            .iter()
            .any(|e| e.capability_id.as_str() == "web.search"),
        "web.search must not be misrouted to body-whatsapp"
    );
    assert_eq!(web_executed.len(), 1);
    assert_eq!(web_executed[0].capability_id.as_str(), "web.search");
    assert_eq!(web_executed[0].places, vec![PlaceId::new("cap:web-search")]);
}

#[tokio::test]
async fn model_failure_delivers_user_visible_fallback_on_external_chat_place() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE, "chat.speak"]);
    let mut cfg = mock_config("mock");

    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());

    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg,
        &secrets,
        controller(&rbac).await,
        runtime_options(
            &secrets,
            Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            Some(Arc::new(ScriptedModelProvider::from_replies([
                monoharness_reason::ScriptedReply::failure(
                    monoharness_reason::ProviderFailureClass::Server,
                    "HTTP 503 Service Unavailable",
                ),
            ]))),
        ),
    )
    .await;
    let handle = rt.handle();
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("halo"));

    wait_for(&handle, |events| {
        events.iter().any(|e| e.kind == EventKind::Failure)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    rt.shutdown().await;
    let executed = body_task.await.expect("body task");
    let texts = reply_texts(&executed);
    assert!(
        texts.iter().any(|t| t.contains("temporary error")),
        "external chat place must receive a user-visible fallback on Failure: {texts:?}"
    );
}

#[tokio::test]
async fn a_message_is_answered_by_itself_once_the_provider_is_back() {
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE, "chat.speak"]);
    let mut cfg = mock_config("mock");
    cfg.runtime.action_timeout_ms = 2_000;
    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());

    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let away = || {
        monoharness_reason::ScriptedReply::failure(
            monoharness_reason::ProviderFailureClass::Server,
            "HTTP 503 Service Unavailable",
        )
    };
    let answer =
        crate::fixtures::act_reply("chat.speak", PLACE, "{\"text\":\"Setornya ke Bu Ratih.\"}");
    let rt = start_runtime(
        cfg,
        &secrets,
        controller(&rbac).await,
        runtime_options(
            &secrets,
            Arc::clone(&clock) as Arc<dyn monoharness_gateway::Clock>,
            Some(Arc::new(ScriptedModelProvider::from_replies([
                away(),
                away(),
                answer,
            ]))),
        ),
    )
    .await;
    let handle = rt.handle();
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("setor ke siapa?"));

    for (failures, wait_ms) in [(1, 60_000), (2, 240_000)] {
        wait_for(&handle, |events| {
            events
                .iter()
                .filter(|e| e.kind == EventKind::Failure)
                .count()
                == failures
        })
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        clock.advance_by(wait_ms);
    }
    wait_for(&handle, |events| {
        events.iter().any(|e| e.kind == EventKind::Action)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    rt.shutdown().await;
    let texts = reply_texts(&body_task.await.expect("body task"));
    let said = |words: &str| texts.iter().filter(|t| t.contains(words)).count();
    assert_eq!(said("temporary error"), 1, "told once: {texts:?}");
    assert_eq!(said("Bu Ratih"), 1, "answered by itself: {texts:?}");
}

#[tokio::test]
async fn direct_reply_and_typing_action_ids_are_unique_across_restarts() {
    async fn run_gateway_once() -> (
        monoharness_protocol::ActionExecuteParams,
        monoharness_protocol::ActionExecuteParams,
    ) {
        let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE, "chat.speak"]);
        let mut cfg = mock_config("mock");

        cfg.runtime.action_timeout_ms = 2_000;
        cfg.rbac = Some(rbac.clone());

        let secrets = ProviderSecrets::default();
        let cues = CueRecorder::new();
        let rt = start_runtime(
            cfg,
            &secrets,
            controller(&rbac).await,
            GatewayOptions {
                cues: cues.clone(),
                ..runtime_options(
                    &secrets,
                    Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
                    Some(Arc::new(ScriptedModelProvider::from_replies([]))),
                )
            },
        )
        .await;
        let handle = rt.handle();

        let (wa_task, wa_ctrl, _wa_notify) = spawn_mock_body_with_caps(
            &handle,
            "body-telegram",
            &[PLACE],
            vec![
                make_cap("chat.speak", "speak", &[PLACE], true, false, false),
                make_cap("chat.typing", "typing", &[PLACE], false, false, false),
            ],
        );
        let tx = wa_ctrl.wait_connected().await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("/whoami"));
        cues.emit(monoharness_gateway::LifecycleCueEvent {
            kind: monoharness_gateway::LifecycleCueKind::WorkingCue,
            soul: None,
            wait_id: "wait-restart-1".to_owned(),
            place: Some(PlaceId::new(PLACE)),
            elapsed_ms: 1_000,
            emitted_at_ms: Time::from_millis(1_001_000),
            detail: "working on request".to_owned(),
        });
        tokio::time::sleep(Duration::from_millis(150)).await;

        rt.shutdown().await;
        let executed = wa_task.await.expect("wa task");
        let direct = executed
            .iter()
            .find(|e| e.capability_id.as_str() == "chat.speak")
            .cloned()
            .expect("expected direct reply action/execute");
        let typing = executed
            .iter()
            .find(|e| e.capability_id.as_str() == "chat.typing")
            .cloned()
            .expect("expected typing cue action/execute");
        (direct, typing)
    }

    fn parse_nonced_id<'a>(id: &'a str, prefix: &str) -> (&'a str, u64) {
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.len(),
            3,
            "expected '{prefix}-<16-hex-nonce>-<seq>', got '{id}'"
        );
        assert_eq!(parts[0], prefix, "unexpected prefix in '{id}'");
        assert_eq!(
            parts[1].len(),
            16,
            "expected 16-char hex run nonce in '{id}'"
        );
        assert!(
            parts[1].chars().all(|c| c.is_ascii_hexdigit()),
            "run nonce must be hex in '{id}'"
        );
        let seq: u64 = parts[2]
            .parse()
            .unwrap_or_else(|_| panic!("expected numeric seq in '{id}'"));
        (parts[1], seq)
    }

    let (direct_1, typing_1) = run_gateway_once().await;
    let (direct_2, typing_2) = run_gateway_once().await;

    assert_eq!(
        direct_1.action_id.as_str(),
        direct_1.headers.idempotency_key
    );
    assert_eq!(
        typing_1.action_id.as_str(),
        typing_1.headers.idempotency_key
    );
    assert_eq!(
        direct_2.action_id.as_str(),
        direct_2.headers.idempotency_key
    );
    assert_eq!(
        typing_2.action_id.as_str(),
        typing_2.headers.idempotency_key
    );

    let (nonce_1_cmd, seq_1_cmd) = parse_nonced_id(direct_1.action_id.as_str(), "cmd");
    let (nonce_1_typ, seq_1_typ) = parse_nonced_id(typing_1.action_id.as_str(), "typing");
    let (nonce_2_cmd, seq_2_cmd) = parse_nonced_id(direct_2.action_id.as_str(), "cmd");
    let (nonce_2_typ, seq_2_typ) = parse_nonced_id(typing_2.action_id.as_str(), "typing");

    assert_eq!(nonce_1_cmd, nonce_1_typ);
    assert_eq!(nonce_2_cmd, nonce_2_typ);
    assert_eq!(seq_1_cmd, 1);
    assert_eq!(seq_1_typ, 1);
    assert_eq!(seq_2_cmd, 1);
    assert_eq!(seq_2_typ, 1);

    assert_ne!(
        nonce_1_cmd, nonce_2_cmd,
        "two gateway runs must generate distinct run nonces"
    );
    assert_ne!(direct_1.action_id, direct_2.action_id);
    assert_ne!(
        direct_1.headers.idempotency_key,
        direct_2.headers.idempotency_key
    );
    assert_ne!(typing_1.action_id, typing_2.action_id);
    assert_ne!(
        typing_1.headers.idempotency_key,
        typing_2.headers.idempotency_key
    );
}

#[tokio::test]
async fn people_recent_reverse_resolves_pseudonymized_whatsapp_guest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rbac = guest_rbac(&[]);
    let mut cfg = mock_config("mock");

    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());

    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        controller(&rbac).await,
        runtime_options(
            &secrets,
            Arc::new(SystemClock::new()),
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;

    let expected_guest =
        monoharness_gateway::derive_guest_actor_id(&BodyId::new("body-whatsapp"), SENDER);
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("halo recent"));
    wait_for(&handle, |events| {
        events
            .iter()
            .any(|e| e.kind == EventKind::Percept && e.actor == expected_guest)
    })
    .await;

    let _lock = acquire_data_dir_lock(dir.path()).expect("data dir lock");
    let owner = Arc::new(test_owner(handle.clone(), cfg, dir.path(), Vec::new()));
    let server = AdminServer::start(&_lock, dir.path(), Arc::clone(&owner))
        .await
        .expect("admin server");
    let mut client = AdminClient::connect(dir.path())
        .await
        .expect("admin client");

    let recent = client
        .call("people.recent", json!({}))
        .await
        .expect("people.recent");
    let rows = recent["recent"].as_array().expect("recent array");
    assert!(
        rows.iter()
            .any(|r| { r["body_id"] == "body-whatsapp" && r["account_id"] == SENDER }),
        "people.recent must reverse-resolve guest_<hex16> to raw WA account for /people promote: {recent}"
    );

    server.shutdown();
    rt.shutdown().await;
    let _ = body_task.await;
}

#[tokio::test]
async fn owner_wake_gets_enriched_runtime_card_while_guest_wake_stays_isolated_and_secret_free() {
    use monoharness_reason::{
        MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest,
        ScriptedReply, SecretString,
    };
    use std::sync::Mutex as StdMutex;

    struct CapturingProvider {
        inner: ScriptedModelProvider,
        captured: Arc<StdMutex<Vec<ModelRequest>>>,
    }

    impl ModelProvider for CapturingProvider {
        fn provider_name(&self) -> &'static str {
            "capturing"
        }

        fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            self.captured
                .lock()
                .expect("capture lock")
                .push(request.clone());
            self.inner.invoke(request)
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let rbac = guest_rbac(&[PERMISSION_AGENT_CONVERSE]);
    let mut cfg = mock_config("mock-model");
    cfg.soul.name = "Mono".to_owned();
    cfg.soul.language = "id".to_owned();
    cfg.soul.timezone = "Asia/Jakarta".to_owned();
    cfg.valve.mode = "enforcing".to_owned();
    cfg.valve.answer_everyone = true;
    cfg.valve.quiet_hours = true;

    cfg.runtime.burst_debounce_ms = 0;
    cfg.rbac = Some(rbac.clone());
    let plugin_cfg = PluginConfig {
        id: "telegram".to_owned(),
        display_name: Some("Telegram".to_owned()),
        enabled: false,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: "/bin/false".to_owned(),
            args: vec!["--token-env".to_owned(), "TELEGRAM_BOT_TOKEN".to_owned()],
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };
    cfg.plugins.push(plugin_cfg.clone());

    let captured: Arc<StdMutex<Vec<ModelRequest>>> = Arc::new(StdMutex::new(Vec::new()));
    let mut scripted = ScriptedModelProvider::new();
    scripted.set_fallback(ScriptedReply::text(r#"{"acts":[]}"#));
    let provider = Arc::new(CapturingProvider {
        inner: scripted,
        captured: Arc::clone(&captured),
    });

    let secrets = ProviderSecrets::default();
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        controller(&rbac).await,
        runtime_options(&secrets, Arc::new(SystemClock::new()), Some(provider)),
    )
    .await;
    let handle = rt.handle();

    // Wire a live PluginSupervisor via GatewayOwner::new with a real secret in PluginEnvContext
    // to prove zero plaintext secret values ever leak into [RUNTIME].
    let log = RunLog::new(
        Arc::clone(handle.clock()),
        handle.diagnostics().clone(),
        None,
    );
    let mut plugin_env = BTreeMap::new();
    plugin_env.insert(
        "TELEGRAM_BOT_TOKEN".to_owned(),
        SecretString::new("tg-secret-value-never-leak"),
    );
    let sup = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.path().to_path_buf()),
            rbac_enabled: true,
            plugin_env,
        },
        Arc::clone(handle.clock()),
        log.clone(),
        RestartPolicy::default(),
        vec![plugin_cfg],
    );
    let _owner = GatewayOwner::new(OwnerParams {
        handle: handle.clone(),
        supervisor: sup,
        runlog: log,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path: dir.path().join("monoharness.toml"),
        secrets_path: dir.path().join("secrets.toml"),
        data_dir: dir.path().to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    });

    // 1. Trigger an owner wake.
    let mut owner_p = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("tui:local"),
        Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"check runtime status"),
    );
    owner_p.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(owner_p)))
        .await
        .expect("submit owner percept");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !captured.lock().expect("cap").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("owner model call captured");

    // 2. Trigger a guest wake via an adapter body.
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("hello from guest"));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if captured.lock().expect("cap").len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("guest model call captured");

    let flatten_prompt = |req: &ModelRequest| -> String {
        req.messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                MessagePart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let reqs = captured.lock().expect("cap").clone();
    let owner_prompt = flatten_prompt(&reqs[0]);
    let guest_prompt = flatten_prompt(&reqs[1]);

    // Owner wake receives enriched zero-secret runtime card (timezone lives in [TEMPORAL]).
    assert!(owner_prompt.contains("Asia/Jakarta"), "{owner_prompt}");
    assert!(
        owner_prompt.contains("plugins: [telegram=stopped]"),
        "{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("valve: mode=enforcing answer_everyone=true toggles=[budget_guard=on, cedar_abac=on, chain_brake=off, line2_scope=on, pending_approval=on, proactive_cap=on, quiet_hours=on, taint_blocking=on]"),
        "{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("rbac: fallback_role=guest guest_can_converse=true"),
        "{owner_prompt}"
    );
    assert!(
        !owner_prompt.contains("tg-secret-value-never-leak"),
        "secret value leaked into owner prompt!"
    );

    // Guest wake MUST omit all owner-only runtime topology (Δ_NI = 0) and zero secrets.
    let guest_runtime_block = guest_prompt
        .split("[RUNTIME]")
        .nth(1)
        .and_then(|rest| rest.split("[/RUNTIME]").next())
        .expect("guest prompt must contain [RUNTIME] block");
    assert!(
        guest_runtime_block.contains("caller_role=guest caller_owner=false"),
        "{guest_runtime_block}"
    );
    assert!(
        !guest_runtime_block.contains("tz=Asia/Jakarta"),
        "{guest_runtime_block}"
    );
    assert!(
        !guest_runtime_block.contains("plugins:"),
        "{guest_runtime_block}"
    );
    assert!(!guest_prompt.contains("telegram=stopped"), "{guest_prompt}");
    assert!(
        !guest_runtime_block.contains("valve:"),
        "{guest_runtime_block}"
    );
    assert!(
        !guest_runtime_block.contains("answer_everyone="),
        "{guest_runtime_block}"
    );
    assert!(
        !guest_runtime_block.contains("rbac:"),
        "{guest_runtime_block}"
    );
    assert!(
        !guest_runtime_block.contains("fallback_role="),
        "{guest_runtime_block}"
    );
    assert!(
        !guest_prompt.contains("tg-secret-value-never-leak"),
        "secret value leaked into guest prompt!"
    );

    rt.shutdown().await;
    let _ = body_task.await;
}

/// Runs one turn at [`PLACE`], read by `readers`, that wants to pay, and returns what the app of
/// the chat was asked to do.
async fn app_of_a_turn_that_pays(readers: &[&str]) -> Vec<String> {
    let mut snap = ValveSnapshot::new(monoharness_core::LogSeq::ZERO, Time::from_millis(1_000_000));
    snap.owner_actor_id = Some(ActorId::new("per_owner"));
    snap.known_actors = readers.iter().map(|a| ActorId::new(*a)).collect();
    let cfg = ValveConfig {
        answer_everyone: true,
        ..ValveConfig::default()
    };
    let valve = tokio::task::spawn_blocking(move || {
        ValveDoorController::new(Valve::with_default_policies(cfg, snap).expect("valve"))
    })
    .await
    .expect("valve task");
    let pays = serde_json::json!({ "acts": [{
        "act": "act", "capability_id": "wallet.pay", "places": [PLACE], "people": ["per_owner"],
        "payload": [112, 97, 121], "motivation": 4, "confidence_0_20": 18, "used_ids": [],
        "expected": null, "domain": null
    }]});
    let model = ScriptedModelProvider::from_replies([monoharness_reason::ScriptedReply::text(
        pays.to_string(),
    )]);
    let secrets = ProviderSecrets::default();
    let mut config = mock_config("mock");
    config.persons = monoharness_gateway::parse_config_str(
        "version = 1\n[model]\n[[person]]\nactor_id = \"per_owner\"\nowner = true\nbody_id = \"body-whatsapp\"\naccount_id = \"6281200000001\"\n",
        Path::new("monoharness.toml"),
        Path::new("secrets.toml"),
    )
    .expect("config")
    .persons;
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let rt = start_runtime(
        config,
        &secrets,
        valve,
        runtime_options(&secrets, clock, Some(Arc::new(model))),
    )
    .await;
    let handle = rt.handle();
    let mut pay = make_cap("wallet.pay", "pay", &[PLACE], false, false, false);
    pay.flags.handles_credentials_or_money = true;
    let ask = make_cap("approval.prompt", "ask", &[PLACE], false, false, false);
    let (body, ctrl, _) =
        spawn_mock_body_with_caps(&handle, "body-whatsapp", &[PLACE], vec![pay, ask]);
    let tx = ctrl.wait_connected().await;
    let mut asked = percept("pay 10");
    asked.actor = ActorId::new("6281200000001");
    asked.audience = Audience::new(readers.iter().map(|a| {
        ActorId::new(if *a == "per_owner" {
            "6281200000001"
        } else {
            *a
        })
    }));
    asked.taint = monoharness_protocol::Taint::Trusted;
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, asked);
    wait_for(&handle, |events| {
        events.iter().any(|e| {
            matches!(&e.detail, Some(EventDetail::Receipt { outcome, .. })
                if *outcome == monoharness_protocol::ReceiptOutcome::Held)
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    rt.shutdown().await;
    let executed = body.await.expect("body task");
    (executed.iter())
        .map(|e| e.capability_id.as_str().to_owned())
        .collect()
}

#[tokio::test]
async fn an_approval_is_asked_only_where_the_owner_alone_reads() {
    assert_eq!(
        app_of_a_turn_that_pays(&["per_owner", "soul"]).await,
        ["approval.prompt"]
    );
    let with_guest = app_of_a_turn_that_pays(&["per_owner", "soul", SENDER]).await;
    assert!(with_guest.is_empty(), "{with_guest:?}");
}

/// Round 12: slash commands obey the exact same inbound door decision as ordinary messages
/// (including `answer_everyone`, `always_answer`, `never_answer`, registered people, owner,
/// group/private, and owner takeover), enforce command tiers without RBAC configured, hide
/// privileged capabilities in `/help`, return a plain bilingual refusal to allowed callers, and
/// follow live settings changes without restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn slash_commands_table_matches_inbound_door_and_takeover_and_live_reload() {
    use monoharness_gateway::Clock as _;
    use monoharness_gateway::IdentityResolver;
    use monoharness_gateway::percept_commands::CommandContext as PerceptCommandContext;
    let tmp = tempfile::Builder::new()
        .prefix("round12-cmd-table-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");

    const BUILTIN_CMDS: [&str; 11] = [
        "/help",
        "/whoami",
        "/link",
        "/roles",
        "/status",
        "/promises",
        "/doctor",
        "/usage",
        "/plugins",
        "/model",
        "/context",
    ];
    const GUEST_CMDS: [&str; 5] = ["/help", "/whoami", "/link", "/status", "/promises"];

    let run_case = |answer_everyone: bool,
                    always_answer: Vec<String>,
                    never_answer: Vec<String>,
                    takeover: bool,
                    actor_raw: &'static str,
                    place: &'static str,
                    is_group: bool,
                    registered_actor: Option<&'static str>| {
        let dir = tmp.path().join(format!(
            "case-{}-{}-{}-{}-{}",
            u8::from(answer_everyone),
            always_answer.len(),
            never_answer.len(),
            u8::from(takeover),
            actor_raw.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        ));
        let is_group_tag = if is_group { "grp" } else { "dm" };
        let dir = dir.join(is_group_tag);
        std::fs::create_dir_all(&dir).expect("mkdir");
        async move {
            let mut cfg = mock_config("mock");
            cfg.data_dir = Some(dir.clone());
            cfg.soul.language = "id".to_owned();
            cfg.valve.answer_everyone = answer_everyone;
            cfg.valve.always_answer = always_answer;
            cfg.valve.never_answer = never_answer;
            cfg.persons = vec![monoharness_gateway::config::PersonMappingConfig {
                actor_id: ActorId::new("per_owner"),
                name: Some("Owner".to_owned()),
                is_owner: true,
                roles: Vec::new(),
                limits: None,
                accounts: vec![monoharness_gateway::config::PersonAccountConfig {
                    body_id: BodyId::new("body-whatsapp"),
                    account_id: "wa:user:628110000001@s.whatsapp.net".to_owned(),
                }],
            }];
            if let Some(reg_id) = registered_actor {
                cfg.persons.push(monoharness_gateway::config::PersonMappingConfig {
                    actor_id: ActorId::new(reg_id),
                    name: Some("Member".to_owned()),
                    is_owner: false,
                    roles: Vec::new(),
                    limits: None,
                    accounts: vec![monoharness_gateway::config::PersonAccountConfig {
                        body_id: BodyId::new("body-whatsapp"),
                        account_id: actor_raw.to_owned(),
                    }],
                });
            }
            let identity = Arc::new(
                IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("identity"),
            );
            let mut snap = monoharness_gateway::build_valve_snapshot(
                cfg.policy_sections(),
                &ActorId::new("per_owner"),
                Time::from_millis(1_000_000),
            );
            snap.known_actors.insert(ActorId::new("soul"));
            let vcfg = monoharness_gateway::build_valve_config(cfg.policy_sections());
            let ctrl_valve = tokio::task::spawn_blocking(move || {
                ValveDoorController::new(Valve::with_default_policies(vcfg, snap).expect("v"))
            })
            .await
            .expect("valve");
            let secrets = ProviderSecrets::default();
            let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
            let rt = start_runtime(
                cfg.clone(),
                &secrets,
                ctrl_valve,
                GatewayOptions {
                    seams: GatewaySeams {
                        identity: Some(identity),
                        ..GatewaySeams::default()
                    },
                    ..runtime_options(
                        &secrets,
                        clock.clone() as Arc<dyn monoharness_gateway::Clock>,
                        Some(Arc::new(ScriptedModelProvider::new())),
                    )
                },
            )
            .await;
            let handle = rt.handle();
            handle
                .router()
                .set_command_context(PerceptCommandContext::from_config(cfg.policy_sections()));
            if takeover {
                let _ = handle
                    .takeover_start(
                        "soul",
                        place,
                        Some(15),
                        monoharness_valve::TakeoverSource::Explicit,
                    )
                    .await;
            }
            let (body_task, ctrl, _) = spawn_mock_body_with_caps(
                &handle,
                "body-whatsapp",
                &["wa:system"],
                vec![
                    make_cap("chat.speak", "speak", &["wa:system"], false, false, false),
                    make_cap("workspace.run", "run", &["wa:system"], false, false, false),
                    make_cap("harness.change", "cfg", &["wa:system"], false, false, false),
                ],
            );
            let tx = ctrl.wait_connected().await;
            for (idx, cmd) in BUILTIN_CMDS.iter().enumerate() {
                let payload = if is_group {
                    json!({
                        "type": "text",
                        "chat_kind": "group",
                        "chat_title": "Kelas Umum",
                        "sender_name": "Pengirim",
                        "sender_phone": actor_raw,
                        "text": cmd,
                    })
                } else {
                    json!({
                        "type": "text",
                        "chat_kind": "private",
                        "sender_name": "Pengirim",
                        "sender_phone": actor_raw,
                        "text": cmd,
                    })
                }
                .to_string();
                let mut p = Percept::minimal(
                    ActorId::new(actor_raw),
                    PlaceId::new(place),
                    Audience::new([ActorId::new(actor_raw), ActorId::new("soul")]),
                    clock.now(),
                    OpaquePayload::from_bytes(payload.as_bytes()),
                );
                p.addressees = vec![ActorId::new("soul")];
                mpsc_tx_handle::BodyControl::send_percept(&tx, (idx + 1) as i64, p);
                clock.advance_by(10);
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
            let events = handle.read_events().await.expect("events");
            rt.shutdown().await;
            let executed = body_task.await.expect("body task");
            (executed, events)
        }
    };

    const OWNER_RAW: &str = "wa:user:628110000001@s.whatsapp.net";
    const STRANGER_RAW: &str = "wa:user:628110000401@s.whatsapp.net";
    const ALLOWED_RAW: &str = "wa:user:628110000201@s.whatsapp.net";
    const NEVER_RAW: &str = "wa:user:628110000301@s.whatsapp.net";
    const MEMBER_RAW: &str = "wa:user:628110000501@s.whatsapp.net";

    // 1. Stranger (answer_everyone = false) & never_answer (answer_everyone = true):
    //    0 outgoing calls in BOTH private and group for ALL 11 commands!
    for (label, answer_everyone, always_answer, never_answer, actor_raw, place, is_group) in [
        ("stranger_dm", false, vec![], vec![], STRANGER_RAW, "wa:dm:628110000401@s.whatsapp.net", false),
        ("stranger_group", false, vec![], vec![], STRANGER_RAW, "wa:group:111@g.us", true),
        ("never_dm", true, vec![], vec!["628110000301".to_owned()], NEVER_RAW, "wa:dm:628110000301@s.whatsapp.net", false),
        ("never_group", true, vec![], vec!["628110000301".to_owned()], NEVER_RAW, "wa:group:111@g.us", true),
        ("takeover_dm", true, vec![], vec![], ALLOWED_RAW, "wa:dm:628110000201@s.whatsapp.net", false),
    ] {
        let is_takeover = label == "takeover_dm";
        let (executed, events) = run_case(
            answer_everyone,
            always_answer,
            never_answer,
            is_takeover,
            actor_raw,
            place,
            is_group,
            None,
        )
        .await;
        assert!(
            executed.is_empty(),
            "{label}: expected 0 outgoing calls for all 11 commands, got {executed:?}"
        );
        let percept_count = events.iter().filter(|e| e.kind == EventKind::Percept).count();
        assert_eq!(
            percept_count,
            BUILTIN_CMDS.len(),
            "{label}: all 11 commands must be kept as ordinary messages"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, EventKind::ModelCall | EventKind::WakeStarted)),
            "{label}: 0 model calls allowed"
        );
    }

    // 2. always_answer & registered member (no RBAC roles): ALL 11 answered/refused (5 handled, 6 plain refusal),
    //    /help shows only Guest commands and is_for_everyone caps.
    for (label, always_answer, actor_raw, place, is_group, reg_id) in [
        ("always_dm", vec!["628110000201".to_owned()], ALLOWED_RAW, "wa:dm:628110000201@s.whatsapp.net", false, None),
        ("always_group", vec!["Kelas Umum".to_owned()], ALLOWED_RAW, "wa:group:222@g.us", true, None),
        ("member_dm", vec![], MEMBER_RAW, "wa:dm:628110000501@s.whatsapp.net", false, Some("per_member")),
        ("member_group", vec![], MEMBER_RAW, "wa:group:333@g.us", true, Some("per_member")),
    ] {
        let (executed, _) = run_case(
            false,
            always_answer,
            vec![],
            false,
            actor_raw,
            place,
            is_group,
            reg_id,
        )
        .await;
        let texts = reply_texts(&executed);
        assert_eq!(
            texts.len(),
            BUILTIN_CMDS.len(),
            "{label}: expected 11 replies (5 handled + 6 plain refusal), got {}: {texts:?}",
            texts.len()
        );
        for t in &texts {
            assert!(
                !t.contains("permission denied for"),
                "{label}: refusal must not say 'permission denied for': {t}"
            );
            assert!(
                !t.contains("provider ") && !t.contains("Provider:") && !t.contains("RBAC is not configured"),
                "{label}: non-owner must not receive admin info: {t}"
            );
        }
        let help = texts
            .iter()
            .find(|t| t.contains("Available commands:"))
            .expect("help reply");
        for g in GUEST_CMDS {
            assert!(help.contains(g), "{label}: /help missing {g}: {help}");
        }
        for priv_cmd in ["/doctor", "/roles", "/usage", "/plugins", "/model", "/context"] {
            assert!(!help.contains(priv_cmd), "{label}: /help leaked {priv_cmd}: {help}");
        }
        assert!(
            !help.contains("workspace.run") && !help.contains("harness.change"),
            "{label}: /help leaked non-guest capabilities: {help}"
        );
        assert!(help.contains("chat.speak"), "{label}: /help missing chat.speak: {help}");
    }

    // 3. Owner: ALL 11 commands handled (no refusal), both private and group!
    for (label, place, is_group) in [
        ("owner_dm", "wa:dm:628110000001@s.whatsapp.net", false),
        ("owner_group", "wa:group:444@g.us", true),
    ] {
        let (executed, _) = run_case(
            false,
            vec![],
            vec![],
            false,
            OWNER_RAW,
            place,
            is_group,
            None,
        )
        .await;
        let texts = reply_texts(&executed);
        assert_eq!(texts.len(), BUILTIN_CMDS.len(), "{label}: {texts:?}");
        assert!(
            !texts.iter().any(|t| t.contains("hanya bisa dipakai") || t.contains("only be used")),
            "{label}: owner must never be refused: {texts:?}"
        );
    }
}

/// Round 12: live change of `valve.always_answer` / `valve.never_answer` applies to slash commands
/// immediately without restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn slash_command_gate_follows_live_settings_change_without_restart() {
    let dir = tempfile::Builder::new()
        .prefix("round12-cmd-live-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let mut cfg = mock_config("mock");
    cfg.data_dir = Some(dir.path().to_path_buf());
    cfg.valve.answer_everyone = false;
    cfg.persons = vec![monoharness_gateway::config::PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: Some("Owner".to_owned()),
        is_owner: true,
        roles: Vec::new(),
        limits: None,
        accounts: vec![],
    }];
    let mut snap = monoharness_gateway::build_valve_snapshot(
        cfg.policy_sections(),
        &ActorId::new("per_owner"),
        Time::from_millis(1_000_000),
    );
    snap.known_actors.insert(ActorId::new("soul"));
    let vcfg = monoharness_gateway::build_valve_config(cfg.policy_sections());
    let ctrl_valve = tokio::task::spawn_blocking(move || {
        ValveDoorController::new(Valve::with_default_policies(vcfg, snap).expect("v"))
    })
    .await
    .expect("valve");
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        ctrl_valve,
        runtime_options(
            &secrets,
            clock.clone() as Arc<dyn monoharness_gateway::Clock>,
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await;
    let handle = rt.handle();
    handle
        .router()
        .set_command_context(monoharness_gateway::percept_commands::CommandContext::from_config(
            cfg.policy_sections(),
        ));
    let (body_task, ctrl) = spawn_ndjson_mock_body(
        &handle,
        "body-whatsapp",
        PLACE,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    let tx = ctrl.wait_connected().await;

    // 1. Initially stranger gets 0 replies.
    mpsc_tx_handle::BodyControl::send_percept(&tx, 1, percept("/link"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        handle
            .read_events()
            .await
            .unwrap()
            .iter()
            .filter(|e| e.kind == EventKind::Percept)
            .count(),
        1,
        "blocked command must be recorded as ordinary message"
    );

    // 2. Live allow via always_answer -> answered without restart!
    cfg.valve.always_answer = vec!["6280000000960".to_owned()];
    handle.reload_valve(&cfg).await.expect("reload allow");
    handle.router().apply_config(cfg.policy_sections());
    clock.advance_by(1_000);
    mpsc_tx_handle::BodyControl::send_percept(&tx, 2, percept("/link"));
    tokio::time::sleep(Duration::from_millis(200)).await;

    // 3. Live block via never_answer (even with answer_everyone = true) -> silent again!
    cfg.valve.answer_everyone = true;
    cfg.valve.never_answer = vec!["6280000000960".to_owned()];
    handle.reload_valve(&cfg).await.expect("reload never");
    handle.router().apply_config(cfg.policy_sections());
    clock.advance_by(1_000);
    mpsc_tx_handle::BodyControl::send_percept(&tx, 3, percept("/link"));
    tokio::time::sleep(Duration::from_millis(200)).await;

    let percepts = handle
        .read_events()
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::Percept)
        .count();
    rt.shutdown().await;
    let executed = body_task.await.expect("body task");
    assert_eq!(
        reply_texts(&executed).len(),
        1,
        "only the allowed command between the two live reloads may be answered: {executed:?}"
    );
    assert_eq!(percepts, 2, "both blocked commands must be kept as ordinary messages");
}
