//! Boundary tests for linking and unlinking the owner's messaging accounts via
//! `system.people_manage` (AMQ-81). Synthetic phone numbers and names only.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use monoharness_core::{DoorDecision, Doors, EventDetail, EventKind, Input, ModelPurpose};
use monoharness_gateway::concierge::people_approval_text;
use monoharness_gateway::{
    CAP_PEOPLE_MANAGE, CONCIERGE_PLACE_ID, Clock, ConciergeBody, GatewayOptions, GatewayOwner,
    GatewayRuntime, GatewaySeams, IdentityResolver, OwnerMode, OwnerParams, PluginEnvContext,
    PluginSupervisor, RestartPolicy, RunLog, ValveDoorController, VirtualClock, build_valve_config,
    build_valve_snapshot, parse_config_str, write_default_config,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, Audience, BodyId, CURRENT_PROTOCOL_VERSION,
    HAct, OpaquePayload, OriginActor, Percept, PerceptEmitParams, PlaceId, ReceiptOutcome, RpcId,
    Taint, Time, Waist2Headers, Waist2Method, Waist2Request,
};
use monoharness_reason::{
    ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ProviderSecrets,
    ScriptedModelProvider, ScriptedReply,
};
use monoharness_valve::{Valve, default_test_approval_mac_key, sign_approval_resolution};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::fixtures::{runtime_options, start_runtime};

const OWNER_ID: &str = "per_owner";
const OWNER_PLACE: &str = "web:soul";

fn flatten_prompt(req: &ModelRequest) -> String {
    let mut out = String::new();
    for msg in &req.messages {
        for part in &msg.parts {
            if let monoharness_reason::MessagePart::Text(t) = part {
                out.push_str(t);
                out.push('\n');
            }
        }
    }
    out
}

struct OneShotProvider {
    next_reply: StdMutex<Option<(String, String)>>,
}

impl OneShotProvider {
    fn new() -> Self {
        Self {
            next_reply: StdMutex::new(None),
        }
    }

    fn arm(&self, marker: &str, cap: &str, place: &str, people: &[&str], payload: &Value) {
        let reply = json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [{
                "act": "act",
                "capability_id": cap,
                "places": [place],
                "people": people,
                "payload": payload.to_string(),
                "motivation": 4,
                "confidence_0_20": 18,
                "used_ids": [],
                "expected": null,
                "domain": null
            }]
        })
        .to_string();
        *self.next_reply.lock().unwrap() = Some((marker.to_owned(), reply));
    }
}

impl ModelProvider for OneShotProvider {
    fn provider_name(&self) -> &'static str {
        "one_shot_owner_link"
    }

    fn invoke(&self, req: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let prompt = flatten_prompt(req);
        let armed = if req.purpose == ModelPurpose::Reason {
            let mut slot = self.next_reply.lock().unwrap();
            if let Some((marker, _)) = slot.as_ref()
                && prompt.contains(marker.as_str())
            {
                slot.take().map(|(_, r)| r)
            } else {
                None
            }
        } else {
            None
        };
        let text = armed.unwrap_or_else(|| {
            r#"{"protocol_version":{"major":1,"minor":0},"acts":[]}"#.to_owned()
        });
        ScriptedModelProvider::from_replies([ScriptedReply::text(text)]).invoke(req)
    }
}

struct Env {
    _dir: TempDir,
    rt: GatewayRuntime,
    owner: Arc<GatewayOwner>,
    provider: Arc<OneShotProvider>,
    identity: Arc<IdentityResolver>,
    clock: Arc<VirtualClock>,
    mac_key: [u8; 32],
}

impl Env {
    async fn new(with_owner_row: bool) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("owner-link-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("tempdir");
        let config_path = dir.path().join("monoharness.toml");
        let secrets_path = dir.path().join("secrets.toml");
        let base_cfg = crate::fixtures::mock_config("mock-model");
        write_default_config(&config_path, &base_cfg).expect("default config");
        if with_owner_row {
            let mut raw = std::fs::read_to_string(&config_path).unwrap();
            raw.push_str(
                "\n[[person]]\nactor_id = \"per_owner\"\nname = \"Owner\"\nowner = true\n",
            );
            std::fs::write(&config_path, raw).unwrap();
        }
        let raw_cfg = std::fs::read_to_string(&config_path).unwrap();
        let mut cfg = parse_config_str(&raw_cfg, &config_path, &secrets_path).expect("parse cfg");
        cfg.data_dir = Some(dir.path().to_path_buf());

        let clock = Arc::new(VirtualClock::new(Time::from_millis(20_000_000)));
        let now = clock.now();
        let owner_actor = ActorId::new(OWNER_ID);
        let mac_key = default_test_approval_mac_key();
        let valve_cfg = build_valve_config(cfg.policy_sections());
        let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner_actor, now);
        snap.known_actors.insert(ActorId::new("soul"));
        let mut valve =
            tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
                .expect("valve");
        valve.set_approval_attestation_key(mac_key);

        let identity = Arc::new(
            IdentityResolver::new(
                cfg.identity.clone(),
                &cfg.persons,
                Some(dir.path().join("identity_events.jsonl")),
            )
            .expect("identity resolver"),
        );
        let seams = GatewaySeams {
            identity: Some(Arc::clone(&identity)),
            ..GatewaySeams::default()
        };
        let provider = Arc::new(OneShotProvider::new());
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
                rbac_enabled: false,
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

        Self {
            _dir: dir,
            rt,
            owner,
            provider,
            identity,
            clock,
            mac_key,
        }
    }

    async fn connect_app(
        &self,
        expected_body_id: Option<&str>,
        declared_body_id: &str,
        plugin_id: &str,
        display_name: &str,
        place: &str,
    ) -> (
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
        BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    ) {
        let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
        let (gw_read, gw_write) = tokio::io::split(gw_stream);
        let (body_read, mut body_write) = tokio::io::split(body_stream);
        let mut body_reader = BufReader::new(body_read);

        let router = self.owner.handle().router().clone();
        let expected = expected_body_id.map(BodyId::new);
        let plugin = plugin_id.to_owned();
        let connect_task = tokio::spawn(async move {
            router
                .connect_ndjson_stream_for_soul(gw_read, gw_write, expected, None, Some(&plugin))
                .await
        });

        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), body_reader.read_line(&mut line))
            .await
            .expect("discover timeout")
            .expect("read discover");
        let req: Value = serde_json::from_str(line.trim()).unwrap();
        let resp = json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "protocol_version": { "major": 1, "minor": 0 },
                "body_id": declared_body_id,
                "places": [place],
                "capabilities": [{
                    "id": "chat.speak",
                    "description": "send",
                    "places": [place],
                    "flags": {
                        "communicative": true,
                        "identity_changing": false,
                        "irreversible": false,
                        "kind": "write"
                    },
                    "typical_latency_ms": 100,
                    "capability_schema_hash": "0000000000000000"
                }],
                "_meta": { "display_name": display_name }
            }
        });
        body_write
            .write_all(resp.to_string().as_bytes())
            .await
            .unwrap();
        body_write.write_all(b"\n").await.unwrap();
        body_write.flush().await.unwrap();
        let _ = connect_task.await.unwrap().expect("app connected");
        (body_write, body_reader)
    }

    #[allow(clippy::too_many_arguments)]
    async fn emit_from_app(
        &self,
        writer: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
        reader: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
        rpc_id: i64,
        raw_actor: &str,
        place: &str,
        chat_kind: &str,
        msg_id: &str,
        text: &str,
    ) {
        let payload = json!({
            "type": "text",
            "chat_kind": chat_kind,
            "message_id": msg_id,
            "text": text,
        })
        .to_string();
        let mut p = Percept::minimal(
            ActorId::new(raw_actor),
            PlaceId::new(place),
            Audience::new([ActorId::new(raw_actor), ActorId::new("soul")]),
            self.clock.now(),
            OpaquePayload::from_bytes(payload.as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        let req = Waist2Request::new(
            Some(RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("idem-{msg_id}")), p),
        );
        writer
            .write_all(serde_json::to_string(&req).unwrap().as_bytes())
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer.flush().await.unwrap();

        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .expect("ack timeout")
            .expect("read ack");
        let ack: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(ack["result"]["accepted"], json!(true), "ack was: {ack}");
    }

    async fn submit_owner_turn_and_approve(
        &self,
        marker: &str,
        args: Value,
    ) -> (ReceiptOutcome, Value) {
        crate::settled_events(self.owner.handle()).await;
        self.clock.advance_by(3_700_000);
        let before = self
            .owner
            .handle()
            .read_events()
            .await
            .unwrap()
            .iter()
            .filter(|e| e.kind == EventKind::Receipt)
            .count();
        self.provider.arm(
            marker,
            CAP_PEOPLE_MANAGE,
            CONCIERGE_PLACE_ID,
            &[OWNER_ID],
            &args,
        );
        let mut p = Percept::minimal(
            ActorId::new(OWNER_ID),
            PlaceId::new(OWNER_PLACE),
            Audience::new([ActorId::new(OWNER_ID), ActorId::new("soul")]),
            self.clock.now(),
            OpaquePayload::from_bytes(marker.as_bytes()),
        );
        p.taint = Taint::Trusted;
        p.addressees = vec![ActorId::new("soul")];
        self.owner
            .handle()
            .try_submit(Input::Percept(Box::new(p)))
            .expect("submit owner turn");

        let _ = wait_receipts(&self.owner, before + 1).await;
        let pending = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let list = self.owner.approvals_pending().await.expect("pending list");
                if let Some(last) = list.last() {
                    return last.clone();
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("expected pending approval card");

        let resolved_at = self.clock.advance_by(1_000);
        let action_id = ActionId::new(&pending.action_id);
        let h_act = HAct::new(&pending.h_act);
        let sig = sign_approval_resolution(
            &self.mac_key,
            &action_id,
            &h_act,
            pending.state_epoch,
            true,
            resolved_at,
        );
        let res = self
            .owner
            .approvals_resolve(ApprovalResolveParams {
                headers: Waist2Headers::new(format!("resolve-{}", pending.action_id)),
                action_id,
                h_act,
                state_epoch: pending.state_epoch,
                approved: true,
                resolver: ActorId::new(OWNER_ID),
                resolved_at_ms: resolved_at,
                out_of_band_channel: true,
                reason: None,
                signature: Some(sig),
            })
            .await
            .expect("approvals_resolve");
        assert_eq!(res["applied"], true, "approval resolution failed: {res}");

        let events = wait_receipts(&self.owner, before + 2).await;
        let done = events
            .iter()
            .rev()
            .find(|e| e.kind == EventKind::Receipt)
            .expect("final receipt");
        let Some(EventDetail::Receipt {
            outcome,
            reason_code,
            ..
        }) = &done.detail
        else {
            panic!("expected receipt detail");
        };
        let raw_payload = String::from_utf8_lossy(done.payload.as_bytes());
        let trimmed = raw_payload.trim();
        let payload_val: Value = serde_json::from_str(trimmed)
            .ok()
            .or_else(|| {
                trimmed
                    .split_once(": ")
                    .and_then(|(_, rest)| serde_json::from_str(rest.trim()).ok())
            })
            .unwrap_or(Value::Null);
        let mut parsed_detail = payload_val
            .get("detail")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or(payload_val);
        if let Some(code) = reason_code.as_deref()
            && parsed_detail.get("code").is_none()
            && let Some(obj) = parsed_detail.as_object_mut()
        {
            obj.insert("code".to_owned(), json!(code));
        }
        (*outcome, parsed_detail)
    }

    async fn last_percept_actor(&self, place: &str, msg_id: &str) -> ActorId {
        let events = crate::settled_events(self.owner.handle()).await;
        events
            .iter()
            .rev()
            .find(|e| {
                e.kind == EventKind::Percept
                    && e.place.as_str() == place
                    && String::from_utf8_lossy(e.payload.as_bytes()).contains(msg_id)
            })
            .map(|e| e.actor.clone())
            .expect("percept in log")
    }
}

async fn wait_receipts(owner: &GatewayOwner, target: usize) -> Vec<monoharness_core::EventRecord> {
    for _ in 0..200 {
        let evs = owner.handle().read_events().await.expect("read events");
        let count = evs.iter().filter(|e| e.kind == EventKind::Receipt).count();
        if count >= target {
            return evs;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("timed out waiting for {target} receipts");
}

#[test]
fn people_manage_descriptor_is_short_and_states_when_to_use() {
    let caps = ConciergeBody::capabilities();
    let desc = caps
        .iter()
        .find(|c| c.id.as_str() == CAP_PEOPLE_MANAGE)
        .expect("system.people_manage descriptor");
    assert!(
        desc.description.len() < 120,
        "description should stay short, got {} bytes: {}",
        desc.description.len(),
        desc.description
    );
    assert!(
        desc.description
            .contains("owner says a number or account is their own"),
        "description must explain when to use it: {}",
        desc.description
    );
    let schema = desc.parameters.as_ref().expect("parameters schema");
    let props = schema["properties"].as_object().expect("properties");
    assert!(props.contains_key("chat"));
    assert!(props.contains_key("phone"));
    assert!(props.contains_key("owner"));
    assert!(
        props["actor_id"]["description"]
            .as_str()
            .unwrap_or("")
            .contains("owner")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn owner_links_and_unlinks_whatsapp_chat_and_telegram_without_restart() {
    // Fresh install with NO [[person]] entry initially!
    let env = Env::new(false).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;
    let (mut tg_w, mut tg_r) = env
        .connect_app(None, "body-telegram", "telegram", "Telegram", "tg:system")
        .await;

    // 1. A guest writes from WhatsApp.
    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        1,
        "wa:user:6280000000001@s.whatsapp.net",
        "wa:dm:6280000000001@s.whatsapp.net",
        "dm",
        "wa-msg-1",
        "hello from my phone",
    )
    .await;
    let first_actor = env
        .last_percept_actor("wa:dm:6280000000001@s.whatsapp.net", "wa-msg-1")
        .await;
    assert!(first_actor.as_str().starts_with("guest_"));

    // 2. Bilingual permission card says which number/account of which app will count as owner and
    //    that whoever has it can do everything.
    let link_args = json!({
        "action": "add_account",
        "actor_id": "owner",
        "chat": "wa:dm:6280000000001@s.whatsapp.net",
    });
    let (subject, activity) =
        people_approval_text(&env.owner, &link_args).expect("owner link card text");
    assert!(subject.contains("6280000000001"));
    assert!(subject.contains("WhatsApp"));
    assert!(activity["en"].running.contains("owner"));
    assert!(activity["en"].running.contains("everything"));
    assert!(activity["id"].running.contains("pemilik"));
    assert!(activity["id"].running.contains("segalanya"));

    // 3. Owner in web app approves linking that chat -> answer reads back from IdentityResolver.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve("that whatsapp chat is me", link_args)
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["counts_as"], json!("owner"));
    assert_eq!(detail["result"]["is_owner"], json!(true));
    assert_eq!(detail["result"]["body_id"], json!("body-whatsapp"));
    assert_eq!(
        detail["result"]["account_id"],
        json!("wa:user:6280000000001@s.whatsapp.net")
    );

    // 4. Next message from that number immediately counts as owner (no restart!).
    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        2,
        "wa:user:6280000000001@s.whatsapp.net",
        "wa:dm:6280000000001@s.whatsapp.net",
        "dm",
        "wa-msg-2",
        "now I am the owner",
    )
    .await;
    let owner_actor = env
        .last_percept_actor("wa:dm:6280000000001@s.whatsapp.net", "wa-msg-2")
        .await;
    assert_eq!(owner_actor.as_str(), OWNER_ID);

    // 5. Another number is still a guest.
    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        3,
        "wa:user:6280000000099@s.whatsapp.net",
        "wa:dm:6280000000099@s.whatsapp.net",
        "dm",
        "wa-msg-other",
        "I am someone else",
    )
    .await;
    let other_actor = env
        .last_percept_actor("wa:dm:6280000000099@s.whatsapp.net", "wa-msg-other")
        .await;
    assert!(other_actor.as_str().starts_with("guest_"));

    // 6. Telegram guest -> link by chat -> becomes owner immediately.
    env.emit_from_app(
        &mut tg_w,
        &mut tg_r,
        4,
        "tg:user:555001",
        "tg:dm:555001",
        "dm",
        "tg-msg-1",
        "hi from tg",
    )
    .await;
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "that telegram chat is me",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "chat": "tg:dm:555001",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["counts_as"], json!("owner"));
    assert_eq!(detail["result"]["body_id"], json!("body-telegram"));
    assert_eq!(detail["result"]["account_id"], json!("tg:user:555001"));

    env.emit_from_app(
        &mut tg_w,
        &mut tg_r,
        5,
        "tg:user:555001",
        "tg:dm:555001",
        "dm",
        "tg-msg-2",
        "tg owner now",
    )
    .await;
    assert_eq!(
        env.last_percept_actor("tg:dm:555001", "tg-msg-2")
            .await
            .as_str(),
        OWNER_ID
    );

    // 7. Unlink WhatsApp -> read-back says guest -> next message is guest again.
    let unlink_args = json!({
        "action": "remove_account",
        "actor_id": "owner",
        "chat": "wa:dm:6280000000001@s.whatsapp.net",
    });
    let (_u_subj, u_act) = people_approval_text(&env.owner, &unlink_args).expect("unlink card");
    assert!(u_act["en"].running.to_ascii_lowercase().contains("unlink"));
    assert!(u_act["id"].running.to_ascii_lowercase().contains("lepas"));
    let (outcome, detail) = env
        .submit_owner_turn_and_approve("unlink my whatsapp", unlink_args)
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["counts_as"], json!("guest"));
    assert_eq!(detail["result"]["is_owner"], json!(false));

    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        6,
        "wa:user:6280000000001@s.whatsapp.net",
        "wa:dm:6280000000001@s.whatsapp.net",
        "dm",
        "wa-msg-3",
        "after unlink",
    )
    .await;
    assert!(
        env.last_percept_actor("wa:dm:6280000000001@s.whatsapp.net", "wa-msg-3")
            .await
            .as_str()
            .starts_with("guest_")
    );
    assert!(
        env.identity
            .resolve_registered(
                &BodyId::new("body-whatsapp"),
                "wa:user:6280000000001@s.whatsapp.net"
            )
            .is_none()
    );

    wa_w.shutdown().await.ok();
    tg_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn owner_link_refuses_wrong_app_bare_account_group_and_second_owner() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;

    // Wrong app name is refused with possible apps listed.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "link wrong app",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "body_id": "nosuchapp",
                "account_id": "6280000000002",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "detail: {detail}");
    assert_eq!(detail["code"], json!("UNKNOWN_APP"));
    assert!(
        detail["message"]
            .as_str()
            .unwrap_or("")
            .contains("body-whatsapp")
    );

    // Bare phone with explicit body_id (no matching guest) is refused instead of silently accepted.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "link bare number on whatsapp",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "body_id": "body-whatsapp",
                "account_id": "6280000000077",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "detail: {detail}");
    assert_eq!(detail["code"], json!("INVALID_ACCOUNT"));

    // Group chat is refused.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "link group chat",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "chat": "wa:group:123456@g.us",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "detail: {detail}");
    assert_eq!(detail["code"], json!("GROUP_CHAT_REFUSED"));

    // Second owner by mistake (both via upsert_person and add_account with owner: true) is refused.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "second owner upsert",
            json!({
                "action": "upsert_person",
                "actor_id": "per_other",
                "owner": true,
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "detail: {detail}");
    assert_eq!(detail["code"], json!("SINGLE_OWNER_INVARIANT"));

    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "second owner add_account",
            json!({
                "action": "add_account",
                "actor_id": "per_other",
                "owner": true,
                "phone": "+6280000000003",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "detail: {detail}");
    assert_eq!(detail["code"], json!("SINGLE_OWNER_INVARIANT"));

    // Group chat event disguised as a non-group place id is also refused.
    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        10,
        "wa:user:6280000000010@s.whatsapp.net",
        "wa:room:999",
        "group",
        "grp-msg-1",
        "hi group",
    )
    .await;
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "link disguised group",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "chat": "wa:room:999",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Refused, "detail: {detail}");
    assert_eq!(detail["code"], json!("GROUP_CHAT_REFUSED"));

    // Phone number linking works without body_id and matches right away on main & second apps.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "link my phone",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "phone": "+62800-0000-0005",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["counts_as"], json!("owner"));
    assert_eq!(
        env.identity.resolve_registered(
            &BodyId::new("body-whatsapp"),
            "wa:user:6280000000005@s.whatsapp.net"
        ),
        Some(ActorId::new(OWNER_ID))
    );
    assert_eq!(
        env.identity.resolve_registered(
            &BodyId::new("whatsapp@bot2"),
            "wa:user:6280000000005@s.whatsapp.net"
        ),
        Some(ActorId::new(OWNER_ID))
    );

    // Unlink by phone removes it cleanly.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "unlink my phone",
            json!({
                "action": "remove_account",
                "actor_id": "owner",
                "phone": "0800-0000-0005",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["counts_as"], json!("guest"));
    assert!(
        env.identity
            .resolve_registered(
                &BodyId::new("body-whatsapp"),
                "wa:user:6280000000005@s.whatsapp.net"
            )
            .is_none()
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn owner_link_works_for_second_assistant_app_and_rejects_guest_callers() {
    let env = Env::new(true).await;
    let _ = env
        .owner
        .souls_create(&json!({
            "idempotency_key": "create-bot2",
            "soul_id": "bot2",
            "display_name": "Bot Two",
            "instructions": "Second assistant.",
            "timezone": "UTC",
            "language": "en"
        }))
        .expect("create bot2");
    env.owner.souls_activate("bot2").expect("activate bot2");
    let (mut tg2_w, mut tg2_r) = env
        .connect_app(
            Some("telegram@bot2"),
            "telegram",
            "telegram",
            "Telegram",
            "tg:system",
        )
        .await;

    // Guest writes to second assistant's Telegram app.
    env.emit_from_app(
        &mut tg2_w,
        &mut tg2_r,
        1,
        "tg:user:777001",
        "tg:dm:777001",
        "dm",
        "tg2-msg-1",
        "hello bot2",
    )
    .await;

    // Owner links that chat from the main assistant's web app.
    let (outcome, detail) = env
        .submit_owner_turn_and_approve(
            "that bot2 telegram chat is me",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "chat": "tg:dm:777001",
            }),
        )
        .await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["body_id"], json!("telegram@bot2"));
    assert_eq!(detail["result"]["account_id"], json!("tg:user:777001"));
    assert_eq!(detail["result"]["counts_as"], json!("owner"));

    // Immediate resolution on second assistant's app without restart.
    assert_eq!(
        env.identity
            .resolve_registered(&BodyId::new("telegram@bot2"), "tg:user:777001"),
        Some(ActorId::new(OWNER_ID))
    );
    env.emit_from_app(
        &mut tg2_w,
        &mut tg2_r,
        2,
        "tg:user:777001",
        "tg:dm:777001",
        "dm",
        "tg2-msg-2",
        "bot2 owner now",
    )
    .await;
    let bot2_events = env
        .owner
        .handle()
        .read_events_for_soul(Some("bot2"))
        .await
        .expect("bot2 events");
    let owner_ev = bot2_events
        .iter()
        .rev()
        .find(|e| {
            e.kind == EventKind::Percept
                && e.place.as_str() == "tg:dm:777001"
                && String::from_utf8_lossy(e.payload.as_bytes()).contains("tg2-msg-2")
        })
        .expect("tg2-msg-2 in bot2 log");
    assert_eq!(owner_ev.actor.as_str(), OWNER_ID);

    // Valve refuses a guest calling system.people_manage.
    let mut g_valve = Valve::with_default_policies(
        build_valve_config(env.owner.config_snapshot().policy_sections()),
        build_valve_snapshot(
            env.owner.config_snapshot().policy_sections(),
            &ActorId::new(OWNER_ID),
            env.clock.now(),
        ),
    )
    .expect("valve");
    let mut guest_action = Action {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        action_id: ActionId::new("guest-link-try"),
        correlation_id: None,
        capability_id: monoharness_protocol::CapabilityId::new(CAP_PEOPLE_MANAGE),
        payload: OpaquePayload::from_bytes(
            br#"{"action":"add_account","actor_id":"owner","phone":"+6280000000099"}"#,
        ),
        places: vec![PlaceId::new("wa:dm:guest")],
        audience: Audience::new([ActorId::new("guest_xyz"), ActorId::new("soul")]),
        origin_actor: OriginActor::new(ActorId::new("guest_xyz")),
        taint: Taint::Untrusted,
        expected_effect: None,
        timestamp_ms: env.clock.now(),
        h_act: None,
    };
    let dec = g_valve.action(&mut guest_action);
    assert!(
        matches!(dec, DoorDecision::Refuse { .. }),
        "guest must be refused system.people_manage, got {dec:?}"
    );

    tg2_w.shutdown().await.ok();
    env.rt.shutdown().await;
}
