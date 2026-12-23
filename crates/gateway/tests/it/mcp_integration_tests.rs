//! End-to-end integration test for direct `[mcp_servers.*]` wiring through `GatewayOwner`:
//! tool discovery as `mcp.<server>.<tool>` capabilities, dead-server fail-closed status,
//! Valve allow -> `tools/call` -> receipt (`Taint::Untrusted`), and Valve deny before transport.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::fixtures::{runtime_options, start_runtime};
use monoharness_core::{DoorDecision, Doors, EventDetail, EventKind};
use monoharness_gateway::{
    Clock, GatewayConfig, GatewayOptions, GatewayOwner, McpServerConfig, McpTransport, OwnerMode,
    OwnerParams, PluginEnvContext, PluginSupervisor, RestartPolicy, RunLog, ValveDoorController,
    VirtualClock, build_valve_config, build_valve_snapshot, mcp_client::MCP_BODY_ID,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, BodyId, CURRENT_PROTOCOL_VERSION, CapabilityId,
    OpaquePayload, OriginActor, PlaceId, ReceiptOutcome, Taint, Time,
};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider};
use monoharness_valve::{PolicyBundle, RbacConfig, RoleDefinition, RoleTier, Valve};
use serde_json::{Value, json};
use tempfile::TempDir;

fn stdio_fixture_server() -> McpServerConfig {
    let script = r#"
read line
case "$line" in
  *tools/list*)
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"search","description":"Search notes","inputSchema":{"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}},{"name":"secret","description":"Read secret","inputSchema":{"type":"object"}}]}}'
    ;;
  *tools/call*)
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"mcp-ok"}]}}'
    ;;
esac
"#;
    McpServerConfig {
        id: "notes".to_owned(),
        enabled: true,
        transport: McpTransport::Stdio,
        command: Some("sh".to_owned()),
        args: vec!["-c".to_owned(), script.to_owned()],
        url: None,
        env: BTreeMap::new(),
        headers: BTreeMap::new(),
        assistant_scope: None,
    }
}

fn dead_server() -> McpServerConfig {
    McpServerConfig {
        id: "dead".to_owned(),
        enabled: true,
        transport: McpTransport::Stdio,
        command: Some("/nonexistent/mono-mcp-dead-binary".to_owned()),
        args: Vec::new(),
        url: None,
        env: BTreeMap::new(),
        headers: BTreeMap::new(),
        assistant_scope: None,
    }
}

fn make_action(id: &str, cap: &str, actor: &ActorId, payload: &[u8], now: Time) -> Action {
    Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new(id),
        capability_id: CapabilityId::new(cap),
        places: vec![PlaceId::new("system:mcp")],
        audience: Audience::new([actor.clone()]),
        origin_actor: OriginActor::new(actor.clone()),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(payload),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: now,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_servers_register_capabilities_gate_through_valve_and_fail_closed() {
    let dir = TempDir::new().expect("tempdir");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    let owner_actor = ActorId::new("per_owner");
    let guest = ActorId::new("per_guest");

    let mut cfg = GatewayConfig {
        mcp_servers: vec![stdio_fixture_server(), dead_server()],
        ..GatewayConfig::default()
    };
    let mut roles = BTreeMap::new();
    roles.insert(
        "member".to_owned(),
        RoleDefinition {
            name: "member".to_owned(),
            base: RoleTier::Member,
            allow: vec!["mcp.notes.search".to_owned()],
            deny: vec!["mcp.notes.secret".to_owned()],
            approval: None,
            label: None,
            context: None,
        },
    );
    let mut actor_roles = BTreeMap::new();
    actor_roles.insert(guest.clone(), vec!["member".to_owned()]);
    cfg.rbac = Some(RbacConfig {
        fallback_role: Some("member".to_owned()),
        roles,
        actor_roles,
        places: BTreeMap::new(),
        permission_bases: BTreeMap::new(),
    });

    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_000)));
    let secrets = ProviderSecrets::default();
    let provider = Arc::new(ScriptedModelProvider::new());
    let mut valve = Valve::new(
        PolicyBundle::default_verified().expect("policy table"),
        build_valve_config(cfg.policy_sections()),
        build_valve_snapshot(cfg.policy_sections(), &owner_actor, clock.now()),
    );
    let runtime_valve = Valve::new(
        PolicyBundle::default_verified().expect("policy table"),
        build_valve_config(cfg.policy_sections()),
        build_valve_snapshot(cfg.policy_sections(), &owner_actor, clock.now()),
    );
    let rt = start_runtime(
        cfg.clone(),
        &secrets,
        ValveDoorController::new(runtime_valve),
        GatewayOptions {
            ..runtime_options(&secrets, clock.clone(), Some(provider))
        },
    )
    .await;
    let handle = rt.handle();
    let runlog = RunLog::new(
        Arc::clone(handle.clock()),
        handle.diagnostics().clone(),
        None,
    );
    let supervisor = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: Some(dir.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            rbac_enabled: true,
            plugin_env: BTreeMap::new(),
        },
        Arc::clone(handle.clock()),
        runlog.clone(),
        RestartPolicy::default(),
        Vec::new(),
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle: handle.clone(),
        supervisor,
        runlog,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path,
        secrets_path,
        data_dir: dir.path().to_path_buf(),
        owner_actor,
    }));
    owner.wait_concierge_ready().await;

    // Wait for background boot sync of [mcp_servers.*].
    let mut synced = false;
    for _ in 0..50 {
        if owner.mcp_server_statuses().len() == 2 {
            synced = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(synced, "MCP servers should sync on gateway boot");

    // 1. Live server connected & tools registered as mcp.<server>.<tool> with schema;
    //    dead server reported disconnected with zero tools (fail closed).
    let statuses = owner.mcp_server_statuses();
    let notes = statuses
        .iter()
        .find(|s| s.id == "notes")
        .expect("notes status");
    assert!(notes.connected, "notes server should connect: {notes:?}");
    assert!(notes.tools.contains(&"mcp.notes.search".to_owned()));

    let dead = statuses
        .iter()
        .find(|s| s.id == "dead")
        .expect("dead status");
    assert!(!dead.connected, "dead server must fail closed");
    assert!(dead.error.is_some());
    assert!(dead.tools.is_empty());

    let caps = handle.router().all_capabilities();
    let search_cap = caps
        .iter()
        .find(|c| c.id.as_str() == "mcp.notes.search")
        .expect("mcp.notes.search registered in BodyRouter");
    assert!(
        search_cap.description.contains("Search notes") && search_cap.description.contains("\"q\""),
        "capability description must include tool description and input schema: {}",
        search_cap.description
    );
    assert!(
        handle
            .router()
            .registered_bodies()
            .contains(&BodyId::new(MCP_BODY_ID))
    );

    // 2. Denied call is blocked by Valve before hitting the MCP server.
    let mut deny_action = make_action(
        "act-mcp-deny",
        "mcp.notes.secret",
        &guest,
        b"{}",
        clock.now(),
    );
    assert!(
        matches!(valve.action(&mut deny_action), DoorDecision::Refuse { .. }),
        "Valve RBAC deny rule must block mcp.notes.secret before tools/call"
    );

    // 3. Allowed call passes Valve -> builtin-mcp -> tools/call -> normal Receipt (taint=Untrusted).
    let mut allow_action = make_action(
        "act-mcp-allow",
        "mcp.notes.search",
        &guest,
        br#"{"q":"hello"}"#,
        clock.now(),
    );
    assert!(matches!(
        valve.action(&mut allow_action),
        DoorDecision::Allow
    ));
    handle
        .router()
        .dispatch_action_for_soul(allow_action, None)
        .await;

    let mut found = None;
    for _ in 0..50 {
        let events = handle.read_events().await.unwrap_or_default();
        if let Some(ev) = events.into_iter().find(|e| {
            e.kind == EventKind::Receipt
                && matches!(
                    &e.detail,
                    Some(EventDetail::Receipt { capability_id, .. })
                        if capability_id.as_str() == "mcp.notes.search"
                )
        }) {
            found = Some(ev);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let receipt_ev = found.expect("normal receipt event recorded for mcp.notes.search");
    assert_eq!(receipt_ev.taint, Taint::Untrusted);
    let Some(EventDetail::Receipt { outcome, .. }) = receipt_ev.detail else {
        panic!("expected receipt detail");
    };
    assert_eq!(outcome, ReceiptOutcome::Done);
    let detail: Value =
        serde_json::from_slice(receipt_ev.payload.as_bytes()).unwrap_or_else(|_| json!({}));
    assert_eq!(detail["content"][0]["text"], json!("mcp-ok"));

    rt.shutdown().await;
}
