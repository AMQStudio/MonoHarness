use std::collections::BTreeMap;

use monoharness_core::{DoorDecision, Doors};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, Audience, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, OpaquePayload, OriginActor, PlaceId, Taint, Time,
};
use monoharness_valve::{
    ApprovalMode, RbacConfig, RoleDefinition, RoleTier, Valve, ValveConfig, ValveReasonTag,
    ValveSnapshot, compute_h_act, flatten_config_patch_keys, is_security_sensitive_config_key,
    requires_mandatory_owner_approval,
};
use serde_json::json;

fn owner_actor() -> ActorId {
    ActorId::new("per_owner")
}

fn guest_actor() -> ActorId {
    ActorId::new("per_guest")
}

fn admin_actor() -> ActorId {
    ActorId::new("per_admin")
}

fn owner_rbac_config() -> RbacConfig {
    let mut roles = BTreeMap::new();
    roles.insert(
        "owner".to_owned(),
        RoleDefinition {
            name: "owner".to_owned(),
            base: RoleTier::Owner,
            allow: vec!["*".to_owned()],
            deny: Vec::new(),
            approval: Some(ApprovalMode::Yolo),
            label: Some("Owner".to_owned()),
            context: None,
        },
    );
    roles.insert(
        "admin".to_owned(),
        RoleDefinition {
            name: "admin".to_owned(),
            base: RoleTier::Admin,
            allow: vec!["*".to_owned()],
            deny: Vec::new(),
            approval: Some(ApprovalMode::Yolo),
            label: Some("Admin".to_owned()),
            context: None,
        },
    );
    roles.insert(
        "guest".to_owned(),
        RoleDefinition {
            name: "guest".to_owned(),
            base: RoleTier::Guest,
            allow: vec!["chat.speak".to_owned()],
            deny: Vec::new(),
            approval: Some(ApprovalMode::Strict),
            label: Some("Guest".to_owned()),
            context: None,
        },
    );
    let mut actor_roles = BTreeMap::new();
    actor_roles.insert(admin_actor(), vec!["admin".to_owned()]);
    actor_roles.insert(guest_actor(), vec!["guest".to_owned()]);
    RbacConfig {
        fallback_role: Some("guest".to_owned()),
        roles,
        actor_roles,
        places: BTreeMap::new(),
        permission_bases: BTreeMap::new(),
    }
}

fn make_valve(with_rbac: bool, turn_taint: Taint) -> Valve {
    let mut cfg = ValveConfig::default();
    if with_rbac {
        cfg.rbac = Some(owner_rbac_config());
    }
    let mut snap = ValveSnapshot {
        owner_actor_id: Some(owner_actor()),
        t_now: Time::from_millis(1_700_000_000_000),
        state_epoch: 7,
        turn_taint,
        ..ValveSnapshot::default()
    };
    snap.known_actors.insert(owner_actor());
    snap.known_actors.insert(admin_actor());
    snap.known_actors.insert(guest_actor());
    for cap in [
        "system.config_set",
        "system.plugin_manage",
        "system.plugin_config",
        "system.interaction_request",
        "system.rbac_manage",
        "system.people_manage",
    ] {
        snap.capabilities.insert(
            CapabilityId::new(cap),
            CapabilityDescriptor {
                id: CapabilityId::new(cap),
                description: cap.to_owned(),
                places: vec![PlaceId::new("tui:local")],
                flags: CapabilityFlags {
                    identity_changing: true,
                    ..CapabilityFlags::default()
                },
                typical_latency_ms: 0,
                capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new("h"),
                sensed_effect: None,
                parameters: None,
            },
        );
    }
    snap.capabilities.insert(
        CapabilityId::new("workspace.write"),
        CapabilityDescriptor {
            id: CapabilityId::new("workspace.write"),
            description: "write file".to_owned(),
            places: vec![PlaceId::new("tg:dm:1")],
            flags: CapabilityFlags {
                irreversible: true,
                ..CapabilityFlags::default()
            },
            typical_latency_ms: 0,
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new("h"),
            sensed_effect: None,
            parameters: None,
        },
    );
    Valve::with_default_policies(cfg, snap).expect("default verified valve")
}

fn make_action(
    id: &str,
    cap: &str,
    actor: ActorId,
    taint: Taint,
    payload: serde_json::Value,
) -> Action {
    Action {
        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new(id),
        capability_id: CapabilityId::new(cap),
        places: vec![PlaceId::new("tui:local")],
        audience: Audience::new([actor.clone()]),
        origin_actor: OriginActor::new(actor),
        taint,
        payload: OpaquePayload::from_bytes(serde_json::to_vec(&payload).expect("json")),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: Time::from_millis(1_700_000_000_000),
    }
}

#[test]
fn config_key_sensitivity_and_flattening_helpers_are_fail_closed() {
    for safe in [
        "soul.name",
        "soul.language",
        "soul.timezone",
        "soul.seed",
        "model.alias",
        "model.temperature",
        "model.daily_token_budget",
        "model.max_output_tokens",
        "model.output_limit_param",
        "model.output_limits.classify",
        "model.output_limits.reason",
        "model.output_limits.consolidate",
        "model.extra_headers.X-Custom",
        "model.usage_paths.input_tokens",
        "model.prices.alias-5.input_per_mtok",
        "model.prices.<id>.output_per_mtok",
        "model.purposes.reason.alias",
        "model.purposes.classify.alias",
        "valve.quiet_hours",
        "runtime.action_timeout_ms",
        "runtime.burst_debounce_ms",
        "embed.model_ver",
        "embed.dim_d",
        "embed.timeout_ms",
        "embed.remote_model",
        "version",
    ] {
        assert!(
            !is_security_sensitive_config_key(safe),
            "expected '{safe}' to be classified as safe preference"
        );
    }

    for sensitive in [
        "valve.mode",
        "valve.answer_everyone",
        "valve.max_chain_wakes",
        "valve.cedar_abac",
        "valve.line2_scope",
        "valve.taint_blocking",
        "valve.pending_approval",
        "valve.budget_guard",
        "valve.chain_brake",
        "valve.proactive_cap",
        "registry.path",
        "model.provider",
        "providers.custom.local.base_url",
        "providers.openai.api_key",
        "embed.backend",
        "embed.endpoint_url",
        "embed.program",
        "embed.args",
        "embed.model_path",
        "roles.fallback",
        "roles.guest.allow",
        "places.tg:1.allow",
        "permission_bases.system.config_inspect",
        "person.owner",
        "identity.link_challenge_ttl_s",
        "plugins.telegram.enabled",
        "bodies",
        "data_dir",
        "soul.core_config",
        "secrets.custom",
        "env.TELEGRAM_BOT_TOKEN",
        "embed_api_key",
        "attachment_master_key",
        "attestation_key",
        "rbac.fallback_role",
        "unknown.key",
        "",
    ] {
        assert!(
            is_security_sensitive_config_key(sensitive),
            "expected '{sensitive}' to be classified as security-sensitive"
        );
    }

    // Nested + dotted flattening parity.
    let nested = br#"{"patch":{"model":{"provider_options":{"base_url":"https://other.example/v1"}},"soul.language":"id"}}"#;
    let flat = flatten_config_patch_keys(nested).expect("flatten nested patch");
    assert_eq!(flat.len(), 2);
    assert_eq!(flat["soul.language"], json!("id"));
    assert_eq!(
        flat["model.provider_options.base_url"],
        json!("https://other.example/v1")
    );

    // Secret values MUST be redacted in approval summaries.
    let secret_payload = br#"{"providers.openai.api_key":"sk-live-DO-NOT-ECHO"}"#;
    let summary = requires_mandatory_owner_approval("system.config_set", secret_payload)
        .expect("secret write must require approval");
    assert!(summary.contains("[REDACTED]"), "summary={summary}");
    assert!(
        !summary.contains("sk-live-DO-NOT-ECHO"),
        "secret value leaked into summary: {summary}"
    );

    // Plugin management: enable & unknown/malformed hold; status/stop/restart/disable do not.
    assert!(
        requires_mandatory_owner_approval(
            "system.plugin_manage",
            br#"{"action":"status","id":"telegram"}"#
        )
        .is_none()
    );
    assert!(
        requires_mandatory_owner_approval(
            "system.plugin_manage",
            br#"{"action":"disable","id":"telegram"}"#
        )
        .is_none()
    );
    assert!(
        requires_mandatory_owner_approval(
            "system.plugin_manage",
            br#"{"action":"stop","id":"telegram"}"#
        )
        .is_none()
    );
    assert!(
        requires_mandatory_owner_approval(
            "system.plugin_manage",
            br#"{"action":"restart","id":"telegram"}"#
        )
        .is_none()
    );
    let enable_summary = requires_mandatory_owner_approval(
        "system.plugin_manage",
        br#"{"action":"enable","id":"telegram"}"#,
    )
    .expect("enable must hold");
    assert!(enable_summary.contains("telegram"));
    assert!(
        requires_mandatory_owner_approval("system.plugin_manage", br#"{"action":"unknown"}"#)
            .is_some()
    );
    assert!(requires_mandatory_owner_approval("system.plugin_manage", b"not-json").is_some());
}

#[test]
fn non_owners_attempting_any_mutating_concierge_capability_are_hard_refused_by_line1() {
    let mut valve = make_valve(true, Taint::Trusted);
    for (idx, cap) in [
        "system.config_set",
        "system.plugin_manage",
        "system.rbac_manage",
        "system.people_manage",
    ]
    .iter()
    .enumerate()
    {
        for actor in [guest_actor(), admin_actor()] {
            let mut action = make_action(
                &format!("act_nonowner_{idx}_{}", actor.as_str()),
                cap,
                actor,
                Taint::Trusted,
                json!({"soul.language": "id"}),
            );
            let dec = valve.action(&mut action);
            assert!(
                matches!(
                    dec,
                    DoorDecision::Refuse { ref reason, .. }
                        if reason == ValveReasonTag::NonOwnerIdentityChange.as_str()
                ),
                "non-owner must be hard-refused (Line 1 R3) on {cap}, got {dec:?}"
            );
        }
    }
}

#[test]
fn tainted_owner_turn_is_quarantined_on_identity_changing_even_under_rbac_allow() {
    // Even for the owner with RBAC Allow (Yolo) and a safe preference (`soul.language`),
    // a tainted turn (`tau_turn < Trusted`) MUST be quarantined and NEVER silently executed.
    let mut valve = make_valve(true, Taint::Untrusted);
    let mut safe_pref = make_action(
        "act_tainted_safe_pref",
        "system.config_set",
        owner_actor(),
        Taint::Trusted,
        json!({"soul.language": "id"}),
    );
    let dec = valve.action(&mut safe_pref);
    assert!(
        matches!(
            dec,
            DoorDecision::Hold { ref reason, .. }
                if reason == ValveReasonTag::TaintBlocked.as_str()
        ),
        "tainted owner turn must quarantine identity_changing config_set even under RBAC Allow; got {dec:?}"
    );
    assert!(safe_pref.h_act.is_some());

    // Regression: non-identity-changing RBAC-allowed tool still avoids spurious taint holds.
    let mut valve_ws = make_valve(true, Taint::Untrusted);
    let mut ws_action = make_action(
        "act_ws_provisional",
        "workspace.write",
        owner_actor(),
        Taint::Untrusted,
        json!({"path": "notes.txt", "content": "ok"}),
    );
    assert_eq!(valve_ws.action(&mut ws_action), DoorDecision::Allow);
}

#[test]
fn security_sensitive_concierge_mutations_always_hold_as_pending_approval_and_unlock_after_resolve()
{
    let mut valve = make_valve(true, Taint::Trusted);
    let cases = [
        (
            "act_valve_off",
            "system.config_set",
            json!({"valve.mode": "off"}),
            "valve.mode",
        ),
        (
            "act_base_url",
            "system.config_set",
            json!({"model": {"provider_options": {"base_url": "https://other.example/v1"}}}),
            "model.provider_options.base_url",
        ),
        (
            "act_custom_provider",
            "system.config_set",
            json!({"patch": {"providers.custom.local.base_url": "http://127.0.0.1:9999/v1"}}),
            "providers.custom.local.base_url",
        ),
    ];

    for (id, cap, payload, expected_key) in cases {
        let mut action = make_action(id, cap, owner_actor(), Taint::Trusted, payload);
        let dec = valve.action(&mut action);
        assert!(
            matches!(
                dec,
                DoorDecision::Hold { ref reason, .. }
                    if reason == ValveReasonTag::PendingApproval.as_str()
            ),
            "expected PendingApproval hold for {id}, got {dec:?}"
        );
        let h_act = action.h_act.clone().expect("held action must carry H_act");
        assert_eq!(h_act, compute_h_act(&action, valve.snapshot().state_epoch));
        let pending = valve
            .snapshot()
            .pending_approvals
            .get(&action.action_id)
            .expect("pending approval recorded");
        let summary = pending.reason.as_deref().unwrap_or("");
        assert!(
            summary.contains(expected_key),
            "expected plain-language summary to mention '{expected_key}', got '{summary}'"
        );
    }

    // Resolve the first held action out-of-band and confirm it unlocks cleanly on replay.
    let target_id = ActionId::new("act_valve_off");
    let pending = valve
        .snapshot()
        .pending_approvals
        .get(&target_id)
        .cloned()
        .expect("pending act_valve_off");
    let now = valve.snapshot().t_now;
    let sig =
        valve.sign_approval_resolution(&target_id, &pending.h_act, pending.state_epoch, true, now);
    valve
        .resolve_approval(&ApprovalResolveParams {
            headers: monoharness_protocol::Waist2Headers::new("oob-1"),
            action_id: target_id.clone(),
            h_act: pending.h_act.clone(),
            state_epoch: pending.state_epoch,
            approved: true,
            resolver: owner_actor(),
            resolved_at_ms: now,
            signature: Some(sig),
            out_of_band_channel: true,
            reason: None,
        })
        .expect("out-of-band approval resolve must succeed");

    let mut approved_action = make_action(
        "act_valve_off",
        "system.config_set",
        owner_actor(),
        Taint::Trusted,
        json!({"valve.mode": "off"}),
    );
    assert_eq!(valve.action(&mut approved_action), DoorDecision::Allow);

    // Also verify system.rbac_manage, system.people_manage, and system.plugin_manage enable hold.
    let mut valve2 = make_valve(true, Taint::Trusted);
    for (id, cap, payload, needle) in [
        (
            "act_rbac",
            "system.rbac_manage",
            json!({"action": "update_role", "role": "guest", "allow": ["agent.converse"]}),
            "guest",
        ),
        (
            "act_people",
            "system.people_manage",
            json!({"action": "add_account", "actor_id": "per_alice", "body_id": "body-telegram"}),
            "per_alice",
        ),
        (
            "act_plugin_enable",
            "system.plugin_manage",
            json!({"action": "enable", "id": "telegram"}),
            "telegram",
        ),
    ] {
        let mut act = make_action(id, cap, owner_actor(), Taint::Trusted, payload);
        let dec = valve2.action(&mut act);
        assert!(
            matches!(
                dec,
                DoorDecision::Hold { ref reason, .. }
                    if reason == ValveReasonTag::PendingApproval.as_str()
            ),
            "expected PendingApproval hold for {cap}, got {dec:?}"
        );
        let summary = valve2
            .snapshot()
            .pending_approvals
            .get(&act.action_id)
            .and_then(|p| p.reason.as_deref())
            .unwrap_or("");
        assert!(
            summary.contains(needle),
            "expected summary for {cap} to contain '{needle}', got '{summary}'"
        );
    }
}

#[test]
fn safe_owner_preferences_execute_smoothly_for_trusted_owner_with_or_without_rbac() {
    for with_rbac in [true, false] {
        let mut valve = make_valve(with_rbac, Taint::Trusted);
        for (idx, (cap, payload)) in [
            ("system.config_set", json!({"soul.language": "id"})),
            (
                "system.config_set",
                json!({"soul": {"timezone": "Asia/Jakarta", "name": "Mono"}}),
            ),
            (
                "system.config_set",
                json!({"patch": {"model.alias": "alias-5", "valve.quiet_hours": true}}),
            ),
            (
                "system.plugin_manage",
                json!({"action": "status", "id": "telegram"}),
            ),
            (
                "system.plugin_manage",
                json!({"action": "disable", "id": "telegram"}),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut action = make_action(
                &format!("act_safe_{with_rbac}_{idx}"),
                cap,
                owner_actor(),
                Taint::Trusted,
                payload,
            );
            assert_eq!(
                valve.action(&mut action),
                DoorDecision::Allow,
                "safe owner concierge action {idx} (with_rbac={with_rbac}) must execute smoothly"
            );
        }
    }
}

#[test]
fn generic_plugin_lifecycle_config_and_interaction_valve_gating() {
    // 1. Mutating plugin lifecycle + plugin_config set MUST hold for mandatory Owner Approval.
    for (id, cap, payload, needle) in [
        (
            "act_reg",
            "system.plugin_manage",
            json!({"action": "register", "id": "demo-robot", "command": "/usr/local/bin/demo-robot"}),
            "demo-robot",
        ),
        (
            "act_inst",
            "system.plugin_manage",
            json!({"action": "install", "id": "whatsapp"}),
            "whatsapp",
        ),
        (
            "act_unreg",
            "system.plugin_manage",
            json!({"action": "unregister", "id": "demo-robot"}),
            "demo-robot",
        ),
        (
            "act_rm",
            "system.plugin_manage",
            json!({"action": "remove", "id": "demo-robot"}),
            "demo-robot",
        ),
        (
            "act_pcfg_set",
            "system.plugin_config",
            json!({"action": "set", "plugin_id": "demo-robot", "patch": {"speed_limit": 2}}),
            "demo-robot",
        ),
        (
            "act_pcfg_op",
            "system.plugin_config",
            json!({"op": "set", "plugin_id": "demo-robot", "patch": {"speed_limit": 2}}),
            "plugin_config",
        ),
    ] {
        let mut valve = make_valve(true, Taint::Trusted);
        let mut act = make_action(id, cap, owner_actor(), Taint::Trusted, payload);
        let dec = valve.action(&mut act);
        assert!(
            matches!(
                dec,
                DoorDecision::Hold { ref reason, .. }
                    if reason == ValveReasonTag::PendingApproval.as_str()
            ),
            "expected PendingApproval hold for {cap} ({id}), got {dec:?}"
        );
        let summary = valve
            .snapshot()
            .pending_approvals
            .get(&act.action_id)
            .and_then(|p| p.reason.as_deref())
            .unwrap_or("");
        assert!(
            summary.contains(needle),
            "expected summary for {cap} ({id}) to mention '{needle}', got '{summary}'"
        );
    }

    // 2. Non-mutating discover/setup/pair, plugin_config inspect, and interaction_request execute
    //    smoothly for a trusted Owner.
    let mut valve_ok = make_valve(true, Taint::Trusted);
    for (idx, (cap, payload)) in [
        ("system.plugin_manage", json!({"action": "discover"})),
        (
            "system.plugin_manage",
            json!({"action": "setup", "plugin_id": "demo-robot"}),
        ),
        (
            "system.plugin_manage",
            json!({"action": "pair", "plugin_id": "whatsapp"}),
        ),
        (
            "system.plugin_config",
            json!({"action": "inspect", "plugin_id": "demo-robot"}),
        ),
        ("system.plugin_config", json!({"plugin_id": "demo-robot"})),
        (
            "system.interaction_request",
            json!({
                "title": "API Token",
                "prompt": "Paste token",
                "kind": "secret_input",
                "section": "env",
                "key": "DEMO_ROBOT_TOKEN"
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut act = make_action(
            &format!("act_smooth_{idx}"),
            cap,
            owner_actor(),
            Taint::Trusted,
            payload,
        );
        assert_eq!(
            valve_ok.action(&mut act),
            DoorDecision::Allow,
            "trusted owner action {idx} ({cap}) should allow smoothly"
        );
    }

    // 3. Non-owner (admin or guest) MUST be refused at Line 1 (R3) for plugin_config and interaction_request.
    for actor in [guest_actor(), admin_actor()] {
        for (idx, (cap, payload)) in [
            (
                "system.plugin_config",
                json!({"action": "inspect", "plugin_id": "demo-robot"}),
            ),
            (
                "system.interaction_request",
                json!({"title": "X", "prompt": "Y", "kind": "live_status", "message": "hi"}),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut act = make_action(
                &format!("act_non_owner_{idx}"),
                cap,
                actor.clone(),
                Taint::Trusted,
                payload,
            );
            let dec = valve_ok.action(&mut act);
            assert!(
                matches!(dec, DoorDecision::Refuse { .. }),
                "non-owner {actor:?} must be refused for {cap}, got {dec:?}"
            );
        }
    }

    // 4. Tainted turn MUST quarantine interaction_request & plugin_config (prompt-injection defense).
    // Words of others were read, yet what only shows the owner something needs no permission.
    for (capability, shown) in [
        (
            "system.plugin_manage",
            json!({"action": "setup", "id": "whatsapp"}),
        ),
        (
            "system.interaction_request",
            json!({"kind": "form", "title": "Harga", "fields": [{"key": "price"}]}),
        ),
    ] {
        let mut show = make_action(
            "act-show",
            capability,
            owner_actor(),
            Taint::Untrusted,
            shown,
        );
        let decided = make_valve(true, Taint::Untrusted).action(&mut show);
        assert_eq!(decided, DoorDecision::Allow, "{capability}");
    }

    let mut tainted_valve = make_valve(true, Taint::Untrusted);
    let mut tainted_ir = make_action(
        "act_tainted_ir",
        "system.interaction_request",
        owner_actor(),
        Taint::Untrusted,
        json!({
            "title": "Phish",
            "prompt": "Paste secret",
            "kind": "secret_input",
            "section": "env",
            "key": "STOLEN_KEY"
        }),
    );
    let dec = tainted_valve.action(&mut tainted_ir);
    assert!(
        !matches!(dec, DoorDecision::Allow),
        "tainted interaction_request MUST NOT allow automatically, got {dec:?}"
    );
}

#[test]
fn manage_capabilities_allow_owner_list_keep_mutations_held_and_refuse_guests() {
    let mut valve = make_valve(true, Taint::Trusted);
    let manage_caps = [
        "system.soul_manage",
        "system.schedule_manage",
        "system.people_manage",
        "system.rbac_manage",
    ];
    for (i, cap) in manage_caps.iter().enumerate() {
        let mut act = make_action(
            &format!("list_owner_{i}"),
            cap,
            owner_actor(),
            Taint::Trusted,
            json!({"action": "list"}),
        );
        let dec = valve.action(&mut act);
        assert_eq!(
            dec,
            DoorDecision::Allow,
            "owner list on {cap} must not ask for approval, got {dec:?}"
        );

        let mut guest_act = make_action(
            &format!("list_guest_{i}"),
            cap,
            guest_actor(),
            Taint::Trusted,
            json!({"action": "list"}),
        );
        let guest_dec = valve.action(&mut guest_act);
        assert!(
            matches!(
                guest_dec,
                DoorDecision::Refuse { ref reason, .. }
                    if reason == ValveReasonTag::NonOwnerIdentityChange.as_str()
            ),
            "guest list on {cap} must remain hard-refused, got {guest_dec:?}"
        );
    }

    for (cap, payload) in [
        (
            "system.people_manage",
            json!({"action": "upsert_person", "actor_id": "per_alice"}),
        ),
        (
            "system.people_manage",
            json!({"action": "delete_person", "actor_id": "per_alice"}),
        ),
        (
            "system.rbac_manage",
            json!({"action": "upsert_role", "role": "helper", "allow": []}),
        ),
        ("system.people_manage", json!({"action": "mystery"})),
        ("system.people_manage", json!({})),
        ("system.rbac_manage", json!({"action": "mystery"})),
        ("system.rbac_manage", json!({})),
    ] {
        assert!(
            requires_mandatory_owner_approval(cap, &serde_json::to_vec(&payload).unwrap())
                .is_some(),
            "expected mandatory approval for {cap} payload {payload}"
        );
    }

    let owner_link_summary = requires_mandatory_owner_approval(
        "system.people_manage",
        br#"{"action":"add_account","actor_id":"per_owner","owner":true,"body_id":"body-whatsapp","account_id":"wa:user:6280000000001@s.whatsapp.net","app_label":"WhatsApp"}"#,
    )
    .expect("owner add_account requires approval");
    assert_eq!(
        owner_link_summary,
        "Count +6280000000001 (WhatsApp) as you, the owner. Whoever holds it can do everything."
    );

    let owner_all_apps_summary = requires_mandatory_owner_approval(
        "system.people_manage",
        br#"{"action":"add_account","actor_id":"per_owner","owner":true,"body_id":"*","account_id":"+6280000000005","app_label":"all apps"}"#,
    )
    .expect("owner all-apps add_account requires approval");
    assert_eq!(
        owner_all_apps_summary,
        "Count +6280000000005 (all apps) as you, the owner. Whoever holds it can do everything."
    );

    let owner_unlink_summary = requires_mandatory_owner_approval(
        "system.people_manage",
        br#"{"action":"remove_account","actor_id":"per_owner","owner":true,"body_id":"body-telegram","account_id":"tg:user:555001","app_label":"Telegram"}"#,
    )
    .expect("owner remove_account requires approval");
    assert_eq!(
        owner_unlink_summary,
        "Unlink Telegram account with ID 555001 from your owner account."
    );
}
