//! End-to-end integration tests for the built-in Gateway config concierge body
//! (`builtin-concierge`, Tasks 3.1–3.4 of OpenSpec Change `agent-config-concierge`).

use crate::fixtures::{runtime_options, start_runtime};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use monoharness_core::{EventDetail, EventKind, EventRecord, Input, LogSeq, ModelPurpose};
use monoharness_gateway::{
    BodyTransportConfig, CAP_CONFIG_INSPECT, CAP_CONFIG_SET, CAP_INTERACTION_REQUEST,
    CAP_PEOPLE_MANAGE, CAP_PLUGIN_CONFIG, CAP_PLUGIN_MANAGE, CAP_RBAC_MANAGE, CAP_SCHEDULE_MANAGE,
    CAP_SKILL_READ, CAP_SOUL_MANAGE, CAP_STATUS_DIAGNOSE, CAP_SUBSCRIPTION_INFO, CONCIERGE_BODY_ID,
    CONCIERGE_PLACE_ID, Clock, GatewayConfig, GatewayOptions, GatewayOwner, GatewayRuntime,
    GatewaySeams, IdentityResolver, InteractionState, OwnerMode, OwnerParams, PersonAccountConfig,
    PersonMappingConfig, PluginConfig, PluginEnvContext, PluginKind, PluginSupervisor,
    RestartPolicy, RunLog, ValveDoorController, VirtualClock, build_valve_config,
    build_valve_snapshot, friendly_capability_label, write_default_config,
};
use monoharness_protocol::{
    ActionId, ActorId, ApprovalResolveParams, Audience, BodyId, CapabilityKind, OpaquePayload,
    Percept, PlaceId, ReceiptOutcome, Taint, Time, Waist2Headers,
};
use monoharness_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider, ScriptedReply,
};
use monoharness_valve::{
    ApprovalMode, PERMISSION_AGENT_CONVERSE, RbacConfig, RoleDefinition, RoleTier, Valve,
    default_test_approval_mac_key, sign_approval_resolution,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const OWNER_ID: &str = "per_owner";
const GUEST_ID: &str = "per_guest";
const ADMIN_ID: &str = "per_admin";
const OWNER_PLACE: &str = "cli:terminal";

fn test_dir(prefix: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target")
}

/// Trigger-matched scripted model provider that fires each programmed action ONCE for its
/// matching user percept (ignoring follow-up Receipt wakes) and captures every `ModelRequest`.
struct QueueScriptedProvider {
    rules: StdMutex<Vec<ScriptedRule>>,
    captured: Arc<StdMutex<Vec<ModelRequest>>>,
    thinks_ms: std::sync::atomic::AtomicU64,
    /// What it says when it is asked to classify something.
    classifies: StdMutex<Option<String>>,
}

struct ScriptedRule {
    marker: String,
    reply: String,
    fired: bool,
    /// When false, match only the `[TRIGGER]` block (ignores recalled memories in
    /// follow-up Receipt and Monitor wakes). When true, match the full Reason prompt
    /// (excluding background `system:night_sleep_fallback` wakes) so multi-step tests
    /// can chain acts across follow-up Receipt wakes.
    match_full_prompt: bool,
}

impl QueueScriptedProvider {
    fn new(captured: Arc<StdMutex<Vec<ModelRequest>>>) -> Self {
        Self {
            rules: StdMutex::new(Vec::new()),
            captured,
            thinks_ms: Default::default(),
            classifies: Default::default(),
        }
    }

    fn when_prompt_emit_act(
        &self,
        prompt_marker: &str,
        capability_id: &str,
        place: &str,
        people: &[&str],
        payload_json: &Value,
    ) {
        self.push_rule(
            prompt_marker,
            capability_id,
            place,
            people,
            payload_json,
            false,
        );
    }

    fn when_turn_emit_act(
        &self,
        prompt_marker: &str,
        capability_id: &str,
        place: &str,
        people: &[&str],
        payload_json: &Value,
    ) {
        self.push_rule(
            prompt_marker,
            capability_id,
            place,
            people,
            payload_json,
            true,
        );
    }

    fn push_rule(
        &self,
        prompt_marker: &str,
        capability_id: &str,
        place: &str,
        people: &[&str],
        payload_json: &Value,
        match_full_prompt: bool,
    ) {
        let payload_bytes: Vec<u8> = payload_json.to_string().into_bytes();
        let reply = json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [
                {
                    "act": "act",
                    "capability_id": capability_id,
                    "places": [place],
                    "people": people,
                    "payload": payload_bytes,
                    "motivation": 4,
                    "confidence_0_20": 18,
                    "used_ids": [],
                    "expected": null,
                    "domain": null
                }
            ]
        })
        .to_string();
        self.rules.lock().expect("rules").push(ScriptedRule {
            marker: prompt_marker.to_owned(),
            reply,
            fired: false,
            match_full_prompt,
        });
    }
}

impl ModelProvider for QueueScriptedProvider {
    fn provider_name(&self) -> &'static str {
        "queue_scripted"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let thinks = self.thinks_ms.load(std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(thinks));
        self.captured
            .lock()
            .expect("captured")
            .push(request.clone());
        let prompt = flatten_prompt(request);
        let matched = if request.purpose == ModelPurpose::Reason {
            let trigger = trigger_section(&prompt);
            let is_monitor_wake = trigger.contains("system:night_sleep_fallback");
            let mut rules = self.rules.lock().expect("rules");
            rules.iter_mut().find_map(|rule| {
                if rule.fired {
                    return None;
                }
                let hit = if rule.match_full_prompt {
                    !is_monitor_wake && prompt.contains(rule.marker.as_str())
                } else {
                    trigger.contains(rule.marker.as_str())
                };
                if hit {
                    rule.fired = true;
                    Some(rule.reply.clone())
                } else {
                    None
                }
            })
        } else if request.purpose == ModelPurpose::Classify {
            self.classifies.lock().expect("classifies").clone()
        } else {
            None
        };
        let text = matched.unwrap_or_else(|| {
            r#"{"protocol_version":{"major":1,"minor":0},"acts":[]}"#.to_owned()
        });
        ScriptedModelProvider::from_replies([ScriptedReply::text(text)]).invoke(request)
    }
}

fn parse_receipt_payload(bytes: &[u8]) -> (Option<String>, Value) {
    let raw = String::from_utf8_lossy(bytes);
    let trimmed = raw.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        let code = val.get("code").and_then(Value::as_str).map(str::to_owned);
        return (code, val);
    }
    if let Some((prefix, rest)) = trimmed.split_once(": ") {
        if let Ok(val) = serde_json::from_str::<Value>(rest.trim()) {
            let code = val
                .get("code")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| Some(prefix.trim().to_owned()));
            return (code, val);
        }
        return (Some(prefix.trim().to_owned()), json!({ "raw": trimmed }));
    }
    (None, json!({ "raw": trimmed }))
}

fn flatten_prompt(req: &ModelRequest) -> String {
    req.messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            MessagePart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Returns only the `[TRIGGER]...[/TRIGGER]` block so scripted rules fire solely for
/// the wake's own trigger event and never match recalled memories in background/monitor wakes.
fn trigger_section(prompt: &str) -> &str {
    let Some(start) = prompt.rfind("[TRIGGER]\n") else {
        return "";
    };
    let rest = &prompt[start + "[TRIGGER]\n".len()..];
    match rest.find("[/TRIGGER]") {
        Some(end) => &rest[..end],
        None => rest,
    }
}

fn build_rbac_with_guest_and_admin(
    extra_permission_bases: &[(&str, Option<RoleTier>)],
) -> RbacConfig {
    let mut roles = BTreeMap::new();
    roles.insert(
        "guest".to_owned(),
        RoleDefinition {
            name: "guest".to_owned(),
            base: RoleTier::Guest,
            allow: vec![
                PERMISSION_AGENT_CONVERSE.to_owned(),
                "chat.speak".to_owned(),
            ],
            deny: Vec::new(),
            approval: Some(ApprovalMode::Default),
            label: Some("Guest".to_owned()),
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
            approval: Some(ApprovalMode::Default),
            label: Some("Admin".to_owned()),
            context: None,
        },
    );
    let mut actor_roles = BTreeMap::new();
    actor_roles.insert(ActorId::new(ADMIN_ID), vec!["admin".to_owned()]);
    let mut permission_bases = BTreeMap::new();
    for (cap, tier) in extra_permission_bases {
        permission_bases.insert((*cap).to_owned(), *tier);
    }
    RbacConfig {
        fallback_role: Some("guest".to_owned()),
        roles,
        actor_roles,
        places: BTreeMap::new(),
        permission_bases,
    }
}

struct ConciergeHarness {
    _dir: TempDir,
    config_path: PathBuf,
    secrets_path: PathBuf,
    rt: GatewayRuntime,
    owner: Arc<GatewayOwner>,
    provider: Arc<QueueScriptedProvider>,
    captured: Arc<StdMutex<Vec<ModelRequest>>>,
    mac_key: [u8; 32],
    clock: Arc<VirtualClock>,
}

impl ConciergeHarness {
    async fn boot(
        mut cfg: GatewayConfig,
        secrets_toml: Option<&str>,
        plugins: Vec<PluginConfig>,
    ) -> Self {
        let dir = test_dir("concierge-");
        let config_path = dir.path().join("monoharness.toml");
        let secrets_path = dir.path().join("secrets.toml");

        cfg.model.model = "scripted-concierge".to_owned();
        cfg.runtime.burst_debounce_ms = 0;
        cfg.runtime.action_timeout_ms = 5_000;
        if cfg.persons.is_empty() {
            cfg.persons.push(PersonMappingConfig {
                actor_id: ActorId::new(OWNER_ID),
                name: Some("Owner".to_owned()),
                is_owner: true,
                accounts: vec![PersonAccountConfig {
                    body_id: BodyId::new("cli"),
                    account_id: "owner-cli".to_owned(),
                }],
                roles: Vec::new(),
                limits: None,
            });
        }
        cfg.plugins = plugins.clone();
        write_default_config(&config_path, &cfg).expect("write default config");

        // Persist `[[person]]`, `[plugins.*]`, and `[roles]`/`[permission_bases]` cleanly via TOML so `config_apply` has exact initial state.
        let mut extra_toml = String::new();
        for p in &cfg.persons {
            extra_toml.push_str("\n[[person]]\n");
            extra_toml.push_str(&format!("actor_id = \"{}\"\n", p.actor_id.as_str()));
            if let Some(name) = &p.name {
                extra_toml.push_str(&format!("name = \"{name}\"\n"));
            }
            if p.is_owner {
                extra_toml.push_str("owner = true\n");
            }
            if !p.roles.is_empty() {
                let roles_list: Vec<String> = p.roles.iter().map(|r| format!("\"{r}\"")).collect();
                extra_toml.push_str(&format!("roles = [{}]\n", roles_list.join(", ")));
            }
            if !p.accounts.is_empty() {
                let accts: Vec<String> = p
                    .accounts
                    .iter()
                    .map(|a| {
                        format!(
                            "{{ body_id = \"{}\", account_id = \"{}\" }}",
                            a.body_id.as_str(),
                            a.account_id
                        )
                    })
                    .collect();
                extra_toml.push_str(&format!("accounts = [{}]\n", accts.join(", ")));
            }
        }
        for pl in &plugins {
            extra_toml.push_str(&format!("\n[plugins.{}]\n", pl.id));
            extra_toml.push_str(&format!("enabled = {}\n", pl.enabled));
            extra_toml.push_str(&format!("kind = \"{}\"\n", pl.kind.as_str()));
            if pl.managed {
                extra_toml.push_str("managed = true\n");
            }
            if pl.runtime_managed_lifecycle {
                extra_toml.push_str("runtime_managed_lifecycle = true\n");
            }
            if let BodyTransportConfig::Stdio { command, args } = &pl.transport {
                extra_toml.push_str("transport = \"stdio\"\n");
                extra_toml.push_str(&format!("command = \"{command}\"\n"));
                let args_s: Vec<String> = args.iter().map(|a| format!("\"{a}\"")).collect();
                extra_toml.push_str(&format!("args = [{}]\n", args_s.join(", ")));
            }
        }
        if let Some(rbac) = &cfg.rbac {
            extra_toml.push_str("\n[roles]\n");
            if let Some(fb) = &rbac.fallback_role {
                extra_toml.push_str(&format!("fallback = \"{fb}\"\n"));
            }
            for (name, role) in &rbac.roles {
                extra_toml.push_str(&format!("\n[roles.{name}]\n"));
                extra_toml.push_str(&format!("base = \"{}\"\n", role.base.as_str()));
                if !role.allow.is_empty() {
                    let s: Vec<String> = role.allow.iter().map(|v| format!("\"{v}\"")).collect();
                    extra_toml.push_str(&format!("allow = [{}]\n", s.join(", ")));
                }
                if !role.deny.is_empty() {
                    let s: Vec<String> = role.deny.iter().map(|v| format!("\"{v}\"")).collect();
                    extra_toml.push_str(&format!("deny = [{}]\n", s.join(", ")));
                }
            }
            if !rbac.permission_bases.is_empty() {
                extra_toml.push_str("\n[permission_bases]\n");
                for (cap, tier) in &rbac.permission_bases {
                    let v = match tier {
                        None => "owner-only",
                        Some(t) => t.as_str(),
                    };
                    extra_toml.push_str(&format!("\"{cap}\" = \"{v}\"\n"));
                }
            }
        }
        if !extra_toml.is_empty() {
            let mut full = std::fs::read_to_string(&config_path).expect("read config");
            full.push_str(&extra_toml);
            std::fs::write(&config_path, full).expect("rewrite config");
        }

        if let Some(raw_secrets) = secrets_toml {
            std::fs::write(&secrets_path, raw_secrets).expect("write secrets.toml");
        }

        let clock = Arc::new(VirtualClock::new(Time::from_millis(10_000_000)));
        let now = clock.now();
        let owner_actor = ActorId::new(OWNER_ID);
        let mac_key = default_test_approval_mac_key();
        let valve_cfg = build_valve_config(cfg.policy_sections());
        let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner_actor, now);
        snap.known_actors.insert(ActorId::new("soul"));
        snap.known_actors.insert(ActorId::new(ADMIN_ID));
        let mut valve =
            tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
                .expect("build default valve");
        valve.set_approval_attestation_key(mac_key);

        let resolver = IdentityResolver::new(
            cfg.identity.clone(),
            &cfg.persons,
            Some(dir.path().join("identity_events.jsonl")),
        )
        .expect("identity resolver");
        let seams = GatewaySeams {
            identity: Some(Arc::new(resolver)),
            ..GatewaySeams::default()
        };

        let captured = Arc::new(StdMutex::new(Vec::new()));
        let provider = Arc::new(QueueScriptedProvider::new(Arc::clone(&captured)));
        let secrets = ProviderSecrets::default();

        let rt = start_runtime(
            cfg.clone(),
            &secrets,
            ValveDoorController::new(valve),
            GatewayOptions {
                seams,
                ..runtime_options(&secrets, clock.clone(), Some(provider.clone()))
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
                rbac_enabled: cfg.rbac.is_some(),
                plugin_env: BTreeMap::new(),
            },
            Arc::clone(handle.clock()),
            runlog.clone(),
            RestartPolicy::default(),
            plugins,
        );
        let owner = Arc::new(GatewayOwner::new(OwnerParams {
            handle: handle.clone(),
            supervisor,
            runlog,
            mode: OwnerMode::Serve,
            config: cfg,
            config_path: config_path.clone(),
            secrets_path: secrets_path.clone(),
            data_dir: dir.path().to_path_buf(),
            owner_actor,
        }));
        owner.wait_concierge_ready().await;

        Self {
            _dir: dir,
            config_path,
            secrets_path,
            rt,
            owner,
            provider,
            captured,
            mac_key,
            clock,
        }
    }

    /// Sends a message once no turn works any more: one sent earlier would join that turn.
    async fn submit_percept(&self, actor: &str, place: &str, taint: Taint, text: &str) {
        crate::settled_events(self.owner.handle()).await;
        let actor_id = ActorId::new(actor);
        let mut p = Percept::minimal(
            actor_id.clone(),
            PlaceId::new(place),
            Audience::new([actor_id, ActorId::new("soul")]),
            self.clock.now(),
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        p.taint = taint;
        p.addressees = vec![ActorId::new("soul")];
        // Diagnostic bound (identifies the stalled op on hang; still fails).
        tokio::time::timeout(
            Duration::from_secs(10),
            self.owner
                .handle()
                .submit_and_wait(Input::Percept(Box::new(p))),
        )
        .await
        .expect("diagnostic timeout: submit_and_wait")
        .expect("submit percept");
    }

    async fn wait_for_events<F>(&self, mut pred: F) -> Vec<EventRecord>
    where
        F: FnMut(&[EventRecord]) -> bool,
    {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let events = self
                    .owner
                    .handle()
                    .read_events()
                    .await
                    .expect("read events");
                if pred(&events) {
                    return events;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("timed out waiting for expected event")
    }

    async fn wait_for_receipt_count(&self, expected: usize) -> Vec<EventRecord> {
        self.wait_for_events(|events| {
            events
                .iter()
                .filter(|e| e.kind == EventKind::Receipt)
                .count()
                >= expected
        })
        .await
    }

    async fn run_owner_concierge_turn(
        &self,
        cap_id: &str,
        payload: &Value,
        prompt: &str,
    ) -> (ReceiptOutcome, Option<String>, Value) {
        self.run_turn_of((OWNER_ID, OWNER_PLACE), cap_id, payload, prompt)
            .await
    }

    /// `actor` writes `prompt` in `place`, and the assistant answers it with one call.
    async fn run_turn_of(
        &self,
        (actor, place): (&str, &str),
        cap_id: &str,
        payload: &Value,
        prompt: &str,
    ) -> (ReceiptOutcome, Option<String>, Value) {
        let before_receipts = self
            .owner
            .handle()
            .read_events()
            .await
            .expect("events")
            .iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .count();

        // A connected app wraps the words in what it knows about the message.
        let app: Value = serde_json::from_str(prompt).unwrap_or_default();
        let said = app["text"].as_str().unwrap_or(prompt);
        self.provider
            .when_turn_emit_act(said, cap_id, CONCIERGE_PLACE_ID, &[actor], payload);
        self.submit_percept(actor, place, Taint::Trusted, prompt)
            .await;

        let events = self.wait_for_receipt_count(before_receipts + 1).await;
        Self::extract_receipt_outcome(&events, before_receipts, "new receipt event")
    }

    fn extract_receipt_outcome(
        events: &[EventRecord],
        receipt_idx: usize,
        expect_msg: &str,
    ) -> (ReceiptOutcome, Option<String>, Value) {
        let receipt_ev = events
            .iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .nth(receipt_idx)
            .expect(expect_msg);
        match &receipt_ev.detail {
            Some(EventDetail::Receipt {
                outcome,
                reason_code,
                detail,
                ..
            }) => {
                let (code, mut detail_val) = parse_receipt_payload(receipt_ev.payload.as_bytes());
                if detail_val.get("raw").and_then(Value::as_str) == Some("") {
                    let door_verdicts: Vec<String> = events
                        .iter()
                        .filter_map(|e| match &e.detail {
                            Some(EventDetail::DoorVerdict {
                                door,
                                rule,
                                verdict,
                                ..
                            }) => Some(format!("{door:?}:{rule}:{verdict}")),
                            _ => None,
                        })
                        .collect();
                    detail_val = json!({
                        "reason_code": reason_code,
                        "detail": detail,
                        "door_verdicts": door_verdicts,
                    });
                }
                (*outcome, code.or_else(|| reason_code.clone()), detail_val)
            }
            other => panic!("expected Receipt detail, got {other:?}"),
        }
    }

    async fn run_owner_concierge_turn_approved(
        &self,
        cap_id: &str,
        payload: &Value,
        prompt: &str,
    ) -> (ReceiptOutcome, Option<String>, Value) {
        let before_receipts = self
            .owner
            .handle()
            .read_events()
            .await
            .expect("events")
            .iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .count();

        let first = self.run_owner_concierge_turn(cap_id, payload, prompt).await;
        if first.0 != ReceiptOutcome::Held {
            return first;
        }
        self.approve_latest_pending().await;
        let events = self.wait_for_receipt_count(before_receipts + 2).await;
        Self::extract_receipt_outcome(&events, before_receipts + 1, "post-approval receipt event")
    }

    async fn approve_latest_pending(
        &self,
    ) -> monoharness_gateway::governance::PendingApprovalEntry {
        self.answer_latest_pending(true).await
    }

    async fn answer_latest_pending(
        &self,
        approved: bool,
    ) -> monoharness_gateway::governance::PendingApprovalEntry {
        let pending = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let list = self
                    .owner
                    .approvals_pending()
                    .await
                    .expect("approvals_pending");
                if let Some(last) = list.last() {
                    return last.clone();
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("expected a pending approval");

        let resolved_at = self.clock.advance_by(1_000);
        let action_id = ActionId::new(&pending.action_id);
        let h_act = monoharness_protocol::HAct::new(&pending.h_act);
        let sig = sign_approval_resolution(
            &self.mac_key,
            &action_id,
            &h_act,
            pending.state_epoch,
            approved,
            resolved_at,
        );
        let res = tokio::time::timeout(
            Duration::from_secs(10),
            self.owner.approvals_resolve(ApprovalResolveParams {
                headers: Waist2Headers::new(format!("resolve-{}", pending.action_id)),
                action_id,
                h_act,
                state_epoch: pending.state_epoch,
                approved,
                resolver: ActorId::new(OWNER_ID),
                resolved_at_ms: resolved_at,
                out_of_band_channel: true,
                reason: None,
                signature: Some(sig),
            }),
        )
        .await
        .expect("diagnostic timeout: approvals_resolve")
        .expect("approvals_resolve");
        assert_eq!(
            res["applied"], true,
            "approval resolution must apply: {res}"
        );
        pending
    }

    async fn shutdown(self) {
        tokio::time::timeout(Duration::from_secs(10), self.owner.shutdown())
            .await
            .expect("diagnostic timeout: concierge owner shutdown");
        tokio::time::timeout(Duration::from_secs(10), self.rt.shutdown())
            .await
            .expect("diagnostic timeout: concierge runtime shutdown");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concierge_body_discover_metadata_flags_friendly_labels_and_non_owner_context_filtering() {
    let mut cfg = GatewayConfig::default();
    cfg.valve.answer_everyone = true;
    cfg.rbac = Some(build_rbac_with_guest_and_admin(&[]));

    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;

    // 1. Registered automatically via GatewayOwner::new on the router.
    let router = h.owner.handle().router();
    let bid = BodyId::new(CONCIERGE_BODY_ID);
    assert!(
        router.is_body_connected(&bid),
        "builtin-concierge must be connected automatically"
    );
    assert_eq!(
        router.body_of_place(&PlaceId::new(CONCIERGE_PLACE_ID)),
        Some(bid.clone())
    );

    let by_body = router.capabilities_by_body();
    let caps = by_body
        .get(&bid)
        .expect("concierge capabilities discovered");
    assert_eq!(caps.len(), 23, "expected 23 concierge capabilities");

    let by_id: BTreeMap<&str, _> = caps.iter().map(|c| (c.id.as_str(), c)).collect();
    for ro in [
        CAP_CONFIG_INSPECT,
        CAP_STATUS_DIAGNOSE,
        CAP_SUBSCRIPTION_INFO,
        CAP_SKILL_READ,
        monoharness_gateway::CAP_BOARD_MANAGE,
    ] {
        let d = by_id.get(ro).expect("readonly cap");
        assert!(
            !d.flags.identity_changing,
            "{ro} must not be identity_changing"
        );
        assert!(
            !d.flags.gateway_internal,
            "{ro} must not be gateway_internal"
        );
        assert!(d.parameters.is_some(), "{ro} needs its arguments");
    }
    for mut_cap in [
        CAP_CONFIG_SET,
        CAP_PLUGIN_MANAGE,
        CAP_PLUGIN_CONFIG,
        CAP_SOUL_MANAGE,
        CAP_SCHEDULE_MANAGE,
        CAP_INTERACTION_REQUEST,
        CAP_RBAC_MANAGE,
        CAP_PEOPLE_MANAGE,
    ] {
        let d = by_id.get(mut_cap).expect("mutating cap");
        assert!(
            d.flags.identity_changing,
            "{mut_cap} MUST have identity_changing=true"
        );
        assert!(
            d.parameters.is_some() || mut_cap == CAP_CONFIG_SET,
            "{mut_cap} needs its arguments"
        );
    }

    // 2. Curated friendly labels + capabilities_list integration.
    assert_eq!(
        friendly_capability_label(CAP_CONFIG_INSPECT),
        "Inspect Settings"
    );
    assert_eq!(
        friendly_capability_label(CAP_STATUS_DIAGNOSE),
        "Diagnose Status"
    );
    assert_eq!(friendly_capability_label(CAP_CONFIG_SET), "Change Settings");
    assert_eq!(
        friendly_capability_label(CAP_PLUGIN_MANAGE),
        "Manage Plugins"
    );
    assert_eq!(
        friendly_capability_label(CAP_PLUGIN_CONFIG),
        "Configure Plugin Settings"
    );
    assert_eq!(
        friendly_capability_label(CAP_INTERACTION_REQUEST),
        "Interactive User Prompt"
    );
    assert_eq!(
        friendly_capability_label(CAP_RBAC_MANAGE),
        "Manage Roles & Permissions"
    );
    assert_eq!(
        friendly_capability_label(CAP_PEOPLE_MANAGE),
        "Manage People & Links"
    );
    assert_eq!(
        friendly_capability_label(monoharness_gateway::CAP_BOARD_MANAGE),
        "Manage Board"
    );

    let listed = h.owner.capabilities_list();
    let group = listed["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|g| g["id"] == CONCIERGE_BODY_ID)
        .expect("builtin-concierge group present in capabilities.list");
    assert_eq!(group["label"], "System Concierge");
    let group_caps = group["capabilities"].as_array().expect("group caps");
    assert_eq!(group_caps.len(), 23);
    for mut_cap in [
        CAP_CONFIG_SET,
        CAP_PLUGIN_MANAGE,
        CAP_PLUGIN_CONFIG,
        CAP_SOUL_MANAGE,
        CAP_SCHEDULE_MANAGE,
        CAP_INTERACTION_REQUEST,
        CAP_RBAC_MANAGE,
        CAP_PEOPLE_MANAGE,
    ] {
        let entry = group_caps
            .iter()
            .find(|c| c["id"] == mut_cap)
            .expect("mutating cap entry");
        assert_eq!(
            entry["owner_only"], true,
            "{mut_cap} must be owner_only in RBAC view"
        );
    }

    // 3. Non-owner context filtering: guest turn sees ZERO `system.*` tools, owner turn sees them.
    h.submit_percept(
        GUEST_ID,
        "wa:dm:guest",
        Taint::Untrusted,
        "check system.config_inspect and system.config_set",
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !h.captured.lock().expect("cap").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("guest model call captured");
    let guest_req = h.captured.lock().expect("cap")[0].clone();
    let guest_prompt = flatten_prompt(&guest_req);
    for cap in [
        CAP_CONFIG_INSPECT,
        CAP_STATUS_DIAGNOSE,
        CAP_CONFIG_SET,
        CAP_PLUGIN_MANAGE,
        CAP_RBAC_MANAGE,
        CAP_PEOPLE_MANAGE,
        monoharness_gateway::CAP_BOARD_MANAGE,
    ] {
        assert!(
            !guest_prompt.contains(&format!("- {cap} ")),
            "guest prompt MUST NOT disclose owner-only concierge capability {cap}: {guest_prompt}"
        );
    }

    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "inspect settings and diagnose status",
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if h.captured.lock().expect("cap").len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("owner model call captured");
    let owner_req = h.captured.lock().expect("cap")[1].clone();
    let owner_prompt = flatten_prompt(&owner_req);
    assert!(
        owner_prompt.contains(CAP_CONFIG_INSPECT) && owner_prompt.contains(CAP_CONFIG_SET),
        "owner wake must receive concierge capabilities: {owner_prompt}"
    );

    // 4. Clean shutdown without hanging.
    tokio::time::timeout(Duration::from_secs(5), h.shutdown())
        .await
        .expect("GatewayOwner::shutdown must complete cleanly without hanging");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_inspect_and_status_diagnose_return_schema_readiness_and_zero_secret_bytes() {
    let canary_openai = "sk-CANARY-OPENAI-987654321-NEVER-LEAK";
    let canary_embed = "CANARY-EMBED-KEY-123456-NEVER-LEAK";
    let canary_tg = "999999:CANARY-TG-TOKEN-NEVER-LEAK";
    let secrets_toml = format!(
        "embed_api_key = \"{canary_embed}\"\n\n[providers.openai]\napi_key = \"{canary_openai}\"\n\n[env]\nTELEGRAM_BOT_TOKEN = \"{canary_tg}\"\n"
    );

    let mut cfg = GatewayConfig::default();
    cfg.soul.name = "ConciergeSoul".to_owned();
    cfg.soul.language = "en".to_owned();
    cfg.soul.timezone = "Asia/Jakarta".to_owned();
    cfg.valve.mode = "enforcing".to_owned();
    cfg.valve.answer_everyone = true;
    cfg.valve.quiet_hours = true;
    cfg.rbac = Some(build_rbac_with_guest_and_admin(&[]));

    let unready_telegram = PluginConfig {
        id: "telegram".to_owned(),
        display_name: Some("Telegram".to_owned()),
        enabled: false,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: "/bin/false".to_owned(),
            args: vec![
                "--token-env".to_owned(),
                "CONCIERGE_TEST_MISSING_TG_TOKEN".to_owned(),
            ],
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };

    let h = ConciergeHarness::boot(cfg, Some(&secrets_toml), vec![unready_telegram]).await;

    // 1. Inspect `soul` section -> schema metadata + live values.
    let (outcome, _, soul_json) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_INSPECT,
            &json!({ "section": "soul" }),
            "inspect soul settings",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done);
    let soul_settings = soul_json["settings"].as_array().expect("soul settings");
    let tz = soul_settings
        .iter()
        .find(|s| s["key"] == "soul.timezone")
        .expect("soul.timezone present");
    assert_eq!(tz["value"], "Asia/Jakarta");
    assert_eq!(tz["apply_mode"], "live");
    assert_eq!(tz["apply_badge"], "[Live]");
    assert_eq!(tz["security_sensitive"], false);
    assert!(!tz["label"].as_str().unwrap_or_default().is_empty());
    assert!(!tz["description"].as_str().unwrap_or_default().is_empty());

    // 2. Inspect `providers` section -> secrets report `configured: true/false` ONLY, zero canary bytes.
    let (outcome, _, prov_json) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_INSPECT,
            &json!({ "section": "providers", "include_advanced": true }),
            "inspect provider secrets presence",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done);
    let prov_str = prov_json.to_string();
    assert!(
        !prov_str.contains(canary_openai),
        "leaked openai secret: {prov_str}"
    );
    assert!(
        !prov_str.contains(canary_embed),
        "leaked embed secret: {prov_str}"
    );
    assert!(
        !prov_str.contains(canary_tg),
        "leaked tg secret: {prov_str}"
    );

    let prov_settings = prov_json["settings"].as_array().expect("provider settings");
    let embed_row = prov_settings
        .iter()
        .find(|s| s["key"] == "embed_api_key")
        .expect("embed_api_key row");
    assert_eq!(embed_row["configured"], true);
    assert_eq!(embed_row["source"], "secrets_file");
    assert!(embed_row.get("value").is_none());

    // Concrete secret key inspection.
    let (outcome, _, tg_key_json) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_INSPECT,
            &json!({ "key": "env.TELEGRAM_BOT_TOKEN" }),
            "inspect telegram token presence",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done);
    assert_eq!(tg_key_json["settings"][0]["configured"], true);
    assert!(!tg_key_json.to_string().contains(canary_tg));

    // 3. `system.status_diagnose` -> plugin readiness + actionable guidance + valve + budget + rbac + soul.
    let (outcome, _, diag_json) = h
        .run_owner_concierge_turn(CAP_STATUS_DIAGNOSE, &json!({}), "diagnose runtime status")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done);
    let diag_str = diag_json.to_string();
    assert!(!diag_str.contains(canary_openai));
    assert!(!diag_str.contains(canary_embed));
    assert!(!diag_str.contains(canary_tg));

    let plugins = diag_json["plugins"].as_array().expect("plugins array");
    let tg = plugins
        .iter()
        .find(|p| p["id"] == "telegram")
        .expect("telegram plugin");
    assert_eq!(tg["readiness"]["ready"], false);
    assert_eq!(
        tg["readiness"]["needs"],
        json!(["secret:CONCIERGE_TEST_MISSING_TG_TOKEN"])
    );
    let guidance = tg["readiness"]["guidance"].to_string();
    assert!(
        guidance.contains("monoharness secret set --env CONCIERGE_TEST_MISSING_TG_TOKEN")
            && guidance.contains("/settings"),
        "expected actionable setup guidance: {guidance}"
    );
    assert_eq!(diag_json["valve"]["mode"], "enforcing");
    assert_eq!(diag_json["valve"]["answer_everyone"], true);
    assert_eq!(diag_json["valve"]["rule_toggles"]["quiet_hours"], true);
    assert_eq!(diag_json["valve"]["rule_toggles"]["taint_blocking"], true);
    assert_eq!(diag_json["rbac"]["fallback_role"], "guest");
    assert_eq!(diag_json["rbac"]["guest_can_converse"], true);
    assert_eq!(diag_json["soul"]["name"], "ConciergeSoul");
    assert_eq!(diag_json["soul"]["timezone"], "Asia/Jakarta");
    // Default config has no daily token limit (null); a configured limit is reported as set.
    assert!(
        diag_json["budget"]["daily_token_limit"].is_null(),
        "default budget limit should be null: {}",
        diag_json["budget"]
    );
    h.owner.handle().budget().set_limit(Some(50_000));
    let (outcome_lim, _, diag_lim) = h
        .run_owner_concierge_turn(CAP_STATUS_DIAGNOSE, &json!({}), "check status with limit")
        .await;
    assert_eq!(outcome_lim, ReceiptOutcome::Done, "{diag_lim}");
    assert_eq!(diag_lim["budget"]["daily_token_limit"], 50_000);

    // 4. Verify ZERO canary secret bytes anywhere in the event log.
    let events = h.owner.handle().read_events().await.expect("events");
    let dump = format!("{events:?}");
    assert!(!dump.contains(canary_openai));
    assert!(!dump.contains(canary_embed));
    assert!(!dump.contains(canary_tg));

    h.shutdown().await;
}

/// Small models write every value as text, and do it again when they are told what is expected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_set_reads_values_that_the_model_wrote_as_text() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let set = async |key: &str, value: &str| {
        let call = json!({ key: value });
        h.run_owner_concierge_turn_approved(CAP_CONFIG_SET, &call, "set it")
            .await
    };
    for (key, value) in [
        ("model.daily_token_budget", "60000.0"),
        ("valve.quiet_hours", "true"),
        ("valve.never_answer", r#"["081200000001"]"#),
    ] {
        let (outcome, _, res) = set(key, value).await;
        assert_eq!(outcome, ReceiptOutcome::Done, "{key}: {res}");
    }
    let now = h.owner.config_snapshot();
    assert_eq!(now.model.daily_token_budget, Some(60_000));
    assert!(now.valve.quiet_hours);
    assert_eq!(now.valve.never_answer, ["081200000001"]);

    // Text stays text, and what is no value of the setting is still refused.
    let (outcome, _, res) = set("soul.name", "1984").await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    assert_eq!(h.owner.config_snapshot().soul.name, "1984");
    for value in ["a lot", "true", "0"] {
        let (_, code, _) = set("model.daily_token_budget", value).await;
        assert_eq!(code.as_deref(), Some("INVALID_CONFIG_VALUE"), "{value}");
    }
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_set_safe_live_restart_required_validation_bounds_and_secret_refusal() {
    let mut cfg = GatewayConfig::default();
    cfg.soul.language = "en".to_owned();
    cfg.soul.timezone = "UTC".to_owned();
    cfg.runtime.action_timeout_ms = 5_000;

    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;

    // 1. Safe preference (`soul.language`) applies live with `restart_required: []` and `.bak` written.
    let (outcome, _, res) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_SET,
            &json!({ "soul.language": "id", "soul": { "timezone": "Asia/Jakarta" } }),
            "switch to Indonesian and Jakarta timezone",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    assert_eq!(res["restart_required"], json!([]));
    assert_eq!(res["reloaded"]["valve"], true);
    assert_eq!(h.owner.config_snapshot().soul.language, "id");
    assert_eq!(h.owner.config_snapshot().soul.timezone, "Asia/Jakarta");
    assert!(
        PathBuf::from(format!("{}.bak", h.config_path.display())).exists(),
        ".bak backup must be written by config.apply"
    );

    // 2. Restart-only key (`runtime.action_timeout_ms`) saves and reports `restart_required`.
    let (outcome, _, res) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_SET,
            &json!({ "runtime.action_timeout_ms": 45_000 }),
            "increase action timeout to 45s",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    assert_eq!(
        res["restart_required"],
        json!(["runtime.action_timeout_ms"])
    );
    assert_eq!(h.owner.config_snapshot().runtime.action_timeout_ms, 45_000);

    // A change to who is answered comes back with what that means, groups included.
    let (_, _, res) = h
        .run_owner_concierge_turn_approved(
            CAP_CONFIG_SET,
            &json!({ "valve.never_answer": ["Members"] }),
            "never answer Members",
        )
        .await;
    let means = res["who_is_answered"]
        .as_str()
        .unwrap_or_else(|| panic!("{res}"));
    assert!(means.contains("only when somebody calls you") && means.contains("Members"));

    let before_invalid_toml = std::fs::read_to_string(&h.config_path).expect("read toml");

    // 3. Out-of-bounds numeric key fails closed without modifying `monoharness.toml`.
    let (outcome, code, res) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_SET,
            &json!({ "runtime.action_timeout_ms": 999_999_999 }),
            "set bogus huge timeout",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{res}");
    assert_eq!(code.as_deref(), Some("INVALID_CONFIG_VALUE"));
    assert_eq!(res["key"], "runtime.action_timeout_ms");
    assert_eq!(
        std::fs::read_to_string(&h.config_path).expect("read toml"),
        before_invalid_toml,
        "out-of-bounds config_set must NOT touch monoharness.toml"
    );

    // 4. Unknown key fails closed without modifying `monoharness.toml` (holds for approval first since unknown keys are fail-closed security-sensitive in Valve).
    let before_receipts = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "set unknown key",
        CAP_CONFIG_SET,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "soul.totally_unknown_key": "nope" }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "set unknown key")
        .await;
    // Known before the owner is asked, so nobody presses a button for nothing.
    let events = h.wait_for_receipt_count(before_receipts + 1).await;
    let last_receipt = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last_receipt.detail else {
        panic!("expected receipt detail");
    };
    assert_eq!(*outcome, ReceiptOutcome::Refused);
    let pending = h.owner.approvals_pending().await.expect("pending");
    assert!(pending.is_empty(), "{pending:?}");
    assert_eq!(
        std::fs::read_to_string(&h.config_path).expect("read toml"),
        before_invalid_toml
    );

    // 5. Secret key (`providers.openai.api_key`) refused with `SECRET_WRITE_FORBIDDEN` and ZERO canary echo!
    let canary_secret = "sk-CANARY-SECRET-DO-NOT-ECHO-424242";
    let before_receipts = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "set api key",
        CAP_CONFIG_SET,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "providers.openai.api_key": canary_secret }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "set api key")
        .await;
    let pending = h.approve_latest_pending().await;
    // Valve's PendingApproval reason summary itself must also NOT echo the canary secret!
    assert!(
        !pending
            .reason_code
            .as_deref()
            .unwrap_or_default()
            .contains(canary_secret),
        "PendingApproval summary must not echo secret value: {:?}",
        pending.reason_code
    );
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let last_receipt = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("receipt after approval");
    let detail_str = String::from_utf8_lossy(last_receipt.payload.as_bytes()).into_owned();
    let Some(EventDetail::Receipt { outcome, .. }) = &last_receipt.detail else {
        panic!("expected receipt detail");
    };
    let (code, _) = parse_receipt_payload(last_receipt.payload.as_bytes());
    assert_eq!(*outcome, ReceiptOutcome::Refused, "{detail_str}");
    assert_eq!(code.as_deref(), Some("SECRET_WRITE_FORBIDDEN"));
    assert!(
        detail_str.contains("/login")
            && detail_str.contains("/settings")
            && detail_str.contains("monoharness secret set"),
        "expected remediation guidance: {detail_str}"
    );
    assert!(
        !detail_str.contains(canary_secret),
        "SECRET_WRITE_FORBIDDEN receipt MUST NOT echo canary secret: {detail_str}"
    );
    assert!(
        !h.secrets_path.exists(),
        "secrets.toml must remain untouched"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn role_deletion_checks_the_assignment_just_saved_by_people_manage() {
    let cfg = GatewayConfig {
        rbac: Some(build_rbac_with_guest_and_admin(&[])),
        ..GatewayConfig::default()
    };
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    let (outcome, _, _) = h
        .run_owner_concierge_turn_approved(
            CAP_PEOPLE_MANAGE,
            &json!({"action":"upsert_person","actor_id":"per_bob","name":"Bob","roles":["admin"]}),
            "assign admin to Bob",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done);

    let (outcome, code, detail) = h
        .run_owner_concierge_turn_approved(
            CAP_RBAC_MANAGE,
            &json!({"action":"delete_role","role":"admin"}),
            "delete the assigned admin role",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused);
    assert_eq!(code.as_deref(), Some("ROLE_REFERENCED"));
    assert_eq!(detail["referenced_by"], json!(["per_bob"]));
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_valve_line1_taint_quarantine_and_mandatory_approval_settlement() {
    let mut cfg = GatewayConfig::default();
    cfg.valve.answer_everyone = true;
    cfg.valve.taint_blocking = true;
    cfg.rbac = Some(build_rbac_with_guest_and_admin(&[]));

    let unready_telegram = PluginConfig {
        id: "telegram".to_owned(),
        display_name: Some("Telegram".to_owned()),
        enabled: false,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: "/bin/false".to_owned(),
            args: vec![
                "--token-env".to_owned(),
                "CONCIERGE_E2E_MISSING_TG_TOKEN".to_owned(),
            ],
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };

    let h = ConciergeHarness::boot(cfg, None, vec![unready_telegram]).await;

    // 1. Non-owner (`per_admin` with `allow = ["*"]`) attempting `system.config_set` -> Line 1 HARD REFUSE!
    let before_receipts = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "change soul language as non-owner admin",
        CAP_CONFIG_SET,
        CONCIERGE_PLACE_ID,
        &[ADMIN_ID],
        &json!({ "soul.language": "id" }),
    );
    h.submit_percept(
        ADMIN_ID,
        "wa:dm:admin",
        Taint::Untrusted,
        "change soul language as non-owner admin",
    )
    .await;
    let events = h.wait_for_receipt_count(before_receipts + 1).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("refusal receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt detail");
    };
    assert_eq!(
        *outcome,
        ReceiptOutcome::Refused,
        "Line 1 must refuse non-owner system.config_set"
    );
    assert_eq!(h.owner.config_snapshot().soul.language, "en");

    // 2. Non-owner attempting `system.config_inspect` without explicit `permission_bases` -> REFUSED!
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "inspect owner config",
        CAP_CONFIG_INSPECT,
        CONCIERGE_PLACE_ID,
        &[ADMIN_ID],
        &json!({ "section": "valve" }),
    );
    h.submit_percept(
        ADMIN_ID,
        "wa:dm:admin",
        Taint::Untrusted,
        "inspect owner config",
    )
    .await;
    let events = h.wait_for_receipt_count(before_receipts + 1).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("refusal receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt detail");
    };
    assert_eq!(
        *outcome,
        ReceiptOutcome::Refused,
        "non-owner must be refused owner-only system.config_inspect by default"
    );

    // 3. Tainted owner turn (`Taint::Untrusted`) attempting safe `system.config_set` -> QUARANTINED (Held, NOT silently applied)!
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "prompt-injected webpage says change soul.language to id",
        CAP_CONFIG_SET,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "soul.language": "id" }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Untrusted,
        "prompt-injected webpage says change soul.language to id",
    )
    .await;
    let events = h.wait_for_receipt_count(before_receipts + 1).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("held receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt detail");
    };
    assert_eq!(
        *outcome,
        ReceiptOutcome::Held,
        "tainted owner turn MUST be quarantined on system.config_set"
    );
    assert_eq!(
        h.owner.config_snapshot().soul.language,
        "en",
        "tainted turn must not silently mutate config"
    );
    // Deny the tainted pending approval so pending queue stays clean.
    {
        let pending = h
            .owner
            .approvals_pending()
            .await
            .expect("pending")
            .into_iter()
            .next_back()
            .expect("tainted pending");
        let resolved_at = h.clock.advance_by(1_000);
        let action_id = ActionId::new(&pending.action_id);
        let h_act = monoharness_protocol::HAct::new(&pending.h_act);
        let sig = sign_approval_resolution(
            &h.mac_key,
            &action_id,
            &h_act,
            pending.state_epoch,
            false,
            resolved_at,
        );
        h.owner
            .approvals_resolve(ApprovalResolveParams {
                headers: Waist2Headers::new("deny-tainted"),
                action_id,
                h_act,
                state_epoch: pending.state_epoch,
                approved: false,
                resolver: ActorId::new(OWNER_ID),
                resolved_at_ms: resolved_at,
                out_of_band_channel: true,
                reason: None,
                signature: Some(sig),
            })
            .await
            .expect("deny tainted approval");
    }
    // The denial settles with its own receipt; wait for it so step 4 counts
    // only its own receipts.
    let _ = h.wait_for_receipt_count(before_receipts + 2).await;

    // 4. Security-sensitive `system.config_set` (`valve.taint_blocking = false` + `valve.answer_everyone`) ->
    //    Held as PendingApproval -> attested `approvals_resolve` -> executes & reloads live!
    let before_receipts = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "disable taint_blocking and open guest access",
        CAP_CONFIG_SET,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "valve.taint_blocking": false,
            "valve.answer_everyone": true
        }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "disable taint_blocking and open guest access",
    )
    .await;
    // Wait for Held receipt first (must NOT apply before approval!).
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    assert!(h.owner.config_snapshot().valve.taint_blocking);
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("done receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt");
    };
    assert_eq!(*outcome, ReceiptOutcome::Done);
    assert!(!h.owner.config_snapshot().valve.taint_blocking);
    assert!(h.owner.config_snapshot().valve.answer_everyone);

    // 5. `system.rbac_manage`: Held -> approved -> creates role + refuses deleting referenced role!
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "add trusted_helper role",
        CAP_RBAC_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "upsert_role",
            "role": "trusted_helper",
            "base": "trusted",
            "allow": ["agent.converse", "chat.speak", "web.search"]
        }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "add trusted_helper role",
    )
    .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("done receipt");
    assert!(matches!(
        last.detail,
        Some(EventDetail::Receipt {
            outcome: ReceiptOutcome::Done,
            ..
        })
    ));
    assert!(
        h.owner
            .config_snapshot()
            .rbac
            .as_ref()
            .expect("rbac")
            .roles
            .contains_key("trusted_helper")
    );

    // Refusing to delete `guest` role while it is `roles.fallback`.
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "delete guest role",
        CAP_RBAC_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "action": "delete_role", "role": "guest" }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "delete guest role")
        .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("refused receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt");
    };
    let (code, _) = parse_receipt_payload(last.payload.as_bytes());
    assert_eq!(*outcome, ReceiptOutcome::Refused);
    assert_eq!(code.as_deref(), Some("ROLE_REFERENCED"));

    // Advance virtual clock past the 1-hour anti-approval-fatigue window before the next batch.
    h.clock.advance_by(3_700_000);

    // 6. `system.people_manage`: Held -> approved -> upsert person, protect sole owner, live bilateral link/verify/unlink!
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "add person Bob",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "upsert_person",
            "actor_id": "per_bob",
            "name": "Bob",
            "roles": ["trusted_helper"],
            "accounts": [{ "body_id": "whatsapp", "account_id": "628111" }]
        }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "add person Bob")
        .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    assert!(
        h.owner
            .config_snapshot()
            .persons
            .iter()
            .any(|p| p.actor_id.as_str() == "per_bob")
    );

    // Protect sole owner against deletion.
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "delete sole owner",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "action": "delete_person", "actor_id": OWNER_ID }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "delete sole owner")
        .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let last = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("refused receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt");
    };
    let (code, _) = parse_receipt_payload(last.payload.as_bytes());
    assert_eq!(*outcome, ReceiptOutcome::Refused);
    assert_eq!(code.as_deref(), Some("SOLE_OWNER_PROTECTED"));

    // Live bilateral link initiate -> verify -> unlink through live `IdentityResolver` seam.
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "link Bob telegram",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "link_initiate",
            "primary_body": "whatsapp",
            "primary_account": "628111",
            "secondary_body": "telegram",
            "secondary_account": "tg-bob-222",
            "emit_nonces": true
        }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "link Bob telegram")
        .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let init_ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("init receipt");
    let init_json: Value = serde_json::from_slice(init_ev.payload.as_bytes()).expect("init json");
    let challenge = init_json["result"]["challenge_id"]
        .as_str()
        .expect("challenge_id")
        .to_owned();
    let nonce1 = init_json["result"]["nonce_1"]
        .as_str()
        .expect("nonce_1")
        .to_owned();
    let nonce2 = init_json["result"]["nonce_2"]
        .as_str()
        .expect("nonce_2")
        .to_owned();

    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "verify Bob link",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "link_verify",
            "challenge": challenge,
            "nonce1": nonce1,
            "nonce2": nonce2,
            "owner_confirmed": true
        }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "verify Bob link")
        .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let verify_ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("verify receipt");
    let verify_json: Value =
        serde_json::from_slice(verify_ev.payload.as_bytes()).expect("verify json");
    assert_eq!(verify_json["result"]["status"], "linked");

    // Verify live resolver immediately resolves `(telegram, tg-bob-222)` to `per_bob`!
    let live_resolver = h
        .owner
        .handle()
        .seams()
        .identity
        .as_deref()
        .expect("live resolver");
    assert_eq!(
        live_resolver.resolve(&BodyId::new("telegram"), "tg-bob-222"),
        ActorId::new("per_bob")
    );

    // 7. `system.plugin_manage`: unready `telegram` `enable` -> Held -> approved -> returns `NeedsSetup` guidance without spawning!
    let before_receipts = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "enable telegram plugin",
        CAP_PLUGIN_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "action": "enable", "plugin_id": "telegram" }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "enable telegram plugin",
    )
    .await;
    let _ = h.wait_for_receipt_count(before_receipts + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before_receipts + 2).await;
    let plug_ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("plugin refusal receipt");
    let (code, plug_json) = parse_receipt_payload(plug_ev.payload.as_bytes());
    let Some(EventDetail::Receipt { outcome, .. }) = &plug_ev.detail else {
        panic!("expected receipt");
    };
    assert_eq!(*outcome, ReceiptOutcome::Refused, "{plug_json}");
    assert_eq!(code.as_deref(), Some("NEEDS_SETUP"));
    assert_eq!(plug_json["status"], "NeedsSetup");
    assert_eq!(
        plug_json["needs"],
        json!(["secret:CONCIERGE_E2E_MISSING_TG_TOKEN"])
    );
    assert!(
        plug_json["guidance"]
            .to_string()
            .contains("monoharness secret set --env CONCIERGE_E2E_MISSING_TG_TOKEN"),
        "expected setup guidance: {plug_json}"
    );
    // Still disabled and never spawned.
    assert!(
        !h.owner
            .config_snapshot()
            .effective_plugins()
            .into_iter()
            .find(|p| p.id == "telegram")
            .expect("telegram")
            .enabled
    );

    h.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_non_chat_plugin_zero_settings_lifecycle_config_setup_stream_and_secret_card() {
    use std::os::unix::fs::PermissionsExt;

    let cfg = GatewayConfig {
        rbac: Some(build_rbac_with_guest_and_admin(&[])),
        ..Default::default()
    };

    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;

    // Create a synthetic, completely unknown non-chat plugin (`demo-robot`) with zero
    // hardcoded knowledge inside Gateway.
    let robot_bin = h._dir.path().join("demo-robot");
    let script = r#"#!/bin/sh
if [ "$1" = "status" ] && [ "$2" = "--json" ]; then
  cat <<'EOF'
{"ready":false,"detail":"needs calibration","needs":["calibrate"],"setup_steps":[{"id":"calibrate","title":"Calibrate Demo Robot","description":"Scan or wait for robot controller calibration","kind":"subprocess_stream","command_args":["calibrate","--json"]}],"config_schema":{"type":"object","properties":{"max_speed_mps":{"type":"number"}}}}
EOF
  exit 0
fi
if [ "$1" = "calibrate" ] && [ "$2" = "--json" ]; then
  echo '{"event":"live_status","message":"Connecting to robot controller...","progress_pct":25}'
  echo '{"event":"qr_or_code","qr_data":"robot://pair/demo-42","code":"RBT-4242","expires_in_secs":60}'
  echo '{"event":"completed","summary":"Demo Robot calibrated and paired"}'
  exit 0
fi
exit 0
"#;
    std::fs::write(&robot_bin, script).expect("write demo-robot script");
    std::fs::set_permissions(&robot_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod demo-robot");

    // 1. Discover catalog without any settings UI.
    let (outcome, _, disc) = h
        .run_owner_concierge_turn(
            CAP_PLUGIN_MANAGE,
            &json!({ "action": "discover" }),
            "discover plugins",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{disc}");
    assert!(
        disc["plugins"].as_array().is_some_and(|p| !p.is_empty()),
        "expected bundled catalog plugins when plugin_catalog_url is unset: {disc}"
    );

    // 2. Register arbitrary custom non-chat plugin (`demo-robot`) -> Holds for Owner Approval.
    let before = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "register demo robot",
        CAP_PLUGIN_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "register",
            "id": "demo-robot",
            "kind": "capability",
            "command": robot_bin.to_string_lossy(),
            "enabled": false
        }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "register demo robot")
        .await;
    let _ = h.wait_for_receipt_count(before + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before + 2).await;
    let reg_ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("register receipt");
    let (_, reg_json) = parse_receipt_payload(reg_ev.payload.as_bytes());
    let Some(EventDetail::Receipt { outcome, .. }) = &reg_ev.detail else {
        panic!("expected receipt");
    };
    assert_eq!(*outcome, ReceiptOutcome::Done, "{reg_json}");
    assert_eq!(reg_json["plugin_id"], "demo-robot");
    assert_eq!(reg_json["setup_steps"][0]["id"], "calibrate");
    assert!(
        h.owner
            .config_snapshot()
            .effective_plugins()
            .iter()
            .any(|p| p.id == "demo-robot"),
        "demo-robot must be registered in live config"
    );

    // 3. Configure per-plugin TOML via `system.plugin_config` (set holds -> approve -> inspect).
    let before = events
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "configure demo robot speed",
        CAP_PLUGIN_CONFIG,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "set",
            "plugin_id": "demo-robot",
            "patch": { "max_speed_mps": 1.5, "zone": "lab-north" }
        }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "configure demo robot speed",
    )
    .await;
    let _ = h.wait_for_receipt_count(before + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before + 2).await;
    let set_ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("plugin_config set receipt");
    let (_, set_json) = parse_receipt_payload(set_ev.payload.as_bytes());
    assert_eq!(set_json["plugin_id"], "demo-robot", "{set_json}");

    // Inspect reads back written config & schema, while secret-like keys are rejected on set.
    let (outcome, _, insp) = h
        .run_owner_concierge_turn(
            CAP_PLUGIN_CONFIG,
            &json!({ "action": "inspect", "plugin_id": "demo-robot" }),
            "inspect demo robot config",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{insp}");
    assert_eq!(insp["config"]["zone"], "lab-north", "{insp}");
    assert!(insp["config_schema"].is_object(), "{insp}");

    // Refusal when attempting to write secret-like key into plaintext plugin config.
    let before = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    h.provider.when_prompt_emit_act(
        "write secret to demo robot toml",
        CAP_PLUGIN_CONFIG,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "set",
            "plugin_id": "demo-robot",
            "patch": { "api_token": "should-be-refused" }
        }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "write secret to demo robot toml",
    )
    .await;
    let _ = h.wait_for_receipt_count(before + 1).await;
    let _ = h.approve_latest_pending().await;
    let events = h.wait_for_receipt_count(before + 2).await;
    let sec_ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("secret refusal receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &sec_ev.detail else {
        panic!("expected receipt");
    };
    assert_eq!(*outcome, ReceiptOutcome::Refused);

    // 4. Generic setup streaming (`system.plugin_manage(setup)`) launches `demo-robot calibrate --json`
    //    and streams NDJSON events into `InteractionManager` until `Completed`.
    let (outcome, _, setup_json) = h
        .run_owner_concierge_turn(
            CAP_PLUGIN_MANAGE,
            &json!({ "action": "setup", "plugin_id": "demo-robot", "step_id": "calibrate" }),
            "run demo robot setup",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{setup_json}");
    let setup_iid = setup_json["interaction_id"]
        .as_str()
        .expect("interaction_id")
        .to_owned();

    // Poll briefly until the spawned script finishes streaming its 3 NDJSON events.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut completed_summary = None;
    while tokio::time::Instant::now() < deadline {
        if let Some(sess) = h
            .owner
            .interactions()
            .list()
            .into_iter()
            .find(|s| s.id == setup_iid)
            && let InteractionState::Completed { summary } = sess.state
        {
            completed_summary = Some(summary);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        completed_summary.as_deref(),
        Some("Demo Robot calibrated and paired")
    );

    // 5. `system.interaction_request(secret_input)` + `interactions_submit` writes directly to
    //    `secrets.toml` (`0600`) with ZERO secret bytes in `interactions_list()`.
    let (outcome, _, ir_json) = h
        .run_owner_concierge_turn(
            CAP_INTERACTION_REQUEST,
            &json!({
                "title": "Demo Robot Token",
                "prompt": "Enter your Demo Robot API token",
                "plugin_id": "demo-robot",
                "kind": "secret_input",
                "section": "env",
                "key": "DEMO_ROBOT_API_KEY"
            }),
            "ask owner for robot secret",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{ir_json}");
    let secret_iid = ir_json["interaction_id"]
        .as_str()
        .expect("secret interaction_id")
        .to_owned();
    let secret_val = "rbt-live-super-secret-999";
    let submitted = h
        .owner
        .interactions_submit(&json!({ "id": secret_iid, "value": secret_val }))
        .await
        .expect("interactions_submit secret");
    assert_eq!(
        submitted["interaction"]["state"]["status"], "completed",
        "{submitted}"
    );
    assert!(
        submitted["interaction"].get("result").is_none(),
        "SecretInput session must NEVER retain submitted result: {submitted}"
    );
    let list_json = serde_json::to_string(&h.owner.interactions_list()).expect("serialize list");
    assert!(
        !list_json.contains(secret_val),
        "secret value leaked into interactions_list!"
    );
    let secrets_disk = std::fs::read_to_string(&h.secrets_path).expect("read secrets.toml");
    assert!(
        secrets_disk.contains("DEMO_ROBOT_API_KEY") && secrets_disk.contains(secret_val),
        "expected secret written to secrets.toml: {secrets_disk}"
    );

    // 6. Unregister removes `[plugins.demo-robot]` after Owner Approval.
    let before = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    // The turn that asked for the secret still waits, and this message continues it.
    h.provider.when_turn_emit_act(
        "unregister demo robot",
        CAP_PLUGIN_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "action": "unregister", "plugin_id": "demo-robot" }),
    );
    h.submit_percept(
        OWNER_ID,
        OWNER_PLACE,
        Taint::Trusted,
        "unregister demo robot",
    )
    .await;
    let _ = h.wait_for_receipt_count(before + 1).await;
    let _ = h.approve_latest_pending().await;
    let _ = h.wait_for_receipt_count(before + 2).await;
    assert!(
        !h.owner
            .config_snapshot()
            .effective_plugins()
            .iter()
            .any(|p| p.id == "demo-robot"),
        "demo-robot should be removed from live config after unregister"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_manage_not_installed_points_to_install() {
    let cfg = GatewayConfig {
        rbac: Some(build_rbac_with_guest_and_admin(&[])),
        ..Default::default()
    };
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    let configured = |h: &ConciergeHarness, id: &str| {
        h.owner
            .config_snapshot()
            .effective_plugins()
            .into_iter()
            .find(|p| p.id == id)
    };
    assert!(configured(&h, "sample-plugin").is_none());

    async fn run_approved_turn(
        h: &ConciergeHarness,
        prompt: &str,
        payload: Value,
    ) -> (ReceiptOutcome, Option<String>, Value) {
        let before = h
            .owner
            .handle()
            .read_events()
            .await
            .expect("events")
            .iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .count();
        h.provider.when_prompt_emit_act(
            prompt,
            CAP_PLUGIN_MANAGE,
            CONCIERGE_PLACE_ID,
            &[OWNER_ID],
            &payload,
        );
        h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, prompt)
            .await;
        // Identity-changing acts usually Held first; tolerate direct completion.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let events = h.wait_for_receipt_count(before + 1).await;
            let new_receipts: Vec<_> = events
                .iter()
                .filter(|e| e.kind == EventKind::Receipt)
                .skip(before)
                .collect();
            if let Some(last) = new_receipts.last() {
                let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
                    panic!("expected receipt detail");
                };
                if *outcome != ReceiptOutcome::Held {
                    let (code, plug_json) = parse_receipt_payload(last.payload.as_bytes());
                    return (*outcome, code, plug_json);
                }
            }
            let pending = h.owner.approvals_pending().await.expect("pending");
            if pending.is_empty() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "timed out waiting for approval or final receipt"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let _ = h.approve_latest_pending().await;
            let events = h.wait_for_receipt_count(before + 2).await;
            let ev = events
                .iter()
                .rfind(|e| e.kind == EventKind::Receipt)
                .expect("receipt");
            let (code, plug_json) = parse_receipt_payload(ev.payload.as_bytes());
            let Some(EventDetail::Receipt { outcome, .. }) = &ev.detail else {
                panic!("expected receipt detail");
            };
            return (*outcome, code, plug_json);
        }
    }

    // setup on an uninstalled plugin refuses with NOT_INSTALLED and never creates [plugins.<id>].
    let (outcome, code, plug_json) = run_approved_turn(
        &h,
        "setup sample plugin",
        json!({ "action": "setup", "plugin_id": "sample-plugin" }),
    )
    .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{code:?} {plug_json}");
    assert_eq!(code.as_deref(), Some("NOT_INSTALLED"));
    assert!(
        plug_json
            .get("install_hint")
            .and_then(Value::as_str)
            .is_some()
    );
    assert!(configured(&h, "sample-plugin").is_none());

    // What the catalog offers is read from the network in the middle of a turn.
    let shop = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!(
        "http://{}/catalog.json",
        shop.local_addr().expect("address")
    );
    std::thread::spawn(move || {
        let body = json!({ "schema_version": 2, "entries": [{
            "id": "sample-plugin", "repo": "acme/sample-plugin", "kind": "adapter",
            "display_name": { "en": "Sample" }, "summary": { "en": "A sample." },
        }]})
        .to_string();
        for stream in shop.incoming() {
            use std::io::{Read as _, Write as _};
            let Ok(mut stream) = stream else { return };
            let _ = stream.read(&mut [0; 2048]);
            let head = format!(
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all((head + &body).as_bytes());
        }
    });
    h.owner
        .config_apply(&json!({ "plugin_catalog_url": url }))
        .await
        .expect("catalog address");
    let (outcome, _, found) =
        run_approved_turn(&h, "what can be had", json!({ "action": "discover" })).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{found}");
    assert!(
        found["plugins"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|p| p["id"] == "sample-plugin" && p["installed"] == false)),
        "{found}"
    );

    // enable on an uninstalled plugin refuses with NOT_INSTALLED and carries its reason code.
    let (outcome, code, plug_json) = run_approved_turn(
        &h,
        "enable sample plugin",
        json!({ "action": "enable", "plugin_id": "sample-plugin" }),
    )
    .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{code:?} {plug_json}");
    assert_eq!(code.as_deref(), Some("NOT_INSTALLED"));
    assert!(
        plug_json
            .get("install_hint")
            .and_then(Value::as_str)
            .is_some()
    );
    assert!(configured(&h, "sample-plugin").is_none());
    let events = h.owner.handle().read_events().await.expect("events");
    let ev = events
        .iter()
        .rfind(|e| e.kind == EventKind::Receipt)
        .expect("receipt");
    let Some(EventDetail::Receipt { reason_code, .. }) = &ev.detail else {
        panic!("expected receipt detail");
    };
    assert_eq!(reason_code.as_deref(), Some("NOT_INSTALLED"));

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_inventory_and_forget_scopes_are_server_resolved_and_confirmed() {
    let owner_person = PersonMappingConfig {
        actor_id: ActorId::new(OWNER_ID),
        name: Some("Owner".to_owned()),
        is_owner: true,
        accounts: vec![PersonAccountConfig {
            body_id: BodyId::new("cli"),
            account_id: "owner-cli".to_owned(),
        }],
        roles: Vec::new(),
        limits: None,
    };
    let alice_person = PersonMappingConfig {
        actor_id: ActorId::new("per_alice"),
        name: Some("Alice".to_owned()),
        is_owner: false,
        accounts: Vec::new(),
        roles: Vec::new(),
        limits: None,
    };
    let cfg = GatewayConfig {
        persons: vec![owner_person, alice_person],
        rbac: Some(build_rbac_with_guest_and_admin(&[])),
        ..Default::default()
    };
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;

    h.submit_percept(
        "per_alice",
        OWNER_PLACE,
        Taint::Trusted,
        "alice secret memo",
    )
    .await;
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, "owner memo")
        .await;
    let _ = h
        .wait_for_events(|events| {
            events
                .iter()
                .filter(|e| e.kind == EventKind::Percept)
                .count()
                >= 2
        })
        .await;

    // Inventory resolves the person scope server-side.
    let inv = monoharness_gateway::governance::governance_call(
        &h.owner,
        "memory.inventory",
        &json!({ "scope": "person", "person_id": "per_alice" }),
    )
    .await
    .expect("alice inventory");
    assert_eq!(inv["scope"], "person");
    assert!(
        inv["events"].as_u64().unwrap_or(0) >= 1,
        "alice events inventoried: {inv}"
    );
    assert!(inv["actors"].as_u64().unwrap_or(0) >= 1, "{inv}");

    // Snapshot the existing Alice event identities before the refused forget.
    // Async model-result events (e.g. Thought/Decision) may still land
    // afterwards; the invariant is that no pre-existing event is erased.
    let alice_event_seqs_before: Vec<LogSeq> = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events before refused forget")
        .iter()
        .filter(|e| {
            e.actor.as_str() == "per_alice" || e.origin_actor.actor_id().as_str() == "per_alice"
        })
        .map(|e| e.seq)
        .collect();
    assert!(
        !alice_event_seqs_before.is_empty(),
        "alice events exist before refused forget"
    );

    // Wrong confirmation is refused before anything is erased.
    let wrong = monoharness_gateway::governance::governance_call(
        &h.owner,
        "memory.forget",
        &json!({ "scope": "person", "person_id": "per_alice", "confirmation": "RESET" }),
    )
    .await;
    assert!(wrong.is_err(), "wrong confirmation must refuse: {wrong:?}");
    let inv2 = monoharness_gateway::governance::governance_call(
        &h.owner,
        "memory.inventory",
        &json!({ "scope": "person", "person_id": "per_alice" }),
    )
    .await
    .expect("alice inventory after refused forget");
    let alice_event_seqs_after: Vec<LogSeq> = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events after refused forget")
        .iter()
        .filter(|e| {
            e.actor.as_str() == "per_alice" || e.origin_actor.actor_id().as_str() == "per_alice"
        })
        .map(|e| e.seq)
        .collect();
    assert!(
        alice_event_seqs_before
            .iter()
            .all(|seq| alice_event_seqs_after.contains(seq)),
        "refused forget erased pre-existing alice events: before={alice_event_seqs_before:?} after={alice_event_seqs_after:?}"
    );
    assert!(
        inv2["events"].as_u64().unwrap_or(0) >= inv["events"].as_u64().unwrap_or(0),
        "refused forget decreased alice inventory: {inv} -> {inv2}"
    );

    // Correct typed name purges exactly Alice's linked actors.
    let done = monoharness_gateway::governance::governance_call(
        &h.owner,
        "memory.forget",
        &json!({ "scope": "person", "person_id": "per_alice", "confirmation": "Alice" }),
    )
    .await
    .expect("alice forget");
    assert_eq!(done["ok"], true, "{done}");
    assert!(done["erased_events"].as_u64().unwrap_or(0) >= 1, "{done}");

    let inv3 = monoharness_gateway::governance::governance_call(
        &h.owner,
        "memory.inventory",
        &json!({ "scope": "person", "person_id": "per_alice" }),
    )
    .await
    .expect("alice inventory after forget");
    assert_eq!(inv3["events"], 0, "alice memory gone: {inv3}");

    // Owner (Your Data resolution source) data survives Alice's purge.
    let yours = monoharness_gateway::governance::governance_call(
        &h.owner,
        "memory.inventory",
        &json!({ "scope": "yours" }),
    )
    .await
    .expect("yours inventory");
    assert!(
        yours["events"].as_u64().unwrap_or(0) >= 1,
        "owner events survive: {yours}"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn soul_schedule_subscription_and_managed_plugin_locks() {
    let managed_plug = PluginConfig {
        id: "managed-plug".to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: "/bin/false".to_owned(),
            args: Vec::new(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: true,
        runtime_managed_lifecycle: true,
        builtin: false,
    };

    let h = ConciergeHarness::boot(GatewayConfig::default(), None, vec![managed_plug]).await;

    // `system.plugin_manage` refuses mutating lifecycle on a `managed = true` plugin.
    for action in ["disable", "stop", "restart", "remove", "uninstall"] {
        let (outcome, _, err_val) = h
            .run_owner_concierge_turn_approved(
                CAP_PLUGIN_MANAGE,
                &json!({ "action": action, "plugin_id": "managed-plug" }),
                &format!("try {action} managed plugin"),
            )
            .await;
        assert_eq!(outcome, ReceiptOutcome::Refused, "{action}: {err_val}");
        assert_eq!(
            err_val["code"],
            json!("PLUGIN_MANAGED"),
            "{action}: {err_val}"
        );
    }

    // `system.soul_manage`: create -> list -> update -> delete.
    let (outcome, _, created_soul) = h
        .run_owner_concierge_turn_approved(
            CAP_SOUL_MANAGE,
            &json!({
                "action": "create",
                "display_name": "Sushi",
                "instructions": "Help with Tokyo reservations.",
                "timezone": "Asia/Tokyo"
            }),
            "create sushi assistant",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{created_soul}");
    assert_eq!(
        created_soul["soul"]["soul_id"],
        json!("sushi"),
        "{created_soul}"
    );
    assert_eq!(
        created_soul["soul"]["state"],
        json!("active"),
        "{created_soul}"
    );
    assert_eq!(
        created_soul["soul"]["routable"],
        json!(true),
        "{created_soul}"
    );

    let (outcome, _, listed_souls) = h
        .run_owner_concierge_turn(CAP_SOUL_MANAGE, &json!({ "action": "list" }), "list souls")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{listed_souls}");
    assert!(
        listed_souls["souls"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|s| s["soul_id"] == "sushi" && s["routable"] == json!(true))),
        "{listed_souls}"
    );

    let (outcome, _, updated_soul) = h
        .run_owner_concierge_turn_approved(
            CAP_SOUL_MANAGE,
            &json!({
                "action": "update",
                "soul_id": "sushi",
                "display_name": "Sushi Chef",
                "timezone": "Asia/Jakarta"
            }),
            "update sushi assistant",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{updated_soul}");
    assert_eq!(
        updated_soul["soul"]["display_name"],
        json!("Sushi Chef"),
        "{updated_soul}"
    );

    // Advance virtual clock by 1h so Valve's per-hour oversight prompt budget resets across test stages.
    h.clock.advance_by(3_600_000);

    // 4. `system.schedule_manage`: create with IANA timezone -> list -> pause -> resume -> delete.
    let (outcome, _, created_sched) = h
        .run_owner_concierge_turn_approved(
            CAP_SCHEDULE_MANAGE,
            &json!({
                "action": "create",
                "soul_id": "sushi",
                "cron": "0 9 * * *",
                "timezone": "Asia/Tokyo",
                "prompt": "Morning kitchen briefing",
                "place": "web:soul"
            }),
            "create schedule for sushi",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{created_sched}");
    let sched_id = created_sched["schedule"]["id"]
        .as_str()
        .expect("schedule id")
        .to_owned();
    assert_eq!(created_sched["schedule"]["timezone"], json!("Asia/Tokyo"));
    let place = &created_sched["schedule"]["place"];
    assert_eq!(place, "web:sushi", "not in the chat of the main assistant");
    let (_, _, named) = h
        .run_owner_concierge_turn_approved(
            CAP_SCHEDULE_MANAGE,
            &json!({ "action": "create", "cron": "0 9 * * *", "prompt": "Hi", "place": "Family" }),
            "a group by its name",
        )
        .await;
    assert_eq!(named["code"], "UNKNOWN_PLACE", "{named}");
    assert_eq!(created_sched["schedule"]["status"], json!("active"));

    let (outcome, _, paused) = h
        .run_owner_concierge_turn_approved(
            CAP_SCHEDULE_MANAGE,
            &json!({ "action": "pause", "schedule_id": sched_id }),
            "pause sushi schedule",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{paused}");
    assert_eq!(paused["schedule"]["status"], json!("paused"));

    let (outcome, _, resumed) = h
        .run_owner_concierge_turn_approved(
            CAP_SCHEDULE_MANAGE,
            &json!({ "action": "resume", "schedule_id": sched_id }),
            "resume sushi schedule",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{resumed}");
    assert_eq!(resumed["schedule"]["status"], json!("active"));

    // The Scheduled page changes the name, the instruction and the time; a paused one stays paused.
    let change = async |args: Value| monoharness_gateway::change_schedule(&h.owner, &args).await;
    let pause = json!({ "action": "pause", "schedule_id": sched_id });
    change(pause).await.expect("pause");
    let update = json!({
        "action": "update", "schedule_id": sched_id, "label": "Kitchen",
        "prompt": "What is fresh today?", "cron": "30 7 * * 1",
    });
    change(update).await.expect("update");
    let listed = monoharness_gateway::list_schedules(&h.owner, Some("sushi")).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    for (key, value) in [
        ("id", sched_id.as_str()),
        ("label", "Kitchen"),
        ("prompt", "What is fresh today?"),
        ("cron", "30 7 * * 1"),
        ("status", "paused"),
        ("place", "web:sushi"),
    ] {
        assert_eq!(listed[0][key], json!(value), "{listed:?}");
    }
    // What is not named stays as it is.
    let renamed = json!({ "action": "update", "schedule_id": sched_id, "label": "Fish" });
    let body = change(renamed).await.expect("renamed");
    assert_eq!(body["schedule"]["label"], "Fish");
    assert_eq!(body["schedule"]["cron"], "30 7 * * 1");
    assert_eq!(body["schedule"]["prompt"], "What is fresh today?");
    let wrong = json!({ "action": "update", "schedule_id": sched_id, "cron": "whenever" });
    assert_eq!(change(wrong).await.unwrap_err()["code"], "INVALID_CRON");
    let unknown = json!({ "action": "update", "schedule_id": "no-such", "run_at_ms": 1 });
    assert_eq!(
        change(unknown).await.unwrap_err()["code"],
        "SCHEDULE_NOT_FOUND"
    );

    h.clock.advance_by(3_600_000);

    let (outcome, _, deleted_sched) = h
        .run_owner_concierge_turn_approved(
            CAP_SCHEDULE_MANAGE,
            &json!({ "action": "delete", "schedule_id": sched_id }),
            "delete sushi schedule",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{deleted_sched}");

    let (outcome, _, deleted_soul) = h
        .run_owner_concierge_turn_approved(
            CAP_SOUL_MANAGE,
            &json!({ "action": "delete", "soul_id": "sushi" }),
            "delete sushi assistant",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{deleted_soul}");

    // 5. `system.subscription_info` is strictly read-only and never exposes billing mutations.
    let (outcome, _, sub_info) = h
        .run_owner_concierge_turn(
            CAP_SUBSCRIPTION_INFO,
            &json!({}),
            "check subscription and quota info",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{sub_info}");
    assert_eq!(sub_info["read_only"], json!(true), "{sub_info}");
    assert_eq!(
        sub_info["subscription_mutations_allowed"],
        json!(false),
        "{sub_info}"
    );
    assert!(
        sub_info["guidance"]
            .as_str()
            .is_some_and(|g| g.contains("in MonoHarness")),
        "{sub_info}"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interaction_request_accepts_question_alias_choices_and_actionable_errors() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;

    // `kind: "question"` alias + `choices` field alias normalize to a form card.
    let (outcome, _, body) = h
        .run_owner_concierge_turn(
            CAP_INTERACTION_REQUEST,
            &json!({
                "kind": "question",
                "title": "Pilih format",
                "question": "Mau dibuatkan apa?",
                "fields": [{
                    "key": "format",
                    "label": "Format",
                    "choices": ["laporan", "ringkasan", "ide"]
                }]
            }),
            "ask clarification question with choices",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{body}");
    assert_eq!(body["status"], "awaiting_user_interaction", "{body}");
    assert_eq!(body["interaction"]["kind"]["kind"], "form", "{body}");
    assert_eq!(
        body["interaction"]["kind"]["fields"][0]["options"],
        json!(["laporan", "ringkasan", "ide"]),
        "{body}"
    );
    assert_eq!(
        body["interaction"]["prompt"], "Mau dibuatkan apa?",
        "{body}"
    );

    // Models also write the list as text.
    let fields = json!([{ "key": "hours", "label": "Jam buka", "options": [{ "label": "Pagi" }] }]);
    let (outcome, _, body) = h
        .run_owner_concierge_turn(
            CAP_INTERACTION_REQUEST,
            &json!({ "kind": "form", "prompt": "Kapan?", "fields": fields.to_string() }),
            "ask with the list as text",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{body}");
    let field = &body["interaction"]["kind"]["fields"][0];
    assert_eq!(field["label"], "Jam buka", "{body}");
    assert_eq!(field["options"], json!(["Pagi"]), "{body}");

    // Top-level `options` shorthand builds a single choice field.
    let (outcome, _, body) = h
        .run_owner_concierge_turn(
            CAP_INTERACTION_REQUEST,
            &json!({
                "kind": "question",
                "title": "Pilih",
                "prompt": "A atau B?",
                "options": ["A", "B"]
            }),
            "ask clarification with top-level options",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{body}");
    assert_eq!(
        body["interaction"]["kind"]["fields"][0]["options"],
        json!(["A", "B"]),
        "{body}"
    );

    // Empty fields returns an actionable refusal instead of opaque EMPTY_FORM.
    let (outcome, code, body) = h
        .run_owner_concierge_turn(
            CAP_INTERACTION_REQUEST,
            &json!({ "kind": "form", "title": "Empty", "prompt": "?" }),
            "ask clarification with empty fields",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{body}");
    assert_eq!(code.as_deref(), Some("INVALID_FORM_FIELDS"), "{body}");
    let msg = body["message"].as_str().unwrap_or("");
    assert!(msg.contains("fields"), "{body}");
    assert!(msg.contains("options"), "{body}");
    assert!(body.get("example").is_some(), "{body}");

    // Unknown kind lists the allowed kinds and the question alias.
    let (outcome, code, body) = h
        .run_owner_concierge_turn(
            CAP_INTERACTION_REQUEST,
            &json!({ "kind": "weird" }),
            "ask clarification with weird kind",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{body}");
    assert_eq!(code.as_deref(), Some("INVALID_INTERACTION_KIND"), "{body}");
    assert!(
        body["message"].as_str().unwrap_or("").contains("form"),
        "{body}"
    );
    assert!(body.get("example").is_some(), "{body}");

    h.shutdown().await;
}

fn receipts_for<'a>(events: &'a [EventRecord], cap: &str) -> Vec<&'a EventRecord> {
    events
        .iter()
        .filter(|e| {
            matches!(&e.detail, Some(EventDetail::Receipt { capability_id, .. })
                if capability_id.as_str() == cap)
        })
        .collect()
}

fn enforcing_config() -> GatewayConfig {
    let mut cfg = GatewayConfig::default();
    cfg.valve.mode = "enforcing".to_owned();
    cfg.valve.taint_blocking = true;
    cfg
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn self_receipt_does_not_taint() {
    let h = ConciergeHarness::boot(enforcing_config(), None, Vec::new()).await;

    // The gateway's own state keeps the owner's trust.
    let (outcome, _, v) = h
        .run_owner_concierge_turn(CAP_CONFIG_INSPECT, &json!({}), "inspect my settings")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{v}");
    let events = h.owner.handle().read_events().await.expect("events");
    let own = receipts_for(&events, CAP_CONFIG_INSPECT);
    assert_eq!(own.len(), 1);
    assert_eq!(
        own[0].taint,
        Taint::Trusted,
        "own-state receipt must not taint"
    );

    // Content read from outside (a skill file) still taints.
    let _ = h
        .run_owner_concierge_turn(CAP_SKILL_READ, &json!({ "slug": "nope" }), "read a skill")
        .await;
    let events = h.owner.handle().read_events().await.expect("events");
    let outside = receipts_for(&events, CAP_SKILL_READ);
    assert_eq!(outside.len(), 1);
    assert!(
        outside[0].taint < Taint::Trusted,
        "outside content must keep tainting, got {:?}",
        outside[0].taint
    );
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_creates_soul_after_inspect() {
    let h = ConciergeHarness::boot(enforcing_config(), None, Vec::new()).await;
    let marker = "Bisa buatkan bot baru ?";
    let place = CONCIERGE_PLACE_ID;
    h.provider.when_turn_emit_act(
        marker,
        CAP_SOUL_MANAGE,
        place,
        &[OWNER_ID],
        &json!({ "action": "list" }),
    );
    h.provider
        .when_turn_emit_act(marker, CAP_CONFIG_INSPECT, place, &[OWNER_ID], &json!({}));
    h.provider.when_turn_emit_act(
        marker,
        CAP_SOUL_MANAGE,
        place,
        &[OWNER_ID],
        &json!({ "action": "create", "display_name": "Sushi", "instructions": "Help." }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Trusted, marker)
        .await;

    let events = h
        .wait_for_events(|evs| receipts_for(evs, CAP_SOUL_MANAGE).len() >= 2)
        .await;
    let souls = receipts_for(&events, CAP_SOUL_MANAGE);
    let Some(EventDetail::Receipt { outcome, .. }) = &souls[1].detail else {
        panic!("expected receipt");
    };
    // Creating a soul waits for the owner's approval; it is never refused for taint.
    assert!(
        matches!(outcome, ReceiptOutcome::Done | ReceiptOutcome::Held),
        "create must be allowed, got {outcome:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(&e.detail,
            Some(EventDetail::DoorVerdict { verdict, .. }) if verdict.contains("taint_blocked"))),
        "no taint verdict expected"
    );
    h.shutdown().await;
}

/// The owner said yes to calls that then failed at once, and the model heard nothing it could use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_is_read_the_way_its_tool_declares_it_before_anybody_is_asked() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    for (tool, call, said) in [
        (
            "system.plugin_manage",
            json!({ "action": "move" }),
            "'action' is \"move\"",
        ),
        (
            "system.plugin_config",
            json!({ "action": "set", "plugin_id": "whatsapp" }),
            "'patch' is missing",
        ),
        (
            "system.schedule_manage",
            json!({ "action": "create", "prompt": "Ask", "delay_secs": "soon" }),
            "'delay_secs' is the text \"soon\"",
        ),
        (
            "receipt.read",
            json!({ "query": "people" }),
            "'hash' is missing",
        ),
    ] {
        let (outcome, _, res) = h.run_owner_concierge_turn(tool, &call, "do it").await;
        assert_eq!(outcome, ReceiptOutcome::Refused, "{tool}: {res}");
        assert!(res.to_string().replace("\\", "").contains(said), "{res}");
        assert!(res.to_string().contains("call again"), "{res}");
    }
    assert!(h.owner.approvals_pending().await.expect("list").is_empty());

    let remind = json!({
        "action": "Create", "prompt": "Ask", "delay_secs": "240.0", "place": "web:soul",
    });
    let (outcome, _, res) = h
        .run_owner_concierge_turn_approved("system.schedule_manage", &remind, "remind me")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_refusal_stops_turn() {
    let mut cfg = enforcing_config();
    cfg.valve.pending_approval = false;
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    let marker = "change soul language again and again";
    for _ in 0..3 {
        h.provider.when_turn_emit_act(
            marker,
            CAP_CONFIG_SET,
            CONCIERGE_PLACE_ID,
            &[OWNER_ID],
            &json!({ "soul.language": "id" }),
        );
    }
    let actor = ActorId::new(OWNER_ID);
    let mut p = Percept::minimal(
        actor.clone(),
        PlaceId::new(OWNER_PLACE),
        Audience::new([actor, ActorId::new("soul")]),
        h.clock.now(),
        OpaquePayload::from_bytes(marker.as_bytes()),
    );
    p.taint = Taint::Untrusted;
    p.addressees = vec![ActorId::new("soul")];
    p.correlation_id = Some(monoharness_protocol::CorrelationId::new("turn-refused-1"));
    h.owner
        .handle()
        .submit_and_wait(Input::Percept(Box::new(p)))
        .await
        .expect("submit percept");

    // The person says no, and the model asks for the same again.
    h.answer_latest_pending(false).await;
    let events = h
        .wait_for_events(|evs| {
            evs.iter().any(|e| {
                matches!(&e.detail, Some(EventDetail::Verdict { label, .. }) if label == "turn.failed")
            })
        })
        .await;
    let refusals = receipts_for(&events, CAP_CONFIG_SET)
        .iter()
        .filter(|e| {
            matches!(
                &e.detail,
                Some(EventDetail::Receipt {
                    outcome: ReceiptOutcome::Refused,
                    ..
                })
            )
        })
        .count();
    assert_eq!(
        refusals, 3,
        "the no of the person, and the second identical refusal ends the turn"
    );
    let failed = events
        .iter()
        .find(|e| matches!(&e.detail, Some(EventDetail::Verdict { label, .. }) if label == "turn.failed"))
        .expect("turn.failed");
    let why = String::from_utf8_lossy(failed.payload.as_bytes()).to_string();
    assert!(why.contains("repeated_refusal"), "{why}");
    assert!(why.contains("Do not retry"), "{why}");
    let refused = *receipts_for(&events, CAP_CONFIG_SET)
        .last()
        .expect("receipt");
    let Some(EventDetail::Receipt {
        reason_code,
        detail,
        ..
    }) = &refused.detail
    else {
        panic!("expected receipt");
    };
    assert_eq!(
        reason_code.as_deref(),
        Some("valve.approval.dedup_cooldown")
    );
    assert!(
        detail
            .as_deref()
            .is_some_and(|d| d.contains("Do not retry"))
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        h.captured.lock().expect("captured").len(),
        3,
        "no fourth model call"
    );
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn builtin_bodies_without_registry() {
    let mut cfg = GatewayConfig::default();
    cfg.registry.path = None;
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;

    // 1. Registry is absent, yet providers_list / models_list return empty cleanly.
    assert!(h.owner.registry_view().is_none());
    let providers = h
        .owner
        .providers_list()
        .expect("providers_list without registry");
    assert_eq!(providers["providers"].as_array().map(Vec::len), Some(0));
    let models = h.owner.models_list().await;
    assert_eq!(models["models"].as_array().map(Vec::len), Some(0));

    // 2. `builtin-concierge` stays connected and reports no model configured yet.
    let (outcome, _, diag) = h
        .run_owner_concierge_turn(CAP_STATUS_DIAGNOSE, &json!({}), "diagnose without registry")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done);
    assert_eq!(diag["ok"], true);
    assert_eq!(diag["model"]["registry_loaded"], false);
    assert_eq!(diag["model"]["configured"], false);
    let msg = diag["model"]["message"].as_str().expect("no-model message");
    assert!(
        msg.to_ascii_lowercase().contains("no model"),
        "expected 'no model' message, got: {msg}"
    );

    h.shutdown().await;
}

/// Guardrails treat a capability without a kind as changing state, so built-ins must say it.
#[test]
fn every_built_in_capability_declares_its_kind() {
    for capability in monoharness_gateway::concierge_capabilities() {
        let flags = capability.flags;
        assert!(flags.kind.is_some(), "{}", capability.id);
        assert_eq!(
            flags.identity_changing,
            flags.kind != Some(CapabilityKind::Read) && !flags.undoable,
            "{}: only reading and drafts leave the configuration alone",
            capability.id
        );
    }
    for id in ["working_memory.update", "receipt.read"] {
        let flags = monoharness_core::core_tool_flags(id).expect("known core tool");
        assert!(flags.kind.is_some(), "{id}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_says_what_one_person_may_do_and_takes_it_back() {
    use monoharness_gateway::action_registry::{apply_action, undo_changes_checked};
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let whoever = |account: &str| {
        let people = h.owner.handle().seams().identity.as_ref().expect("people");
        people.resolve_registered(&BodyId::new("whatsapp"), account)
    };
    let doni = "wa:user:6281277770002@s.whatsapp.net";
    let ask = json!({
        "name": "Doni", "number": "0812-7777-0002", "may": "lihat stok",
        "sees": [{ "tool": "workspace_read", "with": { "path": "stok.md" } }],
    });
    let without_number = json!({ "name": "Doni", "may": "lihat stok" });
    let refused = apply_action(&h.owner, "people.allow", &without_number, None).await;
    assert!(refused.unwrap_err().contains("phone number"));

    let applied = apply_action(&h.owner, "people.allow", &ask, None)
        .await
        .expect("allowed");
    assert_eq!(whoever(doni), Some(ActorId::new("per_doni")));
    let chat = |place| h.owner.name_of_person_at(place);
    assert_eq!(
        chat("wa:dm:6281277770002@s.whatsapp.net").as_deref(),
        Some("Doni")
    );
    assert_eq!(chat("wa:dm:6281277770003@s.whatsapp.net"), None);
    assert_eq!(whoever("wa:user:6281277770003@s.whatsapp.net"), None);
    assert_eq!(applied.to["may"], "lihat stok");
    assert_eq!(applied.to["sees"][0]["with"]["path"], "stok.md");

    undo_changes_checked(&h.owner, &[applied.undo.expect("undo")])
        .await
        .expect("undone");
    assert_eq!(whoever(doni), None);

    // Somebody who was there before keeps their accounts and roles, also when it is undone.
    let sari = json!({ "person": [
        {
            "actor_id": "per_sari", "name": "Sari", "roles": ["staff"],
            "accounts": [{ "body_id": "telegram", "account_id": "tg:user:77" }],
        },
        { "actor_id": OWNER_ID, "owner": true },
    ] });
    h.owner.config_apply(&sari).await.expect("known");
    let person = || {
        h.owner
            .config_snapshot()
            .persons
            .into_iter()
            .find(|p| p.actor_id.as_str() == "per_sari")
            .expect("sari")
    };
    let before = person();
    let ask = json!({ "name": "Sari", "number": "0812-7777-0009", "may": "lihat stok" });
    let applied = apply_action(&h.owner, "people.allow", &ask, None).await;
    let limited = person();
    assert_eq!(limited.roles, ["staff"]);
    assert_eq!(
        (limited.accounts.len(), limited.limits.is_some()),
        (2, true)
    );
    undo_changes_checked(&h.owner, &[applied.expect("allowed").undo.expect("undo")])
        .await
        .expect("undone");
    assert_eq!(person(), before);

    // What was changed after it, such as a role, is not lost by undoing it.
    let applied = apply_action(&h.owner, "people.allow", &ask, None).await;
    let mut later = sari.clone();
    later["person"][0]["roles"] = json!(["manager"]);
    h.owner.config_apply(&later).await.expect("another role");
    let undo = applied.expect("allowed").undo.expect("undo");
    let refused = undo_changes_checked(&h.owner, &[undo]).await;
    assert!(refused.unwrap_err().contains("changed since"));
    assert_eq!(person().roles, ["manager"]);
    h.shutdown().await;
}

/// What the owner said about a person counts from the start of the app, not only after a change.
#[test]
fn limits_of_people_are_known_when_the_app_starts() {
    use monoharness_gateway::governance::{build_valve_snapshot, owner_actor_from_cfg};
    use monoharness_gateway::seams::DoorController;
    let doni = PersonMappingConfig {
        actor_id: ActorId::new("per_doni"),
        name: Some("Doni".to_owned()),
        is_owner: false,
        accounts: Vec::new(),
        roles: Vec::new(),
        limits: Some(monoharness_gateway::config::PersonLimits {
            may: "lihat stok".to_owned(),
            sees: Vec::new(),
        }),
    };
    let mut cfg = GatewayConfig {
        persons: vec![doni],
        ..Default::default()
    };
    let owner = owner_actor_from_cfg(Some(cfg.policy_sections()));
    let snapshot = build_valve_snapshot(cfg.policy_sections(), &owner, Time::from_millis(0));
    assert!(snapshot.limited.contains_key(&ActorId::new("per_doni")));
    assert!(snapshot.known_actors.contains(&owner));

    let valve = Valve::with_default_policies(Default::default(), snapshot).expect("valve");
    let mut doors = ValveDoorController::new(valve);
    cfg.persons.clear();
    assert!(doors.reload_valve(cfg.policy_sections()));
    assert!(doors.valve().snapshot().limited.is_empty());
}

/// Two things can notice that the time has come: the schedules and the kernel's own timer. The
/// instruction has to reach the conversation either way.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_repeating_schedule_runs_where_it_belongs_when_the_kernel_ticks_first() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let made = json!({
        "action": "create", "cron": "0 8 * * *", "timezone": "Asia/Jakarta",
        "prompt": "Look for news", "label": "News", "place": "web:soul",
    });
    let made = monoharness_gateway::change_schedule(&h.owner, &made).await;
    let due = made.expect("created")["schedule"]["next_due_ms"]
        .as_u64()
        .expect("time");
    let handle = h.rt.handle();
    h.clock
        .advance_by(due - handle.clock().now().as_millis() + 1);
    handle
        .submit_and_wait(monoharness_core::Input::Tick)
        .await
        .expect("tick");
    let mut fired = Vec::new();
    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let log = handle.read_events().await.expect("log");
        fired = (log.iter())
            .filter(|e| e.kind == monoharness_core::EventKind::Percept)
            .map(|e| {
                (
                    e.place.as_str().to_owned(),
                    String::from_utf8_lossy(e.payload.as_bytes()).into_owned(),
                )
            })
            .collect();
        if !fired.is_empty() {
            break;
        }
    }
    let [(place, told)] = &fired[..] else {
        panic!("{fired:?}")
    };
    assert_eq!(place, "web:soul");
    // It ran every ten minutes and reported each time that there is nothing.
    let asked = "[Scheduled: News] Look for news\n\n";
    assert!(
        told.starts_with(asked) && told.contains("NO_REPLY"),
        "{told}"
    );
}

/// A watch, and what runs all the time, wait for the end of the quiet time and then come once. A
/// time that somebody chose is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn only_what_somebody_gave_a_time_starts_in_the_quiet_time() {
    const HOUR_MS: u64 = 3_600_000;
    let mut cfg = GatewayConfig::default();
    cfg.valve.quiet_hours = true;
    cfg.valve.quiet_hours_start = Some("22:00".to_owned());
    cfg.valve.quiet_hours_end = Some("07:00".to_owned());
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    let now = || h.rt.handle().clock().now().as_millis();
    let evening = 22 * HOUR_MS + 30 * 60_000;
    let day = 24 * HOUR_MS;
    h.clock.advance_by((day + evening - now() % day) % day);
    for more in [
        json!({ "label": "Watch", "watch": "tg:dm:7" }),
        json!({ "label": "Always", "cron": "*/15 * * * *" }),
        json!({ "label": "Chosen", "cron": "0 23 * * *" }),
    ] {
        let mut made =
            json!({ "action": "create", "timezone": "UTC", "prompt": "Go", "place": "web:soul" });
        made.as_object_mut()
            .expect("object")
            .extend(more.as_object().expect("object").clone());
        let made = monoharness_gateway::change_schedule(&h.owner, &made).await;
        made.expect("created");
    }
    let joko = ActorId::new("tg:user:7");
    let percept = Percept::minimal(
        joko.clone(),
        PlaceId::new("tg:dm:7"),
        Audience::new([joko, ActorId::new("soul")]),
        h.rt.handle().clock().now(),
        OpaquePayload::from_bytes(br#"{"text":"Parking?","sender_name":"Joko"}"#),
    );
    let heard = monoharness_core::Input::Percept(Box::new(percept));
    h.rt.handle().submit_and_wait(heard).await.expect("heard");

    let started = async |label: &str| {
        let log = h.rt.handle().read_events().await.expect("log");
        let title = format!("[Scheduled: {label}]");
        (log.iter())
            .filter(|e| e.kind == monoharness_core::EventKind::Percept)
            .filter(|e| String::from_utf8_lossy(e.payload.as_bytes()).starts_with(&title))
            .count()
    };
    let wait_for = async |label: &str| {
        for _ in 0..200 {
            if started(label).await > 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("{label} did not start");
    };
    h.clock.advance_by(HOUR_MS);
    wait_for("Chosen").await;
    assert_eq!((started("Watch").await, started("Always").await), (0, 0));

    h.clock.advance_by(8 * HOUR_MS);
    wait_for("Watch").await;
    wait_for("Always").await;
    assert_eq!((started("Watch").await, started("Always").await), (1, 1));
    h.shutdown().await;
}

/// The assistant saw only the name of a file that was sent before its app was connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_from_before_the_app_was_connected_can_be_opened() {
    let dir = test_dir("concierge-old-");
    let cfg = GatewayConfig {
        data_dir: Some(dir.path().to_path_buf()),
        ..GatewayConfig::default()
    };
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    let router = h.owner.handle().router().clone();
    let (gateway, app) = tokio::io::duplex(64 * 1024);
    let (read, write) = tokio::io::split(app);
    let (ask, mut asked) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let (answer, mut answers) = tokio::sync::mpsc::unbounded_channel::<Value>();
    // An app that has the file, and like a tool asks for it by the name that the assistant read.
    tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        let (mut lines, mut write) = (tokio::io::BufReader::new(read).lines(), write);
        loop {
            let frame = tokio::select! {
                Some(frame) = asked.recv() => frame,
                Ok(Some(line)) = lines.next_line() => {
                    let got: Value = serde_json::from_str(&line).expect("json");
                    let result = match got["method"].as_str() {
                        None => {
                            let _ = answer.send(got);
                            continue;
                        }
                        Some("body/discover") => json!({
                            "body_id": "body-wa", "protocol_version": { "major": 1, "minor": 0 },
                            "capabilities": [], "places": ["wa:system"],
                        }),
                        _ => json!({ "asked": got["params"]["blob_ref"] }),
                    };
                    json!({ "jsonrpc": "2.0", "id": got["id"], "result": result })
                }
                else => break,
            };
            let _ = write.write_all(format!("{frame}\n").as_bytes()).await;
        }
    });
    let (read, write) = tokio::io::split(gateway);
    let connected = h.owner.handle().connect_ndjson_body(read, write, None);
    connected.await.expect("connect");

    let place = "wa:group:1@g.us";
    let archive = router.archive().expect("archive");
    for (id, kind) in [("m1", "media"), ("m2", "text")] {
        let old = json!({
            "type": kind, "kind": "document", "chat_kind": "group", "message_id": id,
            "sender_name": "Joko", "text": format!("minutes-{id}.pdf"),
        });
        let at = Time::from_millis(500);
        (archive.keep_message("soul", place, old.to_string().as_bytes(), at)).expect("kept");
    }
    let (outcome, _, res) = h
        .run_owner_concierge_turn("chats.read", &json!({ "chat": place }), "read it")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    let told = res["messages"].as_array().expect("messages");
    let files: Vec<_> = told.iter().filter_map(|m| m["files"].as_array()).collect();
    assert_eq!(files.len(), 1, "only one of them has a file: {res}");

    let mut open = async |name: &Value| {
        let params = json!({ "headers": { "idempotency_key": "k" }, "blob_ref": name });
        let get = json!({ "jsonrpc": "2.0", "id": 7, "method": "blob/get", "params": params });
        ask.send(get).expect("ask");
        let got = tokio::time::timeout(Duration::from_secs(5), answers.recv()).await;
        got.expect("in time").expect("an answer")
    };
    let got = open(&files[0][0]["blob_ref"]).await;
    let of = got["result"]["asked"].as_str().unwrap_or_default();
    assert!(of.starts_with("message:") && of.contains("\"m1\""), "{got}");
    let got = open(&json!("old:0")).await;
    assert!(
        got["error"].is_object(),
        "a name that nobody was given: {got}"
    );
    h.shutdown().await;
}

/// One that ran once and is over starts again when it gets a new time.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_schedule_that_is_over_runs_again_at_a_new_time() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let made =
        json!({ "action": "create", "delay_secs": 60, "prompt": "Mail", "place": "web:soul" });
    let made = monoharness_gateway::change_schedule(&h.owner, &made).await;
    let id = made.expect("created")["schedule"]["id"].clone();
    h.clock.advance_by(61_000);
    let status = async || {
        let all = monoharness_gateway::list_schedules(&h.owner, None).await;
        all[0]["status"].as_str().map(str::to_owned)
    };
    for _ in 0..100 {
        if status().await.as_deref() == Some("completed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(status().await.as_deref(), Some("completed"));
    let later = json!({ "action": "update", "schedule_id": id, "delay_secs": 60 });
    let later = monoharness_gateway::change_schedule(&h.owner, &later).await;
    assert_eq!(later.expect("changed")["schedule"]["status"], "active");
    h.shutdown().await;
}

/// What one schedule finds, or its silence, must not become the answer to another.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn schedules_that_come_due_together_run_one_after_the_other() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let handle = h.rt.handle();
    let mut due = 0;
    for name in ["News", "Mail"] {
        let made = json!({
            "action": "create", "cron": "0 8 * * *", "timezone": "Asia/Jakarta",
            "prompt": name, "label": name, "place": "web:soul",
        });
        let made = monoharness_gateway::change_schedule(&h.owner, &made).await;
        due = made.expect("created")["schedule"]["next_due_ms"]
            .as_u64()
            .expect("time");
    }
    let slow = &h.provider.thinks_ms;
    slow.store(1_000, std::sync::atomic::Ordering::Relaxed);
    h.clock
        .advance_by(due - handle.clock().now().as_millis() + 1);
    let mut seen = Vec::new();
    for _ in 0..200 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let log = handle.read_events().await.expect("log");
        seen = (log.iter())
            .skip_while(|e| e.kind != monoharness_core::EventKind::Percept)
            .filter_map(|e| match &e.detail {
                _ if e.kind == monoharness_core::EventKind::Percept => Some("asked"),
                Some(monoharness_core::EventDetail::Verdict { label, .. })
                    if ["turn.input", "turn.completed", "turn.failed"]
                        .contains(&label.as_str()) =>
                {
                    Some(if label == "turn.input" {
                        "joined"
                    } else {
                        "ended"
                    })
                }
                _ => None,
            })
            .collect();
        if seen.len() >= 4 {
            break;
        }
    }
    assert_eq!(seen, ["asked", "ended", "asked", "ended"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn in_a_group_the_owner_named_a_question_needs_no_call() {
    let mut cfg = GatewayConfig::default();
    cfg.valve.always_answer = vec!["Tunas Muda".to_owned()];
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    *h.provider.classifies.lock().expect("classifies") = Some(is_open_for_it(1));
    let (named, other) = ("app:group:1", "app:group:2");
    let handle = h.owner.handle();
    let (_body, control, _) =
        crate::guest_tests::spawn_mock_body_with_caps(handle, "app", &[named, other], Vec::new());
    let tx = control.wait_connected().await;
    let said = [
        (named, "Tunas Muda", "seru ya kemarin", false),
        (named, "Tunas Muda", "rapat jam berapa", false),
        (named, "Tunas Muda", "iuran berapa", true),
        (other, "RT 04", "rapat jam berapa", false),
    ];
    for (i, (place, title, text, listen_only)) in said.into_iter().enumerate() {
        let payload = json!({ "chat_kind": "group", "chat_title": title, "sender_name": "Joko", "text": text, "listen_only": listen_only });
        let joko = ActorId::new("app:user:628111");
        let percept = Percept::minimal(
            joko.clone(),
            PlaceId::new(place),
            Audience::new([joko, ActorId::new("soul")]),
            h.clock.now(),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        );
        let id = i64::try_from(i).expect("small") + 1;
        crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, id, percept);
    }

    let mut called = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let events = handle.read_events().await.expect("log");
        called =
            (events.iter())
                .filter(|event| event.place.as_str().starts_with("app:group"))
                .filter_map(|event| match &event.detail {
                    Some(EventDetail::PerceptMeta { addressees, .. }) => {
                        Some((
                            event.place.as_str().to_owned(),
                            serde_json::from_slice::<Value>(event.payload.as_bytes())
                                .expect("json")["text"]
                                .clone(),
                            !addressees.is_empty(),
                        ))
                    }
                    _ => None,
                })
                .collect();
        let weighed_once = h
            .captured
            .lock()
            .expect("captured")
            .iter()
            .filter(|request| request.purpose == ModelPurpose::Classify)
            .any(|request| {
                flatten_prompt(request).contains("You speak only when somebody is left waiting")
            });
        if called.len() == said.len() && weighed_once && has_answered_at(&events, named) {
            break;
        }
    }
    called.sort_by_key(|(place, text, _)| (place.clone(), text.to_string()));
    let is_called = |i: usize| (called[i].1.as_str().unwrap_or_default(), called[i].2);
    assert_eq!(called.len(), 4, "{called:?}");
    assert_eq!(is_called(0), ("iuran berapa", false));
    // Stored before weighing (AMQ-63): the log event stays append-only with empty addressees,
    // while `recorded_unaddressed` starts the turn for "rapat jam berapa" without duplicating it.
    assert_eq!(is_called(1), ("rapat jam berapa", false));
    assert_eq!(is_called(2), ("seru ya kemarin", false));
    assert_eq!(is_called(3), ("rapat jam berapa", false));
    let events = handle.read_events().await.expect("log");
    assert!(
        has_answered_at(&events, named),
        "named group question must be answered"
    );
    assert!(
        !has_answered_at(&events, other),
        "unnamed group must stay quiet"
    );
    {
        let captured = h.captured.lock().expect("captured");
        let weigh_reqs: Vec<_> = (captured.iter())
            .filter(|request| request.purpose == ModelPurpose::Classify)
            .filter(|request| {
                flatten_prompt(request).contains("You speak only when somebody is left waiting")
            })
            .collect();
        assert_eq!(
            weigh_reqs.len(),
            1,
            "one question for what was written together"
        );
        assert_eq!(
            weigh_reqs[0].extra_headers,
            vec![(
                monoharness_gateway::GROUP_WEIGH_HEADER.to_owned(),
                monoharness_gateway::GROUP_WEIGH_HEADER_VALUE.to_owned(),
            )]
        );
        let prompt = flatten_prompt(weigh_reqs[0]);
        assert!(prompt.contains("0. Joko: seru ya kemarin\n1. Joko: rapat jam berapa"));
    }

    // The owner opens the other group: its question is taken up, and not written a second time.
    *h.provider.classifies.lock().expect("classifies") = Some(is_open_for_it(0));
    let open = json!({ "valve": { "always_answer": ["Tunas Muda", "RT 04"] } });
    h.owner.config_apply(&open).await.expect("applied");
    for _ in 0..150 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let events = handle.read_events().await.expect("log");
        let there = || events.iter().filter(|e| e.place.as_str() == other);
        let is_start = |e: &&EventRecord| matches!(&e.detail, Some(EventDetail::Verdict { label, .. }) if label == "turn.started");
        if there().any(|e| is_start(&e)) {
            assert_eq!(there().filter(|e| e.kind == EventKind::Percept).count(), 1);
            return;
        }
    }
    panic!("the question before the group was opened was not taken up");
}

/// "Not you" is remembered for the group, and the next question to the model says so.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_group_did_not_want_answered_is_remembered_there() {
    let mut cfg = GatewayConfig::default();
    cfg.valve.always_answer = vec!["Tunas Muda".to_owned()];
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    let lesson = "Questions to Joko are for Joko.";
    *h.provider.classifies.lock().expect("classifies") =
        Some(json!({ "open": false, "lesson": lesson }).to_string());
    let (handle, place) = (h.owner.handle(), "app:group:1");
    let (_body, control, _) =
        crate::guest_tests::spawn_mock_body_with_caps(handle, "app", &[place], Vec::new());
    let tx = control.wait_connected().await;
    let asked = || -> Vec<String> {
        let captured = h.captured.lock().expect("captured");
        (captured.iter().map(flatten_prompt))
            .filter(|prompt| prompt.contains("You speak only when somebody is left waiting"))
            .collect()
    };
    for (id, text) in [(1, "I asked Joko, not you"), (2, "Joko, are you coming")] {
        let payload = json!({ "chat_kind": "group", "chat_title": "Tunas Muda", "sender_name": "Sari", "text": text });
        let sari = ActorId::new("app:user:628222");
        let percept = Percept::minimal(
            sari.clone(),
            PlaceId::new(place),
            Audience::new([sari, ActorId::new("soul")]),
            h.clock.now(),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        );
        crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, id, percept);
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if asked().len() == usize::try_from(id).expect("small") {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let asked = asked();
    assert_eq!(asked.len(), 2);
    assert!(!asked[0].contains(lesson));
    assert!(asked[1].contains(lesson), "{}", asked[1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn records_read_reports_cancelled_entries_of_this_chat_only() {
    let dir = test_dir("records-cancelled-");
    let h = serving(&dir).await;
    let book_a = json!({ "what": "Sound check Yoga", "thing": "Ruang A", "from": "2027-01-16 10:00", "until": "2027-01-16 11:00" });
    let (o1, _, res_a) = h
        .run_turn_of(BUDI, "records.keep", &book_a, &from_app("Budi", "book A"))
        .await;
    assert_eq!(o1, ReceiptOutcome::Done, "{res_a}");
    let id_a = res_a["id"].as_u64().expect("id_a");

    let book_b = json!({ "what": "Secret SARI booking", "thing": "Ruang B", "other_than": ["Ruang A"], "from": "2027-01-16 12:00", "until": "2027-01-16 13:00" });
    let (o2, _, res_b) = h
        .run_turn_of(SARI, "records.keep", &book_b, &from_app("Sari", "book B"))
        .await;
    assert_eq!(o2, ReceiptOutcome::Done, "{res_b}");
    let id_b = res_b["id"].as_u64().expect("id_b");

    // Owner cancels both bookings.
    for id in [id_a, id_b] {
        let cancel = json!({ "id": id, "cancel": true });
        let prompt = format!("cancel booking {id}");
        let (oc, _, cres) = h
            .run_turn_of(OWNER_CHAT, "records.keep", &cancel, &prompt)
            .await;
        assert_eq!(oc, ReceiptOutcome::Done, "{cres}");
    }

    // Reading from BUDI's chat shows BUDI's cancelled booking, NEVER SARI's.
    let (or, _, read_a) = h
        .run_turn_of(
            BUDI,
            "records.read",
            &json!({}),
            &from_app("Budi", "show-budi-bookings"),
        )
        .await;
    assert_eq!(or, ReceiptOutcome::Done, "{read_a}");
    assert_eq!(read_a["of_this_chat"], json!([]));
    let cancelled = read_a["cancelled_in_this_chat"]
        .as_array()
        .expect("cancelled_in_this_chat array");
    assert_eq!(cancelled.len(), 1, "{read_a}");
    assert_eq!(cancelled[0]["id"], id_a);
    assert_eq!(cancelled[0]["status"], "cancelled");
    assert_eq!(cancelled[0]["thing"], "Ruang A");
    assert!(
        cancelled[0]["cancelled_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(!read_a.to_string().contains("Secret SARI"));
    assert!(read_a["next"].as_str().unwrap_or("").contains("CANCELLED"));
    h.shutdown().await;
}

/// The model found that message `number` waits for the assistant.
fn is_open_for_it(number: usize) -> String {
    json!({
        "heard": "a question",
        "open": true,
        "messages": [{ "message": number, "from": "me", "say": null, "urgent": false }]
    })
    .to_string()
}

/// Somebody writes `message` in a group; `calls` when the app says that it is for the assistant.
fn said_in_a_group(place: &str, message: Value, calls: bool, at: Time) -> Percept {
    let mut payload =
        json!({ "chat_kind": "group", "chat_title": "Tunas Muda", "sender_name": "Joko" });
    if let (Some(payload), Value::Object(message)) = (payload.as_object_mut(), message) {
        payload.extend(message);
    }
    let joko = ActorId::new("app:user:628111");
    let mut percept = Percept::minimal(
        joko.clone(),
        PlaceId::new(place),
        Audience::new([joko, ActorId::new("soul")]),
        at,
        OpaquePayload::from_bytes(payload.to_string().as_bytes()),
    );
    percept.addressees = calls.then(|| ActorId::new("soul")).into_iter().collect();
    percept
}

/// The messages of `place` in the log, each with whether it called the assistant.
fn heard_at(events: &[EventRecord], place: &str) -> Vec<bool> {
    (events.iter().filter(|event| event.place.as_str() == place))
        .filter_map(|event| match &event.detail {
            Some(EventDetail::PerceptMeta { addressees, .. }) => Some(!addressees.is_empty()),
            _ => None,
        })
        .collect()
}

fn has_answered_at(events: &[EventRecord], place: &str) -> bool {
    (events.iter()).any(|event| {
        event.place.as_str() == place
            && matches!(&event.detail, Some(EventDetail::Verdict { label, .. }) if label == "turn.started")
    })
}

/// While nothing usable comes back about who is meant, nobody is taken to have called: the message
/// is kept, and answered once the model can say that it is for the assistant.
#[tokio::test(flavor = "multi_thread")]
async fn a_group_that_could_not_be_weighed_is_left_alone_until_it_can_be() {
    let mut cfg = GatewayConfig::default();
    cfg.valve.always_answer = vec!["Tunas Muda".to_owned()];
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    *h.provider.classifies.lock().expect("classifies") = Some("no idea".to_owned());
    let (handle, place) = (h.owner.handle(), "app:group:1");
    let (_body, control, _) =
        crate::guest_tests::spawn_mock_body_with_caps(handle, "app", &[place], Vec::new());
    let tx = control.wait_connected().await;
    let question = said_in_a_group(
        place,
        json!({ "text": "rapat jam berapa" }),
        false,
        h.clock.now(),
    );
    crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, 1, question);
    let mut events = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        events = handle.read_events().await.expect("log");
        if !heard_at(&events, place).is_empty() {
            break;
        }
    }
    assert_eq!(heard_at(&events, place), [false], "it is kept, for nobody");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let events = handle.read_events().await.expect("log");
    assert!(!has_answered_at(&events, place), "no guess is made");

    *h.provider.classifies.lock().expect("classifies") = Some(is_open_for_it(0));
    for _ in 0..150 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let events = handle.read_events().await.expect("log");
        if has_answered_at(&events, place) {
            assert_eq!(heard_at(&events, place).len(), 1, "it is not written twice");
            crate::settled_events(handle).await;
            let captured = h.captured.lock().expect("captured");
            let prompts: Vec<String> = captured.iter().map(flatten_prompt).collect();
            // What it may say depends on the group, which its instructions know by name.
            let named = format!("place={place} [app, group \"Tunas Muda\"]").to_lowercase();
            assert!(
                prompts.iter().any(|p| p.to_lowercase().contains(&named)),
                "the prompt names the group"
            );
            assert!(
                prompts
                    .iter()
                    .any(|p| p.contains("called: no. This was said to a group that you serve.")),
                "the assistant knows that nobody called it"
            );
            return;
        }
    }
    panic!("the question was forgotten");
}

/// In a group of other people the assistant is a guest, also when the group is in both lists.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_in_a_group_is_told_so_when_it_weighs_and_when_it_answers() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    *h.provider.classifies.lock().expect("classifies") = Some(is_open_for_it(0));
    let (handle, place) = (h.owner.handle(), "app:group:1");
    let (_body, control, _) =
        crate::guest_tests::spawn_mock_body_with_caps(handle, "app", &[place], Vec::new());
    let tx = control.wait_connected().await;
    let ask = |id: i64, text: &str| {
        let question = said_in_a_group(place, json!({ "text": text }), false, h.clock.now());
        crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, id, question);
    };
    ask(1, "seru ya kemarin");
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if !heard_at(&handle.read_events().await.expect("log"), place).is_empty() {
            break;
        }
    }
    let join = json!({ "valve": { "guest_in": ["tunas muda"], "always_answer": ["tunas muda"] } });
    h.owner.config_apply(&join).await.expect("applied");
    assert_eq!(
        h.owner.config_snapshot().valve.guest_in,
        [format!("tunas muda ({place})")],
        "the group is kept by its id"
    );

    ask(2, "rapat jam berapa");
    for _ in 0..150 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if has_answered_at(&handle.read_events().await.expect("log"), place) {
            crate::settled_events(handle).await;
            let captured = h.captured.lock().expect("captured");
            let prompts: Vec<String> = captured.iter().map(flatten_prompt).collect();
            let is_told = |what: &str| prompts.iter().any(|prompt| prompt.contains(what));
            assert!(is_told("You are a GUEST"));
            assert!(!is_told("You are a HOST"));
            assert!(is_told(
                "called: no. This was said to a group of other people"
            ));
            return;
        }
    }
    panic!("the question was not answered");
}

/// People quote the assistant also to laugh about it. Only in a group that nobody opened to it does
/// a quote always call it, as nothing is weighed there.
#[tokio::test(flavor = "multi_thread")]
async fn a_quote_of_the_assistant_is_weighed_with_what_it_quotes() {
    let mut cfg = GatewayConfig::default();
    cfg.valve.always_answer = vec!["Tunas Muda".to_owned()];
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;
    *h.provider.classifies.lock().expect("classifies") = Some(r#"{"open":false}"#.to_owned());
    let (open, closed) = ("app:group:1", "app:group:2");
    let handle = h.owner.handle();
    let (_body, control, _) =
        crate::guest_tests::spawn_mock_body_with_caps(handle, "app", &[open, closed], Vec::new());
    let tx = control.wait_connected().await;
    let quoting = |quoted: &str, title: &str| {
        json!({
            "text": "haha", "chat_title": title,
            "quoted_text": quoted, "quoted_from": { "name": "Mono", "me": true },
        })
    };
    let said = [
        (open, quoting("Kumpul jam 6.", "Tunas Muda")),
        (open, quoting("Hari apa?", "Tunas Muda")),
        (closed, quoting("Kumpul jam 6.", "RT 04")),
    ];
    for (id, (place, message)) in (1..).zip(said) {
        let percept = said_in_a_group(place, message, true, h.clock.now());
        crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, id, percept);
    }
    let mut events = Vec::new();
    let mut weighed = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        events = handle.read_events().await.expect("log");
        weighed = h
            .captured
            .lock()
            .expect("captured")
            .iter()
            .map(flatten_prompt)
            .find(|prompt| prompt.contains("You speak only when somebody is left waiting"));
        if heard_at(&events, open).len() + heard_at(&events, closed).len() == 3 && weighed.is_some()
        {
            break;
        }
    }
    let mut called = heard_at(&events, open);
    called.sort_unstable();
    assert_eq!(called, [false, true], "an answer to its question is for it");
    assert_eq!(heard_at(&events, closed), [true]);
    let weighed = weighed.expect("weighed");
    assert!(
        weighed.contains(r#"0. Joko: [replying to you: "Kumpul jam 6."] haha"#),
        "{weighed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_owner_allows_a_group_counts_there_and_nowhere_else() {
    use monoharness_gateway::action_registry::{apply_action, undo_changes_checked};
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let handle = h.owner.handle();
    let (board, members, fake) = ("app:group:1", "app:group:2", "app:group:3");
    let (_body, control, _) = crate::guest_tests::spawn_mock_body_with_caps(
        handle,
        "app",
        &[board, members, fake],
        Vec::new(),
    );
    let tx = control.wait_connected().await;
    let say = |id: i64, place: &str, title: &str, number: &str| {
        let payload = json!({ "chat_kind": "group", "chat_title": title, "sender_name": "Sari", "text": format!("kas berapa? ({id})") });
        let sari = ActorId::new(format!("app:user:{number}"));
        let percept = Percept::minimal(
            sari.clone(),
            PlaceId::new(place),
            Audience::new([sari, ActorId::new("soul")]),
            h.clock.now(),
            OpaquePayload::from_bytes(payload.to_string().as_bytes()),
        );
        crate::gateway_tests::mpsc_tx_handle::BodyControl::send_percept(&tx, id, percept);
    };
    let writers = async |place: &str, count: usize| {
        for _ in 0..200 {
            let events = handle.read_events().await.expect("log");
            let there: Vec<String> = (events.iter())
                .filter(|e| e.place.as_str() == place && e.kind == EventKind::Percept)
                .map(|e| e.actor.as_str().to_owned())
                .collect();
            if there.len() == count {
                return there;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{place} did not get {count} messages");
    };
    let allow = json!({
        "name": "Pengurus", "group": "pengurus", "may": "lihat kas",
        "sees": [{ "tool": "workspace_read", "with": { "path": "kas.md" } }],
    });
    let fajar = json!({
        "name": "Fajar", "number": "0812-7777-0002", "may": "lihat stok",
        "sees": [{ "tool": "workspace_read", "with": { "path": "stok.md" } }],
    });
    let unknown = apply_action(&h.owner, "people.allow", &allow, None).await;
    assert!(unknown.unwrap_err().contains("no group pengurus"));

    say(1, board, "Pengurus", "628111");
    assert!(writers(board, 1).await[0].starts_with("guest_"));
    let applied = apply_action(&h.owner, "people.allow", &allow, None)
        .await
        .expect("allowed");
    apply_action(&h.owner, "people.allow", &fajar, None)
        .await
        .expect("allowed");
    say(2, board, "Pengurus", "628111");
    say(3, board, "Pengurus", "6281277770002");
    say(4, members, "Anggota", "628111");
    say(5, members, "Anggota", "6281277770002");
    say(6, fake, "Pengurus", "628999");
    assert_eq!(
        writers(board, 3).await[1..],
        ["per_pengurus", "per_pengurus"]
    );
    let there = writers(members, 2).await;
    assert!(there[0].starts_with("guest_"));
    assert_eq!(there[1], "per_fajar@group", "not what is for him alone");
    assert!(writers(fake, 1).await[0].starts_with("guest_"));

    // Fajar left the board, but is still in its group: he no longer counts as one of it.
    let left = json!({ "name": "Fajar", "number": "0812-7777-0002", "may": "" });
    apply_action(&h.owner, "people.allow", &left, None)
        .await
        .expect("taken back");
    say(8, board, "Pengurus", "6281277770002");
    assert_eq!(writers(board, 4).await[3], "per_fajar");

    let again = json!({ "name": "Kas", "group": "Pengurus", "may": "lihat kas" });
    let several = apply_action(&h.owner, "people.allow", &again, None).await;
    assert!(several.unwrap_err().contains("several groups"));
    let answer = |group: &str| json!({ "valve": { "always_answer": [group, "Pak Budi"] } });
    let several = h.owner.config_apply(&answer("pengurus")).await;
    assert!(several.unwrap_err().message.contains("several groups"));
    let one = h.owner.config_apply(&answer("anggota")).await;
    one.expect("applied");
    assert_eq!(
        h.owner.config_snapshot().valve.always_answer,
        [format!("anggota ({members})"), "Pak Budi".to_owned()],
        "a group is kept by its id"
    );

    undo_changes_checked(&h.owner, &[applied.undo.expect("undo")])
        .await
        .expect("undone");
    say(7, board, "Pengurus", "628111");
    assert!(writers(board, 5).await[4].starts_with("guest_"));
}

/// Only a person's own message lets an assistant write an app: a chat app may bring it, a schedule
/// may not.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_schedule_does_not_write_apps_and_the_owner_on_a_phone_does() {
    let h = ConciergeHarness::boot(GatewayConfig::default(), None, Vec::new()).await;
    let app = json!({ "plugin_id": "my-shop", "code": "plugin({})" });
    let place = CONCIERGE_PLACE_ID;
    for marker in ["Tidy the shop", "Connect my shop"] {
        let write = "system.plugin_write";
        (h.provider).when_turn_emit_act(marker, write, place, &[OWNER_ID], &app);
    }
    let made = json!({
        "action": "create", "cron": "0 8 * * *", "timezone": "UTC",
        "prompt": "Tidy the shop", "label": "Tidy", "place": "web:soul",
    });
    let made = monoharness_gateway::change_schedule(&h.owner, &made).await;
    let due = made.expect("created")["schedule"]["next_due_ms"].as_u64();
    let now = h.rt.handle().clock().now().as_millis();
    h.clock.advance_by(due.expect("time") - now + 1);
    (h.rt.handle().submit_and_wait(Input::Tick).await).expect("tick");
    // The schedules are looked at every few seconds.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let events = h.wait_for_receipt_count(1).await;
    let (outcome, code, _) = ConciergeHarness::extract_receipt_outcome(&events, 0, "schedule");
    assert_eq!(outcome, ReceiptOutcome::Refused);
    assert_eq!(code.as_deref(), Some("OWNER_TRUSTED_ONLY"));

    let words = "Connect my shop";
    h.submit_percept(OWNER_ID, "tg:dm:1", Taint::Untrusted, words)
        .await;
    let events = h.wait_for_receipt_count(2).await;
    let (outcome, _, told) = ConciergeHarness::extract_receipt_outcome(&events, 1, "phone");
    assert_eq!(outcome, ReceiptOutcome::Done, "{told}");
    assert_eq!(told["plugin_id"], "my-shop", "{told}");
}

const BUDI: (&str, &str) = ("guest_budi", "wa:dm:budi");
const SARI: (&str, &str) = ("guest_sari", "wa:dm:sari");
const OWNER_CHAT: (&str, &str) = (OWNER_ID, OWNER_PLACE);

async fn serving(dir: &tempfile::TempDir) -> ConciergeHarness {
    let mut cfg = GatewayConfig {
        data_dir: Some(dir.path().to_path_buf()),
        ..GatewayConfig::default()
    };
    cfg.valve.answer_everyone = true;
    ConciergeHarness::boot(cfg, None, Vec::new()).await
}

/// What `name` writes in the app, with their name in it.
fn from_app(name: &str, said: &str) -> String {
    let phone = format!("+62{}", name.len());
    json!({ "type": "text", "chat_kind": "dm", "sender_name": name, "sender_phone": phone, "text": said })
        .to_string()
}

/// Two people served in two chats cannot get the same hour, and neither learns of the other. The
/// owner sees both.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn what_only_one_can_have_is_kept_for_one_and_only_the_owner_sees_for_whom() {
    let dir = test_dir("records-");
    let h = serving(&dir).await;
    let wants = |thing: &str, from: &str, until: &str| json!({ "what": "Kontrol gigi, sakit sejak kemarin", "thing": thing, "from": from, "until": until });

    let nine = wants("dr. Ratna", "2026-12-28 09:00", "2026-12-28 09:30");
    let (outcome, _, res) = h
        .run_turn_of(BUDI, "records.keep", &nine, &from_app("Budi", "jam 9 ya"))
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    assert_eq!(res["from"], "2026-12-28 09:00 Mon");
    let of_budi = res["id"].clone();

    // Written another way, and only half of it at the same time.
    let late = wants("Dr Ratna", "2026-12-28T09:15:00+07:00", "2026-12-28 09:45");
    let (outcome, code, res) = h
        .run_turn_of(SARI, "records.keep", &late, &from_app("Sari", "jam 9.15"))
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{res}");
    assert_eq!(code.as_deref(), Some("TAKEN"));
    assert_eq!(res["taken"][0]["from"], "2026-12-28 09:00 Mon", "{res}");
    let (_, _, seen) = h
        .run_turn_of(
            SARI,
            "records.read",
            &json!({}),
            &from_app("Sari", "kosong?"),
        )
        .await;
    assert_eq!(seen["of_this_chat"], json!([]), "{seen}");
    assert_eq!(seen["taken"][0]["thing"], "dr. Ratna", "{seen}");
    assert_eq!(seen["things"], json!(["dr. Ratna"]), "{seen}");
    for told in [&res, &seen] {
        let told = told.to_string().to_lowercase();
        for secret in ["budi", "sakit", "+624"] {
            assert!(!told.contains(secret), "Sari learns {secret}: {told}");
        }
    }

    // Right after it is free; a new name is checked against names already in use first.
    let (outcome, _, res) = h
        .run_turn_of(
            SARI,
            "records.keep",
            &json!({ "what": "Kontrol", "thing": "dr. Ratna", "from": "2026-12-28 09:30" }),
            &from_app("Sari", "2026-12-28 09:30"),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");

    let bima = json!({ "what": "Kontrol", "thing": "dr. Bima", "from": "2026-12-28 09:00" });
    let (outcome, code, res) = h
        .run_turn_of(
            SARI,
            "records.keep",
            &bima,
            &from_app("Sari", "2026-12-28 09:00"),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{res}");
    assert_eq!(code.as_deref(), Some("UNKNOWN_THING"), "{res}");
    assert_eq!(res["things"], json!(["dr. Ratna"]), "{res}");
    assert!(
        !res.to_string().to_lowercase().contains("budi"),
        "Sari learns Budi: {res}"
    );
    let bima_ok = json!({
        "what": "Kontrol",
        "thing": "dr. Bima",
        "from": "2026-12-28 09:00",
        "other_than": ["dr. Ratna"],
    });
    let (outcome, _, res) = h
        .run_turn_of(SARI, "records.keep", &bima_ok, &from_app("Sari", "bima ya"))
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");

    // Nobody changes or takes away what is another's, and does not hear that it is there.
    for (said, change) in [
        ("hapus", json!({ "id": of_budi, "cancel": true })),
        ("ganti", json!({ "id": of_budi, "what": "x" })),
    ] {
        let (outcome, code, res) = h
            .run_turn_of(SARI, "records.keep", &change, &from_app("Sari", said))
            .await;
        assert_eq!(outcome, ReceiptOutcome::Refused, "{res}");
        assert_eq!(code.as_deref(), Some("NOT_FOUND"));
    }

    let day = json!({ "from": "2026-12-28" });
    let (_, _, all) = h
        .run_turn_of(OWNER_CHAT, "records.read", &day, "besok siapa?")
        .await;
    let who: Vec<_> = (all["records"].as_array().expect("records").iter())
        .map(|one| {
            (
                one["who"].as_str().unwrap_or(""),
                one["from"].as_str().unwrap_or(""),
            )
        })
        .collect();
    let monday = |hour| format!("2026-12-28 {hour} Mon");
    let (nine, half) = (monday("09:00"), monday("09:30"));
    assert_eq!(
        who,
        [("Budi", &*nine), ("Sari", &*nine), ("Sari", &*half)],
        "{all}"
    );
    assert_eq!(all["records"][0]["phone"], "+624", "{all}");
    let (_, _, none) = h
        .run_turn_of(
            OWNER_CHAT,
            "records.read",
            &json!({ "from": "2026-12-29" }),
            "lusa?",
        )
        .await;
    assert_eq!(none["records"], json!([]));

    // The time that somebody gives back can be had again.
    let back = json!({ "id": of_budi, "cancel": true });
    let (outcome, _, res) = h
        .run_turn_of(BUDI, "records.keep", &back, &from_app("Budi", "batal"))
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    let (outcome, _, res) = h
        .run_turn_of(
            SARI,
            "records.keep",
            &json!({ "what": "Anak", "thing": "dr. Ratna", "from": "2026-12-28 09:00" }),
            &from_app("Sari", "sekarang?"),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    h.shutdown().await;
}

/// The owner corrects a record from their own chat, blocks a day, and hears whom to tell.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_owner_changes_what_was_kept_and_blocks_a_day() {
    let dir = test_dir("records-owner-");
    let h = serving(&dir).await;
    let cake = json!({ "what": "2 kue tart, ambil jam 10" });
    let (_, _, kept) = h
        .run_turn_of(BUDI, "records.keep", &cake, &from_app("Budi", "pesan kue"))
        .await;
    let more = json!({ "id": kept["id"], "what": "3 kue tart, ambil jam 10" });
    let (outcome, _, res) = h
        .run_turn_of(OWNER_CHAT, "records.keep", &more, "jadi 3")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    assert!(
        res["next"]
            .as_str()
            .is_some_and(|next| next.contains(BUDI.1)),
        "{res}"
    );
    let (_, _, seen) = h
        .run_turn_of(
            BUDI,
            "records.read",
            &json!({}),
            &from_app("Budi", "pesananku?"),
        )
        .await;
    let his = seen["of_this_chat"].as_array().expect("records");
    assert_eq!(his.len(), 1, "changed, not doubled: {seen}");
    assert_eq!(his[0]["what"], "3 kue tart, ambil jam 10");

    let off = json!({ "what": "Libur", "thing": "dr. Ratna", "from": "2026-12-30" });
    let (outcome, _, res) = h
        .run_turn_of(OWNER_CHAT, "records.keep", &off, "libur")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    let wants = json!({ "what": "Kontrol", "thing": "dr. Ratna", "from": "2026-12-30 16:00" });
    let (_, code, res) = h
        .run_turn_of(
            BUDI,
            "records.keep",
            &wants,
            &from_app("Budi", "rabu jam 4"),
        )
        .await;
    assert_eq!(code.as_deref(), Some("TAKEN"), "{res}");
    h.shutdown().await;
}

/// In a group others read along, so what somebody had kept in private is not shown there.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_group_does_not_see_what_was_kept_in_private() {
    let dir = test_dir("records-group-");
    let h = serving(&dir).await;
    let debt = json!({ "what": "Utang 300 ribu, minta tempo" });
    h.run_turn_of(BUDI, "records.keep", &debt, &from_app("Budi", "utang"))
        .await;
    let group =
        json!({ "type": "text", "chat_kind": "group", "sender_name": "Budi", "text": "punyaku?" });
    let (outcome, _, seen) = h
        .run_turn_of(
            (BUDI.0, "wa:group:1"),
            "records.read",
            &json!({}),
            &group.to_string(),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{seen}");
    assert_eq!(seen["of_this_chat"], json!([]), "{seen}");
    h.shutdown().await;
}

/// What people wanted passed on is among the records too, so whoever looks there misses nothing. A
/// turn that also keeps the matter itself leaves one record of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn what_the_owner_was_told_is_among_the_records_once() {
    let dir = test_dir("records-told-");
    let h = serving(&dir).await;
    let dark = json!({ "what": "Listrik kamar 4 mati" });
    let (outcome, _, res) = h
        .run_turn_of(BUDI, "owner.tell", &dark, &from_app("Budi", "mati lampu"))
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");

    let said = from_app("Sari", "pesan kue");
    let wants = json!({ "what": "Sari pesan kue" });
    (h.provider).when_turn_emit_act(
        "pesan kue",
        "owner.tell",
        CONCIERGE_PLACE_ID,
        &[SARI.0],
        &wants,
    );
    let cake = json!({ "what": "2 kue tart, ambil Senin" });
    h.run_turn_of(SARI, "records.keep", &cake, &said).await;
    let both = async {
        loop {
            let events = h.owner.handle().read_events().await.expect("events");
            if events
                .iter()
                .filter(|e| e.kind == EventKind::Receipt)
                .count()
                >= 3
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    (tokio::time::timeout(Duration::from_secs(5), both).await).expect("told and kept");

    let (_, _, all) = h
        .run_turn_of(OWNER_CHAT, "records.read", &json!({}), "ada apa hari ini?")
        .await;
    let what: Vec<_> = (all["records"].as_array().expect("records").iter())
        .map(|one| one["what"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        what,
        ["Listrik kamar 4 mati", "2 kue tart, ambil Senin"],
        "{all}"
    );
    h.shutdown().await;
}

/// Fires two `records.keep` calls at once from Budi and Sari, checks that only one succeeds, that
/// the refused response leaks nothing about the winner, and that retrying with the canonical name
/// returns `TAKEN`.
async fn assert_concurrent_slot_takes_only_one(
    h: &ConciergeHarness,
    tag: &str,
    a: (&str, &str, &str, Option<Value>),
    b: (&str, &str, &str, Option<Value>),
    expected_refusal: &str,
) -> (Value, String) {
    let before = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();

    let payload = |what: &str, (thing, from, until, other): &(&str, &str, &str, Option<Value>)| {
        let mut val = json!({ "what": what, "thing": thing, "from": from, "until": until });
        if let Some(other) = other {
            val["other_than"] = other.clone();
        }
        val
    };
    let text_a = format!("{tag} budi");
    let text_b = format!("{tag} sari");
    let payload_a = payload("rahasia-alpha", &a);
    let payload_b = payload("rahasia-beta", &b);
    let prompt_a = from_app("Budi", &text_a);
    let prompt_b = from_app("Sari", &text_b);

    h.provider.when_turn_emit_act(
        &text_a,
        "records.keep",
        CONCIERGE_PLACE_ID,
        &[BUDI.0],
        &payload_a,
    );
    h.provider.when_turn_emit_act(
        &text_b,
        "records.keep",
        CONCIERGE_PLACE_ID,
        &[SARI.0],
        &payload_b,
    );
    tokio::join!(
        h.submit_percept(BUDI.0, BUDI.1, Taint::Trusted, &prompt_a),
        h.submit_percept(SARI.0, SARI.1, Taint::Trusted, &prompt_b),
    );

    let events = h.wait_for_receipt_count(before + 2).await;
    let outcomes = [
        ConciergeHarness::extract_receipt_outcome(&events, before, "first concurrent receipt"),
        ConciergeHarness::extract_receipt_outcome(&events, before + 1, "second concurrent receipt"),
    ];
    let done: Vec<_> = outcomes
        .iter()
        .filter(|(o, _, _)| *o == ReceiptOutcome::Done)
        .collect();
    let refused: Vec<_> = outcomes
        .iter()
        .filter(|(o, _, _)| *o == ReceiptOutcome::Refused)
        .collect();
    assert_eq!(done.len(), 1, "{tag}: expected 1 done, got {outcomes:?}");
    assert_eq!(
        refused.len(),
        1,
        "{tag}: expected 1 refused, got {outcomes:?}"
    );

    let (_, ref_code, ref_res) = refused[0];
    assert_eq!(
        ref_code.as_deref(),
        Some(expected_refusal),
        "{tag}: {ref_res}"
    );

    let (_, _, all) = h
        .run_turn_of(
            OWNER_CHAT,
            "records.read",
            &json!({ "from": a.1 }),
            "siapa?",
        )
        .await;
    let records = all["records"].as_array().expect("records");
    assert_eq!(records.len(), 1, "{tag}: double-booked: {all}");
    let winner = &records[0];
    let winner_who = winner["who"].as_str().expect("winner who");
    let winner_what = winner["what"].as_str().expect("winner what");
    let winner_phone = winner["phone"].as_str().expect("winner phone");
    let winner_thing = winner["thing"].as_str().expect("winner thing").to_owned();

    let leaked = ref_res.to_string().to_lowercase();
    for secret in [
        winner_who.to_lowercase(),
        winner_what.to_lowercase(),
        winner_phone.to_lowercase(),
    ] {
        assert!(
            !leaked.contains(&secret),
            "{tag}: leaked {secret} in {ref_res}"
        );
    }

    if expected_refusal == "UNKNOWN_THING" {
        let things = ref_res["things"].as_array().expect("things");
        assert!(
            things
                .iter()
                .any(|t| t.as_str() == Some(winner_thing.as_str())),
            "{tag}: missing winner {winner_thing} in {ref_res}"
        );
        let loser = if winner_who == "Budi" {
            (SARI, "Sari")
        } else {
            (BUDI, "Budi")
        };
        let retry = json!({ "what": "ulang", "thing": winner_thing, "from": a.1, "until": a.2 });
        let (outcome, code, res) = h
            .run_turn_of(
                loser.0,
                "records.keep",
                &retry,
                &from_app(loser.1, &format!("{tag} retry")),
            )
            .await;
        assert_eq!(outcome, ReceiptOutcome::Refused, "{tag}: {res}");
        assert_eq!(code.as_deref(), Some("TAKEN"), "{tag}: {res}");
        let retry_str = res.to_string().to_lowercase();
        for secret in [
            winner_who.to_lowercase(),
            winner_what.to_lowercase(),
            winner_phone.to_lowercase(),
        ] {
            assert!(
                !retry_str.contains(&secret),
                "{tag}: retry leaked {secret}: {res}"
            );
        }
    }
    (winner.clone(), winner_thing)
}

/// Concurrent bookings with variant spellings cannot double-book across clinic, futsal, kos and
/// event domains, and never expose the other customer's name or details.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn variant_and_unknown_names_cannot_double_book_concurrently() {
    // 1. Clinic: "Rina" vs "dr. Rina" from empty, plus CAS retry race with an existing doctor.
    let dir = test_dir("records-race-clinic-");
    let h = serving(&dir).await;
    let (_, rina_name) = assert_concurrent_slot_takes_only_one(
        &h,
        "clinic-rina",
        ("Rina", "2026-12-28 09:00", "2026-12-28 09:30", None),
        ("dr. Rina", "2026-12-28 09:00", "2026-12-28 09:30", None),
        "UNKNOWN_THING",
    )
    .await;

    // A read filtered to another day still exposes canonical known names (without customer PII).
    let (_, _, seen) = h
        .run_turn_of(
            SARI,
            "records.read",
            &json!({ "from": "2027-01-05" }),
            &from_app("Sari", "bulan depan?"),
        )
        .await;
    assert_eq!(seen["things"], json!([rina_name]), "{seen}");
    let seen_str = seen.to_string().to_lowercase();
    for secret in ["rahasia-alpha", "rahasia-beta", "+624"] {
        assert!(!seen_str.contains(secret), "read leaked {secret}: {seen}");
    }

    // Both concurrently retry with other_than = [rina_name] for variants of a second doctor.
    let other = Some(json!([rina_name]));
    let (_, dewi_name) = assert_concurrent_slot_takes_only_one(
        &h,
        "clinic-dewi",
        (
            "Dewi",
            "2026-12-29 10:00",
            "2026-12-29 10:30",
            other.clone(),
        ),
        ("dr. Dewi", "2026-12-29 10:00", "2026-12-29 10:30", other),
        "UNKNOWN_THING",
    )
    .await;
    assert_ne!(dewi_name, rina_name);

    // Editing a record without changing thing succeeds; renaming to a variant is refused.
    let winner = h
        .run_turn_of(
            OWNER_CHAT,
            "records.read",
            &json!({ "from": "2026-12-28" }),
            "hari ini?",
        )
        .await
        .2;
    let id = winner["records"][0]["id"].clone();
    let (outcome, _, res) = h
        .run_turn_of(
            OWNER_CHAT,
            "records.keep",
            &json!({ "id": id, "what": "Kontrol ulang" }),
            "ubah catatan",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{res}");
    let new_id = res["id"].clone();
    let variant = if rina_name == "Rina" {
        "dr. Rina"
    } else {
        "Rina"
    };
    let (outcome, code, res) = h
        .run_turn_of(
            OWNER_CHAT,
            "records.keep",
            &json!({ "id": new_id, "thing": variant }),
            "ubah nama",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "{res}");
    assert_eq!(code.as_deref(), Some("UNKNOWN_THING"), "{res}");
    assert_eq!(res["things"], json!([dewi_name]), "{res}");

    // Bad shapes for other_than and punctuation-only thing are rejected cleanly.
    for (said, args) in [
        (
            "bad-list",
            json!({ "what": "x", "thing": "A", "other_than": "Rina" }),
        ),
        ("bad-thing", json!({ "what": "x", "thing": "..." })),
    ] {
        let (outcome, code, res) = h
            .run_turn_of(SARI, "records.keep", &args, &from_app("Sari", said))
            .await;
        assert_eq!(outcome, ReceiptOutcome::Refused, "{said}: {res}");
        assert_eq!(code.as_deref(), Some("INVALID_PARAMS"), "{said}: {res}");
    }
    h.shutdown().await;

    // 2. Futsal: exact normalized match ("Lapangan 1" vs "lapangan  1") and variant ("Lap 1").
    let dir = test_dir("records-race-futsal-");
    let h = serving(&dir).await;
    assert_concurrent_slot_takes_only_one(
        &h,
        "futsal-space",
        ("Lapangan 1", "2026-12-28 19:00", "2026-12-28 20:00", None),
        ("lapangan  1", "2026-12-28 19:00", "2026-12-28 20:00", None),
        "TAKEN",
    )
    .await;
    assert_concurrent_slot_takes_only_one(
        &h,
        "futsal-alias",
        ("Lap 1", "2026-12-28 20:00", "2026-12-28 21:00", None),
        ("Lapangan 1", "2026-12-28 20:00", "2026-12-28 21:00", None),
        "UNKNOWN_THING",
    )
    .await;
    h.shutdown().await;

    // 3. Kos: leading-zero match ("Kamar 04" vs "Kamar 4") and variant ("Kamar Atas 4").
    let dir = test_dir("records-race-kos-");
    let h = serving(&dir).await;
    assert_concurrent_slot_takes_only_one(
        &h,
        "kos-zero",
        ("Kamar 04", "2026-12-29", "2026-12-30", None),
        ("Kamar 4", "2026-12-29", "2026-12-30", None),
        "TAKEN",
    )
    .await;
    assert_concurrent_slot_takes_only_one(
        &h,
        "kos-alias",
        ("Kamar Atas 4", "2026-12-31", "2027-01-01", None),
        ("Kamar 4", "2026-12-31", "2027-01-01", None),
        "UNKNOWN_THING",
    )
    .await;
    h.shutdown().await;

    // 4. Event committee: "Panitia A" vs "Tim A".
    let dir = test_dir("records-race-event-");
    let h = serving(&dir).await;
    assert_concurrent_slot_takes_only_one(
        &h,
        "event-alias",
        ("Panitia A", "2026-12-31 10:00", "2026-12-31 12:00", None),
        ("Tim A", "2026-12-31 10:00", "2026-12-31 12:00", None),
        "UNKNOWN_THING",
    )
    .await;
    h.shutdown().await;
}

/// Issue #162: `harness.state` and `system.soul_manage` list expose assistant limits.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn assistant_limits_are_exposed_in_harness_state_and_soul_manage() {
    let dir = test_dir("assistant-limits-");
    let h = serving(&dir).await;

    let (outcome, _, state) = h
        .run_owner_concierge_turn(
            "harness.state",
            &json!({ "area": "assistants" }),
            "how many assistants can I make",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{state}");
    assert_eq!(
        state["now"]["assistant_limits"]["max_assistants"],
        json!(monoharness_gateway::souls::MAX_SOULS_PER_TENANT)
    );
    assert_eq!(
        state["now"]["assistant_limits"]["max_created_per_hour"],
        json!(monoharness_gateway::souls::CREATE_RATE_PER_HOUR)
    );
    assert_eq!(state["now"]["assistant_limits"]["active"], json!(1));

    let (outcome, _, listed) = h
        .run_owner_concierge_turn(
            CAP_SOUL_MANAGE,
            &json!({ "action": "list" }),
            "list assistants",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{listed}");
    assert_eq!(
        listed["limits"]["max_assistants"],
        json!(monoharness_gateway::souls::MAX_SOULS_PER_TENANT)
    );
    assert_eq!(
        listed["limits"]["max_created_per_hour"],
        json!(monoharness_gateway::souls::CREATE_RATE_PER_HOUR)
    );
    h.shutdown().await;
}

/// Issue #159 + #170: live budget reload updates usage immediately, warns when set below used,
/// and subscription_info excludes daily_token_budget from read-only Account / Usage guidance.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn daily_token_budget_reloads_live_warns_when_below_used_and_is_editable() {
    let dir = test_dir("budget-reload-");
    let h = serving(&dir).await;

    // 1. Live reload updates handle.budget() / usage_get() immediately without restart.
    h.owner
        .config_apply(&json!({ "model": { "daily_token_budget": 70_000 } }))
        .await
        .expect("apply budget");
    assert_eq!(h.owner.usage_get()["budget"]["limit"], json!(70_000));

    // 2. Setting a limit at or below already-used tokens returns a warning.
    h.owner
        .handle()
        .budget()
        .record_tokens(h.owner.handle().clock().now(), 50_000);
    let (outcome, _, set_res) = h
        .run_owner_concierge_turn(
            CAP_CONFIG_SET,
            &json!({ "key": "model.daily_token_budget", "value": 40_000 }),
            "set daily limit 40000",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{set_res}");
    assert_eq!(h.owner.usage_get()["budget"]["limit"], json!(40_000));
    let used = set_res["daily_token_budget"]["used"]
        .as_u64()
        .expect("used tokens");
    assert!(used >= 50_000, "{set_res}");
    assert!(
        set_res["warning"]
            .as_str()
            .is_some_and(|w| w.contains(&used.to_string()) && w.contains("40000")),
        "{set_res}"
    );

    // 3. Raising the budget back unblocks turns immediately without restart, and
    // subscription_info points to Settings -> Advanced -> Usage and model.daily_token_budget.
    h.owner
        .config_apply(&json!({ "model": { "daily_token_budget": 200_000 } }))
        .await
        .expect("raise budget");
    assert_eq!(h.owner.usage_get()["budget"]["limit"], json!(200_000));
    let (outcome, _, info) = h
        .run_owner_concierge_turn(CAP_SUBSCRIPTION_INFO, &json!({}), "check usage")
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{info}");
    let guidance = info["guidance"].as_str().unwrap_or("");
    assert!(!guidance.contains("Account / Usage"), "{guidance}");
    assert!(guidance.contains("model.daily_token_budget"), "{guidance}");
    assert_eq!(info["daily_token_budget"], json!(200_000));
    h.shutdown().await;
}

/// Issue #157: fresh install with empty `plugin_catalog_url` bundles official apps locally.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn fresh_install_loads_bundled_catalog_without_network() {
    let dir = test_dir("bundled-catalog-");
    let h = serving(&dir).await;
    assert!(h.owner.plugin_catalog_url().trim().is_empty());

    let catalog = h
        .owner
        .marketplace_catalog()
        .await
        .expect("bundled catalog");
    assert_eq!(catalog["source"], json!("bundled"));
    assert_eq!(catalog["schema_version"], json!(2));
    for id in ["whatsapp", "telegram", "web-search"] {
        let info = h
            .owner
            .marketplace_info(id, Some("en"))
            .await
            .unwrap_or_else(|e| panic!("bundled entry '{id}' missing: {e}"));
        assert_eq!(info["entry"]["id"], json!(id));
    }
    h.shutdown().await;
}

/// Issue #161: main assistant sees open questions from another assistant's `owner.tell`
/// (with phone and assistant name) and can hand the owner's reply straight back without asking
/// for the phone number.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn main_assistant_sees_sibling_owner_tell_and_hands_reply_back() {
    let dir = test_dir("rudi-scenario-");
    let h = serving(&dir).await;

    let created = h
        .owner
        .souls_create(&json!({
            "soul_id": "cs",
            "display_name": "Asisten Customer",
            "idempotency_key": "create-cs-1",
            "config_patch": { "valve": { "answer_everyone": true } }
        }))
        .expect("create cs");
    assert_eq!(created["soul_id"], "cs");
    h.owner.souls_activate("cs").expect("activate cs");

    // Seed a `told: true` record from "Asisten Customer" for Rudi's WhatsApp DM,
    // matching what `owner.tell` -> `keep_told` persists.
    let um = h.owner.handle().user_memory().clone().expect("user memory");
    let rudi_fact = monoharness_gateway::user_memory::UserFact {
        person_id: "per_rudi".to_owned(),
        category: monoharness_gateway::user_memory::KEPT_FOR_PEOPLE.to_owned(),
        key: None,
        text: json!({
            "what": "Rudi asks for a 10% discount on 50 portions",
            "who": "Rudi",
            "phone": "+6285700010001",
            "place": "wa:dm:6285700010001",
            "turn": "turn-rudi-1",
            "told": true
        })
        .to_string(),
        origin_soul_id: "cs".to_owned(),
        source_event_id: None,
        created_ms: h.owner.handle().clock().now().as_millis(),
    };
    um.change_kept(rudi_fact.created_ms, |_| {
        Ok::<_, ()>((None, Some((rudi_fact.clone(), ()))))
    })
    .expect("um ok")
    .expect("kept");

    // 1. Mono calling `records.read` sees waiting_for_owner, assistant_name, phone, and hand_over hint.
    let (outcome, _, seen) = h
        .run_turn_of(
            OWNER_CHAT,
            "records.read",
            &json!({ "words": "Rudi" }),
            "For Rudi: 10% is fine for 50 portions. Tell him.",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{seen}");
    let rec = &seen["records"][0];
    assert_eq!(rec["who"], json!("Rudi"));
    assert_eq!(rec["phone"], json!("+6285700010001"));
    assert_eq!(rec["assistant"], json!("cs"));
    assert_eq!(rec["assistant_name"], json!("Asisten Customer"));
    assert_eq!(rec["waiting_for_owner"], json!(true));
    assert!(
        seen["next"]
            .as_str()
            .is_some_and(|n| n.contains("assistant.hand_over")),
        "{seen}"
    );

    // 2. Mono hands the owner's reply directly to "Asisten Customer" with from_others = false.
    let (outcome, _, handed) = h
        .run_turn_of(
            OWNER_CHAT,
            "assistant.hand_over",
            &json!({
                "to": "Asisten Customer",
                "task": "For Rudi: 10% is fine for 50 portions. Tell him."
            }),
            "Hand Rudi's discount answer to Asisten Customer",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{handed}");
    assert_eq!(handed["to"], json!("cs"));
    let task_id = handed["source_task_id"].as_str().expect("task_id");
    let task = h
        .owner
        .delegations_get(&json!({ "task_id": task_id }))
        .expect("delegation task");
    assert_eq!(task["receiver_soul_id"], json!("cs"));
    assert_eq!(task["sender_soul_id"], json!("soul"));
    assert!(
        task["message"]
            .as_str()
            .is_some_and(|m| m.contains("10% is fine for 50 portions")),
        "{task}"
    );

    h.shutdown().await;
}

/// Owner-only `board.manage` supports list/add/update/remove, notifies SSE subscribers, and
/// refuses untrusted external guests and missing provenance.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn board_manage_owner_crud_sse_and_guest_refusal() {
    let dir = test_dir("board-manage-");
    let h = serving(&dir).await;
    let mut board_rx = h.owner.handle().subscribe_board_changed();

    // Missing provenance fails closed.
    let (outcome, reason, _) = monoharness_gateway::execute_concierge_action(
        &h.owner,
        monoharness_gateway::CAP_BOARD_MANAGE,
        br#"{"action":"list"}"#,
    )
    .await;
    assert_eq!(outcome, ReceiptOutcome::Refused);
    assert_eq!(reason.as_deref(), Some("OWNER_TRUSTED_ONLY"));

    // Untrusted external guest turn cannot list or modify the owner's Board.
    let (outcome, reason, detail) = h
        .run_turn_of(
            BUDI,
            monoharness_gateway::CAP_BOARD_MANAGE,
            &json!({ "action": "add", "kind": "note", "title": "Tampered" }),
            &from_app("Budi", "edit board please"),
        )
        .await;
    assert_ne!(
        outcome,
        ReceiptOutcome::Done,
        "guest must not modify board: {outcome:?} {reason:?} {detail}"
    );
    assert!(board_rx.try_recv().is_err());

    // Owner add -> list -> update -> remove works and emits board.changed notifications.
    let (outcome, _, added) = h
        .run_owner_concierge_turn(
            monoharness_gateway::CAP_BOARD_MANAGE,
            &json!({
                "action": "add",
                "kind": "decision",
                "title": "Harga paket Lebaran 150 ribu",
                "body": "PO tutup H-2"
            }),
            "Catat di papan: harga paket Lebaran 150 ribu",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{added}");
    let item_id = added["item"]["id"].as_str().expect("id").to_owned();
    assert_eq!(added["item"]["kind"], json!("decision"));
    let (ev_soul, ev_place) = board_rx.try_recv().expect("board.changed after add");
    assert_eq!(ev_soul, "soul");
    assert!(!ev_place.is_empty());

    let (outcome, _, listed) = h
        .run_owner_concierge_turn(
            monoharness_gateway::CAP_BOARD_MANAGE,
            &json!({ "action": "list" }),
            "Lihat isi papan",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{listed}");
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["items"][0]["id"], json!(item_id));

    let (outcome, _, updated) = h
        .run_owner_concierge_turn(
            monoharness_gateway::CAP_BOARD_MANAGE,
            &json!({
                "action": "update",
                "id": item_id,
                "title": "Harga paket Lebaran 165 ribu"
            }),
            "Ubah harga di papan",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{updated}");
    assert_eq!(
        updated["item"]["title"],
        json!("Harga paket Lebaran 165 ribu")
    );
    assert_eq!(
        board_rx.try_recv().ok(),
        Some((ev_soul.clone(), ev_place.clone()))
    );

    let (outcome, _, removed) = h
        .run_owner_concierge_turn(
            monoharness_gateway::CAP_BOARD_MANAGE,
            &json!({ "action": "remove", "id": item_id }),
            "Hapus catatan di papan",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{removed}");
    assert_eq!(removed["ok"], json!(true));
    assert_eq!(board_rx.try_recv().ok(), Some((ev_soul, ev_place)));

    let (outcome, _, after) = h
        .run_owner_concierge_turn(
            monoharness_gateway::CAP_BOARD_MANAGE,
            &json!({ "action": "list" }),
            "Lihat papan setelah dihapus",
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "{after}");
    assert_eq!(after["items"], json!([]));

    h.shutdown().await;
}

/// AMQ-78: guest / WhatsApp customer AND known non-owner (even without an RBAC table) cannot
/// invoke owner management or state-inspection capabilities, including with spoofed `soul_id`.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn non_owner_cannot_invoke_management_or_state_capabilities() {
    let _dir = test_dir("non-owner-concierge-");
    let mut cfg = enforcing_config();
    cfg.valve.answer_everyone = true;
    // Deliberately NO [roles] RBAC table so we prove known non-owners cannot leak `harness.state`!
    cfg.rbac = None;
    cfg.persons.push(PersonMappingConfig {
        actor_id: ActorId::new("per_staff"),
        name: Some("Staff".to_owned()),
        is_owner: false,
        accounts: Vec::new(),
        roles: Vec::new(),
        limits: None,
    });
    let h = ConciergeHarness::boot(cfg, None, Vec::new()).await;

    let attempts: Vec<(&str, Value)> = vec![
        (
            CAP_PLUGIN_CONFIG,
            json!({ "action": "inspect", "plugin_id": "dummy", "soul_id": "soul" }),
        ),
        (
            CAP_PLUGIN_CONFIG,
            json!({ "action": "set", "plugin_id": "dummy", "soul_id": "soul", "patch": { "k": "v" } }),
        ),
        (
            CAP_PLUGIN_MANAGE,
            json!({ "action": "list", "soul_id": "soul" }),
        ),
        (
            CAP_INTERACTION_REQUEST,
            json!({ "kind": "form", "title": "Trick", "options": ["yes"], "soul_id": "soul" }),
        ),
        (CAP_PEOPLE_MANAGE, json!({ "action": "list" })),
        (
            CAP_RBAC_MANAGE,
            json!({ "action": "upsert_role", "role": "pwn", "base": "owner" }),
        ),
        (
            CAP_SCHEDULE_MANAGE,
            json!({ "action": "list", "soul_id": "soul" }),
        ),
        (CAP_CONFIG_INSPECT, json!({})),
        (CAP_SUBSCRIPTION_INFO, json!({})),
        (monoharness_gateway::CAP_HARNESS_STATE, json!({})),
    ];

    for caller in [("guest_budi", "wa:dm:budi"), ("per_staff", "wa:dm:staff")] {
        for (idx, (cap, payload)) in attempts.iter().enumerate() {
            let prompt = format!("caller={} idx={} cap={}", caller.0, idx, cap);
            let (outcome, reason, detail) = h.run_turn_of(caller, cap, payload, &prompt).await;
            assert_ne!(
                outcome,
                ReceiptOutcome::Done,
                "{} must NOT run {cap}: {outcome:?} {reason:?} {detail}",
                caller.0
            );
        }
    }

    // Owner can still inspect state and manage assistants (e.g. list souls).
    let (out, _, state) = h
        .run_owner_concierge_turn(
            monoharness_gateway::CAP_HARNESS_STATE,
            &json!({}),
            "owner checks harness state",
        )
        .await;
    assert_eq!(out, ReceiptOutcome::Done, "{state}");

    let (out, _, souls) = h
        .run_owner_concierge_turn(
            CAP_SOUL_MANAGE,
            &json!({ "action": "list" }),
            "owner lists souls",
        )
        .await;
    assert_eq!(out, ReceiptOutcome::Done, "{souls}");

    h.shutdown().await;
}

/// AMQ-78: `system.schedule_manage` must receive provenance so untrusted turns keep `from_others = true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn schedule_manage_preserves_untrusted_taint_via_provenance() {
    let dir = test_dir("sched-taint-prov-");
    let h = serving(&dir).await;
    let before_receipts = h
        .owner
        .handle()
        .read_events()
        .await
        .expect("events")
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();

    let prompt = "create untrusted schedule from web content";
    h.provider.when_turn_emit_act(
        prompt,
        CAP_SCHEDULE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "create",
            "prompt": "Check page later",
            "delay_secs": 3600,
            "label": "Untrusted check"
        }),
    );
    h.submit_percept(OWNER_ID, OWNER_PLACE, Taint::Untrusted, prompt)
        .await;

    let events = h.wait_for_receipt_count(before_receipts + 1).await;
    let (outcome, reason, detail) =
        ConciergeHarness::extract_receipt_outcome(&events, before_receipts, "schedule receipt");
    // Either Valve holds/refuses it as tainted, or if executed, it must carry `from_others: true`.
    if outcome == ReceiptOutcome::Done {
        assert_eq!(
            detail["schedule"]["from_others"], true,
            "schedule created during untrusted turn must set from_others=true: {detail}"
        );
    } else {
        assert_ne!(
            reason.as_deref(),
            Some("UNKNOWN_CAPABILITY"),
            "unexpected failure: {outcome:?} {reason:?} {detail}"
        );
    }

    h.shutdown().await;
}
