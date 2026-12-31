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
    async fn emit_from_app_with_from_me(
        &self,
        writer: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
        reader: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
        rpc_id: i64,
        raw_actor: &str,
        place: &str,
        chat_kind: &str,
        msg_id: &str,
        text: &str,
        from_me: bool,
    ) {
        let payload = json!({
            "type": "text",
            "chat_kind": chat_kind,
            "message_id": msg_id,
            "text": text,
            "from_me": from_me,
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
        self.emit_from_app_with_from_me(
            writer, reader, rpc_id, raw_actor, place, chat_kind, msg_id, text, false,
        )
        .await;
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
        desc.description.len() <= 100 && !desc.description.contains(". "),
        "description must fit in a single short_description line (<=100 chars, no '. '), got {} chars: {}",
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
    assert!(
        !props.contains_key("owner"),
        "owner? must be removed so models do not try to create the owner"
    );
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
    let (subject, activity) = people_approval_text(&env.owner, &link_args)
        .await
        .expect("owner link card text");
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
    let (_u_subj, u_act) = people_approval_text(&env.owner, &unlink_args)
        .await
        .expect("unlink card");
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

    // Wrong app name is refused BEFORE card with possible apps listed.
    let err = assert_refused_before_card(
        &env,
        "link wrong app",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "body_id": "nosuchapp",
            "account_id": "6280000000002",
        }),
    )
    .await;
    assert!(err.contains("body-whatsapp"), "expected apps list: {err}");

    // Bare phone with explicit body_id (no matching guest) is refused BEFORE card.
    let err = assert_refused_before_card(
        &env,
        "link bare number on whatsapp",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "body_id": "body-whatsapp",
            "account_id": "6280000000077",
        }),
    )
    .await;
    assert!(err.contains("body-whatsapp"), "expected app hint: {err}");

    // Group chat is refused BEFORE card.
    let err = assert_refused_before_card(
        &env,
        "link group chat",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:group:123456@g.us",
        }),
    )
    .await;
    assert!(err.contains("group"), "expected group refusal: {err}");

    // Second owner by mistake (both via upsert_person and add_account with owner: true) is refused BEFORE card.
    let err = assert_refused_before_card(
        &env,
        "second owner upsert",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "upsert_person",
            "actor_id": "per_other",
            "owner": true,
        }),
    )
    .await;
    assert!(
        err.contains("second owner"),
        "expected single-owner refusal: {err}"
    );

    let err = assert_refused_before_card(
        &env,
        "second owner add_account",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "per_other",
            "owner": true,
            "phone": "+6280000000003",
        }),
    )
    .await;
    assert!(
        err.contains("second owner"),
        "expected single-owner refusal: {err}"
    );

    // Group chat event disguised as a non-group place id is also refused BEFORE card.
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
    let err = assert_refused_before_card(
        &env,
        "link disguised group",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:room:999",
        }),
    )
    .await;
    assert!(
        err.contains("group"),
        "expected disguised group refusal: {err}"
    );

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

/// Helper: submit an owner turn that invokes `cap` with `args` and assert it is refused BEFORE
/// any approval card is created.
async fn assert_refused_before_card(env: &Env, marker: &str, cap: &str, args: Value) -> String {
    crate::settled_events(env.owner.handle()).await;
    env.clock.advance_by(3_700_000);
    let before = env
        .owner
        .handle()
        .read_events()
        .await
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    env.provider
        .arm(marker, cap, CONCIERGE_PLACE_ID, &[OWNER_ID], &args);
    let mut p = Percept::minimal(
        ActorId::new(OWNER_ID),
        PlaceId::new(OWNER_PLACE),
        Audience::new([ActorId::new(OWNER_ID), ActorId::new("soul")]),
        env.clock.now(),
        OpaquePayload::from_bytes(marker.as_bytes()),
    );
    p.taint = Taint::Trusted;
    p.addressees = vec![ActorId::new("soul")];
    env.owner
        .handle()
        .try_submit(Input::Percept(Box::new(p)))
        .expect("submit owner turn");

    let events = wait_receipts(&env.owner, before + 1).await;
    let pending = env.owner.approvals_pending().await.expect("pending list");
    assert!(
        pending.is_empty(),
        "expected NO approval card for '{marker}', but found pending: {pending:?}"
    );
    let last = events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::Receipt)
        .expect("refusal receipt");
    let Some(EventDetail::Receipt { outcome, .. }) = &last.detail else {
        panic!("expected receipt");
    };
    assert_eq!(
        *outcome,
        ReceiptOutcome::Refused,
        "expected Refused before card for '{marker}', got {outcome:?}: {}",
        String::from_utf8_lossy(last.payload.as_bytes())
    );
    String::from_utf8_lossy(last.payload.as_bytes()).into_owned()
}

/// Helper: submit an owner turn, wait for the pending approval card WITHOUT resolving it yet.
async fn submit_until_card(
    env: &Env,
    marker: &str,
    args: Value,
) -> (usize, monoharness_gateway::governance::PendingApprovalEntry) {
    crate::settled_events(env.owner.handle()).await;
    env.clock.advance_by(3_700_000);
    let before = env
        .owner
        .handle()
        .read_events()
        .await
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    env.provider.arm(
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
        env.clock.now(),
        OpaquePayload::from_bytes(marker.as_bytes()),
    );
    p.taint = Taint::Trusted;
    p.addressees = vec![ActorId::new("soul")];
    env.owner
        .handle()
        .try_submit(Input::Percept(Box::new(p)))
        .expect("submit owner turn");
    let _ = wait_receipts(&env.owner, before + 1).await;
    let pending = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let list = env.owner.approvals_pending().await.expect("pending list");
            if let Some(last) = list.last() {
                return last.clone();
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("expected pending card");
    (before, pending)
}

async fn resolve_card(
    env: &Env,
    before_receipts: usize,
    pending: &monoharness_gateway::governance::PendingApprovalEntry,
) -> (ReceiptOutcome, Value) {
    let resolved_at = env.clock.advance_by(1_000);
    let action_id = ActionId::new(&pending.action_id);
    let h_act = HAct::new(&pending.h_act);
    let sig = sign_approval_resolution(
        &env.mac_key,
        &action_id,
        &h_act,
        pending.state_epoch,
        true,
        resolved_at,
    );
    let res = env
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

    let events = wait_receipts(&env.owner, before_receipts + 2).await;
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

/// AMQ-81 (10b #1): `chat` = stranger B and `phone` = owner A must be refused BEFORE any card
/// appears, and invalid calls (unknown app, group, bare account, unseen local 0-number) must also
/// be refused BEFORE any card appears.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn conflicting_and_invalid_calls_are_refused_before_card() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;

    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        1,
        "wa:user:6280000000099@s.whatsapp.net",
        "wa:dm:6280000000099@s.whatsapp.net",
        "dm",
        "stranger-b-1",
        "hi from stranger B",
    )
    .await;

    // Conflicting chat (B) vs phone (A) -> refused before any card!
    let _ = assert_refused_before_card(
        &env,
        "conflict chat B phone A",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:dm:6280000000099@s.whatsapp.net",
            "phone": "+6280000000001",
        }),
    )
    .await;
    assert!(
        env.identity
            .resolve_registered(
                &BodyId::new("body-whatsapp"),
                "wa:user:6280000000099@s.whatsapp.net"
            )
            .is_none(),
        "stranger B must never be linked"
    );

    // Conflicting chat vs account_id -> refused before card.
    let _ = assert_refused_before_card(
        &env,
        "conflict chat vs account_id",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:dm:6280000000099@s.whatsapp.net",
            "account_id": "wa:user:6280000000001@s.whatsapp.net",
        }),
    )
    .await;

    // Unknown app -> refused before card.
    let _ = assert_refused_before_card(
        &env,
        "unknown app before card",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "body_id": "nosuchapp",
            "account_id": "6280000000001",
        }),
    )
    .await;

    // Group chat -> refused before card.
    let _ = assert_refused_before_card(
        &env,
        "group chat before card",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:group:123456@g.us",
        }),
    )
    .await;

    // Bare number on explicit app -> refused before card.
    let _ = assert_refused_before_card(
        &env,
        "bare number before card",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "body_id": "body-whatsapp",
            "account_id": "6280000000077",
        }),
    )
    .await;

    // Unseen local 0-number -> refused before card asking for country code.
    let local_err = assert_refused_before_card(
        &env,
        "unseen local 0 number",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "phone": "0812-3000-7777",
        }),
    )
    .await;
    assert!(
        local_err.to_ascii_lowercase().contains("country code") || local_err.contains('+'),
        "must ask for country code: {local_err}"
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (10b #1, #3, #5): Card text matches exact linked account for chat, seen local phone,
/// unseen international `+` phone, and explicit account; `+` number does not match foreign number
/// with the same ending; unseen phone answer does not say "guest".
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn card_matches_linked_account_and_plus_phone_rejects_foreign_ending() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;
    let (mut tg_w, tg_r) = env
        .connect_app(None, "body-telegram", "telegram", "Telegram", "tg:system")
        .await;

    // Seen WhatsApp contact.
    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        1,
        "wa:user:6280000000011@s.whatsapp.net",
        "wa:dm:6280000000011@s.whatsapp.net",
        "dm",
        "seen-local-1",
        "hi seen local",
    )
    .await;

    // 1. Seen local 0-number resolves to exact WhatsApp account BEFORE card, and card shows exact account + app.
    let (before, card) = submit_until_card(
        &env,
        "link seen local phone",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "phone": "0800-0000-0011",
        }),
    )
    .await;
    let card_payload: Value = serde_json::from_str(&card.canonical_payload_utf8).unwrap();
    assert_eq!(card_payload["body_id"], json!("body-whatsapp"));
    assert_eq!(
        card_payload["account_id"],
        json!("wa:user:6280000000011@s.whatsapp.net")
    );
    let (subject, activity) = people_approval_text(&env.owner, &card_payload)
        .await
        .expect("bilingual card");
    let en = activity["en"].running.replace("{subject}", &subject);
    let id = activity["id"].running.replace("{subject}", &subject);
    assert_eq!(
        en,
        "Count +6280000000011 (WhatsApp) as you, the owner. Whoever holds it can do everything."
    );
    assert_eq!(
        id,
        "Anggap +6280000000011 (WhatsApp) sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );
    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["body_id"], json!("body-whatsapp"));
    assert_eq!(
        detail["result"]["account_id"],
        json!("wa:user:6280000000011@s.whatsapp.net")
    );

    // 2. Unseen international `+` phone: card says all apps, answer says owner as soon as it writes
    //    (never "guest"), and foreign number with same ending stays guest!
    let (before, card) = submit_until_card(
        &env,
        "link unseen international phone",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "phone": "+65 8123 4567",
        }),
    )
    .await;
    let card_payload: Value = serde_json::from_str(&card.canonical_payload_utf8).unwrap();
    assert_eq!(card_payload["body_id"], json!("*"));
    assert_eq!(card_payload["account_id"], json!("+6581234567"));
    let (subject, activity) = people_approval_text(&env.owner, &card_payload)
        .await
        .expect("unseen phone card");
    let en = activity["en"].running.replace("{subject}", &subject);
    let id = activity["id"].running.replace("{subject}", &subject);
    assert_eq!(
        en,
        "Count +6581234567 (all apps) as you, the owner. Whoever holds it can do everything."
    );
    assert_eq!(
        id,
        "Anggap +6581234567 (semua aplikasi) sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );
    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["counts_as"], json!("owner"));
    assert!(
        !detail.to_string().to_ascii_lowercase().contains("guest"),
        "answer for unseen linked phone must not say guest: {detail}"
    );
    // Exact international number counts as owner:
    assert_eq!(
        env.identity.resolve_registered(
            &BodyId::new("body-whatsapp"),
            "wa:user:6581234567@s.whatsapp.net"
        ),
        Some(ActorId::new(OWNER_ID))
    );
    // Foreign numbers ending in the same digits MUST stay guest!
    for foreign in [
        "wa:user:16581234567@s.whatsapp.net",
        "wa:user:446581234567@s.whatsapp.net",
    ] {
        assert_eq!(
            env.identity
                .resolve_registered(&BodyId::new("body-whatsapp"), foreign),
            None,
            "foreign number '{foreign}' must NOT match '+6581234567'"
        );
    }

    // 3. Explicit account on Telegram: card names exact Telegram account & app, links exact account.
    let (before, card) = submit_until_card(
        &env,
        "link explicit telegram account",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "body_id": "body-telegram",
            "account_id": "tg:user:555022",
        }),
    )
    .await;
    let card_payload: Value = serde_json::from_str(&card.canonical_payload_utf8).unwrap();
    let (subject, activity) = people_approval_text(&env.owner, &card_payload)
        .await
        .expect("explicit tg card");
    assert_eq!(
        activity["en"].running.replace("{subject}", &subject),
        "Count Telegram account with ID 555022 as you, the owner. Whoever holds it can do everything."
    );
    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["body_id"], json!("body-telegram"));
    assert_eq!(detail["result"]["account_id"], json!("tg:user:555022"));

    wa_w.shutdown().await.ok();
    tg_w.shutdown().await.ok();
    let _ = tg_r;
    env.rt.shutdown().await;
}

/// AMQ-81 (10b #1): If apps or chats change between the card appearing and the owner pressing
/// Allow, either the exact bound (app, account) is carried out or it is refused with nothing linked.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn app_change_between_card_and_press_keeps_bound_or_refuses() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;
    let (mut tg_w, mut tg_r) = env
        .connect_app(None, "body-telegram", "telegram", "Telegram", "tg:system")
        .await;

    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        1,
        "wa:user:6280000000031@s.whatsapp.net",
        "wa:dm:6280000000031@s.whatsapp.net",
        "dm",
        "bound-wa-1",
        "hi wa",
    )
    .await;
    env.emit_from_app(
        &mut tg_w,
        &mut tg_r,
        2,
        "tg:user:555031",
        "tg:dm:555031",
        "dm",
        "bound-tg-1",
        "hi tg",
    )
    .await;

    // A) Another WhatsApp instance connects between card and press -> still links the exact bound body-whatsapp!
    let (before, card) = submit_until_card(
        &env,
        "link bound wa while second wa connects",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:dm:6280000000031@s.whatsapp.net",
        }),
    )
    .await;
    let (mut wa2_w, _wa2_r) = env
        .connect_app(
            Some("whatsapp@bot2"),
            "whatsapp",
            "whatsapp",
            "WhatsApp",
            "wa:system",
        )
        .await;
    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["body_id"], json!("body-whatsapp"));
    assert_eq!(
        detail["result"]["account_id"],
        json!("wa:user:6280000000031@s.whatsapp.net")
    );
    wa2_w.shutdown().await.ok();

    // B) Telegram disconnects between card and press -> MUST refuse and link nothing!
    let (before, card) = submit_until_card(
        &env,
        "link tg then disconnect tg before press",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "tg:dm:555031",
        }),
    )
    .await;
    drop(tg_w);
    drop(tg_r);
    tokio::time::timeout(Duration::from_secs(3), async {
        while env
            .owner
            .handle()
            .router()
            .connected_bodies()
            .contains(&BodyId::new("body-telegram"))
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("body-telegram disconnected");

    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(
        outcome,
        ReceiptOutcome::Refused,
        "pressing Allow after bound app disconnected must refuse, got {detail}"
    );
    assert!(
        env.identity
            .resolve_registered(&BodyId::new("body-telegram"), "tg:user:555031")
            .is_none(),
        "nothing may be linked when bound app is gone"
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (10b #1): Restart between the card appearing and the owner pressing Allow carries out
/// the exact bound (app, account).
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn restart_between_card_and_press_links_exact_bound_account() {
    let dir = tempfile::Builder::new()
        .prefix("owner-link-restart-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    let id_log = dir.path().join("identity_events.jsonl");

    let base_cfg = crate::fixtures::mock_config("mock-model");
    write_default_config(&config_path, &base_cfg).expect("default config");
    let mut raw = std::fs::read_to_string(&config_path).unwrap();
    raw.push_str("\n[[person]]\nactor_id = \"per_owner\"\nname = \"Owner\"\nowner = true\n");
    std::fs::write(&config_path, raw).unwrap();

    let mac_key = default_test_approval_mac_key();
    let boot = |t_ms: u64| {
        let dir_path = dir.path().to_path_buf();
        let store_dir = dir.path().join("store");
        let cfg_p = config_path.clone();
        let sec_p = secrets_path.clone();
        let id_p = id_log.clone();
        async move {
            let raw_cfg = std::fs::read_to_string(&cfg_p).unwrap();
            let mut cfg = parse_config_str(&raw_cfg, &cfg_p, &sec_p).expect("parse cfg");
            cfg.data_dir = Some(dir_path.clone());
            let clock = Arc::new(VirtualClock::new(Time::from_millis(t_ms)));
            let owner_actor = ActorId::new(OWNER_ID);
            let valve_cfg = build_valve_config(cfg.policy_sections());
            let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner_actor, clock.now());
            snap.known_actors.insert(ActorId::new("soul"));
            let mut valve =
                tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
                    .expect("valve");
            valve.set_approval_attestation_key(mac_key);

            let identity = Arc::new(
                IdentityResolver::new(cfg.identity.clone(), &cfg.persons, Some(id_p))
                    .expect("identity"),
            );
            let seams = GatewaySeams {
                identity: Some(Arc::clone(&identity)),
                ..GatewaySeams::default()
            };
            let provider = Arc::new(OneShotProvider::new());
            let secrets = ProviderSecrets::default();
            let rt = GatewayRuntime::start(
                cfg.clone(),
                &secrets,
                move || {
                    monoharness_store::SegmentedStore::open(monoharness_store::StoreConfig::new(
                        store_dir.clone(),
                    ))
                    .map_err(|e| monoharness_core::StoreError::Backend(e.to_string()))
                },
                monoharness_core::CoreConfig::default(),
                ValveDoorController::new(valve),
                GatewayOptions {
                    seams,
                    ..runtime_options(&secrets, clock.clone(), Some(provider.clone()))
                },
            )
            .await
            .expect("start sqlite runtime");
            let handle = rt.handle();
            let runlog = RunLog::new(
                Arc::clone(handle.clock()),
                handle.diagnostics().clone(),
                None,
            );
            let supervisor = PluginSupervisor::new(
                handle.clone(),
                PluginEnvContext {
                    config_dir: Some(dir_path.clone()),
                    data_dir: Some(dir_path.clone()),
                    rbac_enabled: false,
                    plugin_env: BTreeMap::new(),
                },
                Arc::clone(handle.clock()),
                runlog.clone(),
                RestartPolicy::default(),
                Vec::new(),
            );
            let owner = Arc::new(GatewayOwner::new(OwnerParams {
                handle,
                supervisor,
                runlog,
                mode: OwnerMode::Serve,
                config: cfg,
                config_path: cfg_p,
                secrets_path: sec_p,
                data_dir: dir_path,
                owner_actor,
            }));
            owner.wait_concierge_ready().await;
            (rt, owner, provider, identity, clock)
        }
    };

    // Session 1: guest writes, owner requests link -> card held, then shutdown BEFORE pressing Allow.
    let (rt1, owner1, provider1, _id1, clock1) = boot(30_000_000).await;
    let connect_wa = |owner: Arc<GatewayOwner>| async move {
        let (gw_s, b_s) = tokio::io::duplex(64 * 1024);
        let (gw_r, gw_w) = tokio::io::split(gw_s);
        let (b_r, mut b_w) = tokio::io::split(b_s);
        let mut br = BufReader::new(b_r);
        let router = owner.handle().router().clone();
        let ct = tokio::spawn(async move {
            router
                .connect_ndjson_stream_for_soul(gw_r, gw_w, None, None, Some("whatsapp"))
                .await
        });
        let mut line = String::new();
        br.read_line(&mut line).await.unwrap();
        let req: Value = serde_json::from_str(line.trim()).unwrap();
        let resp = json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "protocol_version": { "major": 1, "minor": 0 },
                "body_id": "body-whatsapp",
                "places": ["wa:system"],
                "capabilities": [{
                    "id": "chat.speak",
                    "description": "send",
                    "places": ["wa:system"],
                    "flags": { "communicative": true, "identity_changing": false, "irreversible": false, "kind": "write" },
                    "typical_latency_ms": 100,
                    "capability_schema_hash": "0000000000000000"
                }],
                "_meta": { "display_name": "WhatsApp" }
            }
        });
        b_w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
        b_w.flush().await.unwrap();
        ct.await.unwrap().expect("wa connected");
        (b_w, br)
    };
    let (mut wa_w1, mut wa_r1) = connect_wa(Arc::clone(&owner1)).await;

    // Emit guest message.
    let payload =
        json!({"type":"text","chat_kind":"dm","message_id":"rst-1","text":"hi"}).to_string();
    let mut gp = Percept::minimal(
        ActorId::new("wa:user:6280000000044@s.whatsapp.net"),
        PlaceId::new("wa:dm:6280000000044@s.whatsapp.net"),
        Audience::new([
            ActorId::new("wa:user:6280000000044@s.whatsapp.net"),
            ActorId::new("soul"),
        ]),
        clock1.now(),
        OpaquePayload::from_bytes(payload.as_bytes()),
    );
    gp.addressees = vec![ActorId::new("soul")];
    let req = Waist2Request::new(
        Some(RpcId::Int(1)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("idem-rst-1"), gp),
    );
    wa_w1
        .write_all(format!("{}\n", serde_json::to_string(&req).unwrap()).as_bytes())
        .await
        .unwrap();
    wa_w1.flush().await.unwrap();
    let mut ack = String::new();
    wa_r1.read_line(&mut ack).await.unwrap();

    // Ask to link -> card appears.
    crate::settled_events(owner1.handle()).await;
    provider1.arm(
        "link across restart",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:dm:6280000000044@s.whatsapp.net",
        }),
    );
    let mut op = Percept::minimal(
        ActorId::new(OWNER_ID),
        PlaceId::new(OWNER_PLACE),
        Audience::new([ActorId::new(OWNER_ID), ActorId::new("soul")]),
        clock1.now(),
        OpaquePayload::from_bytes(b"link across restart"),
    );
    op.taint = Taint::Trusted;
    op.addressees = vec![ActorId::new("soul")];
    owner1
        .handle()
        .try_submit(Input::Percept(Box::new(op)))
        .unwrap();
    let pending1 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let list = owner1.approvals_pending().await.unwrap();
            if let Some(last) = list.last() {
                return last.clone();
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("pending card before restart");
    let card1_val: Value = serde_json::from_str(&pending1.canonical_payload_utf8).unwrap();
    assert_eq!(card1_val["body_id"], json!("body-whatsapp"));
    assert_eq!(
        card1_val["account_id"],
        json!("wa:user:6280000000044@s.whatsapp.net")
    );
    wa_w1.shutdown().await.ok();
    rt1.shutdown().await;

    // Session 2: restart on the SAME hot.db, reconnect WhatsApp, approve the replayed card!
    let (rt2, owner2, _provider2, id2, clock2) = boot(30_005_000).await;
    let (mut wa_w2, _wa_r2) = connect_wa(Arc::clone(&owner2)).await;
    let pending2 = owner2
        .approvals_pending()
        .await
        .expect("pending after restart");
    let card2 = pending2
        .iter()
        .find(|p| p.action_id == pending1.action_id)
        .expect("pending approval card must survive restart");
    let before2 = owner2
        .handle()
        .read_events()
        .await
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();

    let resolved_at = clock2.advance_by(1_000);
    let action_id = ActionId::new(&card2.action_id);
    let h_act = HAct::new(&card2.h_act);
    let sig = sign_approval_resolution(
        &mac_key,
        &action_id,
        &h_act,
        card2.state_epoch,
        true,
        resolved_at,
    );
    let res = owner2
        .approvals_resolve(ApprovalResolveParams {
            headers: Waist2Headers::new("resolve-after-restart"),
            action_id,
            h_act,
            state_epoch: card2.state_epoch,
            approved: true,
            resolver: ActorId::new(OWNER_ID),
            resolved_at_ms: resolved_at,
            out_of_band_channel: true,
            reason: None,
            signature: Some(sig),
        })
        .await
        .expect("resolve after restart");
    assert_eq!(res["applied"], true, "res: {res}");
    let _ = wait_receipts(&owner2, before2 + 1).await;

    assert_eq!(
        id2.resolve_registered(
            &BodyId::new("body-whatsapp"),
            "wa:user:6280000000044@s.whatsapp.net"
        ),
        Some(ActorId::new(OWNER_ID)),
        "exact bound account must be linked after restart + approval"
    );
    wa_w2.shutdown().await.ok();
    rt2.shutdown().await;
}

/// AMQ-81 (10b #2): Other paths to owner rights (`upsert_person` with accounts on owner,
/// `link_initiate`/`link_verify` involving owner, `system.config_set` writing `person.*`,
/// `harness.change` `people.link` / `config.person.*`) must be refused with a hint, while CLI/web
/// governance links still work.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn other_owner_escalation_paths_are_refused_while_cli_links_work() {
    let env = Env::new(true).await;
    let (mut wa_w, _wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;

    // 1. upsert_person with accounts on owner -> refused before card, hint names add_account.
    let err = assert_refused_before_card(
        &env,
        "upsert owner accounts",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "upsert_person",
            "actor_id": OWNER_ID,
            "accounts": [{ "body_id": "body-whatsapp", "account_id": "wa:user:6280000000051@s.whatsapp.net" }],
        }),
    )
    .await;
    assert!(
        err.contains("add_account"),
        "expected add_account hint: {err}"
    );

    // 2. link_initiate where primary is owner (via owner's existing account) -> refused before card.
    let _ = env
        .submit_owner_turn_and_approve(
            "seed owner primary account",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "body_id": "body-whatsapp",
                "account_id": "wa:user:6280000000050@s.whatsapp.net",
            }),
        )
        .await;
    let err = assert_refused_before_card(
        &env,
        "link_initiate involving owner",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "link_initiate",
            "primary_body": "body-whatsapp",
            "primary_account": "wa:user:6280000000050@s.whatsapp.net",
            "secondary_body": "body-whatsapp",
            "secondary_account": "wa:user:6280000000052@s.whatsapp.net",
            "emit_nonces": true,
        }),
    )
    .await;
    assert!(
        err.contains("add_account"),
        "expected add_account hint: {err}"
    );

    // 3. CLI / governance link_initiate still works for owner, and system.people_manage link_verify
    //    refuses to complete an owner challenge!
    let cli_now = env.clock.now();
    let cli_ch = env
        .identity
        .initiate_bilateral_challenge(
            &BodyId::new("body-whatsapp"),
            "wa:user:6280000000050@s.whatsapp.net",
            &BodyId::new("body-whatsapp"),
            "wa:user:6280000000053@s.whatsapp.net",
            cli_now,
        )
        .expect("CLI bilateral initiate must keep working");
    let err = assert_refused_before_card(
        &env,
        "link_verify involving owner",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "link_verify",
            "challenge": cli_ch.challenge_id,
            "nonce1": cli_ch.nonce_1,
            "nonce2": cli_ch.nonce_2,
            "owner_confirmed": true,
        }),
    )
    .await;
    assert!(
        err.contains("add_account"),
        "expected add_account hint: {err}"
    );
    // CLI verify itself still works within the challenge TTL:
    let linked_actor = env
        .identity
        .verify_bilateral_challenge(
            &cli_ch.challenge_id,
            &cli_ch.nonce_1,
            &cli_ch.nonce_2,
            true,
            monoharness_protocol::Time(cli_now.0 + 1_000),
        )
        .expect("CLI bilateral verify must keep working");
    assert_eq!(linked_actor.as_str(), OWNER_ID);

    // 4. system.config_set writing person.* -> refused before card.
    let err = assert_refused_before_card(
        &env,
        "config_set person.accounts",
        monoharness_gateway::CAP_CONFIG_SET,
        json!({
            "person.accounts": ["wa:user:6280000000054@s.whatsapp.net"],
        }),
    )
    .await;
    assert!(
        err.contains("people_manage"),
        "expected people_manage hint: {err}"
    );

    // 5. harness.change people.link targeting owner -> refused without proposal card.
    let err = assert_refused_before_card(
        &env,
        "harness.change people.link owner",
        monoharness_gateway::CAP_HARNESS_CHANGE,
        json!({
            "changes": [{
                "id": "people.link",
                "input": {
                    "action": "add_account",
                    "actor_id": "owner",
                    "phone": "+6280000000055",
                }
            }]
        }),
    )
    .await;
    assert!(
        err.contains("people_manage") || err.contains("add_account"),
        "expected people_manage hint: {err}"
    );

    // 6. harness.change config.person.owner -> refused.
    let err = assert_refused_before_card(
        &env,
        "harness.change config.person.owner",
        monoharness_gateway::CAP_HARNESS_CHANGE,
        json!({
            "changes": [{
                "id": "config.person.owner",
                "input": { "value": true }
            }]
        }),
    )
    .await;
    assert!(
        err.contains("people_manage"),
        "expected people_manage hint: {err}"
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 11 #2b, #2c): On a fresh install, `list` must already include the owner as
/// `actor_id: "owner"` with empty accounts, and `upsert_person` for the owner may only change
/// `name` (refusing `owner: true`, `roles`, or no-op calls before any card appears).
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn fresh_list_shows_owner_and_upsert_owner_only_allows_name_change() {
    let env = Env::new(false).await;

    // 1. list on fresh install is read-only (no approval card) and shows the owner row with
    //    actor_id = "owner" and empty accounts.
    let before_list = env
        .owner
        .handle()
        .read_events()
        .await
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    env.provider.arm(
        "list fresh people",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "action": "list" }),
    );
    let mut lp = Percept::minimal(
        ActorId::new(OWNER_ID),
        PlaceId::new(OWNER_PLACE),
        Audience::new([ActorId::new(OWNER_ID), ActorId::new("soul")]),
        env.clock.now(),
        OpaquePayload::from_bytes(b"list fresh people"),
    );
    lp.taint = Taint::Trusted;
    lp.addressees = vec![ActorId::new("soul")];
    env.owner
        .handle()
        .try_submit(Input::Percept(Box::new(lp)))
        .expect("submit list");
    let list_events = wait_receipts(&env.owner, before_list + 1).await;
    let list_ev = list_events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::Receipt)
        .expect("list receipt");
    let payload: Value = serde_json::from_slice(list_ev.payload.as_bytes()).expect("list json");
    let configured = payload["people"]["configured_persons"]
        .as_array()
        .expect("configured_persons array");
    let owner_row = configured
        .iter()
        .find(|p| p["is_owner"] == true)
        .expect("fresh list must include an owner row");
    assert_eq!(owner_row["actor_id"], "owner");
    assert_eq!(owner_row["accounts"], json!([]));

    // 2. upsert_person { actor_id: "owner", owner: true } -> refused before card with exact hint.
    let err = assert_refused_before_card(
        &env,
        "upsert owner without accounts",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "upsert_person",
            "actor_id": "owner",
            "owner": true,
            "human_prompt": "Boleh aku catat nomor WhatsApp itu sebagai kamu?",
        }),
    )
    .await;
    assert!(
        err.contains("add_account") && err.contains("owner") && err.contains("chat"),
        "expected exact add_account hint mentioning owner and chat/phone: {err}"
    );

    // 3. upsert_person for owner with roles -> refused before card.
    let err = assert_refused_before_card(
        &env,
        "upsert owner roles",
        CAP_PEOPLE_MANAGE,
        json!({ "action": "upsert_person", "actor_id": "owner", "roles": ["trusted"] }),
    )
    .await;
    assert!(err.contains("add_account"), "hint: {err}");

    // 4. upsert_person for owner with no change -> refused before card.
    let err = assert_refused_before_card(
        &env,
        "upsert owner empty",
        CAP_PEOPLE_MANAGE,
        json!({ "action": "upsert_person", "actor_id": "owner" }),
    )
    .await;
    assert!(err.contains("add_account"), "hint: {err}");

    // 5. upsert_person for owner with name only -> allowed, card names the change in plain words,
    //    writes actor_id = "per_owner" (never "owner"), and owner keeps all tools.
    let (_, text) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({ "action": "upsert_person", "actor_id": "owner", "name": "Dimas" }),
    )
    .await
    .expect("owner rename card must have harness text");
    assert!(
        text["id"].running.contains("Dimas"),
        "id: {}",
        text["id"].running
    );
    assert!(
        text["en"].running.contains("Dimas"),
        "en: {}",
        text["en"].running
    );
    let (rename_out, _) = env
        .submit_owner_turn_and_approve(
            "rename owner",
            json!({ "action": "upsert_person", "actor_id": "owner", "name": "Dimas" }),
        )
        .await;
    assert_eq!(rename_out, ReceiptOutcome::Done);

    let persons = env.owner.persons();
    let owner_p = persons.iter().find(|p| p.is_owner).expect("owner row");
    assert_eq!(owner_p.actor_id.as_str(), OWNER_ID);
    assert_eq!(owner_p.name.as_deref(), Some("Dimas"));

    // Owner in web:soul still has system.people_manage right after.
    env.clock.advance_by(1_000);
    let before_after = env
        .owner
        .handle()
        .read_events()
        .await
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    env.provider.arm(
        "list after rename",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({ "action": "list" }),
    );
    let mut lp2 = Percept::minimal(
        ActorId::new(OWNER_ID),
        PlaceId::new(OWNER_PLACE),
        Audience::new([ActorId::new(OWNER_ID), ActorId::new("soul")]),
        env.clock.now(),
        OpaquePayload::from_bytes(b"list after rename"),
    );
    lp2.taint = Taint::Trusted;
    lp2.addressees = vec![ActorId::new("soul")];
    env.owner
        .handle()
        .try_submit(Input::Percept(Box::new(lp2)))
        .expect("submit list after rename");
    let after_events = wait_receipts(&env.owner, before_after + 1).await;
    let after_ev = after_events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::Receipt)
        .expect("list after rename receipt");
    assert!(matches!(
        after_ev.detail,
        Some(EventDetail::Receipt {
            outcome: ReceiptOutcome::Done,
            ..
        })
    ));

    env.rt.shutdown().await;
}

/// AMQ-81 (Round 11 #2a): Tools cannot change the owner's id or remove `owner = true`, and a
/// settings file that already says `actor_id = "owner"` (or another id) still leaves the person in
/// the app as the owner with all rights, chats, and memory after live reload and restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn owner_id_cannot_change_via_tools_and_legacy_owner_toml_keeps_rights_chats_and_memory() {
    let env = Env::new(false).await;
    let (mut wa_w, _wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;

    // 1. config_apply cannot create owner row with actor_id = "owner" instead of per_owner.
    let bad = env
        .owner
        .config_apply(&json!({
            "person": [{ "actor_id": "owner", "owner": true }]
        }))
        .await;
    assert!(
        bad.is_err(),
        "config_apply must refuse changing owner actor_id to 'owner', got {bad:?}"
    );

    // 2. config_apply cannot remove owner = true once an owner row exists.
    let ok = env
        .owner
        .config_apply(&json!({
            "person": [{ "actor_id": OWNER_ID, "owner": true }]
        }))
        .await;
    assert!(
        ok.is_ok(),
        "setting owner row with runtime id must work: {ok:?}"
    );
    let demote = env
        .owner
        .config_apply(&json!({
            "person": [{ "actor_id": OWNER_ID, "owner": false }]
        }))
        .await;
    assert!(
        demote.is_err(),
        "config_apply must refuse removing owner = true, got {demote:?}"
    );

    // 3. Manually edit monoharness.toml to say actor_id = "owner" (simulating u11-b2-r1b damage)
    //    and live-reload: person in app keeps owner rights (per_owner) and linked WA account works.
    let cfg_path = env._dir.path().join("monoharness.toml");
    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    let damaged = format!(
        "{}\n[[person]]\nactor_id = \"owner\"\nowner = true\naccounts = [{{ body_id = \"body-whatsapp\", account_id = \"wa:user:6280000000066@s.whatsapp.net\" }}]\n",
        raw.split("[[person]]").next().unwrap()
    );
    std::fs::write(&cfg_path, &damaged).unwrap();
    env.owner.config_reload().await.expect("live reload");

    assert_eq!(
        env.identity.resolve_registered(
            &BodyId::new("body-whatsapp"),
            "wa:user:6280000000066@s.whatsapp.net"
        ),
        Some(ActorId::new(OWNER_ID)),
        "linked account must resolve to app owner_actor after live reload"
    );
    let (outcome, _) = env
        .submit_owner_turn_and_approve(
            "rename after legacy reload",
            json!({ "action": "upsert_person", "actor_id": "owner", "name": "Owner1" }),
        )
        .await;
    assert_eq!(
        outcome,
        ReceiptOutcome::Done,
        "owner in web:soul must keep all tools after live reload of actor_id='owner' TOML"
    );

    // 4. Same check for an arbitrary owner id in TOML ("custom_owner").
    let damaged_custom = damaged.replace("actor_id = \"owner\"", "actor_id = \"custom_owner\"");
    std::fs::write(&cfg_path, &damaged_custom).unwrap();
    env.owner.config_reload().await.expect("live reload custom");
    assert_eq!(
        env.identity.resolve_registered(
            &BodyId::new("body-whatsapp"),
            "wa:user:6280000000066@s.whatsapp.net"
        ),
        Some(ActorId::new(OWNER_ID)),
    );
    let (outcome2, _) = env
        .submit_owner_turn_and_approve(
            "rename after custom reload",
            json!({ "action": "upsert_person", "actor_id": "owner", "name": "Owner2" }),
        )
        .await;
    assert_eq!(outcome2, ReceiptOutcome::Done);

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 11 #3 & #4): WhatsApp `@lid` accounts must NEVER show a `+` prefix (same
/// shared formatter in Valve and Gateway/Web), and `link_verify` with an unknown challenge /
/// `link_initiate` with unknown accounts must be refused before any card appears.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn whatsapp_lid_card_formats_without_plus_and_bogus_links_refused_before_card() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;

    env.emit_from_app(
        &mut wa_w,
        &mut wa_r,
        1,
        "wa:user:123456789012345@lid",
        "wa:dm:123456789012345@lid",
        "private",
        "lid-msg-1",
        "Halo Mono dari LID",
    )
    .await;

    // 1. link_verify with unknown challenge -> refused before card.
    let _ = assert_refused_before_card(
        &env,
        "link_verify unknown challenge",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "link_verify",
            "challenge": "ch-fake-1",
            "nonce1": "n1",
            "nonce2": "n2",
            "owner_confirmed": true,
        }),
    )
    .await;

    // 2. link_initiate with accounts that do not exist -> refused before card.
    let _ = assert_refused_before_card(
        &env,
        "link_initiate nonexistent",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "link_initiate",
            "primary_body": "body-whatsapp",
            "primary_account": "wa:user:6289999999901@s.whatsapp.net",
            "secondary_body": "body-whatsapp",
            "secondary_account": "wa:user:6289999999902@s.whatsapp.net",
            "emit_nonces": true,
        }),
    )
    .await;

    // 3. @lid approval card must NOT add '+' and must use shared bilingual wording.
    crate::settled_events(env.owner.handle()).await;
    env.clock.advance_by(3_700_000);
    let before = env
        .owner
        .handle()
        .read_events()
        .await
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::Receipt)
        .count();
    env.provider.arm(
        "link lid owner",
        CAP_PEOPLE_MANAGE,
        CONCIERGE_PLACE_ID,
        &[OWNER_ID],
        &json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": "wa:dm:123456789012345@lid",
        }),
    );
    let mut p = Percept::minimal(
        ActorId::new(OWNER_ID),
        PlaceId::new(OWNER_PLACE),
        Audience::new([ActorId::new(OWNER_ID), ActorId::new("soul")]),
        env.clock.now(),
        OpaquePayload::from_bytes(b"link lid owner"),
    );
    p.taint = Taint::Trusted;
    p.addressees = vec![ActorId::new("soul")];
    env.owner
        .handle()
        .try_submit(Input::Percept(Box::new(p)))
        .expect("submit lid link");
    let _ = wait_receipts(&env.owner, before + 1).await;
    let card = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let list = env.owner.approvals_pending().await.expect("pending list");
            if let Some(last) = list.last() {
                return last.clone();
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("expected lid pending card");
    let summary = monoharness_valve::requires_mandatory_owner_approval(
        &card.capability_id,
        card.canonical_payload_utf8.as_bytes(),
    )
    .expect("summary");
    assert_eq!(
        summary,
        "Count WhatsApp account without a visible number (ID 123456789012345) as you, the owner. Whoever holds it can do everything."
    );
    assert!(
        !summary.contains("+123456789012345"),
        "LID must never be formatted with '+': {summary}"
    );
    let args: Value = serde_json::from_str(&card.canonical_payload_utf8).unwrap();
    let (_, text) = monoharness_gateway::concierge::people_approval_text(&env.owner, &args)
        .await
        .expect("people_approval_text for @lid");
    assert_eq!(
        text["en"].running,
        "Count WhatsApp account without a visible number (ID 123456789012345) as you, the owner. Whoever holds it can do everything."
    );
    assert_eq!(
        text["id"].running,
        "Anggap akun WhatsApp tanpa nomor yang terlihat (ID 123456789012345) sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 11b #1): `people.link` / `people.unlink` titles shown on cards must stay plain
/// words (no `system.people_manage`, `actor_id`, or `tool`), while `harness.state` still keeps the
/// hint for the model in its input schema.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn people_link_card_hides_model_hint_while_harness_state_keeps_it() {
    let env = Env::new(true).await;
    for id in ["people.link", "people.unlink"] {
        let entry = monoharness_gateway::action_registry::find_action(id).expect("action entry");
        for shown in [entry.title.as_str(), entry.title_id.as_str()] {
            assert!(
                !shown.contains("system.people_manage")
                    && !shown.contains("actor_id")
                    && !shown.to_ascii_lowercase().contains("tool"),
                "{id} card title leaks model hint: {shown}"
            );
        }
        let schema_str = entry.input_schema.to_string();
        assert!(
            schema_str.contains("system.people_manage") && schema_str.contains("actor_id='owner'"),
            "{id} harness.state schema must keep model hint: {schema_str}"
        );
    }
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 11b #2): Approval cards show sanitized archive names paired with ID or phone,
/// never expose `tg:user:` / `wa:user:` prefixes, and sanitize sender-chosen control/bidi chars.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_card_shows_sanitized_archive_name_with_id_or_phone_and_no_prefix() {
    let env = Env::new(true).await;
    let (mut tg_w, mut tg_r) = env
        .connect_app(None, "body-telegram", "telegram", "Telegram", "tg:system")
        .await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;

    #[allow(clippy::too_many_arguments)]
    async fn emit_named(
        w: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
        r: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
        clock: Time,
        rpc_id: i64,
        raw_actor: &str,
        place: &str,
        msg_id: &str,
        chat_name: &str,
    ) {
        let payload = json!({
            "type": "text",
            "chat_kind": "private",
            "message_id": msg_id,
            "chat_title": chat_name,
            "sender_name": chat_name,
            "text": "Halo",
        })
        .to_string();
        let mut p = Percept::minimal(
            ActorId::new(raw_actor),
            PlaceId::new(place),
            Audience::new([ActorId::new(raw_actor), ActorId::new("soul")]),
            clock,
            OpaquePayload::from_bytes(payload.as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        let req = Waist2Request::new(
            Some(RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("idem-{msg_id}")), p),
        );
        w.write_all(serde_json::to_string(&req).unwrap().as_bytes())
            .await
            .unwrap();
        w.write_all(b"\n").await.unwrap();
        w.flush().await.unwrap();
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut line))
            .await
            .expect("ack timeout")
            .expect("read ack");
    }

    let archive = env.owner.handle().router().archive().expect("archive");
    let save_archive = |place: &str, msg_id: &str, chat_name: &str| {
        let payload = json!({
            "type": "text",
            "chat_kind": "private",
            "message_id": msg_id,
            "chat_title": chat_name,
            "sender_name": chat_name,
            "text": "Halo",
        })
        .to_string();
        archive
            .keep_message("soul", place, payload.as_bytes(), env.clock.now())
            .expect("archive keep_message");
    };

    // 1. Telegram WITH name (from live percept, even when app_archive.db has no history row).
    emit_named(
        &mut tg_w,
        &mut tg_r,
        env.clock.now(),
        1,
        "tg:user:515199",
        "tg:dm:515199",
        "tg-1",
        "Pengirim TG",
    )
    .await;
    let (_, tg_txt) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-telegram",
            "account_id": "tg:user:515199",
            "app_label": "Telegram",
        }),
    )
    .await
    .expect("tg approval text");
    assert_eq!(
        tg_txt["id"].running,
        "Anggap Pengirim TG (Telegram, ID 515199) sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );
    assert_eq!(
        tg_txt["en"].running,
        "Count Pengirim TG (Telegram, ID 515199) as you, the owner. Whoever holds it can do everything."
    );
    assert!(!tg_txt["id"].running.contains("tg:user:"));

    // 2. Telegram WITHOUT name.
    let (_, tg_no_name) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-telegram",
            "account_id": "tg:user:515999",
            "app_label": "Telegram",
        }),
    )
    .await
    .expect("tg unnamed approval text");
    assert_eq!(
        tg_no_name["id"].running,
        "Anggap akun Telegram dengan ID 515999 sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );
    assert!(!tg_no_name["id"].running.contains("tg:user:"));

    // 3. WhatsApp @lid WITH hostile sender-chosen name (newline, bidi override, control char, >40 chars).
    emit_named(
        &mut wa_w,
        &mut wa_r,
        env.clock.now(),
        2,
        "wa:user:123456789012345@lid",
        "wa:dm:123456789012345@lid",
        "wa-lid-1",
        "Budi\n\u{202E}Evil\x07   NameThatIsWayLongerThanFortyChars",
    )
    .await;
    save_archive(
        "wa:dm:123456789012345@lid",
        "wa-lid-1",
        "Budi\n\u{202E}Evil\x07   NameThatIsWayLongerThanFortyChars",
    );
    let (lid_subj, lid_txt) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-whatsapp",
            "account_id": "wa:user:123456789012345@lid",
            "app_label": "WhatsApp",
        }),
    )
    .await
    .expect("lid named text");
    assert!(
        !lid_subj.contains('\n') && !lid_subj.contains('\u{202E}') && !lid_subj.contains('\x07'),
        "sender name must be sanitized: {lid_subj:?}"
    );
    assert!(
        lid_subj.contains("(WhatsApp, ID 123456789012345)"),
        "lid card must pair sanitized name with app and ID: {lid_subj}"
    );
    assert!(
        !lid_txt["id"].running.contains("wa:user:"),
        "must not expose wa:user:"
    );
    let name_part = lid_subj.split(" (WhatsApp").next().unwrap();
    assert!(
        name_part.chars().count() <= 40,
        "name must be capped at 40 chars: {name_part:?}"
    );

    // 4. WhatsApp phone WITH name.
    emit_named(
        &mut wa_w,
        &mut wa_r,
        env.clock.now(),
        3,
        "wa:user:628110000101@s.whatsapp.net",
        "wa:dm:628110000101@s.whatsapp.net",
        "wa-ph-1",
        "Budi Test",
    )
    .await;
    save_archive("wa:dm:628110000101@s.whatsapp.net", "wa-ph-1", "Budi Test");
    let (_, wa_txt) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-whatsapp",
            "account_id": "wa:user:628110000101@s.whatsapp.net",
            "app_label": "WhatsApp",
        }),
    )
    .await
    .expect("wa named text");
    assert_eq!(
        wa_txt["id"].running,
        "Anggap Budi Test, +628110000101 (WhatsApp) sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );
    assert!(!wa_txt["id"].running.contains("wa:user:"));

    // 5. Valve plain summary never exposes tg:user: either.
    let vsum = monoharness_valve::requires_mandatory_owner_approval(
        CAP_PEOPLE_MANAGE,
        serde_json::to_vec(&json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-telegram",
            "account_id": "tg:user:515199",
            "app_label": "Telegram",
        }))
        .unwrap()
        .as_slice(),
    )
    .expect("valve summary");
    assert!(
        !vsum.contains("tg:user:"),
        "valve summary leaked prefix: {vsum}"
    );
    assert!(vsum.contains("515199"), "valve summary missing ID: {vsum}");

    tg_w.shutdown().await.ok();
    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 11b): live message arrives in hot.db, Mono restarts (empty in-memory router),
/// then the owner link card is requested -> card still shows the sender name from hot.db and
/// skips newer `from_me` messages.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_card_keeps_sender_name_after_restart_from_hot_db() {
    let dir = tempfile::Builder::new()
        .prefix("owner-card-name-restart-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir");
    let config_path = dir.path().join("monoharness.toml");
    let secrets_path = dir.path().join("secrets.toml");
    let id_log = dir.path().join("identity_events.jsonl");

    let base_cfg = crate::fixtures::mock_config("mock-model");
    write_default_config(&config_path, &base_cfg).expect("default config");
    let mut raw = std::fs::read_to_string(&config_path).unwrap();
    raw.push_str("\n[[person]]\nactor_id = \"per_owner\"\nname = \"Owner\"\nowner = true\n");
    std::fs::write(&config_path, raw).unwrap();

    let mac_key = default_test_approval_mac_key();
    let boot = |t_ms: u64| {
        let dir_path = dir.path().to_path_buf();
        let store_dir = dir.path().join("store");
        let cfg_p = config_path.clone();
        let sec_p = secrets_path.clone();
        let id_p = id_log.clone();
        async move {
            let raw_cfg = std::fs::read_to_string(&cfg_p).unwrap();
            let mut cfg = parse_config_str(&raw_cfg, &cfg_p, &sec_p).expect("parse cfg");
            cfg.data_dir = Some(dir_path.clone());
            let clock = Arc::new(VirtualClock::new(Time::from_millis(t_ms)));
            let owner_actor = ActorId::new(OWNER_ID);
            let valve_cfg = build_valve_config(cfg.policy_sections());
            let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner_actor, clock.now());
            snap.known_actors.insert(ActorId::new("soul"));
            let mut valve =
                tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
                    .expect("valve");
            valve.set_approval_attestation_key(mac_key);

            let identity = Arc::new(
                IdentityResolver::new(cfg.identity.clone(), &cfg.persons, Some(id_p))
                    .expect("identity"),
            );
            let seams = GatewaySeams {
                identity: Some(Arc::clone(&identity)),
                ..GatewaySeams::default()
            };
            let provider = Arc::new(OneShotProvider::new());
            let secrets = ProviderSecrets::default();
            let rt = GatewayRuntime::start(
                cfg.clone(),
                &secrets,
                move || {
                    monoharness_store::SegmentedStore::open(monoharness_store::StoreConfig::new(
                        store_dir.clone(),
                    ))
                    .map_err(|e| monoharness_core::StoreError::Backend(e.to_string()))
                },
                monoharness_core::CoreConfig::default(),
                ValveDoorController::new(valve),
                GatewayOptions {
                    seams,
                    ..runtime_options(&secrets, clock.clone(), Some(provider.clone()))
                },
            )
            .await
            .expect("start sqlite runtime");
            let handle = rt.handle();
            let runlog = RunLog::new(
                Arc::clone(handle.clock()),
                handle.diagnostics().clone(),
                None,
            );
            let supervisor = PluginSupervisor::new(
                handle.clone(),
                PluginEnvContext {
                    config_dir: Some(dir_path.clone()),
                    data_dir: Some(dir_path.clone()),
                    rbac_enabled: false,
                    plugin_env: BTreeMap::new(),
                },
                Arc::clone(handle.clock()),
                runlog.clone(),
                RestartPolicy::default(),
                Vec::new(),
            );
            let owner = Arc::new(GatewayOwner::new(OwnerParams {
                handle,
                supervisor,
                runlog,
                mode: OwnerMode::Serve,
                config: cfg,
                config_path: cfg_p,
                secrets_path: sec_p,
                data_dir: dir_path,
                owner_actor,
            }));
            owner.wait_concierge_ready().await;
            (rt, owner, clock)
        }
    };

    let connect_tg = |owner: Arc<GatewayOwner>| async move {
        let (gw_s, b_s) = tokio::io::duplex(64 * 1024);
        let (gw_r, gw_w) = tokio::io::split(gw_s);
        let (b_r, mut b_w) = tokio::io::split(b_s);
        let mut br = BufReader::new(b_r);
        let router = owner.handle().router().clone();
        let ct = tokio::spawn(async move {
            router
                .connect_ndjson_stream_for_soul(gw_r, gw_w, None, None, Some("telegram"))
                .await
        });
        let mut line = String::new();
        br.read_line(&mut line).await.unwrap();
        let req: Value = serde_json::from_str(line.trim()).unwrap();
        let resp = json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "protocol_version": { "major": 1, "minor": 0 },
                "body_id": "body-telegram",
                "places": ["tg:system"],
                "capabilities": [{
                    "id": "chat.speak",
                    "description": "send",
                    "places": ["tg:system"],
                    "flags": { "communicative": true, "identity_changing": false, "irreversible": false, "kind": "write" },
                    "typical_latency_ms": 100,
                    "capability_schema_hash": "0000000000000000"
                }],
                "_meta": { "display_name": "Telegram" }
            }
        });
        b_w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
        b_w.flush().await.unwrap();
        ct.await.unwrap().expect("tg connected");
        (b_w, br)
    };

    // Session 1: live message from Pengirim TG arrives, followed by a from_me message.
    let (rt1, owner1, clock1) = boot(40_000_000).await;
    let (mut tg_w1, mut tg_r1) = connect_tg(Arc::clone(&owner1)).await;
    for (rpc_id, msg_id, from_me, sender_name) in [
        (1, "tg-in-1", false, "Pengirim TG"),
        (2, "tg-out-2", true, "Owner Phone"),
    ] {
        let payload = json!({
            "type": "text",
            "chat_kind": "private",
            "message_id": msg_id,
            "sender_name": sender_name,
            "from_me": from_me,
            "text": "Halo",
        })
        .to_string();
        let mut p = Percept::minimal(
            ActorId::new("tg:user:515199"),
            PlaceId::new("tg:dm:515199"),
            Audience::new([ActorId::new("tg:user:515199"), ActorId::new("soul")]),
            clock1.now(),
            OpaquePayload::from_bytes(payload.as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        let req = Waist2Request::new(
            Some(RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("idem-{msg_id}")), p),
        );
        tg_w1
            .write_all(serde_json::to_string(&req).unwrap().as_bytes())
            .await
            .unwrap();
        tg_w1.write_all(b"\n").await.unwrap();
        tg_w1.flush().await.unwrap();
        let mut ack = String::new();
        tokio::time::timeout(Duration::from_secs(5), tg_r1.read_line(&mut ack))
            .await
            .expect("ack timeout")
            .expect("read ack");
        clock1.advance_by(1_000);
    }
    crate::settled_events(owner1.handle()).await;
    drop(tg_w1);
    drop(tg_r1);
    rt1.shutdown().await;

    // Session 2: fresh runtime & empty router; ask for link card -> name MUST come from hot.db.
    let (rt2, owner2, _clock2) = boot(40_010_000).await;
    let (tg_w2, tg_r2) = connect_tg(Arc::clone(&owner2)).await;
    let (subj, txt) = monoharness_gateway::concierge::people_approval_text(
        &owner2,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-telegram",
            "account_id": "tg:user:515199",
            "app_label": "Telegram",
        }),
    )
    .await
    .expect("post-restart card text");
    assert_eq!(subj, "Pengirim TG (Telegram, ID 515199)");
    assert_eq!(
        txt["id"].running,
        "Anggap Pengirim TG (Telegram, ID 515199) sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
    );
    assert_eq!(
        txt["en"].running,
        "Count Pengirim TG (Telegram, ID 515199) as you, the owner. Whoever holds it can do everything."
    );
    assert!(!txt["id"].running.contains("Owner Phone"));
    assert!(!txt["id"].running.contains("tg:user:"));
    drop(tg_w2);
    drop(tg_r2);
    rt2.shutdown().await;
}

/// AMQ-81 (Round 11b): when two different chats share the same display name, each card always
/// carries the exact ID of the bound account.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_card_same_name_other_chat_keeps_bound_account_id() {
    let env = Env::new(true).await;
    let (mut tg_w, mut tg_r) = env
        .connect_app(None, "body-telegram", "telegram", "Telegram", "tg:system")
        .await;

    for (rpc_id, msg_id, actor, place) in [
        (1, "same-1", "tg:user:515199", "tg:dm:515199"),
        (2, "same-2", "tg:user:999888", "tg:dm:999888"),
    ] {
        let payload = json!({
            "type": "text",
            "chat_kind": "private",
            "message_id": msg_id,
            "sender_name": "Nama Kembar",
            "text": "Halo",
        })
        .to_string();
        let mut p = Percept::minimal(
            ActorId::new(actor),
            PlaceId::new(place),
            Audience::new([ActorId::new(actor), ActorId::new("soul")]),
            env.clock.now(),
            OpaquePayload::from_bytes(payload.as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        let req = Waist2Request::new(
            Some(RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("idem-{msg_id}")), p),
        );
        tg_w.write_all(serde_json::to_string(&req).unwrap().as_bytes())
            .await
            .unwrap();
        tg_w.write_all(b"\n").await.unwrap();
        tg_w.flush().await.unwrap();
        let mut ack = String::new();
        tokio::time::timeout(Duration::from_secs(5), tg_r.read_line(&mut ack))
            .await
            .expect("ack timeout")
            .expect("read ack");
        env.clock.advance_by(1_000);
    }
    crate::settled_events(env.owner.handle()).await;

    let (subj_a, txt_a) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-telegram",
            "account_id": "tg:user:515199",
            "app_label": "Telegram",
        }),
    )
    .await
    .expect("card A");
    assert_eq!(subj_a, "Nama Kembar (Telegram, ID 515199)");
    assert!(!txt_a["id"].running.contains("999888"));
    assert!(!txt_a["en"].running.contains("999888"));

    let (subj_b, txt_b) = monoharness_gateway::concierge::people_approval_text(
        &env.owner,
        &json!({
            "action": "add_account",
            "actor_id": "per_owner",
            "owner": true,
            "body_id": "body-telegram",
            "account_id": "tg:user:999888",
            "app_label": "Telegram",
        }),
    )
    .await
    .expect("card B");
    assert_eq!(subj_b, "Nama Kembar (Telegram, ID 999888)");
    assert!(!txt_b["id"].running.contains("515199"));
    assert!(!txt_b["en"].running.contains("515199"));

    tg_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 13): person writes, then owner answers from the bot's own phone (`from_me: true`
/// with bot account B). Linking by chat produces exactly one held approval for P, and after allow
/// only P is linked (never B).
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn from_me_reply_does_not_block_linking_private_chat() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;
    let person_acct = "wa:user:628110000101@s.whatsapp.net";
    let bot_acct = "wa:user:628990000202@s.whatsapp.net";
    let chat = "wa:dm:628110000101@s.whatsapp.net";

    env.emit_from_app_with_from_me(
        &mut wa_w,
        &mut wa_r,
        1,
        person_acct,
        chat,
        "dm",
        "r13-p-1",
        "halo dari hp pemilik",
        false,
    )
    .await;
    env.emit_from_app_with_from_me(
        &mut wa_w,
        &mut wa_r,
        2,
        bot_acct,
        chat,
        "dm",
        "r13-bot-2",
        "balasan dari hp bot",
        true,
    )
    .await;
    crate::settled_events(env.owner.handle()).await;

    let (before, card) = submit_until_card(
        &env,
        "that was me",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": chat,
        }),
    )
    .await;
    let pending = env.owner.approvals_pending().await.expect("pending");
    assert_eq!(pending.len(), 1, "expected exactly 1 pending card: {pending:?}");
    let card_payload = &card.canonical_payload_utf8;
    assert!(
        card_payload.contains("628110000101") && !card_payload.contains("628990000202"),
        "card payload must target P and never B: {card_payload}"
    );

    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["body_id"], json!("body-whatsapp"));
    assert_eq!(detail["result"]["account_id"], json!(person_acct));

    let persons = env.identity.persons_snapshot();
    let owner_row = persons.iter().find(|p| p.is_owner).expect("owner row");
    assert_eq!(owner_row.accounts.len(), 1, "accounts: {:?}", owner_row.accounts);
    assert_eq!(owner_row.accounts[0].body_id.as_str(), "body-whatsapp");
    assert_eq!(owner_row.accounts[0].account_id, person_acct);
    assert!(
        env.identity
            .resolve_registered(&BodyId::new("body-whatsapp"), bot_acct)
            .is_none(),
        "bot account B must never be linked"
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 13): same order (person writes, owner answers from bot's phone), link by chat
/// and allow, then unlink by chat -> P is unlinked and the list is as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn from_me_reply_does_not_block_unlinking_private_chat() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;
    let person_acct = "wa:user:628110000101@s.whatsapp.net";
    let bot_acct = "wa:user:628990000202@s.whatsapp.net";
    let chat = "wa:dm:628110000101@s.whatsapp.net";

    let persons_before = env.identity.persons_snapshot();
    env.emit_from_app_with_from_me(
        &mut wa_w,
        &mut wa_r,
        1,
        person_acct,
        chat,
        "dm",
        "r13-u-p-1",
        "halo",
        false,
    )
    .await;
    env.emit_from_app_with_from_me(
        &mut wa_w,
        &mut wa_r,
        2,
        bot_acct,
        chat,
        "dm",
        "r13-u-bot-2",
        "balas",
        true,
    )
    .await;
    crate::settled_events(env.owner.handle()).await;

    let (link_outcome, _) = env
        .submit_owner_turn_and_approve(
            "link chat",
            json!({
                "action": "add_account",
                "actor_id": "owner",
                "chat": chat,
            }),
        )
        .await;
    assert_eq!(link_outcome, ReceiptOutcome::Done);

    let (before_rm, rm_card) = submit_until_card(
        &env,
        "unlink chat",
        json!({
            "action": "remove_account",
            "actor_id": "owner",
            "chat": chat,
        }),
    )
    .await;
    let pending = env.owner.approvals_pending().await.expect("pending");
    assert_eq!(pending.len(), 1, "expected 1 unlink card: {pending:?}");
    let rm_payload = &rm_card.canonical_payload_utf8;
    assert!(
        rm_payload.contains("628110000101") && !rm_payload.contains("628990000202"),
        "unlink card payload must target P and never B: {rm_payload}"
    );

    let (rm_outcome, rm_detail) = resolve_card(&env, before_rm, &rm_card).await;
    assert_eq!(rm_outcome, ReceiptOutcome::Done, "rm_detail: {rm_detail}");
    let persons_after = env.identity.persons_snapshot();
    assert_eq!(persons_after, persons_before, "persons list must match before link");
    assert!(
        env.identity
            .resolve_registered(&BodyId::new("body-whatsapp"), person_acct)
            .is_none(),
        "P must be unlinked"
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 13): owner writes FIRST from the bot's phone (`from_me: true` with bot account B)
/// before the person writes. Linking by chat must never resolve to B.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn from_me_first_never_resolves_private_chat_to_bot_account() {
    let env = Env::new(true).await;
    let (mut wa_w, mut wa_r) = env
        .connect_app(None, "body-whatsapp", "whatsapp", "WhatsApp", "wa:system")
        .await;
    let person_acct = "wa:user:628110000101@s.whatsapp.net";
    let bot_acct = "wa:user:628990000202@s.whatsapp.net";
    let chat = "wa:dm:628110000101@s.whatsapp.net";

    env.emit_from_app_with_from_me(
        &mut wa_w,
        &mut wa_r,
        1,
        bot_acct,
        chat,
        "dm",
        "r13-first-bot-1",
        "halo duluan dari hp bot",
        true,
    )
    .await;
    crate::settled_events(env.owner.handle()).await;

    let (before, card) = submit_until_card(
        &env,
        "link first chat",
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": chat,
        }),
    )
    .await;
    let card_payload = &card.canonical_payload_utf8;
    assert!(
        card_payload.contains("628110000101") && !card_payload.contains("628990000202"),
        "card payload must never resolve to bot account B: {card_payload}"
    );

    let (outcome, detail) = resolve_card(&env, before, &card).await;
    assert_eq!(outcome, ReceiptOutcome::Done, "detail: {detail}");
    assert_eq!(detail["result"]["account_id"], json!(person_acct));
    assert!(
        env.identity
            .resolve_registered(&BodyId::new("body-whatsapp"), bot_acct)
            .is_none(),
        "bot account B must never be linked"
    );

    wa_w.shutdown().await.ok();
    env.rt.shutdown().await;
}

/// AMQ-81 (Round 13): two different connected apps that genuinely both know the same private chat
/// must still be refused with AMBIGUOUS_APP.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn two_different_apps_knowing_same_chat_still_return_ambiguous_app() {
    let env = Env::new(true).await;
    let (mut wa1_w, mut wa1_r) = env
        .connect_app(
            Some("body-whatsapp-a"),
            "body-whatsapp-a",
            "whatsapp",
            "WhatsApp A",
            "wa:system",
        )
        .await;
    let (mut wa2_w, mut wa2_r) = env
        .connect_app(
            Some("body-whatsapp-b"),
            "body-whatsapp-b",
            "whatsapp",
            "WhatsApp B",
            "wa:system",
        )
        .await;
    let person_acct = "wa:user:628110000101@s.whatsapp.net";
    let chat = "wa:dm:628110000101@s.whatsapp.net";

    env.emit_from_app_with_from_me(
        &mut wa1_w,
        &mut wa1_r,
        1,
        person_acct,
        chat,
        "dm",
        "r13-amb-1",
        "hi on app A",
        false,
    )
    .await;
    env.emit_from_app_with_from_me(
        &mut wa2_w,
        &mut wa2_r,
        2,
        person_acct,
        chat,
        "dm",
        "r13-amb-2",
        "hi on app B",
        false,
    )
    .await;
    crate::settled_events(env.owner.handle()).await;

    let refusal = assert_refused_before_card(
        &env,
        "link ambiguous chat",
        CAP_PEOPLE_MANAGE,
        json!({
            "action": "add_account",
            "actor_id": "owner",
            "chat": chat,
        }),
    )
    .await;
    let events = env.owner.handle().read_events().await.expect("read events");
    let reason_code = events.iter().rev().find_map(|e| match &e.detail {
        Some(EventDetail::Receipt { reason_code, .. }) => reason_code.clone(),
        _ => None,
    });
    assert_eq!(reason_code.as_deref(), Some("call.arguments"));
    assert!(
        refusal.contains("matches multiple apps")
            && refusal.contains("body-whatsapp-a")
            && refusal.contains("body-whatsapp-b"),
        "expected AMBIGUOUS_APP refusal naming both apps, got: {refusal}"
    );

    wa1_w.shutdown().await.ok();
    wa2_w.shutdown().await.ok();
    env.rt.shutdown().await;
}
