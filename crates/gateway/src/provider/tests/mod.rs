use super::*;
use std::path::Path;

#[test]
fn preview_idle_timeout_is_longer_for_reasoning_calls() {
    assert_eq!(preview_idle_timeout_ms(120_000, 360_000, false), 45_000);
    assert_eq!(preview_idle_timeout_ms(120_000, 360_000, true), 120_000);
    assert_eq!(preview_idle_timeout_ms(30_000, 90_000, true), 90_000);
    assert_eq!(preview_idle_timeout_ms(300_000, 600_000, true), 300_000);
}

#[test]
fn native_tool_defs_have_explicit_schemas_for_interaction_and_artifact_read() {
    let params = native_tool_parameters_for("system.interaction_request");
    assert_eq!(params["properties"]["kind"]["enum"][0], "form");
    assert_eq!(params["properties"]["fields"]["type"], "array");
    assert_eq!(params["required"][0], "kind");
    let desc = native_tool_description_for("system.interaction_request", "base");
    assert!(desc.contains("kind='form'"), "{desc}");
    assert!(desc.contains("fields"), "{desc}");

    let read = native_tool_parameters_for("receipt.read");
    for key in [
        "hash",
        "offset_bytes",
        "limit_bytes",
        "offset_line",
        "limit_lines",
        "query",
        "head",
        "tail",
    ] {
        assert!(
            read["properties"].get(key).is_some(),
            "receipt.read schema missing {key}: {read}"
        );
    }
    // The capability's own description is the only one the model gets.
    assert_eq!(native_tool_description_for("receipt.read", "base"), "base");
}

#[test]
fn timeout_message_reports_actual_deadline_reason() {
    let idle = format_timeout_message(
        TimeoutReason::Idle { idle_ms: 45_000 },
        51_800,
        "test/model",
        ModelPurpose::Reason,
    );
    assert!(idle.contains("after 51800ms"), "{idle}");
    assert!(idle.contains("idle timeout 45000ms"), "{idle}");
    let hard = format_timeout_message(
        TimeoutReason::Hard { cap_ms: 360_000 },
        360_100,
        "m",
        ModelPurpose::Reason,
    );
    assert!(hard.contains("hard deadline 360000ms"), "{hard}");
    let deadline = format_timeout_message(
        TimeoutReason::Deadline {
            timeout_ms: 120_000,
        },
        120_000,
        "m",
        ModelPurpose::Reason,
    );
    assert!(deadline.contains("after 120000ms"), "{deadline}");
}

pub(super) fn test_routes(model: &str) -> ModelRoutes {
    let mut cfg = GatewayConfig::default();
    cfg.model.model = model.to_owned();
    ModelRoutes::single(Arc::new(ScriptedModelProvider::new()), &cfg)
}

#[test]
fn usage_route_comes_from_the_registry() {
    let registry = Registry::parse(include_str!(
        "../../../tests/fixtures/model-registry/valid.toml"
    ))
    .expect("valid fixture");
    let provider: Arc<dyn ModelProvider> = Arc::new(ScriptedModelProvider::new());
    let twin = registry
        .aliases()
        .find(|m| m.routes.len() == 2 && m.retired_message.is_none())
        .expect("alias with two routes");
    let main = alias_route(&provider, &registry, &twin.alias).expect("route");
    assert_eq!(main.fallbacks.len(), 1);
    let second = registry.resolve_route(&twin.alias, 1).expect("route 1");
    assert_eq!(main.fallbacks[0].label, second.provider);
    assert_eq!(main.fallbacks[0].upstream_model, second.upstream_model);
}

#[test]
fn usage_records_alias_and_route() {
    let used = UsedRoute {
        provider: "beta".to_owned(),
        alias: "m-alias".to_owned(),
        upstream_model: "vendor/m-upstream".to_owned(),
    };
    let usage = Some(monoharness_reason::TokenUsage {
        input_tokens: 7,
        output_tokens: 3,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens: 10,
    });
    let now = Time::from_millis(1_000);
    let tracker = DailyBudgetTracker::new(now, Some(1_000));
    tracker.record_call(now, ModelPurpose::Reason, &used, usage);
    let rows = tracker.usage_snapshot(now);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            rows[0].provider.as_str(),
            rows[0].model.as_str(),
            rows[0].upstream_model.as_str()
        ),
        ("beta", "m-alias", "vendor/m-upstream")
    );
    let (tx, mut rx) = mpsc::channel(4);
    let summary = CallSummary {
        request_id: 1,
        end: CallEnd::Done,
        latency_ms: 5,
        usage,
        first_token_ms: None,
        effort: None,
        reasoning_estimate: None,
    };
    emit_persisted_usage(Some(&tx), None, now, ModelPurpose::Reason, &used, &summary);
    let persisted = rx.try_recv().expect("persisted usage");
    assert_eq!(
        (
            persisted.provider.as_str(),
            persisted.model.as_str(),
            persisted.upstream_model.as_str()
        ),
        ("beta", "m-alias", "vendor/m-upstream")
    );
}

#[test]
fn soul_routes_are_fail_closed_and_isolated() {
    let live = LiveModel::new(test_routes("meta/muse-ember-1.1:free"));
    let default_route = live
        .route_for_soul(crate::souls::DEFAULT_SOUL_ID, ModelPurpose::Reason)
        .expect("default route");
    assert_eq!(default_route.model, "meta/muse-ember-1.1:free");
    assert!(live.route_for_soul("bot-a", ModelPurpose::Reason).is_none());
    live.set_soul_routes("bot-a", test_routes("openai/gpt-4o"));
    let bot_route = live
        .route_for_soul("bot-a", ModelPurpose::Reason)
        .expect("bot route");
    assert_eq!(bot_route.model, "openai/gpt-4o");
    let default_again = live
        .route_for_soul(crate::souls::DEFAULT_SOUL_ID, ModelPurpose::Reason)
        .expect("default still resolves");
    assert_eq!(default_again.model, "meta/muse-ember-1.1:free");
    assert!(live.route_for_soul("ghost", ModelPurpose::Reason).is_none());

    // LiveModel::replace evicts stale soul_routes (never clones old routes across config.apply).
    live.replace(test_routes("vendor-b/model-alpha"));
    assert_eq!(
        live.route_for_soul(crate::souls::DEFAULT_SOUL_ID, ModelPurpose::Reason)
            .expect("new default")
            .model,
        "vendor-b/model-alpha"
    );
    assert!(
        live.route_for_soul("bot-a", ModelPurpose::Reason).is_none(),
        "LiveModel::replace must evict stale soul routes"
    );

    // replace_with_souls swaps default + freshly derived soul routes atomically.
    let mut refreshed = std::collections::BTreeMap::new();
    refreshed.insert("bot-a".to_owned(), test_routes("vendor-a/model-gamma"));
    live.replace_with_souls(test_routes("vendor-b/model-beta"), refreshed);
    assert_eq!(
        live.route_for_soul("bot-a", ModelPurpose::Reason)
            .expect("refreshed bot-a")
            .model,
        "vendor-a/model-gamma"
    );
}

struct CountingTestProvider {
    name: String,
    calls: Arc<Mutex<Vec<String>>>,
    outcomes: Mutex<std::collections::VecDeque<Result<ModelCallSuccess, ModelCallFailure>>>,
}

impl CountingTestProvider {
    fn new(
        name: &str,
        outcomes: impl IntoIterator<Item = Result<ModelCallSuccess, ModelCallFailure>>,
    ) -> Self {
        Self {
            name: name.to_owned(),
            calls: Arc::new(Mutex::new(Vec::new())),
            outcomes: Mutex::new(outcomes.into_iter().collect()),
        }
    }

    fn call_models(&self) -> Vec<String> {
        self.calls.lock_unpoisoned("test provider calls").clone()
    }
}

impl ModelProvider for CountingTestProvider {
    fn provider_name(&self) -> &str {
        &self.name
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.calls
            .lock_unpoisoned("test provider calls")
            .push(request.model.clone());
        self.outcomes
            .lock_unpoisoned("test provider outcomes")
            .pop_front()
            .expect("scripted outcome available")
    }
}

fn ok_outcome(
    provider: &str,
    model: &str,
    total_tokens: u64,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    let usage = monoharness_reason::TokenUsage {
        input_tokens: total_tokens / 2,
        output_tokens: total_tokens - total_tokens / 2,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens,
    };
    Ok(ModelCallSuccess {
        output: ModelOutput::ThoughtActs(monoharness_reason::ParsedModelActs {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            acts: Vec::new(),
            rubrics: Vec::new(),
            fallback_plain_text: false,
        }),
        record: ModelCallRecord {
            request_id: EventId::new(1),
            purpose: ModelPurpose::Reason,
            provider: provider.to_owned(),
            model: model.to_owned(),
            usage: Some(usage),
            latency_ms: 5,
            outcome: CallOutcome::Success,
            strict_schema: true,
        },
        raw_text: "{\"acts\":[]}".to_owned(),
    })
}

fn err_outcome(
    provider: &str,
    model: &str,
    class: ProviderFailureClass,
    detail: &str,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    Err(ModelCallFailure {
        class,
        status_code: match class {
            ProviderFailureClass::Authentication => Some(401),
            ProviderFailureClass::RateLimit => Some(429),
            ProviderFailureClass::Timeout => Some(504),
            ProviderFailureClass::Server => Some(503),
            ProviderFailureClass::InvalidOutput | ProviderFailureClass::InvalidRequest => Some(400),
        },
        detail: detail.to_owned(),
        failed_wake: None,
        record: Box::new(ModelCallRecord {
            request_id: EventId::new(1),
            purpose: ModelPurpose::Reason,
            provider: provider.to_owned(),
            model: model.to_owned(),
            usage: None,
            latency_ms: 5,
            outcome: CallOutcome::Failed(class),
            strict_schema: true,
        }),
        raw_text: None,
    })
}

fn sample_request(id: u64, model: &str) -> monoharness_reason::ModelRequest {
    monoharness_reason::ModelRequest::text(
        EventId::new(id),
        ModelPurpose::Reason,
        model,
        "system prompt",
        "user prompt",
    )
}

fn act_outcome(
    provider: &str,
    model: &str,
    capability_id: &str,
    payload: &str,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    Ok(ModelCallSuccess {
        output: ModelOutput::ThoughtActs(monoharness_reason::ParsedModelActs {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            acts: vec![monoharness_protocol::ThoughtAct::Act {
                capability_id: monoharness_protocol::CapabilityId::new(capability_id),
                places: vec![monoharness_protocol::PlaceId::new("web:soul")],
                people: Vec::new(),
                payload: monoharness_protocol::OpaquePayload::from_bytes(payload.as_bytes()),
                motivation: 4,
                confidence_0_20: 16,
                used_ids: Vec::new(),
                expected: None,
                domain: None,
            }],
            rubrics: Vec::new(),
            fallback_plain_text: false,
        }),
        record: ModelCallRecord {
            request_id: EventId::new(1),
            purpose: ModelPurpose::Reason,
            provider: provider.to_owned(),
            model: model.to_owned(),
            usage: None,
            latency_ms: 5,
            outcome: CallOutcome::Success,
            strict_schema: true,
        },
        raw_text: format!("{{\"acts\":{{\"capability_id\":\"{capability_id}\"}}}}"),
    })
}

#[tokio::test]
async fn a_reply_without_a_tool_is_one_model_call() {
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let budget = DailyBudgetTracker::new(clock.now(), Some(100_000));
    let provider = Arc::new(CountingTestProvider::new(
        "openai",
        [act_outcome(
            "openai",
            "gpt-4o",
            "chat.speak",
            "Siap, saya cek dulu.",
        )],
    ));
    let mut cfg = GatewayConfig::default();
    cfg.model.model = "gpt-4o".to_owned();
    let routes = ModelRoutes::single(Arc::clone(&provider) as Arc<dyn ModelProvider>, &cfg);
    let exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    exec.execute_prepared_cancellable(sample_request(90, "gpt-4o"))
        .await
        .expect("reply");
    assert_eq!(provider.call_models().len(), 1);
}

#[test]
fn native_tool_defs_include_skill_read_and_exclude_gateway_internal() {
    // Descriptor evidence: the live concierge descriptor for skill.read
    // is not gateway_internal (lock-in for finding #8).
    let concierge = crate::concierge::ConciergeBody::capabilities();
    let skill_desc = concierge
        .iter()
        .find(|d| d.id.as_str() == "skill.read")
        .expect("skill.read descriptor registered");
    assert!(
        !skill_desc.flags.gateway_internal,
        "skill.read must not be gateway_internal"
    );

    let mut plan = ContextPlan::default();
    plan.sections
        .dynamic_caps
        .push(monoharness_protocol::CapabilityDescriptor {
            id: monoharness_protocol::CapabilityId::new("skill.read"),
            description: "Read skill".to_owned(),
            places: vec![monoharness_protocol::PlaceId::new("builtin-concierge")],
            flags: monoharness_protocol::CapabilityFlags {
                communicative: false,
                identity_changing: false,
                irreversible: false,
                pin_static_core: false,
                gateway_internal: false,
                ..monoharness_protocol::CapabilityFlags::default()
            },
            typical_latency_ms: 1,
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(
                "test:skill.read",
            ),
            sensed_effect: None,
            parameters: None,
        });
    plan.sections
        .dynamic_caps
        .push(monoharness_protocol::CapabilityDescriptor {
            id: monoharness_protocol::CapabilityId::new("system.internal_only"),
            description: "internal".to_owned(),
            places: Vec::new(),
            flags: monoharness_protocol::CapabilityFlags {
                communicative: false,
                identity_changing: false,
                irreversible: false,
                pin_static_core: false,
                gateway_internal: true,
                ..monoharness_protocol::CapabilityFlags::default()
            },
            typical_latency_ms: 1,
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(
                "test:internal",
            ),
            sensed_effect: None,
            parameters: None,
        });
    let defs = build_native_tool_defs(&plan).direct;
    let skill = defs
        .iter()
        .find(|d| d.capability_id == "skill.read")
        .expect("skill.read must enter NativeToolDef");
    assert_eq!(skill.name, "skill_read");
    assert!(
        defs.iter()
            .all(|d| d.capability_id != "system.internal_only"),
        "gateway_internal caps must be excluded"
    );
}

/// The request of a turn after the one in which the owner sent this upload.
fn request_after_an_upload(
    bytes: &[u8],
    name: &str,
    mime: &str,
) -> monoharness_reason::ModelRequest {
    use monoharness_protocol::{Audience, OriginActor, Taint, VisibleScope};
    let dir = std::env::temp_dir().join(format!(
        "monoharness-attach-followup-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let dir = dir.join(name);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let owner = ActorId::new("per_owner");
    let soul_actor = ActorId::new("soul");
    let now = Time::from_millis(10_000);
    let mut att_store = crate::attachments::AttachmentStore::open(
        &dir,
        crate::attachments::AttachmentMasterKey::from_secret_str("unit-test-master-key"),
    )
    .expect("open attachment store");
    let handle = att_store
        .ingest_inline_bytes_named(
            "web",
            &owner,
            Some(EventId::new(41)),
            crate::upload_modality_slot_for_mime(mime).expect("slot"),
            bytes,
            now,
            Some(name),
            Some(mime),
        )
        .expect("ingest into web custody");

    let clock = Arc::new(crate::clock::VirtualClock::new(now));
    let mut cfg = GatewayConfig::default();
    cfg.model.model = "gpt-4o".to_owned();
    let exec = GatewayModelExecutor::with_routes(
        test_routes("gpt-4o"),
        &cfg,
        DailyBudgetTracker::new(now, Some(100_000)),
        DiagnosticSink::new(&ProviderSecrets::default()),
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    exec.attach_attachment_store(Arc::new(Mutex::new(att_store)));

    // History event (turn 1 upload) carrying the audience; its segment
    // rides in place_tail of turn 2's plan (no re-upload in turn 2).
    let audience = Audience::new([owner.clone(), soul_actor.clone()]);
    let mut rec = monoharness_core::EventRecord::new_root(
        monoharness_core::EventKind::Percept,
        now,
        owner.clone(),
        PlaceId::new("web:soul"),
        audience.clone(),
        OriginActor::new(owner.clone()),
        Taint::Trusted,
        monoharness_core::NumericFeatures::default(),
        monoharness_protocol::OpaquePayload::from_bytes(b"[attachment:turn1]"),
        Vec::new(),
        None,
    );
    rec.id = EventId::new(41);
    rec.attachments = vec![handle.clone()];
    let mut store = monoharness_core::MemStore::new();
    store.append(rec).expect("append history event");

    let segment = monoharness_core::ContextSegment {
        slot: monoharness_core::ContextSlotKind::Transcript,
        segment_kind: monoharness_core::TrustSegmentKind::Trusted,
        event_id: Some(EventId::new(41)),
        place: Some(PlaceId::new("web:soul")),
        origin_actor: OriginActor::new(owner.clone()),
        taint: Taint::Trusted,
        timestamp_ms: Some(now),
        basis: None,
        recollection: None,
        is_gist: false,
        superseded_by: None,
        attachments: vec![handle],
        estimated_bytes: bytes.len(),
        is_reference_only: false,
        label: "turn1 upload".to_owned(),
    };
    let mut plan = ContextPlan {
        visible_scope: Some(VisibleScope::new(audience, Some(PlaceId::new("web:soul")))),
        ..ContextPlan::default()
    };
    plan.sections.transcript = vec![segment];
    let mut req = monoharness_reason::ModelRequest::text(
        EventId::new(42),
        ModelPurpose::Reason,
        "gpt-4o",
        "sys",
        "turn2 question without re-upload",
    );
    exec.attach_resolved_attachments(&mut req, &plan, &store, "soul");
    let _ = std::fs::remove_dir_all(&dir);
    req
}

const PNG: [u8; 9] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1];

fn pictures(req: &monoharness_reason::ModelRequest) -> usize {
    let parts = req.messages.iter().flat_map(|m| &m.parts);
    parts
        .filter(|part| matches!(part, MessagePart::Attachment(_)))
        .count()
}

#[test]
fn a_picture_goes_to_the_model_again_in_later_turns_and_a_pdf_never_does() {
    let photo = request_after_an_upload(&PNG, "bukti.png", "image/png");
    assert_eq!(pictures(&photo), 1);
    let pdf = request_after_an_upload(b"%PDF-1.7", "nota.pdf", "application/pdf");
    assert_eq!(pictures(&pdf), 0);
    assert!(format!("{:?}", pdf.messages).contains("blob_ref="));
}

#[tokio::test]
async fn a_model_that_refuses_a_picture_answers_without_it() {
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let refused = err_outcome(
        "openai",
        "gpt-4o",
        ProviderFailureClass::InvalidRequest,
        "file",
    );
    let ok = || ok_outcome("openai", "gpt-4o", 40);
    let provider = Arc::new(CountingTestProvider::new("openai", [refused, ok(), ok()]));
    let cfg = GatewayConfig::default();
    let exec = GatewayModelExecutor::with_routes(
        ModelRoutes::single(Arc::clone(&provider) as Arc<dyn ModelProvider>, &cfg),
        &cfg,
        DailyBudgetTracker::new(clock.now(), Some(100_000)),
        DiagnosticSink::new(&ProviderSecrets::default()),
        CueRecorder::new(),
        clock.clone(),
    );
    let req = request_after_an_upload(&PNG, "bukti.png", "image/png");
    for calls in [2, 3] {
        let result = exec.execute_prepared_cancellable(req.clone()).await;
        assert!(
            matches!(result, Some(Input::ModelResult { .. })),
            "{result:?}"
        );
        assert_eq!(provider.call_models().len(), calls, "refused once only");
    }
}

#[tokio::test]
async fn a_busy_or_failing_server_without_a_fallback_is_asked_again() {
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let busy = || err_outcome("openai", "gpt-4o", ProviderFailureClass::RateLimit, "429");
    let down = || err_outcome("openai", "gpt-4o", ProviderFailureClass::Server, "503");
    let provider = Arc::new(CountingTestProvider::new(
        "openai",
        [
            busy(),
            down(),
            busy(),
            down(),
            ok_outcome("openai", "gpt-4o", 40),
        ],
    ));
    let mut cfg = GatewayConfig::default();
    cfg.registry.fallback.backoff_base_ms = 0;
    let exec = GatewayModelExecutor::with_routes(
        ModelRoutes::single(Arc::clone(&provider) as Arc<dyn ModelProvider>, &cfg),
        &cfg,
        DailyBudgetTracker::new(clock.now(), Some(100_000)),
        DiagnosticSink::new(&ProviderSecrets::default()),
        CueRecorder::new(),
        clock.clone(),
    );
    let req = monoharness_reason::ModelRequest::text(
        EventId::new(7),
        ModelPurpose::Reason,
        "gpt-4o",
        "system",
        "hello",
    );
    let result = exec.execute_prepared_cancellable(req).await;
    assert!(
        matches!(result, Some(Input::ModelResult { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn circuit_breaker_opens_on_transient_failures_fails_over_and_recovers_via_half_open() {
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let budget = DailyBudgetTracker::new(clock.now(), Some(100_000));
    let (usage_tx, mut usage_rx) = mpsc::channel(16);

    let primary = Arc::new(CountingTestProvider::new(
        "openai",
        [
            err_outcome("openai", "gpt-4o", ProviderFailureClass::RateLimit, "429"),
            err_outcome("openai", "gpt-4o", ProviderFailureClass::Server, "503"),
            ok_outcome("openai", "gpt-4o", 40),
        ],
    ));
    let fallback = Arc::new(CountingTestProvider::new(
        "backup-provider",
        [
            ok_outcome("backup-provider", "model-backup", 80),
            ok_outcome("backup-provider", "model-backup", 60),
        ],
    ));

    let mut cfg = GatewayConfig::default();
    cfg.model.model = "gpt-4o".to_owned();
    cfg.registry.fallback = crate::config::ModelFallbackConfig {
        failure_threshold: 2,
        cooldown_secs: 60,
        backoff_base_ms: 0,
        max_retries: 2,
    };
    let routes = ModelRoutes {
        main: RouteSpec {
            fallbacks: vec![RouteSpec {
                provider: Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                upstream_model: "model-backup".to_owned(),
                context_window: None,
                efforts: Vec::new(),
                model: "model-backup".to_owned(),
                label: "backup-provider".to_owned(),
                fallbacks: Vec::new(),
            }],
            ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg).main
        },
        fallback_policy: cfg.registry.fallback.clone(),
        ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg)
    };
    let exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics.clone(),
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    )
    .with_usage_sink(usage_tx);

    // Call 1: primary fails twice (RateLimit + Server) reaching threshold=2 -> circuit opens
    // and fails over to backup-provider:model-backup.
    let out1 = exec
        .execute_prepared_cancellable(sample_request(1, "gpt-4o"))
        .await
        .expect("call 1 result");
    assert!(matches!(out1, Input::ModelResult { .. }), "{out1:?}");
    assert_eq!(
        exec.circuit_breakers().state("scripted", "gpt-4o"),
        CircuitState::Open {
            opened_at: Time::from_millis(10_000)
        }
    );
    let u1 = usage_rx.recv().await.expect("usage 1");
    assert_eq!(u1.provider, "backup-provider");
    assert_eq!(u1.model, "model-backup");
    assert_eq!(u1.total_tokens, 80);

    // Call 2 (within 60s cooldown): primary circuit is Open -> skipped immediately,
    // fallback serves without touching primary again.
    clock.advance_by(10_000);
    let out2 = exec
        .execute_prepared_cancellable(sample_request(2, "gpt-4o"))
        .await
        .expect("call 2 result");
    assert!(matches!(out2, Input::ModelResult { .. }), "{out2:?}");
    assert_eq!(primary.call_models().len(), 2);
    assert_eq!(fallback.call_models().len(), 2);
    let u2 = usage_rx.recv().await.expect("usage 2");
    assert_eq!(u2.provider, "backup-provider");
    assert_eq!(u2.model, "model-backup");

    // Call 3 (after >= 60s cooldown): primary transitions Open -> HalfOpen, probes and
    // succeeds, closing the circuit back to Closed.
    clock.advance_by(55_000);
    let out3 = exec
        .execute_prepared_cancellable(sample_request(3, "gpt-4o"))
        .await
        .expect("call 3 result");
    assert!(matches!(out3, Input::ModelResult { .. }), "{out3:?}");
    assert_eq!(
        exec.circuit_breakers().state("scripted", "gpt-4o"),
        CircuitState::Closed
    );
    assert_eq!(primary.call_models().len(), 3);
    let u3 = usage_rx.recv().await.expect("usage 3");
    assert_eq!(u3.provider, "scripted");
    assert_eq!(u3.model, "gpt-4o");

    let msgs: Vec<String> = diagnostics
        .records()
        .into_iter()
        .map(|r| r.message)
        .collect();
    assert!(msgs.iter().any(|m| m.contains("circuit opened")));
    assert!(msgs.iter().any(|m| m.contains("failing over")));
    assert!(msgs.iter().any(|m| m.contains("probing half-open circuit")));
    assert!(
        msgs.iter()
            .any(|m| m.contains("circuit closed after probe success"))
    );
}

#[tokio::test]
async fn fallback_does_not_trip_on_non_transient_auth_errors() {
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(5_000)));
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let budget = DailyBudgetTracker::new(clock.now(), Some(100_000));

    let primary = Arc::new(CountingTestProvider::new(
        "openai",
        [err_outcome(
            "openai",
            "gpt-4o",
            ProviderFailureClass::Authentication,
            "401 invalid api key",
        )],
    ));
    let fallback = Arc::new(CountingTestProvider::new(
        "backup-provider",
        [ok_outcome("backup-provider", "model-backup", 50)],
    ));

    let mut cfg = GatewayConfig::default();
    cfg.model.model = "gpt-4o".to_owned();
    cfg.registry.fallback = crate::config::ModelFallbackConfig {
        failure_threshold: 1,
        cooldown_secs: 60,
        backoff_base_ms: 0,
        max_retries: 2,
    };
    let routes = ModelRoutes {
        main: RouteSpec {
            fallbacks: vec![RouteSpec {
                provider: Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                upstream_model: "model-backup".to_owned(),
                context_window: None,
                efforts: Vec::new(),
                model: "model-backup".to_owned(),
                label: "backup-provider".to_owned(),
                fallbacks: Vec::new(),
            }],
            ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg).main
        },
        fallback_policy: cfg.registry.fallback.clone(),
        ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg)
    };
    let exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );

    let out = exec
        .execute_prepared_cancellable(sample_request(10, "gpt-4o"))
        .await
        .expect("auth failure outcome");
    assert!(
        matches!(out, Input::ModelFailure { ref reason, .. } if reason.contains("authentication")),
        "expected fail-closed ModelFailure, got {out:?}"
    );
    assert_eq!(primary.call_models().len(), 1);
    assert_eq!(
        fallback.call_models().len(),
        0,
        "fallback must NOT be invoked on non-transient Authentication errors"
    );
    assert_eq!(
        exec.circuit_breakers().state("scripted", "gpt-4o"),
        CircuitState::Closed
    );
}

/// Parameterized circuit-breaker sweep: failure-class classification,
/// threshold/cooldown/half-open boundaries, and executor failover per
/// class. Transient classes (RateLimit/Timeout/Server) trip + fail over;
/// non-transient classes (Authentication/InvalidOutput) fail closed with
/// no fallback and no circuit trip.
#[test]
fn circuit_breaker_classification_and_threshold_cooldown_sweep() {
    // Classification table.
    for class in [
        ProviderFailureClass::RateLimit,
        ProviderFailureClass::Timeout,
        ProviderFailureClass::Server,
    ] {
        assert!(
            CircuitBreakerRegistry::is_transient_failure(class),
            "{class:?} must be transient"
        );
    }
    for class in [
        ProviderFailureClass::Authentication,
        ProviderFailureClass::InvalidOutput,
    ] {
        assert!(
            !CircuitBreakerRegistry::is_transient_failure(class),
            "{class:?} must be non-transient"
        );
    }

    // Threshold sweep: below threshold stays Closed, at threshold Opens.
    for threshold in [1u32, 2, 3, 5] {
        let reg = CircuitBreakerRegistry::new();
        let t0 = Time::from_millis(100_000);
        for i in 1..threshold {
            assert!(
                !reg.record_transient_failure("p", "m", t0, threshold),
                "threshold {threshold}: failure {i} must not open yet"
            );
            assert_eq!(reg.state("p", "m"), CircuitState::Closed);
        }
        assert!(
            reg.record_transient_failure("p", "m", t0, threshold),
            "threshold {threshold}: failure at threshold must open"
        );
        assert_eq!(reg.state("p", "m"), CircuitState::Open { opened_at: t0 });
    }

    // Cooldown boundary: 1ms early stays blocked; exactly at cooldown the
    // circuit transitions to a half-open probe (once), then stays half-open.
    let reg = CircuitBreakerRegistry::new();
    let t0 = Time::from_millis(200_000);
    assert!(reg.record_transient_failure("p", "m", t0, 1));
    assert_eq!(
        reg.before_call("p", "m", Time::from_millis(200_000 + 59_999), 60),
        CircuitCheck::OpenBlocked
    );
    assert_eq!(
        reg.before_call("p", "m", Time::from_millis(200_000 + 60_000), 60),
        CircuitCheck::HalfOpenProbe { transitioned: true }
    );
    assert_eq!(
        reg.before_call("p", "m", Time::from_millis(200_000 + 60_001), 60),
        CircuitCheck::HalfOpenProbe {
            transitioned: false
        }
    );

    // Half-open probe failure reopens with a fresh opened_at.
    let t1 = Time::from_millis(200_000 + 60_001);
    assert!(reg.record_transient_failure("p", "m", t1, 1));
    assert_eq!(reg.state("p", "m"), CircuitState::Open { opened_at: t1 });

    // Half-open probe success closes and resets the failure streak: one
    // later failure (threshold 2) must not reopen.
    let reg = CircuitBreakerRegistry::new();
    assert!(!reg.record_transient_failure("p", "m", t0, 2));
    assert!(reg.record_transient_failure("p", "m", t0, 2));
    assert_eq!(
        reg.before_call("p", "m", Time::from_millis(200_000 + 60_000), 60),
        CircuitCheck::HalfOpenProbe { transitioned: true }
    );
    assert!(
        reg.record_success("p", "m"),
        "probe success reports recovery"
    );
    assert_eq!(reg.state("p", "m"), CircuitState::Closed);
    assert!(!reg.record_transient_failure("p", "m", t1, 2));
    assert_eq!(reg.state("p", "m"), CircuitState::Closed);
}

#[tokio::test]
async fn fallback_behavior_parameterized_by_failure_class() {
    for class in [
        ProviderFailureClass::RateLimit,
        ProviderFailureClass::Timeout,
        ProviderFailureClass::Server,
        ProviderFailureClass::Authentication,
        ProviderFailureClass::InvalidOutput,
    ] {
        let transient = CircuitBreakerRegistry::is_transient_failure(class);
        let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(7_000)));
        let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
        let budget = DailyBudgetTracker::new(clock.now(), Some(100_000));
        let primary = Arc::new(CountingTestProvider::new(
            "openai",
            [err_outcome("openai", "gpt-4o", class, "boom")],
        ));
        let fallback = Arc::new(CountingTestProvider::new(
            "backup-provider",
            [ok_outcome("backup-provider", "model-backup", 50)],
        ));
        let mut cfg = GatewayConfig::default();
        cfg.model.model = "gpt-4o".to_owned();
        cfg.registry.fallback = crate::config::ModelFallbackConfig {
            failure_threshold: 1,
            cooldown_secs: 60,
            backoff_base_ms: 0,
            max_retries: 2,
        };
        let routes = ModelRoutes {
            main: RouteSpec {
                fallbacks: vec![RouteSpec {
                    provider: Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                    upstream_model: "model-backup".to_owned(),
                    context_window: None,
                    efforts: Vec::new(),
                    model: "model-backup".to_owned(),
                    label: "backup-provider".to_owned(),
                    fallbacks: Vec::new(),
                }],
                ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg).main
            },
            fallback_policy: cfg.registry.fallback.clone(),
            ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg)
        };
        let exec = GatewayModelExecutor::with_routes(
            routes,
            &cfg,
            budget,
            diagnostics,
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let out = exec
            .execute_prepared_cancellable(sample_request(42, "gpt-4o"))
            .await
            .unwrap_or_else(|| panic!("{class:?} call must produce an outcome"));
        if transient {
            assert!(
                matches!(out, Input::ModelResult { .. }),
                "{class:?} transient failure must fail over, got {out:?}"
            );
            assert_eq!(fallback.call_models().len(), 1, "{class:?} fallback calls");
            assert_eq!(
                exec.circuit_breakers().state("scripted", "gpt-4o"),
                CircuitState::Open {
                    opened_at: Time::from_millis(7_000)
                },
                "{class:?} circuit must open at threshold 1"
            );
        } else {
            assert!(
                matches!(out, Input::ModelFailure { .. }),
                "{class:?} non-transient failure must fail closed, got {out:?}"
            );
            assert_eq!(
                fallback.call_models().len(),
                0,
                "{class:?} must not invoke fallback"
            );
            assert_eq!(
                exec.circuit_breakers().state("scripted", "gpt-4o"),
                CircuitState::Closed,
                "{class:?} must not trip the circuit"
            );
        }
    }
}
#[test]
fn registry_fallback_toml_parses_and_exposes_config_schema() {
    let toml = r#"
version = 1

[model]
alias = "alias-a"

[registry]
path = "models.toml"

[registry.fallback]
failure_threshold = 4
cooldown_secs = 45
backoff_base_ms = 250
max_retries = 3
"#;
    let parse = |raw: &str| {
        crate::config::parse_config_str(
            raw,
            Path::new("/etc/mono/monoharness.toml"),
            Path::new("secrets.toml"),
        )
    };
    let cfg = parse(toml).expect("valid registry config parses");
    assert_eq!(
        cfg.registry.path.as_deref(),
        Some(Path::new("/etc/mono/models.toml"))
    );
    assert_eq!(cfg.registry.fallback.failure_threshold, 4);
    assert_eq!(cfg.registry.fallback.cooldown_secs, 45);
    assert_eq!(cfg.registry.fallback.backoff_base_ms, 250);
    assert_eq!(cfg.registry.fallback.max_retries, 3);

    let tree = cfg.to_json_tree();
    assert_eq!(
        crate::config_schema::json_value_at_key(&tree, "registry.fallback.failure_threshold"),
        Some(&serde_json::json!(4))
    );
    for key in [
        "registry.path",
        "registry.fallback.failure_threshold",
        "registry.fallback.cooldown_secs",
        "registry.fallback.backoff_base_ms",
        "registry.fallback.max_retries",
        "model.alias",
    ] {
        let desc = crate::config_schema::find_setting(key)
            .unwrap_or_else(|| panic!("missing ConfigSchema descriptor for {key}"));
        assert_eq!(desc.section, "model");
    }
    assert!(parse("version = 1\n[registry.fallback]\nfailure_threshold = 0\n").is_err());
}

#[test]
fn legacy_model_and_provider_keys_are_rejected_with_a_pointer() {
    for (raw, key) in [
        ("[model]\nprovider = \"x\"\n", "model.provider"),
        ("[model]\nmodel = \"x\"\n", "model.model"),
        (
            "[model.provider_options]\nbase_url = \"http://x\"\n",
            "model.provider_options",
        ),
        ("[model.fallback]\ntargets = [\"a:b\"]\n", "model.fallback"),
        (
            "[model.purposes.reason]\nmodel = \"x\"\n",
            "model.purposes.reason.model",
        ),
        (
            "[models.preferences.\"a/b\"]\nenabled_in_selector = false\n",
            "models",
        ),
        (
            "[providers.custom.local]\nbase_url = \"http://x\"\n",
            "providers",
        ),
    ] {
        let err = crate::config::parse_config_str(
            &format!("version = 1\n{raw}"),
            Path::new("monoharness.toml"),
            Path::new("secrets.toml"),
        )
        .expect_err(key);
        assert!(
            matches!(&err, crate::config::ConfigError::RemovedKey { key: k, .. } if k == key),
            "{key}: {err}"
        );
    }
}

#[tokio::test]
async fn concurrency_limit_fails_closed_without_provider_invocation() {
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let budget = DailyBudgetTracker::new(clock.now(), Some(100_000));
    let provider = Arc::new(CountingTestProvider::new(
        "mock-provider",
        [ok_outcome("mock-provider", "mock-model", 10)],
    ));
    let mut cfg = GatewayConfig::default();
    cfg.model.model = "mock-model".to_owned();
    let exec = GatewayModelExecutor::with_routes(
        ModelRoutes::single(Arc::clone(&provider) as Arc<dyn ModelProvider>, &cfg),
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    exec.render_cfg
        .write_unpoisoned("render cfg lock")
        .soul_max_concurrent_turns = Some(0);
    let out = exec
        .execute_prepared_cancellable(sample_request(1, "mock-model"))
        .await
        .expect("gate returns a failure input");
    match out {
        Input::ModelFailure { reason, .. } => {
            assert!(reason.contains("concurrency"), "reason: {reason}");
        }
        other => panic!("expected ModelFailure, got {other:?}"),
    }
    assert!(
        provider.call_models().is_empty(),
        "provider must not be invoked past the concurrency cap"
    );

    // With headroom the same call reaches the provider exactly once.
    exec.render_cfg
        .write_unpoisoned("render cfg lock")
        .soul_max_concurrent_turns = Some(2);
    let out2 = exec
        .execute_prepared_cancellable(sample_request(2, "mock-model"))
        .await
        .expect("call within limit resolves");
    assert!(matches!(out2, Input::ModelResult { .. }), "{out2:?}");
    assert_eq!(provider.call_models().len(), 1);
}

#[test]
fn stopping_one_conversation_leaves_the_model_calls_of_the_others() {
    let reg = TurnRegistry::default();
    let ingress = IngressQueue::new();
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let mut guards = Vec::new();
    for (id, place) in [(1, Some("web:soul:a")), (2, Some("web:soul:b")), (3, None)] {
        guards.push(reg.register(
            EventId::new(id),
            ModelPurpose::Reason,
            None,
            place.map(PlaceId::new),
        ));
    }
    let cancel = |place| {
        let soul = Some(crate::souls::DEFAULT_SOUL_ID);
        reg.cancel_reasoning_for(soul, place, &ingress, &diagnostics, Time::from_millis(1))
    };
    assert_eq!(cancel(Some("web:soul:a")), [EventId::new(1)]);
    assert_eq!(cancel(None), [EventId::new(2), EventId::new(3)]);
}

#[test]
fn turn_registry_counts_in_flight_per_soul() {
    let reg = TurnRegistry::default();
    let (_c1, g1) = reg.register(
        EventId::new(1),
        ModelPurpose::Reason,
        Some("bot-a".to_owned()),
        None,
    );
    let (_c2, g2) = reg.register(EventId::new(2), ModelPurpose::Reason, None, None);
    let (_c3, g3) = reg.register(
        EventId::new(3),
        ModelPurpose::Classify,
        Some("bot-a".to_owned()),
        None,
    );
    assert_eq!(reg.in_flight(), 3);
    assert_eq!(reg.in_flight_for_soul(Some("bot-a")), 2);
    assert_eq!(
        reg.in_flight_for_soul(Some(crate::souls::DEFAULT_SOUL_ID)),
        1
    );
    assert_eq!(reg.in_flight_for_soul(None), 1);
    assert_eq!(reg.in_flight_for_soul(Some("ghost")), 0);
    drop(g1);
    drop(g2);
    drop(g3);
    assert_eq!(reg.in_flight(), 0);
}

#[test]
fn build_native_tool_defs_exposes_all_system_skill_media_and_workspace_caps() {
    use monoharness_protocol::{CapabilityFlags, CapabilityId};
    let mut plan = ContextPlan {
        place: Some(PlaceId::new("web:concierge")),
        ..ContextPlan::default()
    };
    let make_cap = |id: &str| monoharness_protocol::CapabilityDescriptor {
        id: CapabilityId::new(id),
        capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(format!("h_{id}")),
        places: vec![PlaceId::new("web:concierge")],
        flags: CapabilityFlags::default(),
        typical_latency_ms: 10,
        description: format!("desc {id}"),
        sensed_effect: None,
        parameters: None,
    };
    for id in [
        "chat.speak",
        "chat.send_media",
        "artifact.write",
        "system.soul_manage",
        "system.schedule_manage",
        "system.config_set",
        "system.config_inspect",
        "system.plugin_manage",
        "skill.read",
        "question",
        "task",
    ] {
        plan.sections.static_core_caps.push(make_cap(id));
    }
    for id in ["workspace.list_dir", "workspace.run", "workspace.write"] {
        plan.sections.dynamic_caps.push(make_cap(id));
    }
    let defs = build_native_tool_defs(&plan).direct;
    let caps: BTreeSet<String> = defs.into_iter().map(|d| d.capability_id).collect();
    for expected in [
        "chat.speak",
        "chat.send_media",
        "artifact.write",
        "system.soul_manage",
        "system.schedule_manage",
        "system.config_set",
        "system.config_inspect",
        "system.plugin_manage",
        "skill.read",
        "question",
        "task",
        "workspace.list_dir",
        "workspace.run",
        "workspace.write",
    ] {
        assert!(caps.contains(expected), "missing native tool {expected}");
    }
}

#[test]
fn build_repair_request_uses_native_guidance_when_native_tools_present() {
    let mut req = sample_request(77, "mock-model");
    req.native_tools.push(monoharness_reason::NativeToolDef {
        name: "system__soul_manage".to_owned(),
        capability_id: "system.soul_manage".to_owned(),
        description: "Manage soul".to_owned(),
        parameters: monoharness_reason::native_tool_parameters(),
        places: vec!["__concierge__".to_owned()],
        default_place: Some("web:concierge".to_owned()),
    });
    let failure = ModelCallFailure {
        class: ProviderFailureClass::InvalidOutput,
        record: monoharness_reason::ModelCallRecord {
            request_id: EventId::new(77),
            purpose: ModelPurpose::Reason,
            provider: "openai_compatible".to_owned(),
            model: "mock-model".to_owned(),
            usage: None,
            latency_ms: 5,
            outcome: monoharness_reason::CallOutcome::Failed(ProviderFailureClass::InvalidOutput),
            strict_schema: true,
        }
        .into(),
        status_code: Some(200),
        failed_wake: Some(Box::new(monoharness_reason::FailedWake::new(
            "output",
            "bad act json",
        ))),
        detail: "bad".to_owned(),
        raw_text: Some("{\"capability_id\":\"system.soul_manage\"".to_owned()),
    };
    let repair = build_repair_request(
        &req,
        &failure,
        failure.failed_wake.as_deref().expect("fw"),
        5_000,
    );
    let last_msg = match &repair.messages.last().expect("repair user msg").parts[0] {
        MessagePart::Text(t) => t.as_str(),
        _ => "",
    };
    assert!(last_msg.contains("native tool calling"));
    assert!(!last_msg.contains("{\"acts\":[...]}"));
}
#[tokio::test]
async fn compaction_persists_once_reuses_prefix_and_survives_reopen() {
    use monoharness_core::{Core, CoreConfig, Input, MemStore, NoopDoors};
    use monoharness_protocol::{Audience, ClassificationVerdict, Percept, Taint};
    use monoharness_reason::{RenderExtras, render_context_plan_for_purpose};

    struct SummaryCountingProvider {
        summary_calls: std::sync::atomic::AtomicUsize,
        reason_calls: std::sync::atomic::AtomicUsize,
        sent_prefixes: Mutex<Vec<String>>,
    }

    impl ModelProvider for SummaryCountingProvider {
        fn provider_name(&self) -> &str {
            "summary-counter"
        }

        fn invoke(
            &self,
            req: &monoharness_reason::ModelRequest,
        ) -> Result<ModelCallSuccess, ModelCallFailure> {
            if req.purpose == ModelPurpose::Consolidate {
                self.summary_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let sum = "## Goal\nPersist compaction\n## Decisions\n-\n## Facts (with event ids)\n-\n## Files and artifacts\n-\n## Open work\n-".to_owned();
                return Ok(ModelCallSuccess {
                    record: ModelCallRecord {
                        request_id: req.request_id,
                        purpose: req.purpose,
                        provider: "summary-counter".to_owned(),
                        model: req.model.clone(),
                        usage: Some(monoharness_reason::TokenUsage {
                            input_tokens: 50,
                            output_tokens: 20,
                            total_tokens: 70,
                            cached_tokens: None,
                            reasoning_tokens: None,
                        }),
                        latency_ms: 1,
                        outcome: CallOutcome::Success,
                        strict_schema: false,
                    },
                    output: ModelOutput::Verdict(ClassificationVerdict {
                        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                        label: "summary".to_owned(),
                        score: None,
                        rationale: Some(sum.clone()),
                    }),
                    raw_text: sum,
                });
            }
            let n = self
                .reason_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let has_summary = req.messages.iter().any(|m| {
                m.parts.iter().any(|p| match p {
                    MessagePart::Text(t) => t.contains("[TRANSCRIPT_SUMMARY]"),
                    _ => false,
                })
            });
            if has_summary {
                let prefix = req.messages[..2]
                    .iter()
                    .map(|m| {
                        m.parts
                            .iter()
                            .filter_map(|p| match p {
                                MessagePart::Text(t) => Some(t.as_str()),
                                _ => None,
                            })
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n---\n");
                self.sent_prefixes.lock().expect("lock").push(prefix);
            }
            let input_tokens = if has_summary {
                200
            } else if n >= 1 {
                900
            } else {
                200
            };
            Ok(ModelCallSuccess {
                record: ModelCallRecord {
                    request_id: req.request_id,
                    purpose: req.purpose,
                    provider: "summary-counter".to_owned(),
                    model: req.model.clone(),
                    usage: Some(monoharness_reason::TokenUsage {
                        input_tokens,
                        output_tokens: 10,
                        total_tokens: input_tokens + 10,
                        cached_tokens: None,
                        reasoning_tokens: None,
                    }),
                    latency_ms: 1,
                    outcome: CallOutcome::Success,
                    strict_schema: false,
                },
                output: ModelOutput::Verdict(ClassificationVerdict {
                    protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                    label: "ok".to_owned(),
                    score: None,
                    rationale: None,
                }),
                raw_text: "{}".to_owned(),
            })
        }
    }

    let provider = Arc::new(SummaryCountingProvider {
        summary_calls: std::sync::atomic::AtomicUsize::new(0),
        reason_calls: std::sync::atomic::AtomicUsize::new(0),
        sent_prefixes: Mutex::new(Vec::new()),
    });
    let cfg = GatewayConfig::default();
    let spec = RouteSpec {
        provider: Arc::clone(&provider) as Arc<dyn ModelProvider>,
        upstream_model: "m".to_owned(),
        context_window: Some(1_000),
        efforts: Vec::new(),
        model: "m".to_owned(),
        label: "summary-counter".to_owned(),
        fallbacks: Vec::new(),
    };
    let routes = ModelRoutes {
        main: spec,
        ..ModelRoutes::single(Arc::clone(&provider) as Arc<dyn ModelProvider>, &cfg)
    };
    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let budget = DailyBudgetTracker::new(clock.now(), Some(100_000));
    let exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );

    let mut core = Core::open(MemStore::new(), CoreConfig::default()).expect("core");
    let mut doors = NoopDoors;
    let place = PlaceId::new("web:soul");
    let mk_percept = |text: &str, ms: u64| {
        let mut p = Percept::minimal(
            ActorId::new("owner"),
            place.clone(),
            Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
            Time::from_millis(ms),
            monoharness_protocol::OpaquePayload::from_bytes(text.as_bytes()),
        );
        p.addressees = vec![ActorId::new("soul")];
        p.taint = Taint::Trusted;
        p
    };
    let reason_plan = |eff: &[monoharness_core::Effect]| {
        eff.iter()
            .find_map(|e| match e {
                monoharness_core::Effect::Model {
                    purpose: ModelPurpose::Reason,
                    plan,
                } => Some(plan.clone()),
                _ => None,
            })
            .expect("reason plan")
    };

    let mut extras = RenderExtras::default();
    // The model adds nothing, so the next message starts a turn of its own.
    let end_turn = |core: &mut Core<MemStore>, ms: u64| {
        let asked: Vec<_> = core.state().active_wake_snapshots.keys().copied().collect();
        for request_id in asked {
            let silence = Input::ModelResult {
                request_id,
                acts: Vec::new(),
            };
            core.step(silence, Time::from_millis(ms), &mut NoopDoors)
                .expect("silence");
        }
    };
    let mut run_turn = |core: &mut Core<MemStore>, text: &str, ms: u64| {
        end_turn(core, ms);
        let eff = core
            .step(
                Input::Percept(Box::new(mk_percept(text, ms))),
                Time::from_millis(ms),
                &mut doors,
            )
            .expect("step");
        let plan = reason_plan(&eff);
        extras
            .populate_payloads_from_store(&plan, core.store())
            .expect("payloads");
        let req = render_context_plan_for_purpose(&plan, &extras, ModelPurpose::Reason)
            .into_model_request(
                plan.trigger_event_id.expect("tid"),
                ModelPurpose::Reason,
                "m",
                Vec::new(),
            );
        (plan, req)
    };

    // Turn 1: seeds transcript and records usage 900/1000 (> 80%).
    let (_p1, mut r1) = run_turn(&mut core, "turn one", 1_000);
    r1.conversation_id = Some(place.as_str().to_owned());
    let _ = exec
        .execute_prepared_cancellable_for_soul(r1, "soul", Some(place.clone()))
        .await
        .expect("turn1 ok");
    assert_eq!(
        provider
            .summary_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // Turn 2: exceeds DEFAULT_KEEP_RECENT_TOKENS (20k tokens) while staying under
    // DEFAULT_TRANSCRIPT_MAX_BYTES (200 KB), so turn 1 compacts on turn 3 while turn 2
    // stays verbatim as the newest complete turn.
    let big_turn = format!("turn two {}", "detail ".repeat(14_000));
    let (_p2, mut r2) = run_turn(&mut core, &big_turn, 2_000);
    r2.conversation_id = Some(place.as_str().to_owned());
    let _ = exec
        .execute_prepared_cancellable_for_soul(r2, "soul", Some(place.clone()))
        .await
        .expect("turn2 ok");

    // Turn 3: proactive compaction runs ONCE (turn 1 summarized, turn 2 kept verbatim).
    let (_p3, mut r3) = run_turn(&mut core, "turn three", 3_000);
    r3.conversation_id = Some(place.as_str().to_owned());
    let r3_id = r3.request_id;
    let _ = exec
        .execute_prepared_cancellable_for_soul(r3, "soul", Some(place.clone()))
        .await
        .expect("turn3 ok");
    assert_eq!(
        provider
            .summary_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let comp = exec
        .take_compaction("soul", r3_id)
        .expect("pending compaction returned");
    assert!(comp.summary.is_some());
    core.record_context_compaction(
        comp.place,
        comp.source_event_ids,
        comp.kept_event_ids,
        comp.summary.as_deref(),
        Time::from_millis(3_500),
    )
    .expect("persist compaction")
    .expect("summary event id");

    // Turns 4 & 5: 0 extra summary calls; summary reused.
    for (i, text) in [(4u64, "turn four"), (5, "turn five")] {
        let (p, mut r) = run_turn(&mut core, text, i * 1_000);
        assert!(
            p.sections
                .transcript
                .iter()
                .any(|s| s.label == "transcript_summary"),
            "turn {i} must reuse persisted summary"
        );
        r.conversation_id = Some(place.as_str().to_owned());
        let _ = exec
            .execute_prepared_cancellable_for_soul(r, "soul", Some(place.clone()))
            .await
            .expect("turn ok");
    }

    // Turn 6 after reopen: summary is still loaded and reused with 0 new summary calls.
    end_turn(&mut core, 5_500);
    let mut reopened = Core::open(core.store().clone(), CoreConfig::default()).expect("reopen");
    let (p6, mut r6) = run_turn(&mut reopened, "turn six", 6_000);
    assert!(
        p6.sections
            .transcript
            .iter()
            .any(|s| s.label == "transcript_summary"),
        "reopened core must still use persisted summary"
    );
    r6.conversation_id = Some(place.as_str().to_owned());
    let _ = exec
        .execute_prepared_cancellable_for_soul(r6, "soul", Some(place.clone()))
        .await
        .expect("turn6 ok");

    assert_eq!(
        provider
            .summary_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "summary MUST be generated only once across all follow-up turns and reopen"
    );
    let prefixes = provider.sent_prefixes.lock().expect("lock");
    assert!(prefixes.len() >= 3);
    for w in prefixes.windows(2) {
        assert_eq!(w[0], w[1], "system + summary prefix must be byte-identical");
    }
}

#[tokio::test]
async fn silent_provider_times_out_under_default_unlimited_config_and_unblocks_next_call() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};

    let stop = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/v1");
    let stop_srv = Arc::clone(&stop);
    let srv = std::thread::spawn(move || {
        use std::io::Write;
        // First request: accept and stay completely silent (zero bytes).
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            while !stop_srv.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            drop(stream);
        }
        // Second request: answer normally, proving the chat/executor is unblocked.
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = r#"{"id":"1","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"{\"acts\":[]}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let mut cfg = GatewayConfig::default();
    assert_eq!(cfg.runtime.model_timeout_ms, 0, "default is unlimited");
    cfg.model.model = "m".to_owned();
    let mut genai_cfg = monoharness_reason::GenAiModelConfig::new(
        monoharness_reason::GenAiDialect::OpenAiChat,
        url,
        None,
    );
    genai_cfg.default_timeout_ms = effective_model_timeout_ms(cfg.runtime.model_timeout_ms);
    genai_cfg.silent_stream_ms = 200;
    genai_cfg.max_retries = 0;
    let provider =
        Arc::new(monoharness_reason::GenAiModelProvider::new(genai_cfg).expect("genai provider"));

    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(1_000)));
    let budget = DailyBudgetTracker::new(clock.now(), None);
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let mut exec = GatewayModelExecutor::with_routes(
        ModelRoutes::single(provider as Arc<dyn ModelProvider>, &cfg),
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    exec.set_silence_timeout_ms(250);

    let mut req1 = sample_request(1, "m");
    req1.timeout_ms = effective_model_timeout_ms(cfg.runtime.model_timeout_ms);
    let out1 = exec
        .execute_prepared_cancellable(req1)
        .await
        .expect("silent call must return failure");
    match out1 {
        Input::ModelFailure { reason, .. } => {
            assert!(
                reason.to_ascii_lowercase().contains("idle timeout"),
                "unexpected failure reason: {reason}"
            );
        }
        other => panic!("expected ModelFailure on silent provider, got {other:?}"),
    }

    stop.store(true, Ordering::Relaxed);
    let mut req2 = sample_request(2, "m");
    req2.timeout_ms = effective_model_timeout_ms(cfg.runtime.model_timeout_ms);
    let out2 = exec
        .execute_prepared_cancellable(req2)
        .await
        .expect("subsequent call must succeed");
    assert!(matches!(out2, Input::ModelResult { .. }), "{out2:?}");

    let _ = srv.join();
}

#[tokio::test]
async fn silent_primary_fails_over_to_fallback_under_unlimited_timeout() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};

    let stop = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let silent_url = format!("http://{addr}/v1");
    let stop_srv = Arc::clone(&stop);
    let srv = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            while !stop_srv.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let _ = stream.flush();
        }
    });

    let mut cfg = GatewayConfig::default();
    cfg.model.model = "m".to_owned();
    cfg.registry.fallback = crate::config::ModelFallbackConfig {
        failure_threshold: 1,
        cooldown_secs: 60,
        backoff_base_ms: 0,
        max_retries: 0,
    };
    let mut silent_cfg = monoharness_reason::GenAiModelConfig::new(
        monoharness_reason::GenAiDialect::OpenAiChat,
        silent_url,
        None,
    );
    silent_cfg.default_timeout_ms = effective_model_timeout_ms(0);
    silent_cfg.silent_stream_ms = 200;
    silent_cfg.max_retries = 0;
    let primary =
        Arc::new(monoharness_reason::GenAiModelProvider::new(silent_cfg).expect("silent provider"));
    let fallback = Arc::new(CountingTestProvider::new(
        "backup-provider",
        [ok_outcome("backup-provider", "m-backup", 5)],
    ));
    let routes = ModelRoutes {
        main: RouteSpec {
            fallbacks: vec![RouteSpec {
                provider: Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                upstream_model: "m-backup".to_owned(),
                context_window: None,
                efforts: Vec::new(),
                model: "m-backup".to_owned(),
                label: "backup-provider".to_owned(),
                fallbacks: Vec::new(),
            }],
            ..ModelRoutes::single(primary as Arc<dyn ModelProvider>, &cfg).main
        },
        fallback_policy: cfg.registry.fallback.clone(),
        ..ModelRoutes::single(Arc::new(ScriptedModelProvider::new()), &cfg)
    };

    let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(1_000)));
    let budget = DailyBudgetTracker::new(clock.now(), None);
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let mut exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    exec.set_silence_timeout_ms(200);

    let mut req = sample_request(1, "m");
    req.timeout_ms = effective_model_timeout_ms(0);
    let out = exec
        .execute_prepared_cancellable(req)
        .await
        .expect("fallback must answer");
    assert!(matches!(out, Input::ModelResult { .. }), "{out:?}");
    assert_eq!(fallback.call_models().len(), 1);

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
}

#[tokio::test]
async fn only_reason_calls_set_or_clear_trouble_except_key_and_quota_failures() {
    use monoharness_reason::{CallOutcome, ModelCallFailure, ProviderFailureClass, TokenUsage};

    let mut cfg = GatewayConfig::default();
    cfg.model.model = "m".to_owned();
    let make_exec = |reply: Result<ModelCallSuccess, ModelCallFailure>| {
        let provider: Arc<dyn ModelProvider> =
            Arc::new(SingleOutcomeProvider(Mutex::new(Some(reply))));
        let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
        let diag = DiagnosticSink::new(&ProviderSecrets::default());
        let routes = ModelRoutes::single(provider, &cfg);
        GatewayModelExecutor::with_routes(
            routes,
            &cfg,
            DailyBudgetTracker::new(clock.now(), None),
            diag,
            CueRecorder::new(),
            clock,
        )
    };

    struct SingleOutcomeProvider(Mutex<Option<Result<ModelCallSuccess, ModelCallFailure>>>);
    impl ModelProvider for SingleOutcomeProvider {
        fn provider_name(&self) -> &str {
            "mock"
        }
        fn invoke(
            &self,
            _req: &monoharness_reason::ModelRequest,
        ) -> Result<ModelCallSuccess, ModelCallFailure> {
            self.0.lock().unwrap().take().expect("one reply")
        }
    }

    let make_fail = |purpose, class, detail: &str| {
        Err(ModelCallFailure {
            class,
            record: Box::new(ModelCallRecord {
                request_id: EventId::new(1),
                purpose,
                provider: "mock".to_owned(),
                model: "m".to_owned(),
                usage: None,
                latency_ms: 1,
                outcome: CallOutcome::Failed(class),
                strict_schema: true,
            }),
            status_code: Some(400),
            failed_wake: None,
            detail: detail.to_owned(),
            raw_text: None,
        })
    };

    let make_ok = |purpose| {
        let output = ModelOutput::ThoughtActs(
            monoharness_reason::parse_thought_output(r#"{"acts":[]}"#).expect("acts"),
        );
        Ok(ModelCallSuccess {
            output,
            raw_text: r#"{"label":"ok"}"#.to_owned(),
            record: ModelCallRecord {
                request_id: EventId::new(1),
                purpose,
                provider: "mock".to_owned(),
                model: "m".to_owned(),
                usage: Some(TokenUsage {
                    input_tokens: 5,
                    output_tokens: 5,
                    cached_tokens: None,
                    reasoning_tokens: None,
                    total_tokens: 10,
                }),
                latency_ms: 1,
                outcome: CallOutcome::Success,
                strict_schema: true,
            },
        })
    };

    // 1. Background Consolidate 400 failure must NOT set trouble.
    let exec = make_exec(make_fail(
        ModelPurpose::Consolidate,
        ProviderFailureClass::InvalidRequest,
        "HTTP 400 response_format unsupported",
    ));
    let req = monoharness_reason::ModelRequest::text(
        EventId::new(1),
        ModelPurpose::Consolidate,
        "m".to_owned(),
        "sys",
        "sum",
    );
    let _ = exec.execute_prepared_cancellable(req).await;
    assert_eq!(exec.soul_health.snapshot("soul", 10_000).0, None);

    // 2. Background Consolidate 401 key_refused DOES set trouble.
    let exec2 = make_exec(make_fail(
        ModelPurpose::Consolidate,
        ProviderFailureClass::Authentication,
        "HTTP 401 invalid api key",
    ));
    let req2 = monoharness_reason::ModelRequest::text(
        EventId::new(1),
        ModelPurpose::Consolidate,
        "m".to_owned(),
        "sys",
        "sum",
    );
    let _ = exec2.execute_prepared_cancellable(req2).await;
    assert_eq!(
        exec2.soul_health.snapshot("soul", 10_000).0.map(|t| t.code),
        Some("key_refused".to_owned())
    );

    // 3. Background Consolidate success must NOT clear existing trouble, while Reason success DOES.
    let provider_seq: Arc<dyn ModelProvider> = Arc::new(SeqOutcomeProvider(Mutex::new(
        std::collections::VecDeque::from([
            make_fail(
                ModelPurpose::Consolidate,
                ProviderFailureClass::RateLimit,
                "HTTP 429 quota exceeded",
            ),
            make_ok(ModelPurpose::Consolidate),
            make_ok(ModelPurpose::Reason),
        ]),
    )));
    struct SeqOutcomeProvider(
        Mutex<std::collections::VecDeque<Result<ModelCallSuccess, ModelCallFailure>>>,
    );
    impl ModelProvider for SeqOutcomeProvider {
        fn provider_name(&self) -> &str {
            "mock"
        }
        fn invoke(
            &self,
            _req: &monoharness_reason::ModelRequest,
        ) -> Result<ModelCallSuccess, ModelCallFailure> {
            self.0.lock().unwrap().pop_front().expect("next reply")
        }
    }
    let clock_seq = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
    let exec_seq = GatewayModelExecutor::with_routes(
        ModelRoutes::single(provider_seq, &cfg),
        &cfg,
        DailyBudgetTracker::new(clock_seq.now(), None),
        DiagnosticSink::new(&ProviderSecrets::default()),
        CueRecorder::new(),
        clock_seq,
    );
    let _ = exec_seq
        .execute_prepared_cancellable(monoharness_reason::ModelRequest::text(
            EventId::new(1),
            ModelPurpose::Consolidate,
            "m".to_owned(),
            "sys",
            "sum",
        ))
        .await;
    assert_eq!(
        exec_seq
            .soul_health
            .snapshot("soul", 10_000)
            .0
            .map(|t| t.code),
        Some("quota_used".to_owned())
    );
    let _ = exec_seq
        .execute_prepared_cancellable(monoharness_reason::ModelRequest::text(
            EventId::new(2),
            ModelPurpose::Consolidate,
            "m".to_owned(),
            "sys",
            "sum",
        ))
        .await;
    assert_eq!(
        exec_seq
            .soul_health
            .snapshot("soul", 10_000)
            .0
            .map(|t| t.code),
        Some("quota_used".to_owned()),
        "background success must not clear trouble"
    );
    let _ = exec_seq
        .execute_prepared_cancellable(monoharness_reason::ModelRequest::text(
            EventId::new(3),
            ModelPurpose::Reason,
            "m".to_owned(),
            "sys",
            "hi",
        ))
        .await;
    assert_eq!(exec_seq.soul_health.snapshot("soul", 10_000).0, None);

    // 4. Reason failure sets trouble even for non-auth errors.
    let exec3 = make_exec(make_fail(
        ModelPurpose::Reason,
        ProviderFailureClass::Server,
        "HTTP 503 overloaded",
    ));
    let req3 = monoharness_reason::ModelRequest::text(
        EventId::new(1),
        ModelPurpose::Reason,
        "m".to_owned(),
        "sys",
        "hi",
    );
    let _ = exec3.execute_prepared_cancellable(req3).await;
    assert_eq!(
        exec3.soul_health.snapshot("soul", 10_000).0.map(|t| t.code),
        Some("other".to_owned())
    );
}

#[tokio::test]
async fn silent_primary_fails_over_without_retrying_under_default_policy() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    for with_preview in [false, true] {
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let silent_url = format!("http://{addr}/v1");
        let stop_srv = Arc::clone(&stop);
        let hits_srv = Arc::clone(&hits);
        let srv = std::thread::spawn(move || {
            let mut held = Vec::new();
            while !stop_srv.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept() {
                    hits_srv.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(50)));
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    held.push(stream);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            drop(held);
        });

        let mut cfg = GatewayConfig::default();
        cfg.model.model = "m".to_owned();
        // Default retry/threshold policy (max_retries = 2, failure_threshold = 3).
        cfg.registry.fallback.backoff_base_ms = 0;
        let mut silent_cfg = monoharness_reason::GenAiModelConfig::new(
            monoharness_reason::GenAiDialect::OpenAiChat,
            silent_url,
            None,
        );
        silent_cfg.default_timeout_ms = effective_model_timeout_ms(0);
        silent_cfg.silent_stream_ms = 200;
        silent_cfg.max_retries = 0;
        let primary = Arc::new(
            monoharness_reason::GenAiModelProvider::new(silent_cfg).expect("silent provider"),
        );
        let fallback = Arc::new(CountingTestProvider::new(
            "backup-provider",
            [ok_outcome("backup-provider", "m-backup", 5)],
        ));
        let routes = ModelRoutes {
            main: RouteSpec {
                fallbacks: vec![RouteSpec {
                    provider: Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                    upstream_model: "m-backup".to_owned(),
                    context_window: None,
                    efforts: Vec::new(),
                    model: "m-backup".to_owned(),
                    label: "backup-provider".to_owned(),
                    fallbacks: Vec::new(),
                }],
                ..ModelRoutes::single(primary as Arc<dyn ModelProvider>, &cfg).main
            },
            fallback_policy: cfg.registry.fallback.clone(),
            ..ModelRoutes::single(Arc::new(ScriptedModelProvider::new()), &cfg)
        };

        let clock = Arc::new(crate::clock::SystemClock);
        let budget = DailyBudgetTracker::new(clock.now(), None);
        let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
        let mut exec = GatewayModelExecutor::with_routes(
            routes,
            &cfg,
            budget,
            diagnostics,
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        exec.set_silence_timeout_ms(200);
        let mut req = sample_request(1, "m");
        req.timeout_ms = effective_model_timeout_ms(0);
        let _sub = with_preview.then(|| {
            let sub = exec.preview().subscribe();
            exec.preview()
                .mark_eligible_for(1, req.conversation_id.clone(), "web:soul");
            sub
        });
        let out = exec
            .execute_prepared_cancellable(req)
            .await
            .expect("backup must answer");
        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();

        assert!(
            matches!(out, Input::ModelResult { .. }),
            "with_preview={with_preview}: expected backup answer, got {out:?}"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "with_preview={with_preview}: silent primary must not be retried when backup exists"
        );
        assert_eq!(
            fallback.call_models().len(),
            1,
            "with_preview={with_preview}: backup must be called once"
        );
    }
}

#[tokio::test]
async fn streaming_backup_keeps_outer_idle_deadline_alive_past_single_limit() {
    use monoharness_reason::{
        CallOutcome, ModelCallFailure, ModelCallRecord, ModelRequest, ProviderFailureClass,
    };

    struct TimeoutPrimary;
    impl ModelProvider for TimeoutPrimary {
        fn provider_name(&self) -> &str {
            "primary-timeout"
        }
        fn invoke(&self, req: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            std::thread::sleep(std::time::Duration::from_millis(40));
            Err(ModelCallFailure {
                class: ProviderFailureClass::Timeout,
                record: Box::new(ModelCallRecord {
                    request_id: req.request_id,
                    purpose: req.purpose,
                    provider: "primary-timeout".to_owned(),
                    model: req.model.clone(),
                    usage: None,
                    latency_ms: 40,
                    outcome: CallOutcome::Failed(ProviderFailureClass::Timeout),
                    strict_schema: true,
                }),
                status_code: None,
                failed_wake: None,
                detail: "idle timeout".to_owned(),
                raw_text: None,
            })
        }
    }

    struct SlowStreamingBackup;
    impl ModelProvider for SlowStreamingBackup {
        fn provider_name(&self) -> &str {
            "backup-streaming"
        }
        fn invoke(&self, req: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            // Non-streaming path sleeps past the 200ms idle limit with no activity signal.
            std::thread::sleep(std::time::Duration::from_millis(480));
            ok_outcome("backup-streaming", &req.model, 5)
        }
        fn invoke_streaming_with_activity(
            &self,
            req: &ModelRequest,
            on_delta: &mut dyn FnMut(&str),
            _on_reasoning: &mut dyn FnMut(&str),
            _on_activity: &mut dyn FnMut(Option<&str>),
        ) -> Result<ModelCallSuccess, ModelCallFailure> {
            // Streams 8 chunks 60ms apart (480ms total > 2x 200ms idle limit).
            on_delta(r#"{"acts":[{"act":"act","capability_id":"chat.speak","places":["web:soul"],"payload":""#);
            for i in 0..8 {
                std::thread::sleep(std::time::Duration::from_millis(60));
                on_delta(&format!("chunk-{i} "));
            }
            on_delta(r#""}]}"#);
            ok_outcome("backup-streaming", &req.model, 5)
        }
    }

    let mut cfg = GatewayConfig::default();
    cfg.model.model = "m".to_owned();
    cfg.registry.fallback.backoff_base_ms = 0;
    let routes = ModelRoutes {
        main: RouteSpec {
            fallbacks: vec![RouteSpec {
                provider: Arc::new(SlowStreamingBackup) as Arc<dyn ModelProvider>,
                upstream_model: "m-backup".to_owned(),
                context_window: None,
                efforts: Vec::new(),
                model: "m-backup".to_owned(),
                label: "backup-streaming".to_owned(),
                fallbacks: Vec::new(),
            }],
            ..ModelRoutes::single(Arc::new(TimeoutPrimary) as Arc<dyn ModelProvider>, &cfg).main
        },
        fallback_policy: cfg.registry.fallback.clone(),
        ..ModelRoutes::single(Arc::new(ScriptedModelProvider::new()), &cfg)
    };

    let clock = Arc::new(crate::clock::SystemClock);
    let budget = DailyBudgetTracker::new(clock.now(), None);
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let mut exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    // is_live_remote() is false so grace_ms = 0 and outer wait_ms is strictly 200ms.
    exec.set_silence_timeout_ms(200);
    let mut req = sample_request(1, "m");
    req.timeout_ms = effective_model_timeout_ms(0);
    let mut sub = exec.preview().subscribe();
    exec.preview()
        .mark_eligible_for(1, req.conversation_id.clone(), "web:soul");
    let out = exec
        .execute_prepared_cancellable(req)
        .await
        .expect("backup must finish");
    assert!(
        matches!(out, Input::ModelResult { .. }),
        "actively streaming backup must not be cut off by outer idle deadline: {out:?}"
    );
    let mut saw_draft = false;
    while sub.has_next() {
        if let Some(crate::preview::PreviewEvent::Draft { .. }) = sub.recv().await {
            saw_draft = true;
            break;
        }
    }
    assert!(
        saw_draft,
        "backup route must stream preview drafts after failover"
    );
}

#[tokio::test]
async fn quick_server_error_still_retries_primary_before_failing_over() {
    use monoharness_reason::{CallOutcome, ModelCallFailure, ModelCallRecord, ProviderFailureClass};
    let mut cfg = GatewayConfig::default();
    cfg.model.model = "m".to_owned();
    cfg.registry.fallback.backoff_base_ms = 0;
    let primary = Arc::new(CountingTestProvider::new(
        "primary-500",
        [
            Err(ModelCallFailure {
                class: ProviderFailureClass::Server,
                record: Box::new(ModelCallRecord {
                    request_id: EventId::new(1),
                    purpose: ModelPurpose::Reason,
                    provider: "primary-500".to_owned(),
                    model: "m".to_owned(),
                    usage: None,
                    latency_ms: 1,
                    outcome: CallOutcome::Failed(ProviderFailureClass::Server),
                    strict_schema: true,
                }),
                status_code: Some(500),
                failed_wake: None,
                detail: "HTTP 500".to_owned(),
                raw_text: None,
            }),
            Err(ModelCallFailure {
                class: ProviderFailureClass::Server,
                record: Box::new(ModelCallRecord {
                    request_id: EventId::new(1),
                    purpose: ModelPurpose::Reason,
                    provider: "primary-500".to_owned(),
                    model: "m".to_owned(),
                    usage: None,
                    latency_ms: 1,
                    outcome: CallOutcome::Failed(ProviderFailureClass::Server),
                    strict_schema: true,
                }),
                status_code: Some(500),
                failed_wake: None,
                detail: "HTTP 500".to_owned(),
                raw_text: None,
            }),
            Err(ModelCallFailure {
                class: ProviderFailureClass::Server,
                record: Box::new(ModelCallRecord {
                    request_id: EventId::new(1),
                    purpose: ModelPurpose::Reason,
                    provider: "primary-500".to_owned(),
                    model: "m".to_owned(),
                    usage: None,
                    latency_ms: 1,
                    outcome: CallOutcome::Failed(ProviderFailureClass::Server),
                    strict_schema: true,
                }),
                status_code: Some(500),
                failed_wake: None,
                detail: "HTTP 500".to_owned(),
                raw_text: None,
            }),
        ],
    ));
    let fallback = Arc::new(CountingTestProvider::new(
        "backup-ok",
        [ok_outcome("backup-ok", "m-backup", 5)],
    ));
    let routes = ModelRoutes {
        main: RouteSpec {
            fallbacks: vec![RouteSpec {
                provider: Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                upstream_model: "m-backup".to_owned(),
                context_window: None,
                efforts: Vec::new(),
                model: "m-backup".to_owned(),
                label: "backup-ok".to_owned(),
                fallbacks: Vec::new(),
            }],
            ..ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg).main
        },
        fallback_policy: cfg.registry.fallback.clone(),
        ..ModelRoutes::single(Arc::new(ScriptedModelProvider::new()), &cfg)
    };

    let clock = Arc::new(crate::clock::SystemClock);
    let budget = DailyBudgetTracker::new(clock.now(), None);
    let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
    let exec = GatewayModelExecutor::with_routes(
        routes,
        &cfg,
        budget,
        diagnostics,
        CueRecorder::new(),
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    let out = exec
        .execute_prepared_cancellable(sample_request(1, "m"))
        .await
        .expect("backup must answer");
    assert!(matches!(out, Input::ModelResult { .. }), "{out:?}");
    assert_eq!(primary.call_models().len(), 3, "500 errors keep retries");
    assert_eq!(fallback.call_models().len(), 1);
}
