//! Production-built Guardrails end-to-end tests for proactive delivery:
//! real `GatewayRuntime::start_segmented`, real `ValveDoorController` (built via
//! `build_valve_config` + `build_valve_snapshot`), real Waist-2 recording bodies,
//! scripted model provider, and manual `VirtualClock` — zero manual `set_wake_hint`
//! or `record_held_digest` calls.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use monoharness_core::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
use monoharness_core::{CoreConfig, DoorDecision, Doors, Input, Store};
use monoharness_gateway::governance::{build_valve_config, build_valve_snapshot};
use monoharness_gateway::{
    DoorController, GatewayConfig, GatewayRuntime, PersonMappingConfig, ValveDoorController,
    VirtualClock,
};
use monoharness_protocol::{
    ActorId, Audience, CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilityKind,
    CapabilitySchemaHash, CatchupPolicy, EventId, ExpectKind, OpaquePayload, OriginActor, Percept,
    PlaceId, RecurrenceSchedule, RecurrenceSpec, Taint, Time,
};
use monoharness_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest,
    ProviderFailureClass, ProviderSecrets, ScriptedModelProvider, ScriptedReply,
};
use monoharness_store::{SegmentedStore, StoreConfig};
use monoharness_valve::{Valve, ValveConfig, ValveMode, ValveSnapshot};

use crate::fixtures::{act_reply, runtime_options, test_gateway_config};
use crate::gateway_tests::{MockBodyBehavior, spawn_ndjson_mock_body};

fn ms(iso: &str) -> Time {
    let ts: jiff::Timestamp = iso.parse().expect("valid RFC3339 timestamp");
    Time::from_millis(ts.as_millisecond() as u64)
}

fn owner_actor() -> ActorId {
    ActorId::new("per_owner")
}

fn alice_actor() -> ActorId {
    ActorId::new("per_alice")
}

fn soul_actor() -> ActorId {
    ActorId::new("soul")
}

fn chat_speak_desc() -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new("chat.speak"),
        description: "Reply to user".to_owned(),
        places: vec![PlaceId::new("tg:dm:owner"), PlaceId::new("tg:dm:alice")],
        flags: CapabilityFlags {
            communicative: true,
            kind: Some(CapabilityKind::Write),
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 50,
        capability_schema_hash: CapabilitySchemaHash::new("h-speak"),
        sensed_effect: None,
        parameters: None,
    }
}

fn proactive_gateway_config() -> GatewayConfig {
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    cfg.runtime.model_max_retries = 0;
    cfg.soul.timezone = "Asia/Jakarta".to_owned();
    cfg.valve.mode = "enforcing".to_owned();
    cfg.valve.answer_everyone = true;
    cfg.valve.quiet_hours = true;
    cfg.valve.quiet_hours_start = Some("22:00".to_owned());
    cfg.valve.quiet_hours_end = Some("07:00".to_owned());
    cfg.valve.proactive_cap = true;
    cfg.persons = vec![
        PersonMappingConfig {
            actor_id: owner_actor(),
            name: Some("Owner".to_owned()),
            is_owner: true,
            accounts: Vec::new(),
            roles: vec!["owner".to_owned()],
            limits: None,
        },
        PersonMappingConfig {
            actor_id: alice_actor(),
            name: Some("Alice".to_owned()),
            is_owner: false,
            accounts: Vec::new(),
            roles: vec!["member".to_owned()],
            limits: None,
        },
    ];
    cfg
}

fn build_production_doors(
    cfg: &GatewayConfig,
    now: Time,
    replay_events: &[EventRecord],
) -> ValveDoorController {
    let owner = owner_actor();
    let mut snap = build_valve_snapshot(cfg.policy_sections(), &owner, now);
    snap.known_actors.insert(soul_actor());
    snap.known_actors.insert(alice_actor());
    let valve_cfg = build_valve_config(cfg.policy_sections());
    let valve = tokio::task::block_in_place(|| Valve::with_default_policies(valve_cfg, snap))
        .expect("production valve");
    let mut controller = ValveDoorController::new(valve);
    if !replay_events.is_empty() {
        controller.replay_from_store_events(replay_events);
    }
    controller
}

#[allow(clippy::too_many_arguments)]
fn seed_expectation(
    store: &mut SegmentedStore,
    id_hint: u64,
    place: &str,
    audience: Audience,
    kind: ExpectKind,
    due_ms: Time,
    expiry_ms: Time,
    condition: &str,
    recurrence: Option<RecurrenceSpec>,
    now: Time,
) -> EventId {
    let exp_id = EventId::new(id_hint);
    let people: Vec<ActorId> = audience
        .members
        .iter()
        .filter(|a| *a != &soul_actor())
        .cloned()
        .collect();
    let rec = EventRecord::new_root(
        EventKind::ExpectationOpened,
        now,
        soul_actor(),
        PlaceId::new(place),
        audience,
        OriginActor::new(ActorId::new("core")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(condition.as_bytes()),
        Vec::new(),
        Some(EventDetail::ExpectationRecordOpened {
            expectation_id: exp_id,
            origin_event_id: exp_id,
            target_event_id: exp_id,
            kind,
            places: vec![PlaceId::new(place)],
            people,
            domain: None,
            condition: condition.to_owned(),
            condition_embeddings: Vec::new(),
            due_ms,
            expiry_ms,
            recurrence,
            promise_meta: None,
            urgency_weight: 0.0,
            action_id: None,
            capability_id: None,
            channel: None,
            lat_min_ms: 0,
            lat_max_ms: 0,
            delta_pred: None,
            sigma_channel: None,
            correlation_id: None,
            declared_sensor: false,
            act_embeddings: Vec::new(),
            expected_reply_embeddings: Vec::new(),
            is_judged_silence: false,
            silence_propensity: None,
            silence_sender: None,
            stakes: 0.0,
            medium: None,
            about_ids: Vec::new(),
            accept_done_receipt: false,
            expected_latency_ms: 0,
        }),
    );
    store.append(rec).expect("append seeded expectation")
}

/// Deterministic provider that routes replies by the prompt's `[RUNTIME]` place and
/// current `clock` step so concurrent wakes for `owner` and `alice` never depend on ordering.
struct RoutingScriptedProvider {
    clock: Arc<VirtualClock>,
    t_reminder: Time,
    t_fail_digest: Time,
    t_deliver_digest: Time,
}

impl RoutingScriptedProvider {
    fn new(
        clock: Arc<VirtualClock>,
        t_reminder: Time,
        t_fail_digest: Time,
        t_deliver_digest: Time,
    ) -> Self {
        Self {
            clock,
            t_reminder,
            t_fail_digest,
            t_deliver_digest,
        }
    }
}

impl ModelProvider for RoutingScriptedProvider {
    fn provider_name(&self) -> &'static str {
        "routing-scripted"
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let mut combined = String::new();
        for m in &request.messages {
            for part in &m.parts {
                if let MessagePart::Text(t) = part {
                    combined.push('\n');
                    combined.push_str(t);
                }
            }
        }
        let is_alice = combined.contains("place=tg:dm:alice");
        let place = if is_alice {
            "tg:dm:alice"
        } else {
            "tg:dm:owner"
        };
        let now = monoharness_gateway::Clock::now(self.clock.as_ref());
        let reply = if now == self.t_fail_digest {
            ScriptedReply::failure(ProviderFailureClass::Server, "simulated 503 at 08:00")
        } else if now == self.t_deliver_digest {
            let text = if is_alice {
                "alice digest"
            } else {
                "owner digest"
            };
            act_reply("chat.speak", place, text)
        } else if now == self.t_reminder {
            act_reply("chat.speak", "tg:dm:owner", "owner reminder")
        } else if is_alice {
            act_reply("chat.speak", "tg:dm:alice", "alice monitor alert")
        } else {
            act_reply("chat.speak", "tg:dm:owner", "owner monitor alert")
        };

        let inner = ScriptedModelProvider::from_replies([reply]);
        inner.invoke(request)
    }
}

async fn wait_for_bodies(
    handle: &monoharness_gateway::GatewayHandle,
    after: Option<monoharness_core::LogSeq>,
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let (_, events) = handle
            .read_events_after_seq(None, after, usize::MAX)
            .await
            .expect("read events");
        let has_owner = events
            .iter()
            .any(|e| e.kind == EventKind::BodyState && format!("{e:?}").contains("body-owner"));
        let has_alice = events
            .iter()
            .any(|e| e.kind == EventKind::BodyState && format!("{e:?}").contains("body-alice"));
        if has_owner && has_alice {
            // Allow the trailing BodyState -> capability registration to finish in Core.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for body-owner and body-alice BodyState events"
        );
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
}

async fn wait_for_idle(handle: &monoharness_gateway::GatewayHandle) {
    let _ = crate::settled_events(handle).await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proactive_digest_end_to_end_through_gateway_holds_restarts_retries_and_isolates_people() {
    // 2026-12-23T16:30:00Z == 2026-12-23 23:30 WIB (inside 22:00..07:00 quiet hours).
    let t_2329 = ms("2026-12-23T16:29:00Z");
    let t_2330 = ms("2026-12-23T16:30:00Z");
    let t_2332 = ms("2026-12-23T16:32:00Z");
    let t_2335 = ms("2026-12-23T16:35:00Z");
    let t_0800 = ms("2026-12-24T01:00:00Z");
    let t_1300 = ms("2026-12-24T06:00:00Z");
    let t_1900 = ms("2026-12-24T12:00:00Z");
    let expiry = ms("2026-12-30T00:00:00Z");

    let tmp = tempfile::tempdir().expect("tempdir");
    let store_dir = tmp.path().to_path_buf();
    let cfg = proactive_gateway_config();
    let secrets = ProviderSecrets::default();

    // Seed two recurring monitors (owner + alice) due at 23:30 WIB, and one daily
    // reminder that the owner asked for at 23:35 WIB.
    {
        let mut store = SegmentedStore::open(StoreConfig::new(store_dir.clone())).expect("store");
        let daily_monitor = Some(RecurrenceSpec {
            schedule: RecurrenceSchedule::IntervalMs(86_400_000),
            catchup: CatchupPolicy::CoalesceOne,
        });
        seed_expectation(
            &mut store,
            1,
            "tg:dm:owner",
            Audience::new([owner_actor(), soul_actor()]),
            ExpectKind::Monitor,
            t_2330,
            expiry,
            "check owner inbox",
            daily_monitor.clone(),
            t_2330,
        );
        seed_expectation(
            &mut store,
            2,
            "tg:dm:alice",
            Audience::new([alice_actor(), soul_actor()]),
            ExpectKind::Monitor,
            t_2330,
            expiry,
            "check alice inbox",
            daily_monitor,
            t_2330,
        );
        seed_expectation(
            &mut store,
            3,
            "tg:dm:owner",
            Audience::new([owner_actor(), soul_actor()]),
            // What the schedule tool stores for "every day at 23:35".
            ExpectKind::Monitor,
            t_2335,
            expiry,
            "owner reminder: take medicine",
            Some(RecurrenceSpec {
                schedule: RecurrenceSchedule::Cron("35 23 * * *".to_owned()),
                catchup: CatchupPolicy::CoalesceOne,
            }),
            t_2330,
        );
    }

    // Boot 1 (23:30 WIB): both monitors fire, model speaks, Valve MUST hold both into digests.
    {
        let existing = SegmentedStore::open(StoreConfig::new(store_dir.clone()))
            .expect("reopen")
            .read_in_order(None, usize::MAX)
            .expect("read");
        let clock = Arc::new(VirtualClock::new(t_2329));
        let provider = Arc::new(RoutingScriptedProvider::new(
            Arc::clone(&clock),
            t_2335,
            t_0800,
            t_1300,
        ));
        let doors = build_production_doors(&cfg, t_2329, &existing);
        let rt = GatewayRuntime::start_segmented(
            cfg.clone(),
            &secrets,
            store_dir.clone(),
            CoreConfig::default(),
            doors,
            runtime_options(&secrets, clock.clone(), Some(provider)),
        )
        .await
        .expect("start boot 1");
        let handle = rt.handle();
        let start_seq = Some(monoharness_core::LogSeq::new(
            handle.last_seq_for_soul(None).await.expect("last_seq"),
        ));
        let (owner_rx, owner_ctrl) = spawn_ndjson_mock_body(
            &handle,
            "body-owner",
            "tg:dm:owner",
            "chat.speak",
            MockBodyBehavior::ImmediateDone,
        );
        let (alice_rx, alice_ctrl) = spawn_ndjson_mock_body(
            &handle,
            "body-alice",
            "tg:dm:alice",
            "chat.speak",
            MockBodyBehavior::ImmediateDone,
        );
        let _ctrls = [
            owner_ctrl.wait_connected().await,
            alice_ctrl.wait_connected().await,
        ];
        wait_for_bodies(&handle, start_seq).await;

        clock.advance_to(t_2330);
        handle
            .submit_and_wait(Input::Tick)
            .await
            .expect("tick 23:30");
        wait_for_idle(&handle).await;

        let held: Vec<_> = handle
            .promises_list()
            .await
            .expect("promises_list")
            .into_iter()
            .filter(|p| p.condition.starts_with("digest:"))
            .collect();
        assert_eq!(
            held.len(),
            2,
            "both monitor alerts must be held at 23:30 WIB, got {held:?}"
        );
        assert!(
            held.iter().all(|h| h.due_ms == t_0800.as_millis()),
            "both held digests must be scheduled for 08:00 WIB, got {held:?}"
        );

        let boot1_events = crate::settled_events(&handle).await;
        rt.shutdown().await;
        let owner_sent = owner_rx.await.unwrap();
        let alice_sent = alice_rx.await.unwrap();
        assert!(
            owner_sent.is_empty(),
            "nothing may be sent to owner during quiet hours, got: {:?}\nevents: {}",
            owner_sent
                .iter()
                .map(|a| String::from_utf8_lossy(a.payload.as_bytes()).into_owned())
                .collect::<Vec<_>>(),
            boot1_events
                .iter()
                .filter(|e| matches!(
                    e.kind,
                    EventKind::DoorVerdict
                        | EventKind::Receipt
                        | EventKind::Verdict
                        | EventKind::Failure
                ))
                .map(|e| format!("#{}:{:?}:{:?}", e.seq.0, e.kind, e.detail))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            alice_sent.is_empty(),
            "nothing may be sent to alice during quiet hours, got: {:?}",
            alice_sent
                .iter()
                .map(|a| String::from_utf8_lossy(a.payload.as_bytes()).into_owned())
                .collect::<Vec<_>>()
        );
    }

    // Boot 2 (restart at 23:32 WIB): held items survive restart; reminder at 23:35 sends now;
    // failed digest model calls at 08:00 keep items held for 13:00; 13:00 delivers exactly one
    // message per (place, audience); 19:00 sends nothing more.
    {
        let existing = SegmentedStore::open(StoreConfig::new(store_dir.clone()))
            .expect("reopen")
            .read_in_order(None, usize::MAX)
            .expect("read");
        let clock = Arc::new(VirtualClock::new(t_2332));
        let provider = Arc::new(RoutingScriptedProvider::new(
            Arc::clone(&clock),
            t_2335,
            t_0800,
            t_1300,
        ));
        let doors = build_production_doors(&cfg, t_2332, &existing);
        let rt = GatewayRuntime::start_segmented(
            cfg.clone(),
            &secrets,
            store_dir.clone(),
            CoreConfig::default(),
            doors,
            runtime_options(&secrets, clock.clone(), Some(provider)),
        )
        .await
        .expect("start boot 2");
        let handle = rt.handle();
        let start_seq = Some(monoharness_core::LogSeq::new(
            handle.last_seq_for_soul(None).await.expect("last_seq"),
        ));
        let (owner_rx, owner_ctrl) = spawn_ndjson_mock_body(
            &handle,
            "body-owner",
            "tg:dm:owner",
            "chat.speak",
            MockBodyBehavior::ImmediateDone,
        );
        let (alice_rx, alice_ctrl) = spawn_ndjson_mock_body(
            &handle,
            "body-alice",
            "tg:dm:alice",
            "chat.speak",
            MockBodyBehavior::ImmediateDone,
        );
        let _ctrls = [
            owner_ctrl.wait_connected().await,
            alice_ctrl.wait_connected().await,
        ];
        wait_for_bodies(&handle, start_seq).await;

        // Held digests survive restart.
        let held_after_restart: Vec<_> = handle
            .promises_list()
            .await
            .expect("promises_list after restart")
            .into_iter()
            .filter(|p| p.condition.starts_with("digest:"))
            .collect();
        assert_eq!(held_after_restart.len(), 2);

        // 23:35 WIB: requested reminder arrives immediately during quiet hours.
        clock.advance_to(t_2335);
        handle
            .submit_and_wait(Input::Tick)
            .await
            .expect("tick 23:35");
        wait_for_idle(&handle).await;

        // 08:00 WIB: model call fails -> held items stay active and move to 13:00 WIB.
        clock.advance_to(t_0800);
        handle
            .submit_and_wait(Input::Tick)
            .await
            .expect("tick 08:00");
        wait_for_idle(&handle).await;

        let held_after_fail: Vec<_> = handle
            .promises_list()
            .await
            .expect("promises_list after 08:00 fail")
            .into_iter()
            .filter(|p| p.condition.starts_with("digest:"))
            .collect();
        assert_eq!(
            held_after_fail.len(),
            2,
            "failed digest at 08:00 must keep items held, got {held_after_fail:?}"
        );
        assert!(
            held_after_fail
                .iter()
                .all(|h| h.due_ms == t_1300.as_millis()),
            "failed digest at 08:00 must defer to 13:00 WIB, got {held_after_fail:?}"
        );

        // 13:00 WIB: model succeeds -> one digest per place/person arrives, then marked Kept.
        clock.advance_to(t_1300);
        handle
            .submit_and_wait(Input::Tick)
            .await
            .expect("tick 13:00");
        wait_for_idle(&handle).await;

        let remaining_digests: Vec<_> = handle
            .promises_list()
            .await
            .expect("promises_list after 13:00")
            .into_iter()
            .filter(|p| p.condition.starts_with("digest:"))
            .collect();
        let all_after_1300 = crate::settled_events(&handle).await;
        assert!(
            remaining_digests.is_empty(),
            "delivered digests must be marked Kept after Done receipt, got {remaining_digests:?}\nevents: {}",
            all_after_1300
                .iter()
                .filter(|e| e.seq.0 >= 50
                    && matches!(
                        e.kind,
                        EventKind::DoorVerdict
                            | EventKind::Receipt
                            | EventKind::Verdict
                            | EventKind::Failure
                            | EventKind::ExpectationChanged
                    ))
                .map(|e| format!(
                    "#{}:{}:{:?}:{:?}",
                    e.seq.0,
                    e.place.as_str(),
                    e.kind,
                    e.detail
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );

        // 19:00 WIB: nothing else fires.
        clock.advance_to(t_1900);
        handle
            .submit_and_wait(Input::Tick)
            .await
            .expect("tick 19:00");
        wait_for_idle(&handle).await;

        rt.shutdown().await;

        let owner_msgs: Vec<String> = owner_rx
            .await
            .unwrap()
            .into_iter()
            .map(|a| String::from_utf8_lossy(a.payload.as_bytes()).into_owned())
            .collect();
        let alice_msgs: Vec<String> = alice_rx
            .await
            .unwrap()
            .into_iter()
            .map(|a| String::from_utf8_lossy(a.payload.as_bytes()).into_owned())
            .collect();

        assert_eq!(
            owner_msgs,
            vec!["owner reminder", "owner digest"],
            "owner must receive the reminder at 23:35 and exactly one digest at 13:00"
        );
        assert_eq!(
            alice_msgs,
            vec!["alice digest"],
            "alice must receive exactly one isolated digest at 13:00"
        );
        assert!(owner_msgs.iter().all(|m| !m.contains("alice")));
        assert!(alice_msgs.iter().all(|m| !m.contains("owner")));
    }
}

#[test]
fn bot_loop_stops_at_limit_and_human_resets() {
    let bot_a = ActorId::new("bot-a");
    let bot_b = ActorId::new("bot-b");
    let cfg = ValveConfig {
        mode: ValveMode::Enforcing,
        quiet_hours_enabled: false,
        proactive_cap_enabled: true,
        proactive_daily_cap: 8,
        ..ValveConfig::default()
    };
    let mut snap = ValveSnapshot {
        owner_actor_id: Some(owner_actor()),
        assistant_timezone: "UTC".to_owned(),
        ..ValveSnapshot::default()
    };
    snap.known_actors.insert(owner_actor());
    snap.known_actors.insert(soul_actor());
    snap.known_actors.insert(bot_a.clone());
    snap.known_actors.insert(bot_b.clone());
    snap.register_capability(chat_speak_desc());
    let valve = Valve::with_default_policies(cfg, snap).expect("production valve");
    let mut doors = ValveDoorController::new(valve);

    let room = PlaceId::new("room:bots");
    let now = ms("2026-12-23T12:00:00Z");

    let make_bot_msg = |actor: &ActorId| {
        Percept::minimal(
            actor.clone(),
            room.clone(),
            Audience::new([owner_actor(), bot_a.clone(), bot_b.clone(), soul_actor()]),
            now,
            OpaquePayload::from_bytes(b"ping"),
        )
    };
    let automated: BTreeSet<ActorId> = [bot_a.clone(), bot_b.clone()].into_iter().collect();

    // Below limit -> allowed.
    let mut below = BTreeMap::new();
    below.insert(room.clone(), 1);
    doors.sync_runtime_state(
        monoharness_core::LogSeq::new(1),
        now,
        0,
        &[chat_speak_desc()],
    );
    doors.sync_peer_loop_state(ActorId::new("soul"), automated.clone(), below);
    assert!(matches!(
        doors.inbound(&mut make_bot_msg(&bot_a)),
        DoorDecision::Allow
    ));

    // At limit -> refused with peer_loop_brake.
    let limit = monoharness_valve::DEFAULT_MAX_CONSECUTIVE_AUTOMATED_TURNS;
    let mut at_limit = BTreeMap::new();
    at_limit.insert(room.clone(), limit);
    doors.sync_peer_loop_state(ActorId::new("soul"), automated.clone(), at_limit);
    let refused = doors.inbound(&mut make_bot_msg(&bot_b));
    assert!(
        matches!(refused, DoorDecision::Refuse { ref reason, .. } if reason == "peer_loop_brake"),
        "expected peer_loop_brake refusal at limit, got {refused:?}"
    );

    // Human speaks -> Core resets count to 0 -> next automated message allowed again.
    let mut reset = BTreeMap::new();
    reset.insert(room.clone(), 0);
    doors.sync_peer_loop_state(ActorId::new("soul"), automated, reset);
    assert!(matches!(
        doors.inbound(&mut make_bot_msg(&bot_a)),
        DoorDecision::Allow
    ));
}
