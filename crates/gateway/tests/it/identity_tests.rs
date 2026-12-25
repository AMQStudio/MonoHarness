use crate::fixtures::{mock_config, runtime_options};
use std::collections::BTreeMap;

use monoharness_gateway::{
    ConfigError, GatewayConfig, GatewayOptions, GatewayRuntime, GatewaySeams,
    HEURISTIC_MERGE_ENABLED, HEURISTIC_MERGE_THRESHOLD_MU, IdentityError, IdentityResolver,
    OWNER_ESCALATION_GUARD, PersonAccountConfig, PersonMappingConfig, VirtualClock,
    canonical_kappa, derive_per_actor_id, parse_config_str,
};
use monoharness_protocol::{
    ActorId, Audience, BodyDiscoverParams, BodyDiscoverResult, BodyId, CURRENT_PROTOCOL_VERSION,
    OpaquePayload, Percept, PerceptEmitParams, PlaceId, Time, Waist2Headers, Waist2Method,
    Waist2Request, Waist2Response,
};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider};
use proptest::prelude::*;
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};

proptest! {
    #[test]
    fn proptest_kappa_and_per_actor_prevent_delimiter_and_unicode_collisions(
        b1 in "[:a-zA-Z0-9._\\-\\u{00e9}\\u{1f600}]{0,24}",
        a1 in "[:a-zA-Z0-9._\\-\\u{00e9}\\u{1f600}]{0,24}",
        b2 in "[:a-zA-Z0-9._\\-\\u{00e9}\\u{1f600}]{0,24}",
        a2 in "[:a-zA-Z0-9._\\-\\u{00e9}\\u{1f600}]{0,24}",
    ) {
        let k1 = canonical_kappa(&b1, &a1);
        let k2 = canonical_kappa(&b2, &a2);
        let id1 = derive_per_actor_id(&BodyId::new(&b1), &a1);
        let id2 = derive_per_actor_id(&BodyId::new(&b2), &a2);

        // Deterministic across repeated invocations.
        prop_assert_eq!(id1.clone(), derive_per_actor_id(&BodyId::new(&b1), &a1));
        prop_assert!(id1.as_str().starts_with("per_"));
        prop_assert_eq!(id1.as_str().len(), 4 + 32);

        if (b1, a1) != (b2, a2) {
            prop_assert_ne!(k1, k2);
            prop_assert_ne!(id1, id2);
        } else {
            prop_assert_eq!(k1, k2);
            prop_assert_eq!(id1, id2);
        }
    }
}

#[test]
fn colon_dot_empty_adversarial_pairs_never_collide() {
    let pairs = [
        ("matrix", "@alice:matrix.org"),
        ("matrix:@alice", "matrix.org"),
        ("matrix:", "alice:matrix.org"),
        ("", "matrix:@alice:matrix.org"),
        ("did:web", "example.com:user:1"),
        ("did:web:example.com", "user:1"),
        ("a.b", "c"),
        ("a", "b.c"),
        ("", ""),
    ];
    let ids: Vec<ActorId> = pairs
        .iter()
        .map(|(b, a)| derive_per_actor_id(&BodyId::new(*b), a))
        .collect();
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            assert_ne!(
                ids[i], ids[j],
                "collision between {:?} and {:?}",
                pairs[i], pairs[j]
            );
        }
    }
}

#[test]
fn config_person_precedence_and_invariant_locks() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("monoharness.toml");
    let sec_path = tmp.path().join("secrets.toml");

    // Heuristic merge = true MUST be rejected.
    let bad_heur = "version = 1\n[identity]\nheuristic_merge_enabled = true\n";
    let err =
        parse_config_str(bad_heur, &cfg_path, &sec_path).expect_err("must reject heuristic merge");
    assert!(matches!(err, ConfigError::InvalidValue { .. }));

    // owner_escalation_guard = false MUST be rejected.
    let bad_guard = "version = 1\n[identity]\nowner_escalation_guard = false\n";
    let err2 =
        parse_config_str(bad_guard, &cfg_path, &sec_path).expect_err("must reject disabling guard");
    assert!(matches!(err2, ConfigError::InvalidValue { .. }));

    // Valid [[person]] config overrides κ(b, a) derivation.
    let ok_toml = r#"
version = 1

[identity]
heuristic_merge_enabled = false
link_challenge_ttl_s = 600
retroactive_merge = false
owner_escalation_guard = true

[[person]]
actor_id = "per_owner"
owner = true
accounts = [
  { body_id = "body-cli", account_id = "local" },
  { body_id = "body-matrix", account_id = "@owner:matrix.org" },
]
"#;
    let parsed = parse_config_str(ok_toml, &cfg_path, &sec_path).expect("valid config");
    assert!(!parsed.identity.heuristic_merge_enabled);
    assert!(parsed.identity.owner_escalation_guard);
    assert!(!parsed.identity.retroactive_merge);
    assert_eq!(parsed.identity.link_challenge_ttl_s, 600);

    let resolver = IdentityResolver::new(parsed.identity.clone(), &parsed.persons, None)
        .expect("init resolver");
    const { assert!(!HEURISTIC_MERGE_ENABLED) };
    assert!(HEURISTIC_MERGE_THRESHOLD_MU.is_infinite());
    const { assert!(OWNER_ESCALATION_GUARD) };
    assert!(!resolver.heuristic_merge_enabled());

    assert_eq!(
        resolver.resolve(&BodyId::new("body-cli"), "local"),
        ActorId::new("per_owner")
    );
    assert_eq!(
        resolver.resolve(&BodyId::new("body-matrix"), "@owner:matrix.org"),
        ActorId::new("per_owner")
    );
}

#[test]
fn bilateral_challenge_ttl_attempts_no_raw_secrets_retroactive_isolation_and_replay() {
    let tmp = TempDir::new().unwrap();
    let log_path = tmp.path().join("identity_events.jsonl");

    let cfg = GatewayConfig::default();
    let resolver =
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, Some(log_path.clone()))
            .expect("resolver");

    let body_a = BodyId::new("body-matrix");
    let acct_a = "@alice:matrix.org";
    let body_b = BodyId::new("body-whatsapp");
    let acct_b = "15551234567@s.whatsapp.net";

    let p1 = resolver.resolve(&body_a, acct_a);
    let p2_before = resolver.resolve(&body_b, acct_b);
    assert_ne!(p1, p2_before);

    // 1. Expired challenge (> 600 s) MUST fail.
    let t0 = Time::from_millis(1_000_000);
    let ch_exp = resolver
        .initiate_bilateral_challenge(&body_a, acct_a, &body_b, acct_b, t0)
        .expect("initiate");
    let exp_err = resolver
        .verify_bilateral_challenge(
            &ch_exp.challenge_id,
            &ch_exp.nonce_1,
            &ch_exp.nonce_2,
            false,
            Time::from_millis(t0.as_millis() + 600_001),
        )
        .expect_err("expired challenge must fail");
    assert!(matches!(exp_err, IdentityError::ChallengeExpired { .. }));

    // 2. Unilateral / wrong nonce fails and enforces link_max_attempts = 3.
    let ch2 = resolver
        .initiate_bilateral_challenge(&body_a, acct_a, &body_b, acct_b, t0)
        .expect("initiate 2");
    for _ in 0..3 {
        let err = resolver
            .verify_bilateral_challenge(
                &ch2.challenge_id,
                &ch2.nonce_1,
                "wrong-second-nonce",
                false,
                Time::from_millis(t0.as_millis() + 10_000),
            )
            .expect_err("wrong nonce2 must fail");
        assert!(matches!(err, IdentityError::NonceMismatch { .. }));
    }
    let locked_err = resolver
        .verify_bilateral_challenge(
            &ch2.challenge_id,
            &ch2.nonce_1,
            &ch2.nonce_2,
            false,
            Time::from_millis(t0.as_millis() + 11_000),
        )
        .expect_err("4th attempt must be blocked");
    assert!(matches!(
        locked_err,
        IdentityError::MaxAttemptsExceeded { .. }
    ));

    // 3. Valid dual-nonce challenge within 600 s links prospectively.
    let link_time = Time::from_millis(t0.as_millis() + 600_000); // exact boundary <= expires_at_ms
    let ch3 = resolver
        .initiate_bilateral_challenge(&body_a, acct_a, &body_b, acct_b, t0)
        .expect("initiate 3");
    let linked_to = resolver
        .verify_bilateral_challenge(
            &ch3.challenge_id,
            &ch3.nonce_1,
            &ch3.nonce_2,
            false,
            link_time,
        )
        .expect("valid bilateral challenge succeeds");
    assert_eq!(linked_to, p1);
    assert_eq!(resolver.resolve(&body_b, acct_b), p1);

    // 4. Raw secret nonces MUST NEVER appear in the append-only log file.
    let raw_log = std::fs::read_to_string(&log_path).expect("read log");
    for secret in [
        &ch_exp.nonce_1,
        &ch_exp.nonce_2,
        &ch2.nonce_1,
        &ch2.nonce_2,
        &ch3.nonce_1,
        &ch3.nonce_2,
    ] {
        assert!(
            !raw_log.contains(secret),
            "raw challenge nonce leaked into identity log!"
        );
    }

    // 5. The link keeps earlier history apart; an account that was never linked has no start.
    assert_eq!(
        resolver.linked_without_history_since(&body_b, acct_b),
        Some(link_time)
    );
    assert_eq!(resolver.linked_without_history_since(&body_a, acct_a), None);

    // 6. Restart & replay determinism from raw (body_id, account_id) stream + log file.
    let raw_stream = [
        (body_a.clone(), acct_a),
        (body_b.clone(), acct_b),
        (BodyId::new("body-discord"), "bob#1234"),
    ];
    let resolved_before: Vec<_> = raw_stream
        .iter()
        .map(|(b, a)| resolver.resolve(b, a))
        .collect();

    // Restart from disk log:
    let restarted =
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, Some(log_path.clone()))
            .expect("reload from disk");
    let resolved_after_restart: Vec<_> = raw_stream
        .iter()
        .map(|(b, a)| restarted.resolve(b, a))
        .collect();
    assert_eq!(resolved_before, resolved_after_restart);

    // Pure replay from event list:
    let replayed = IdentityResolver::replay_from_events(
        cfg.identity.clone(),
        &cfg.persons,
        &resolver.events(),
    )
    .expect("replay");
    let resolved_replayed: Vec<_> = raw_stream
        .iter()
        .map(|(b, a)| replayed.resolve(b, a))
        .collect();
    assert_eq!(resolved_before, resolved_replayed);

    // 7. Unlink reverts (body_b, acct_b) back to its canonical κ(b, a) actor ID.
    resolver
        .unlink_actor(
            &body_b,
            acct_b,
            "user_revoked",
            Time::from_millis(2_000_000),
        )
        .expect("unlink");
    assert_eq!(resolver.resolve(&body_b, acct_b), p2_before);
}

#[test]
fn owner_escalation_guard_refuses_unconfirmed_link_and_never_elevates_linked_accounts() {
    let mut cfg = GatewayConfig::default();
    cfg.persons.push(PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: None,
        is_owner: true,
        accounts: vec![PersonAccountConfig {
            body_id: BodyId::new("body-cli"),
            account_id: "local-owner".to_owned(),
        }],
        roles: Vec::new(),
        limits: None,
    });

    let resolver =
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("resolver");
    let cli_body = BodyId::new("body-cli");
    let ext_body = BodyId::new("body-chat");
    let ext_acct = "untrusted-user";

    let t0 = Time::from_millis(5_000_000);
    let ch = resolver
        .initiate_bilateral_challenge(&cli_body, "local-owner", &ext_body, ext_acct, t0)
        .expect("initiate");

    // Even with both nonces valid, linking into an owner ActorId without explicit owner
    // confirmation MUST be refused (`owner_escalation_guard = true`).
    let denied = resolver
        .verify_bilateral_challenge(&ch.challenge_id, &ch.nonce_1, &ch.nonce_2, false, t0)
        .expect_err("unconfirmed owner link must be refused");
    assert!(matches!(
        denied,
        IdentityError::OwnerEscalationDenied { .. }
    ));
    assert_ne!(
        resolver.resolve(&ext_body, ext_acct),
        ActorId::new("per_owner")
    );

    // Even if explicitly owner-confirmed for routing, the external Tier-2 account STILL
    // links cleanly while only configured owner accounts retain owner identity.
    let ch2 = resolver
        .initiate_bilateral_challenge(&cli_body, "local-owner", &ext_body, ext_acct, t0)
        .expect("initiate 2");
    let linked = resolver
        .verify_bilateral_challenge(&ch2.challenge_id, &ch2.nonce_1, &ch2.nonce_2, true, t0)
        .expect("owner-confirmed link");
    assert_eq!(linked, ActorId::new("per_owner"));
}

#[tokio::test]
async fn gateway_waist2_percept_emit_resolves_canonical_kappa_actors() {
    let clock = std::sync::Arc::new(VirtualClock::new(Time::from_millis(1_000_000)));
    let secrets = ProviderSecrets::default();
    let mut cfg = GatewayConfig::default();

    cfg.persons.push(PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: None,
        is_owner: true,
        accounts: vec![PersonAccountConfig {
            body_id: BodyId::new("body-matrix"),
            account_id: "@owner:matrix.org".to_owned(),
        }],
        roles: Vec::new(),
        limits: None,
    });

    let resolver = std::sync::Arc::new(
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("resolver"),
    );
    let seams = GatewaySeams {
        identity: Some(resolver.clone()),
        ..Default::default()
    };

    let rt = GatewayRuntime::start(
        cfg,
        &secrets,
        || Ok(monoharness_core::MemStore::new()),
        monoharness_core::CoreConfig::default(),
        monoharness_core::NoopDoors,
        GatewayOptions {
            seams,
            ..runtime_options(
                &secrets,
                clock.clone(),
                Some(std::sync::Arc::new(ScriptedModelProvider::new())),
            )
        },
    )
    .await
    .expect("start gateway");

    let handle = rt.handle();
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let body_task = tokio::spawn(async move {
        let mut reader = TokioBufReader::new(body_read);
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                biased;
                maybe_out = cmd_rx.recv() => {
                    if let Some(s) = maybe_out {
                        let _ = body_write.write_all(s.as_bytes()).await;
                        let _ = body_write.write_all(b"\n").await;
                        let _ = body_write.flush().await;
                    }
                }
                res = reader.read_line(&mut line) => {
                    let Ok(n) = res else { break; };
                    if n == 0 { break; }
                    let trimmed = line.trim();
                    if trimmed.is_empty() { continue; }
                    let val: Value = serde_json::from_str(trimmed).unwrap();
                    if val.get("method").is_none() { continue; }
                    let req: Waist2Request<Value> = serde_json::from_value(val).unwrap();
                    match req.method {
                        Waist2Method::BodyDiscover => {
                            let _p: BodyDiscoverParams = serde_json::from_value(req.params).unwrap();
                            let res = BodyDiscoverResult {
                                body_id: BodyId::new("body-matrix"),
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                capabilities: vec![],
                                places: vec![PlaceId::new("room:mx")],
                            };
                            let resp = serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                            let _ = body_write.write_all(resp.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                        }
                        Waist2Method::BodyShutdown => {
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                monoharness_protocol::BodyShutdownResult { accepted: true },
                            )).unwrap();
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
    });

    handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new("body-matrix")))
        .await
        .expect("connect");

    // Emit percept from @alice:matrix.org (hashed) and @owner:matrix.org ([[person]] mapped).
    for (rpc_id, acct) in [(1, "@alice:matrix.org"), (2, "@owner:matrix.org")] {
        let p = Percept::minimal(
            ActorId::new(acct),
            PlaceId::new("room:mx"),
            Audience::new([ActorId::new(acct), ActorId::new("soul")]),
            Time::from_millis(1_000_000 + rpc_id as u64),
            OpaquePayload::from_bytes(b"hello"),
        );
        let req = Waist2Request::new(
            Some(monoharness_protocol::RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("p-{rpc_id}")), p),
        );
        cmd_tx.send(serde_json::to_string(&req).unwrap()).unwrap();
    }

    for _ in 0..100 {
        let evs = handle.read_events().await.unwrap();
        let percepts: Vec<_> = evs
            .iter()
            .filter(|e| e.kind == monoharness_core::EventKind::Percept)
            .collect();
        if percepts.len() == 2 {
            // An unregistered sender is a guest and keeps its own account id.
            let expected_alice = ActorId::new("@alice:matrix.org");
            assert_eq!(percepts[0].actor, expected_alice);
            assert!(percepts[0].audience.contains(&expected_alice));
            assert_eq!(percepts[1].actor, ActorId::new("per_owner"));
            assert!(percepts[1].audience.contains(&ActorId::new("per_owner")));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    // Silence unused import warning if BTreeMap wasn't needed directly here.
    let _ = BTreeMap::<String, String>::new();

    rt.shutdown().await;
    let _ = body_task.await;
}

#[tokio::test]
async fn linked_person_memory_crosses_whatsapp_to_telegram_and_stays_hidden_from_guests() {
    use monoharness_protocol::Taint;
    use monoharness_reason::{
        ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ScriptedReply, TokenUsage,
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct CapturingProvider {
        prompts: Arc<Mutex<Vec<String>>>,
    }

    impl ModelProvider for CapturingProvider {
        fn provider_name(&self) -> &str {
            "capturing-cross-adapter"
        }

        fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            let combined = format!("{:?}", request.messages);
            self.prompts.lock().expect("prompts lock").push(combined);
            let raw = json!({
                "protocol_version": { "major": 1, "minor": 0 },
                "acts": [{
                    "act": "think",
                    "thought": "noted",
                    "motivation": 4,
                    "confidence_0_20": 18,
                    "used_ids": [],
                    "importance": 0.5,
                    "basis": "observed",
                    "value": null,
                    "cost": null,
                    "domain": null
                }]
            })
            .to_string();
            let inner = ScriptedModelProvider::from_replies([ScriptedReply::RawText {
                text: raw,
                usage: TokenUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cached_tokens: None,
                    reasoning_tokens: None,
                    total_tokens: 15,
                },
                latency_ms: 1,
            }]);
            inner.invoke(request)
        }
    }

    async fn spawn_mock_chat_body(
        handle: &monoharness_gateway::GatewayHandle,
        body_id: &str,
        place: &str,
    ) -> (
        tokio::sync::mpsc::UnboundedSender<String>,
        tokio::task::JoinHandle<()>,
    ) {
        let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
        let (gw_read, gw_write) = tokio::io::split(gw_stream);
        let (body_read, mut body_write) = tokio::io::split(body_stream);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let bid = body_id.to_owned();
        let pl = place.to_owned();
        let task = tokio::spawn(async move {
            let mut reader = TokioBufReader::new(body_read);
            let mut line = String::new();
            loop {
                line.clear();
                tokio::select! {
                    biased;
                    maybe_out = cmd_rx.recv() => {
                        if let Some(s) = maybe_out {
                            let _ = body_write.write_all(s.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                        }
                    }
                    res = reader.read_line(&mut line) => {
                        let Ok(n) = res else { break; };
                        if n == 0 { break; }
                        let trimmed = line.trim();
                        if trimmed.is_empty() { continue; }
                        let val: Value = serde_json::from_str(trimmed).unwrap();
                        if val.get("method").is_none() { continue; }
                        let req: Waist2Request<Value> = serde_json::from_value(val).unwrap();
                        match req.method {
                            Waist2Method::BodyDiscover => {
                                let _p: BodyDiscoverParams = serde_json::from_value(req.params).unwrap();
                                let res = BodyDiscoverResult {
                                    body_id: BodyId::new(&bid),
                                    protocol_version: CURRENT_PROTOCOL_VERSION,
                                    capabilities: vec![],
                                    places: vec![PlaceId::new(&pl)],
                                };
                                let resp = serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                                let _ = body_write.write_all(resp.as_bytes()).await;
                                let _ = body_write.write_all(b"\n").await;
                                let _ = body_write.flush().await;
                            }
                            Waist2Method::BodyShutdown => {
                                let resp = serde_json::to_string(&Waist2Response::ok(
                                    req.id,
                                    monoharness_protocol::BodyShutdownResult { accepted: true },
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
        });
        handle
            .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new(body_id)))
            .await
            .expect("connect mock body");
        (cmd_tx, task)
    }

    let mut cfg = GatewayConfig::default();

    cfg.runtime.burst_debounce_ms = 0;
    cfg.persons = vec![PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: None,
        is_owner: true,
        roles: vec!["owner".to_owned()],
        limits: None,
        accounts: vec![
            PersonAccountConfig {
                body_id: BodyId::new("body-whatsapp"),
                account_id: "wa:user:6285111242960@s.whatsapp.net".to_owned(),
            },
            PersonAccountConfig {
                body_id: BodyId::new("body-telegram"),
                account_id: "tg:user:42".to_owned(),
            },
        ],
    }];

    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let provider = Arc::new(CapturingProvider {
        prompts: Arc::clone(&prompts),
    });
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(2_000_000)));
    let resolver = Arc::new(
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("resolver"),
    );
    let seams = GatewaySeams {
        identity: Some(resolver),
        ..Default::default()
    };

    let rt = GatewayRuntime::start(
        cfg,
        &secrets,
        || Ok(monoharness_core::MemStore::new()),
        monoharness_core::CoreConfig::default(),
        monoharness_core::NoopDoors,
        GatewayOptions {
            seams,
            ..runtime_options(&secrets, clock.clone(), Some(provider))
        },
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();

    let (wa_tx, wa_task) = spawn_mock_chat_body(
        &handle,
        "body-whatsapp",
        "wa:dm:6285111242960@s.whatsapp.net",
    )
    .await;
    let (tg_tx, tg_task) = spawn_mock_chat_body(&handle, "body-telegram", "tg:dm:42").await;

    // 1. Owner states their name on WhatsApp DM (audience = {sender, soul}, no bot JID).
    let mut wa_p = Percept::minimal(
        ActorId::new("wa:user:6285111242960@s.whatsapp.net"),
        PlaceId::new("wa:dm:6285111242960@s.whatsapp.net"),
        Audience::new([
            ActorId::new("wa:user:6285111242960@s.whatsapp.net"),
            ActorId::new("soul"),
        ]),
        Time::from_millis(2_000_010),
        OpaquePayload::from_bytes(b"namaku Muqsith dan warna favoritku biru"),
    );
    wa_p.taint = Taint::Trusted;
    wa_p.addressees = vec![ActorId::new("soul")];
    let wa_req = Waist2Request::new(
        Some(monoharness_protocol::RpcId::Int(1)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("wa-name-1"), wa_p),
    );
    wa_tx.send(serde_json::to_string(&wa_req).unwrap()).unwrap();

    for _ in 0..100 {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        prompts.lock().unwrap().len(),
        1,
        "WhatsApp turn should wake model"
    );

    // 2. Same linked owner asks on Telegram DM (audience = {sender, soul}, no tg:bot:*).
    let mut tg_p = Percept::minimal(
        ActorId::new("tg:user:42"),
        PlaceId::new("tg:dm:42"),
        Audience::new([ActorId::new("tg:user:42"), ActorId::new("soul")]),
        Time::from_millis(2_000_500),
        OpaquePayload::from_bytes(b"namaku siapa dan warna favoritku apa?"),
    );
    tg_p.taint = Taint::Trusted;
    tg_p.addressees = vec![ActorId::new("soul")];
    let tg_req = Waist2Request::new(
        Some(monoharness_protocol::RpcId::Int(2)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("tg-ask-1"), tg_p),
    );
    tg_tx.send(serde_json::to_string(&tg_req).unwrap()).unwrap();

    for _ in 0..100 {
        if prompts.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        prompts.lock().unwrap().len(),
        2,
        "Telegram turn should wake model"
    );
    let tg_owner_prompt = prompts.lock().unwrap()[1].clone();
    assert!(
        tg_owner_prompt.contains("Muqsith"),
        "Telegram turn for linked owner must recall WhatsApp memory across adapters; prompt:\n{tg_owner_prompt}"
    );

    // 3. Unregistered guest asks on Telegram DM — owner memory must NOT leak (Delta_NI = 0).
    let mut guest_p = Percept::minimal(
        ActorId::new("tg:user:999"),
        PlaceId::new("tg:dm:999"),
        Audience::new([ActorId::new("tg:user:999"), ActorId::new("soul")]),
        Time::from_millis(2_001_000),
        OpaquePayload::from_bytes(b"namaku siapa dan warna favoritku apa?"),
    );
    guest_p.taint = Taint::Trusted;
    guest_p.addressees = vec![ActorId::new("soul")];
    let guest_req = Waist2Request::new(
        Some(monoharness_protocol::RpcId::Int(3)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("tg-guest-1"), guest_p),
    );
    tg_tx
        .send(serde_json::to_string(&guest_req).unwrap())
        .unwrap();

    for _ in 0..100 {
        if prompts.lock().unwrap().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        prompts.lock().unwrap().len(),
        3,
        "Guest turn should wake model"
    );
    let guest_prompt = prompts.lock().unwrap()[2].clone();
    assert!(
        !guest_prompt.contains("Muqsith"),
        "Guest turn must never see owner's private cross-adapter memory; prompt:\n{guest_prompt}"
    );

    wa_task.abort();
    tg_task.abort();
    rt.shutdown().await;
}

#[tokio::test]
async fn gateway_render_extras_provenance_isolation_and_zero_llm_status_context_commands() {
    use monoharness_protocol::{
        ActionExecuteParams, ActionExecuteResult, CapabilityDescriptor, CapabilityFlags,
        CapabilityId, CapabilitySchemaHash, OriginActor, Taint,
    };
    use monoharness_reason::{
        ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest, ScriptedReply, TokenUsage,
    };
    use monoharness_valve::{RbacConfig, RoleDefinition, RoleTier};
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct CapturingProvider {
        prompts: Arc<Mutex<Vec<String>>>,
    }
    impl ModelProvider for CapturingProvider {
        fn provider_name(&self) -> &str {
            "capturing-awareness"
        }
        fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            let joined = format!("{:?}", request.messages);
            self.prompts.lock().unwrap().push(joined);
            let raw = json!({
                "protocol_version": { "major": 1, "minor": 0 },
                "acts": [{
                    "act": "think",
                    "thought": "noted",
                    "motivation": 4,
                    "confidence_0_20": 18,
                    "used_ids": [],
                    "importance": 0.5,
                    "basis": "observed",
                    "value": null,
                    "cost": null,
                    "domain": null
                }]
            })
            .to_string();
            let inner = ScriptedModelProvider::from_replies([ScriptedReply::RawText {
                text: raw,
                usage: TokenUsage {
                    input_tokens: 100,
                    output_tokens: 20,
                    cached_tokens: None,
                    reasoning_tokens: None,
                    total_tokens: 120,
                },
                latency_ms: 1,
            }]);
            inner.invoke(request)
        }
    }

    async fn spawn_custom_body(
        handle: &monoharness_gateway::GatewayHandle,
        body_id: &str,
        display_name: &str,
        place: &str,
    ) -> (
        tokio::sync::mpsc::UnboundedSender<String>,
        Arc<Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
        let (gw_read, gw_write) = tokio::io::split(gw_stream);
        let (body_read, mut body_write) = tokio::io::split(body_stream);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let replies = Arc::new(Mutex::new(Vec::<String>::new()));
        let replies_clone = Arc::clone(&replies);
        let bid = body_id.to_owned();
        let dname = display_name.to_owned();
        let pl = place.to_owned();
        let task = tokio::spawn(async move {
            let mut reader = TokioBufReader::new(body_read);
            let mut line = String::new();
            loop {
                line.clear();
                tokio::select! {
                    biased;
                    maybe_out = cmd_rx.recv() => {
                        if let Some(s) = maybe_out {
                            let _ = body_write.write_all(s.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                        }
                    }
                    res = reader.read_line(&mut line) => {
                        let Ok(n) = res else { break; };
                        if n == 0 { break; }
                        let trimmed = line.trim();
                        if trimmed.is_empty() { continue; }
                        let val: Value = serde_json::from_str(trimmed).unwrap();
                        if val.get("method").is_none() { continue; }
                        let req: Waist2Request<Value> = serde_json::from_value(val).unwrap();
                        match req.method {
                            Waist2Method::BodyDiscover => {
                                let _p: BodyDiscoverParams = serde_json::from_value(req.params).unwrap();
                                let cap = CapabilityDescriptor {
                                    id: CapabilityId::new("chat.speak"),
                                    description: "Send message".to_owned(),
                                    capability_schema_hash: CapabilitySchemaHash::new("h-chat"),
                                    places: vec![PlaceId::new(&pl)],
                                    flags: CapabilityFlags {
                                        communicative: true,
                                        ..CapabilityFlags::default()
                                    },
                                    typical_latency_ms: 50,
                                    sensed_effect: None,
                                    parameters: None,
                                };
                                let result_val = serde_json::json!({
                                    "body_id": bid,
                                    "protocol_version": CURRENT_PROTOCOL_VERSION,
                                    "capabilities": [cap],
                                    "places": [pl],
                                    "_meta": {
                                        "display_name": dname
                                    }
                                });
                                let resp = serde_json::to_string(&Waist2Response::ok(req.id, result_val)).unwrap();
                                let _ = body_write.write_all(resp.as_bytes()).await;
                                let _ = body_write.write_all(b"\n").await;
                                let _ = body_write.flush().await;
                            }
                            Waist2Method::ActionExecute => {
                                let p: ActionExecuteParams = serde_json::from_value(req.params).unwrap();
                                let text = String::from_utf8_lossy(p.payload.as_bytes()).into_owned();
                                replies_clone.lock().unwrap().push(text);
                                let resp = serde_json::to_string(&Waist2Response::ok(
                                    req.id,
                                    ActionExecuteResult {
                                        accepted: true,
                                        receipt: None,
                                    },
                                ))
                                .unwrap();
                                let _ = body_write.write_all(resp.as_bytes()).await;
                                let _ = body_write.write_all(b"\n").await;
                                let _ = body_write.flush().await;
                            }
                            Waist2Method::BodyShutdown => {
                                let resp = serde_json::to_string(&Waist2Response::ok(
                                    req.id,
                                    monoharness_protocol::BodyShutdownResult { accepted: true },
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
        });
        handle
            .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new(body_id)))
            .await
            .expect("connect custom body");
        (cmd_tx, replies, task)
    }

    let tmp = TempDir::new().expect("temp dir");
    let mut cfg = GatewayConfig {
        data_dir: Some(tmp.path().to_path_buf()),
        ..mock_config("gpt-4o-mini")
    };
    cfg.soul.name = "Mono".to_owned();
    cfg.soul.language = "id".to_owned();
    cfg.soul.timezone = "Asia/Jakarta".to_owned();

    cfg.runtime.burst_debounce_ms = 0;
    cfg.persons = vec![PersonMappingConfig {
        actor_id: ActorId::new("per_owner"),
        name: Some("Muqsith".to_owned()),
        is_owner: true,
        roles: vec!["owner".to_owned()],
        limits: None,
        accounts: vec![
            PersonAccountConfig {
                body_id: BodyId::new("body-matrix"),
                account_id: "@owner:matrix.org".to_owned(),
            },
            PersonAccountConfig {
                body_id: BodyId::new("body-chat"),
                account_id: "chat:user:42".to_owned(),
            },
        ],
    }];
    let mut rbac = RbacConfig::default();
    rbac.roles.insert(
        "owner".to_owned(),
        RoleDefinition {
            name: "owner".to_owned(),
            base: RoleTier::Admin,
            allow: vec!["*".to_owned()],
            deny: Vec::new(),
            approval: None,
            label: Some("System Owner".to_owned()),
            context: Some("Primary operator".to_owned()),
        },
    );
    rbac.actor_roles
        .insert(ActorId::new("per_owner"), vec!["owner".to_owned()]);
    cfg.rbac = Some(rbac);

    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let provider = Arc::new(CapturingProvider {
        prompts: Arc::clone(&prompts),
    });
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(1_796_442_137_000)));
    let resolver = Arc::new(
        IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("resolver"),
    );
    let seams = GatewaySeams {
        identity: Some(resolver),
        ..Default::default()
    };

    let rt = GatewayRuntime::start(
        cfg,
        &secrets,
        || Ok(monoharness_core::MemStore::new()),
        monoharness_core::CoreConfig::default(),
        monoharness_core::NoopDoors,
        GatewayOptions {
            seams,
            ..runtime_options(&secrets, clock.clone(), Some(provider))
        },
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();

    let (mx_tx, _mx_replies, mx_task) =
        spawn_custom_body(&handle, "body-matrix", "Matrix", "mx:dm:1").await;
    let (ch_tx, ch_replies, ch_task) =
        spawn_custom_body(&handle, "body-chat", "Chat", "ch:dm:2").await;

    // 1. Owner records a fact on custom adapter body-matrix (mx:dm:1).
    let mut mx_p = Percept::minimal(
        ActorId::new("@owner:matrix.org"),
        PlaceId::new("mx:dm:1"),
        Audience::new([ActorId::new("@owner:matrix.org"), ActorId::new("soul")]),
        Time::from_millis(1_796_442_137_010),
        OpaquePayload::from_bytes(b"minuman favoritku kopi tubruk gula aren"),
    );
    mx_p.taint = Taint::Trusted;
    mx_p.addressees = vec![ActorId::new("soul")];
    let mx_req = Waist2Request::new(
        Some(monoharness_protocol::RpcId::Int(10)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("mx-fact-1"), mx_p),
    );
    mx_tx.send(serde_json::to_string(&mx_req).unwrap()).unwrap();
    for _ in 0..100 {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(prompts.lock().unwrap().len(), 1);

    for (id, title, state) in [("a", "Add a person", "applied"), ("b", "Prices", "open")] {
        let card = serde_json::json!({
            "proposal_id": id, "place": "ch:dm:2", "soul_id": "soul", "title": title,
            "risk": "normal", "rows": [], "state": state, "at_ms": 1_796_442_137_000_u64,
        });
        let channels = handle.channels();
        let mut channels = channels.lock().unwrap();
        let card = serde_json::from_value(card).expect("card");
        channels.put_proposal(card).expect("keep the card");
        channels.set_proposal_state(id, state).expect("press");
    }

    // 2. Owner asks on body-chat (ch:dm:2): recalled segment MUST carry place=mx:dm:1 [Matrix],
    //    actor name Muqsith, role context, Asia/Jakarta local time.
    let mut ch_p = Percept::minimal(
        ActorId::new("chat:user:42"),
        PlaceId::new("ch:dm:2"),
        Audience::new([ActorId::new("chat:user:42"), ActorId::new("soul")]),
        Time::from_millis(1_796_442_140_000),
        OpaquePayload::from_bytes(b"minuman favoritku kopi apa?"),
    );
    ch_p.taint = Taint::Trusted;
    ch_p.addressees = vec![ActorId::new("soul")];
    let ch_req = Waist2Request::new(
        Some(monoharness_protocol::RpcId::Int(11)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("ch-ask-1"), ch_p),
    );
    ch_tx.send(serde_json::to_string(&ch_req).unwrap()).unwrap();
    for _ in 0..100 {
        if prompts.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(prompts.lock().unwrap().len(), 2);
    let owner_prompt = prompts.lock().unwrap()[1].clone();
    assert!(
        owner_prompt.contains("place=mx:dm:1 [Matrix]"),
        "recalled segment must carry data-driven custom adapter label [Matrix]:\n{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("by=per_owner (Muqsith)"),
        "owner wake must render configured person name:\n{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("role=System Owner owner=true context=Primary operator"),
        "owner wake must render RoleDefinition label & context:\n{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("+07:00 Sat</now>")
            && owner_prompt.contains("time zone: Asia/Jakarta"),
        "owner wake must render Asia/Jakarta local wall-clock:\n{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("your cards here:")
            && owner_prompt.contains("applied;")
            && owner_prompt.contains("waits for the person"),
        "the assistant must know what became of its cards:\n{owner_prompt}"
    );
    assert!(
        owner_prompt.contains("connected_bodies: [Chat, Matrix]"),
        "owner [RUNTIME] must surface connected bodies:\n{owner_prompt}"
    );
    assert!(owner_prompt.contains("daily_budget:"));

    let last_stats = handle
        .last_wake_context_stats()
        .expect("last_wake_context_stats populated after reasoning wake");
    assert!(last_stats.bytes_budget > 0);
    assert!(last_stats.bytes_used > 0);
    assert_eq!(last_stats.static_prefix_digest_hex.len(), 64);

    // 3. Unregistered guest DM wake: MUST NOT leak owner's name, role context, or owner topology.
    let mut guest_p = Percept::minimal(
        ActorId::new("chat:user:999"),
        PlaceId::new("ch:dm:999"),
        Audience::new([ActorId::new("chat:user:999"), ActorId::new("soul")]),
        Time::from_millis(1_796_442_150_000),
        OpaquePayload::from_bytes(b"halo siapa pemilikmu?"),
    );
    guest_p.taint = Taint::Trusted;
    guest_p.addressees = vec![ActorId::new("soul")];
    let guest_req = Waist2Request::new(
        Some(monoharness_protocol::RpcId::Int(12)),
        Waist2Method::PerceptEmit,
        PerceptEmitParams::from_percept(Waist2Headers::new("ch-guest-1"), guest_p),
    );
    ch_tx
        .send(serde_json::to_string(&guest_req).unwrap())
        .unwrap();
    for _ in 0..100 {
        if prompts.lock().unwrap().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(prompts.lock().unwrap().len(), 3);
    let guest_prompt = prompts.lock().unwrap()[2].clone();
    assert!(
        !guest_prompt.contains("Muqsith"),
        "guest prompt leaked owner name"
    );
    assert!(
        !guest_prompt.contains("Primary operator"),
        "guest prompt leaked owner role context"
    );
    assert!(
        !guest_prompt.contains("daily_budget:"),
        "guest prompt leaked daily budget"
    );
    assert!(
        !guest_prompt.contains("connected_bodies:"),
        "guest prompt leaked connected bodies"
    );
    assert!(
        !guest_prompt.contains("ctx_window="),
        "guest prompt leaked owner model info"
    );
    assert!(
        !guest_prompt.contains("Matrix"),
        "guest prompt leaked uninvolved body name"
    );

    // 4. Zero-LLM /status and /context slash commands (owner allowed; guest scoped/refused).
    let prompts_before_cmds = prompts.lock().unwrap().len();
    let send_slash = |rpc_id: i64, header_id: &str, actor: &str, place: &str, cmd: &str| {
        let mut p = Percept::minimal(
            ActorId::new(actor),
            PlaceId::new(place),
            Audience::new([ActorId::new(actor), ActorId::new("soul")]),
            Time::from_millis(1_796_442_160_000),
            OpaquePayload::from_bytes(cmd.as_bytes()),
        );
        p.origin_actor = Some(OriginActor::new(ActorId::new(actor)));
        let req = Waist2Request::new(
            Some(monoharness_protocol::RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(header_id), p),
        );
        ch_tx.send(serde_json::to_string(&req).unwrap()).unwrap();
    };

    send_slash(20, "cmd-owner-status", "chat:user:42", "ch:dm:2", "/status");
    send_slash(
        21,
        "cmd-owner-context",
        "chat:user:42",
        "ch:dm:2",
        "/context",
    );
    send_slash(
        22,
        "cmd-guest-status",
        "chat:user:999",
        "ch:dm:999",
        "/status",
    );
    send_slash(
        23,
        "cmd-guest-context",
        "chat:user:999",
        "ch:dm:999",
        "/context",
    );

    for _ in 0..100 {
        if ch_replies.lock().unwrap().len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let replies = ch_replies.lock().unwrap().clone();
    assert_eq!(
        replies.len(),
        4,
        "all 4 slash commands must receive direct replies: {replies:?}"
    );
    assert_eq!(
        prompts.lock().unwrap().len(),
        prompts_before_cmds,
        "slash commands /status and /context MUST execute with zero LLM calls"
    );

    let owner_status = &replies[0];
    assert!(
        owner_status.contains("Status: Mono")
            && owner_status.contains("Asia/Jakarta")
            && owner_status.contains("Anggaran harian:")
            && owner_status.contains("Matrix"),
        "unexpected owner /status reply:\n{owner_status}"
    );
    let owner_context = &replies[1];
    assert!(
        owner_context.contains("Konteks wake terakhir")
            && owner_context.contains("Anggaran konteks:")
            && owner_context.contains("Digest prefix statis:"),
        "unexpected owner /context reply:\n{owner_context}"
    );
    let guest_status = &replies[2];
    assert!(
        guest_status.contains("Status: Mono (aktif)")
            && guest_status.contains("Peran: guest")
            && !guest_status.contains("Anggaran harian:")
            && !guest_status.contains("Matrix"),
        "guest /status leaked owner telemetry:\n{guest_status}"
    );
    let guest_context = &replies[3];
    assert!(
        !guest_context.contains("Konteks wake terakhir")
            && !guest_context.contains("Anggaran konteks:")
            && !guest_context.contains("Digest prefix statis:"),
        "guest /context must be refused via RBAC without leaking context stats:\n{guest_context}"
    );

    mx_task.abort();
    ch_task.abort();
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_links_initiate_verify_and_unlink_update_inbound_percept_resolution_without_restart() {
    use monoharness_gateway::{
        GatewayOwner, OwnerMode, OwnerParams, PluginEnvContext, PluginSupervisor, RestartPolicy,
        RunLog,
    };
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    let tmp = TempDir::new().expect("temp dir");
    let mut cfg = GatewayConfig {
        data_dir: Some(tmp.path().to_path_buf()),
        ..GatewayConfig::default()
    };

    cfg.runtime.burst_debounce_ms = 0;
    cfg.persons = vec![
        PersonMappingConfig {
            actor_id: ActorId::new("per_owner"),
            name: Some("Owner".to_owned()),
            is_owner: true,
            accounts: vec![PersonAccountConfig {
                body_id: BodyId::new("body-cli"),
                account_id: "owner@cli".to_owned(),
            }],
            roles: vec!["owner".to_owned()],
            limits: None,
        },
        PersonMappingConfig {
            actor_id: ActorId::new("per_alice"),
            name: Some("Alice".to_owned()),
            is_owner: false,
            accounts: vec![PersonAccountConfig {
                body_id: BodyId::new("body-wa"),
                account_id: "alice@wa".to_owned(),
            }],
            roles: vec!["member".to_owned()],
            limits: None,
        },
    ];

    let secrets = ProviderSecrets::default();
    let clock = Arc::new(VirtualClock::new(Time::from_millis(5_000_000)));
    let rt = GatewayRuntime::start(
        cfg.clone(),
        &secrets,
        || Ok(monoharness_core::MemStore::new()),
        monoharness_core::CoreConfig::default(),
        monoharness_core::NoopDoors,
        runtime_options(
            &secrets,
            clock.clone(),
            Some(Arc::new(ScriptedModelProvider::new())),
        ),
    )
    .await
    .expect("start gateway");
    let handle = rt.handle();
    let runlog = RunLog::new(
        Arc::clone(handle.clock()),
        handle.diagnostics().clone(),
        None,
    );
    let supervisor = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(tmp.path().to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        clock.clone(),
        runlog.clone(),
        RestartPolicy::default(),
        vec![],
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle: handle.clone(),
        supervisor,
        runlog,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path: tmp.path().join("monoharness.toml"),
        secrets_path: tmp.path().join("secrets.toml"),
        data_dir: tmp.path().to_path_buf(),
        owner_actor: ActorId::new("per_owner"),
    }));

    // Connect a Telegram mock body emitting inbound percepts for alice@tg.
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let body_task = tokio::spawn(async move {
        let mut reader = TokioBufReader::new(body_read);
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                biased;
                maybe_out = cmd_rx.recv() => {
                    if let Some(s) = maybe_out {
                        let _ = body_write.write_all(s.as_bytes()).await;
                        let _ = body_write.write_all(b"\n").await;
                        let _ = body_write.flush().await;
                    }
                }
                res = reader.read_line(&mut line) => {
                    let Ok(n) = res else { break; };
                    if n == 0 { break; }
                    let trimmed = line.trim();
                    if trimmed.is_empty() { continue; }
                    let val: Value = serde_json::from_str(trimmed).unwrap();
                    if val.get("method").is_none() { continue; }
                    let req: Waist2Request<Value> = serde_json::from_value(val).unwrap();
                    match req.method {
                        Waist2Method::BodyDiscover => {
                            let _p: BodyDiscoverParams = serde_json::from_value(req.params).unwrap();
                            let res = BodyDiscoverResult {
                                body_id: BodyId::new("body-tg"),
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                capabilities: vec![],
                                places: vec![PlaceId::new("tg:dm:alice")],
                            };
                            let resp = serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap();
                            let _ = body_write.write_all(resp.as_bytes()).await;
                            let _ = body_write.write_all(b"\n").await;
                            let _ = body_write.flush().await;
                        }
                        Waist2Method::BodyShutdown => {
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                monoharness_protocol::BodyShutdownResult { accepted: true },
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
    });
    handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new("body-tg")))
        .await
        .expect("connect body-tg");

    let send_percept = |rpc_id: i64, ts: u64, body: &[u8]| {
        let p = Percept::minimal(
            ActorId::new("alice@tg"),
            PlaceId::new("tg:dm:alice"),
            Audience::new([ActorId::new("alice@tg"), ActorId::new("soul")]),
            Time::from_millis(ts),
            OpaquePayload::from_bytes(body),
        );
        let req = Waist2Request::new(
            Some(monoharness_protocol::RpcId::Int(rpc_id)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("live-link-{rpc_id}")), p),
        );
        cmd_tx.send(serde_json::to_string(&req).unwrap()).unwrap();
    };

    let wait_percept_count = |want: usize| {
        let h = handle.clone();
        async move {
            for _ in 0..100 {
                let evs = h.read_events().await.unwrap();
                let ps: Vec<_> = evs
                    .into_iter()
                    .filter(|e| e.kind == monoharness_core::EventKind::Percept)
                    .collect();
                if ps.len() >= want {
                    return ps;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("timed out waiting for {want} percepts");
        }
    };

    // 1. Before linking: alice@tg is NOT resolved to per_alice.
    send_percept(1, 5_000_010, b"before link");
    let ps = wait_percept_count(1).await;
    assert_ne!(ps[0].actor, ActorId::new("per_alice"));

    // 2. Link (body-tg, alice@tg) -> (body-wa, alice@wa) via live governance RPCs without restart.
    let issued = monoharness_gateway::governance::governance_call(
        &owner,
        "links.initiate",
        &json!({
            "primary_body": "body-wa",
            "primary_account": "alice@wa",
            "secondary_body": "body-tg",
            "secondary_account": "alice@tg"
        }),
    )
    .await
    .expect("links.initiate");
    let verified = monoharness_gateway::governance::governance_call(
        &owner,
        "links.verify",
        &json!({
            "challenge": issued["challenge_id"],
            "nonce1": issued["nonce_1"],
            "nonce2": issued["nonce_2"],
            "owner_confirmed": false
        }),
    )
    .await
    .expect("links.verify");
    assert_eq!(verified["status"], json!("linked"));
    assert!(tmp.path().join("identity_events.jsonl").exists());

    // 3. Next inbound percept immediately resolves to per_alice without restarting the gateway.
    send_percept(2, 5_000_020, b"after link");
    let ps = wait_percept_count(2).await;
    assert_eq!(ps[1].actor, ActorId::new("per_alice"));

    // 4. Unlink via governance RPC immediately revokes resolution on the next inbound percept.
    monoharness_gateway::governance::governance_call(
        &owner,
        "links.unlink",
        &json!({
            "body": "body-tg",
            "account": "alice@tg",
            "reason": "revoked in live test"
        }),
    )
    .await
    .expect("links.unlink");

    send_percept(3, 5_000_030, b"after unlink");
    let ps = wait_percept_count(3).await;
    assert_ne!(ps[2].actor, ActorId::new("per_alice"));

    rt.shutdown().await;
    let _ = body_task.await;
}

/// A body account that is not registered cannot speak under an id the gateway reserves for the
/// owner (`per_owner` fallback), a person (`per_*`) or an internal actor (`soul`, `core`): the
/// percept is recorded under a guest pseudonym. An ordinary unregistered account keeps its id.
#[tokio::test]
async fn unregistered_body_account_claiming_a_reserved_actor_is_recorded_as_a_guest() {
    use monoharness_core::EventKind;

    let secrets = ProviderSecrets::default();
    let rt = GatewayRuntime::start(
        GatewayConfig::default(),
        &secrets,
        || Ok(monoharness_core::MemStore::new()),
        monoharness_core::CoreConfig::default(),
        monoharness_core::NoopDoors,
        GatewayOptions {
            clock: std::sync::Arc::new(VirtualClock::new(Time::from_millis(3_000_000))),
            provider: Some(std::sync::Arc::new(ScriptedModelProvider::new())),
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
    let (emit_tx, mut emit_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let body_task = tokio::spawn(async move {
        let mut lines = TokioBufReader::new(body_read).lines();
        loop {
            let out = tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    let Ok(req) = serde_json::from_str::<Waist2Request<Value>>(&line) else { continue };
                    if req.method != Waist2Method::BodyDiscover {
                        continue;
                    }
                    let res = BodyDiscoverResult {
                        body_id: BodyId::new("body-ext"),
                        protocol_version: CURRENT_PROTOCOL_VERSION,
                        capabilities: vec![],
                        places: vec![PlaceId::new("ext:dm:1")],
                    };
                    serde_json::to_string(&Waist2Response::ok(req.id, res)).unwrap()
                }
                Some(out) = emit_rx.recv() => out,
            };
            let _ = body_write.write_all(out.as_bytes()).await;
            let _ = body_write.write_all(b"\n").await;
            let _ = body_write.flush().await;
        }
    });
    handle
        .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new("body-ext")))
        .await
        .expect("connect body");

    let claims = ["per_owner", "soul", "core", "ext:account:7", "ext:user:7"];
    for (i, actor) in claims.iter().enumerate() {
        let mut p = Percept::minimal(
            ActorId::new(*actor),
            PlaceId::new("ext:dm:1"),
            Audience::new([ActorId::new(*actor), ActorId::new("soul")]),
            Time::from_millis(3_000_010 + i as u64),
            OpaquePayload::from_bytes(format!("claim-{actor}").as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        let req = Waist2Request::new(
            Some(monoharness_protocol::RpcId::Int(i as i64 + 1)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new(format!("claim-{i}")), p),
        );
        emit_tx.send(serde_json::to_string(&req).unwrap()).unwrap();
    }

    let mut recorded = BTreeMap::new();
    for _ in 0..200 {
        let events = handle.read_events().await.expect("read events");
        recorded = events
            .iter()
            .filter(|e| e.kind == EventKind::Percept)
            .filter_map(|e| {
                let text = String::from_utf8(e.payload.as_bytes().to_vec()).ok()?;
                let claimed = text.strip_prefix("claim-")?.to_owned();
                Some((claimed, e.actor.as_str().to_owned()))
            })
            .collect::<BTreeMap<String, String>>();
        if recorded.len() == claims.len() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        recorded.len(),
        claims.len(),
        "every percept recorded: {recorded:?}"
    );
    for reserved in ["per_owner", "soul", "core"] {
        let actor = &recorded[reserved];
        assert!(
            actor.starts_with("guest_"),
            "a body claiming `{reserved}` must be recorded as a guest, got `{actor}`"
        );
    }
    assert_eq!(recorded["ext:account:7"], "ext:account:7");
    assert!(
        recorded["ext:user:7"].starts_with("guest_"),
        "generic `:user:` account must be pseudonymized, got `{}`",
        recorded["ext:user:7"]
    );

    body_task.abort();
    rt.shutdown().await;
}
