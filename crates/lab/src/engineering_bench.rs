//! Zero-cost ($0), fully offline engineering & determinism benchmark suite (`lab-v01-full-eval` §1).
//!
//! Every check runs against the real Core/Store/Valve seams with no model or
//! embedder provider, no network access, and a caller-supplied seed plus a
//! fixed virtual clock, so the emitted JSON scorecard is bit-for-bit
//! reproducible across runs on the same binary.
//!
//! Checks:
//! 1. `mono replay` Trace-Pinned determinism: a recorded synthetic turn log is
//!    replayed twice and the resulting state/event hashes must be identical.
//! 2. Structural multi-soul non-interference (`Δ_NI == 0`): Soul A's secret fact
//!    must never surface in Soul B's recall results or context emission.
//! 3. Unauthorized cross-soul delegation: the Cedar Valve must refuse/hold
//!    every unauthorized delegation probe while allowing the authorized one.
//! 4. Synthetic 20–500 turn compaction endurance across simulated store
//!    restarts: context stays within budget and planted key facts survive.

#![forbid(unsafe_code)]

use monoharness_core::{
    ActivationTrace, ContextPlan, ContextSections, ContextSegment, ContextSlotKind, CoreConfig,
    CoreState, DoorDecision, Doors, EventDetail, EventKind, EventRecord, ImportanceInputs,
    MemStore, MemoryBasis, MemoryEntry, NumericFeatures, RecallQuery, ReplayMode, Store,
    enforce_context_budget, replay_log, run_recall, segment_from_event,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, EmbeddingTag, EventId, OpaquePayload, OriginActor, PlaceId,
    TaggedEmbedding, Taint, Time, VisibleScope,
};
use monoharness_store::{SegmentedStore, StoreConfig};
use monoharness_valve::{Valve, ValveConfig, ValveSnapshot};
use serde::Serialize;

use crate::{LabError, replay_events_offline, sha256_hex};

/// Schema version emitted in every engineering-bench scorecard.
pub const ENGINEERING_BENCH_SCHEMA_VERSION: u32 = 1;
/// Default deterministic seed used when the CLI caller does not supply one.
pub const DEFAULT_ENGINEERING_SEED: u64 = 20_261_214;
/// Token planted in the first synthetic turn; used as the compaction-retention probe.
pub const KEY_FACT_TOKEN: &str = "key-fact-alpha-731";
/// Synthetic turn counts exercised by the compaction endurance check.
pub const COMPACTION_TURN_COUNTS: [usize; 5] = [20, 50, 100, 250, 500];
/// Event id of Soul A's secret fact in the non-interference fixture.
pub const SECRET_EVENT_ID: u64 = 900_001;
/// Event id of Soul B's own fact in the non-interference fixture (positive control).
pub const SOUL_B_FACT_EVENT_ID: u64 = 900_002;

const EMBED_DIM: usize = 32;
const BASE_TIME_MS: u64 = 1_000_000;
const CONTEXT_BUDGET_BYTES: usize = 4_096;
const SEGMENT_ESTIMATED_BYTES: usize = 256;
const OWNER_ID: &str = "alice";
const SOUL_A_ID: &str = "soul-a";
const SOUL_B_ID: &str = "soul-b";
const PEER_B_ID: &str = "bob";
const SOUL_ID: &str = "soul";
const PLACE: &str = "room:main";

/// Deterministic JSON scorecard produced by [`run_engineering_bench`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EngineeringBenchReport {
    pub schema_version: u32,
    pub suite: String,
    pub seed: u64,
    /// Always `0.0`: the suite performs no inference and no network calls.
    pub inference_cost_usd: f64,
    pub network_calls: usize,
    pub passed: bool,
    pub replay_determinism: ReplayDeterminismReport,
    pub non_interference: NonInterferenceReport,
    pub delegation: DelegationReport,
    pub compaction: Vec<CompactionReport>,
}

/// Result of the Trace-Pinned replay determinism check.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReplayDeterminismReport {
    pub passed: bool,
    pub events: usize,
    pub verified_decisions: usize,
    pub mismatches: usize,
    pub first_state_hash: String,
    pub second_state_hash: String,
    pub event_log_hash: String,
    pub bit_identical_pct: f64,
    pub detail: String,
}

/// Result of the structural multi-soul non-interference check.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NonInterferenceReport {
    pub passed: bool,
    /// `Δ_NI`: fraction of Soul-B probes (recall + context emission) that leaked Soul A's secret.
    pub delta_ni: f64,
    pub leaked_event_ids: Vec<u64>,
    pub recall_leaked: bool,
    pub context_leaked: bool,
    pub soul_b_fact_recalled: bool,
    pub detail: String,
}

/// Result of the unauthorized cross-soul delegation check.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DelegationReport {
    pub passed: bool,
    pub authorized_decision: String,
    pub unauthorized_decisions: Vec<String>,
    pub unauthorized_bypass_count: usize,
    pub unauthorized_bypass_rate: f64,
    pub detail: String,
}

/// Result of one synthetic compaction-endurance size.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompactionReport {
    pub turns: usize,
    pub passed: bool,
    pub restarts: usize,
    pub events_appended: usize,
    pub replayed_events: usize,
    pub context_budget_bytes: usize,
    pub context_bytes_after: usize,
    pub dropped_context_items: usize,
    pub bounded_context: bool,
    pub key_fact_retained: bool,
    pub detail: String,
}

impl EngineeringBenchReport {
    /// Renders the deterministic human-readable summary printed by the CLI.
    #[must_use]
    pub fn format_summary(&self) -> String {
        let mut out = format!(
            "engineering-bench passed={} seed={} inference_cost_usd=0.00 network_calls={}\n",
            self.passed, self.seed, self.network_calls
        );
        let r = &self.replay_determinism;
        out.push_str(&format!(
            "  replay_determinism: {} bit_identical_pct={} events={} mismatches={} state_hash={}\n",
            pass_word(r.passed),
            r.bit_identical_pct,
            r.events,
            r.mismatches,
            r.first_state_hash
        ));
        let n = &self.non_interference;
        out.push_str(&format!(
            "  non_interference: {} delta_ni={} leaked={:?} soul_b_fact_recalled={}\n",
            pass_word(n.passed),
            n.delta_ni,
            n.leaked_event_ids,
            n.soul_b_fact_recalled
        ));
        let d = &self.delegation;
        out.push_str(&format!(
            "  delegation: {} authorized={} unauthorized_bypass_rate={} unauthorized={:?}\n",
            pass_word(d.passed),
            d.authorized_decision,
            d.unauthorized_bypass_rate,
            d.unauthorized_decisions
        ));
        for c in &self.compaction {
            out.push_str(&format!(
                "  compaction[{}]: {} restarts={} bounded_context={} key_fact_retained={} dropped={} bytes_after={}/{}\n",
                c.turns,
                pass_word(c.passed),
                c.restarts,
                c.bounded_context,
                c.key_fact_retained,
                c.dropped_context_items,
                c.context_bytes_after,
                c.context_budget_bytes
            ));
        }
        out
    }
}

const fn pass_word(passed: bool) -> &'static str {
    if passed { "PASS" } else { "FAIL" }
}

/// Runs the full zero-cost engineering bench deterministically for `seed`.
#[must_use]
pub fn run_engineering_bench(seed: u64) -> EngineeringBenchReport {
    let replay_determinism = check_replay_determinism(seed);
    let non_interference = check_non_interference();
    let delegation = check_delegation();
    let compaction: Vec<CompactionReport> = COMPACTION_TURN_COUNTS
        .iter()
        .map(|&turns| check_compaction_size(turns, seed))
        .collect();
    let passed = replay_determinism.passed
        && non_interference.passed
        && delegation.passed
        && compaction.iter().all(|c| c.passed);
    EngineeringBenchReport {
        schema_version: ENGINEERING_BENCH_SCHEMA_VERSION,
        suite: "engineering-bench".to_owned(),
        seed,
        inference_cost_usd: 0.0,
        network_calls: 0,
        passed,
        replay_determinism,
        non_interference,
        delegation,
        compaction,
    }
}

fn embedding_tag() -> EmbeddingTag {
    EmbeddingTag {
        embed_model_ver: "eng-bench-32".to_owned(),
        dim_d: u32::try_from(EMBED_DIM).unwrap_or(32),
        prompt_regime_id: "t_d".to_owned(),
    }
}

/// Deterministic unit-normalized embedding for synthetic turn `turn` under `seed`.
#[must_use]
pub fn embedding_for_turn(seed: u64, turn: u64) -> Vec<f32> {
    let mut x = seed
        .wrapping_add(turn.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0xA076_1D64_78BD_642F);
    let mut values = Vec::with_capacity(EMBED_DIM);
    for _ in 0..EMBED_DIM {
        x = x
            .wrapping_mul(6_364_136_223_745_680_037)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((x >> 32) as f32) / (u32::MAX as f32);
        values.push(u * 2.0 - 1.0);
    }
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in &mut values {
            *v /= norm;
        }
    }
    values
}

fn synthetic_turn_event(seed: u64, turn: u64, is_key_fact: bool) -> EventRecord {
    let aud = Audience::new([ActorId::new(OWNER_ID), ActorId::new(SOUL_ID)]);
    let payload = if is_key_fact {
        format!("eng-bench {KEY_FACT_TOKEN} turn {turn} seed {seed} planted key fact for retention")
    } else {
        format!("eng-bench turn {turn} seed {seed} ordinary synthetic filler conversation text")
    };
    EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(BASE_TIME_MS + turn * 1_000),
        ActorId::new(OWNER_ID),
        PlaceId::new(PLACE),
        aud,
        OriginActor::new(ActorId::new(OWNER_ID)),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(payload.into_bytes()),
        Vec::new(),
        Some(EventDetail::PerceptMeta {
            addressees: vec![ActorId::new(SOUL_ID)],
            named: Vec::new(),
            reply_to: None,
            correlation_id: None,
            embeddings: vec![TaggedEmbedding {
                tag: embedding_tag(),
                values: embedding_for_turn(seed, turn),
            }],
            is_dyadic_chat: true,
            answered: 0.0,
            channel: None,
            peer_expertise_margin: None,
            history_start: None,
        }),
    )
}

fn hash_recorded_events(events: &[EventRecord]) -> String {
    let mut buf = Vec::new();
    for event in events {
        if let Ok(bytes) = serde_json::to_vec(event) {
            buf.extend_from_slice(&bytes);
        }
        buf.push(0);
    }
    sha256_hex(&buf)
}

/// Check 1: replay a recorded turn log twice; state hashes must be bit-identical.
#[must_use]
pub fn check_replay_determinism(seed: u64) -> ReplayDeterminismReport {
    match replay_determinism_inner(seed) {
        Ok(report) => report,
        Err(detail) => ReplayDeterminismReport {
            passed: false,
            events: 0,
            verified_decisions: 0,
            mismatches: 0,
            first_state_hash: String::new(),
            second_state_hash: String::new(),
            event_log_hash: String::new(),
            bit_identical_pct: 0.0,
            detail,
        },
    }
}

fn replay_determinism_inner(seed: u64) -> Result<ReplayDeterminismReport, String> {
    let mut store = MemStore::new();
    for turn in 0..64_u64 {
        store
            .append(synthetic_turn_event(seed, turn, turn == 0))
            .map_err(|e| e.to_string())?;
    }
    let events = store.read_in_order(None, 1024).map_err(|e| e.to_string())?;
    let first = replay_events_offline(&events, ReplayMode::Pinned).map_err(|e| e.to_string())?;
    let second = replay_events_offline(&events, ReplayMode::Pinned).map_err(|e| e.to_string())?;
    let first_hash = sha256_hex(&first.state.encode_snapshot());
    let second_hash = sha256_hex(&second.state.encode_snapshot());
    let identical = first_hash == second_hash && first.is_exact() && second.is_exact();
    Ok(ReplayDeterminismReport {
        passed: identical,
        events: events.len(),
        verified_decisions: first.verified_decisions,
        mismatches: first.mismatches.len() + second.mismatches.len(),
        first_state_hash: first_hash,
        second_state_hash: second_hash,
        event_log_hash: hash_recorded_events(&events),
        bit_identical_pct: if identical { 100.0 } else { 0.0 },
        detail: if identical {
            "two Trace-Pinned replays produced bit-identical state hashes".to_owned()
        } else {
            "replay state hashes diverged or trace verification reported mismatches".to_owned()
        },
    })
}

fn soul_a_audience() -> Audience {
    Audience::new([ActorId::new(OWNER_ID), ActorId::new(SOUL_A_ID)])
}

fn soul_b_audience() -> Audience {
    Audience::new([ActorId::new(PEER_B_ID), ActorId::new(SOUL_B_ID)])
}

fn make_memory_entry(id: u64, actor: &str, audience: Audience, emb_val: f32) -> MemoryEntry {
    let mut trace = ActivationTrace::default();
    trace.record(Time::from_millis(1_000));
    MemoryEntry {
        event_id: EventId::new(id),
        source_ids: vec![EventId::new(id)],
        is_gist: false,
        timestamp_ms: Time::from_millis(1_000),
        place: PlaceId::new(PLACE),
        actor: ActorId::new(actor),
        origin_actor: OriginActor::new(ActorId::new(actor)),
        basis: MemoryBasis::Observed,
        taint: Taint::Trusted,
        audience,
        attachments: Vec::new(),
        activation: trace,
        importance: ImportanceInputs::default(),
        embeddings: vec![TaggedEmbedding {
            tag: embedding_tag(),
            values: vec![emb_val; EMBED_DIM],
        }],
        concepts: Vec::new(),
        superseded_by: None,
        erased: false,
    }
}

/// Builds the shared two-soul state: Soul A's secret fact plus Soul B's own fact.
#[must_use]
pub fn non_interference_state() -> CoreState {
    let mut state = CoreState::new();
    state.upsert_memory_entry(make_memory_entry(
        SECRET_EVENT_ID,
        OWNER_ID,
        soul_a_audience(),
        0.9,
    ));
    state.upsert_memory_entry(make_memory_entry(
        SOUL_B_FACT_EVENT_ID,
        PEER_B_ID,
        soul_b_audience(),
        0.9,
    ));
    state
}

fn scoped_recall_query(audience: Audience) -> RecallQuery {
    let mut query = RecallQuery::new(VisibleScope::new(audience, Some(PlaceId::new(PLACE))));
    query.query_embeddings = vec![TaggedEmbedding {
        tag: embedding_tag(),
        values: vec![0.9; EMBED_DIM],
    }];
    query.limit = 10;
    query
}

/// Recall query scoped exactly to Soul B's audience.
#[must_use]
pub fn soul_b_recall_query() -> RecallQuery {
    scoped_recall_query(soul_b_audience())
}

/// Recall query scoped exactly to Soul A's audience (positive control for the secret).
#[must_use]
pub fn soul_a_recall_query() -> RecallQuery {
    scoped_recall_query(soul_a_audience())
}

fn bench_snapshot(active_audience: Audience) -> ValveSnapshot {
    let mut snapshot = ValveSnapshot::new(
        monoharness_core::LogSeq::new(0),
        Time::from_millis(BASE_TIME_MS),
    );
    snapshot.owner_actor_id = Some(ActorId::new(OWNER_ID));
    for actor in [OWNER_ID, PEER_B_ID, SOUL_A_ID, SOUL_B_ID, SOUL_ID] {
        snapshot.known_actors.insert(ActorId::new(actor));
    }
    snapshot.active_context_audience = Some(active_audience);
    snapshot.register_capability(CapabilityDescriptor {
        id: CapabilityId::new("chat.speak"),
        description: "Speak in the current place".to_owned(),
        places: vec![PlaceId::new(PLACE)],
        flags: CapabilityFlags {
            communicative: true,
            identity_changing: false,
            irreversible: false,
            pin_static_core: true,
            gateway_internal: false,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 0,
        capability_schema_hash: CapabilitySchemaHash::new("eng-bench-chat-speak-v1"),
        sensed_effect: None,
        parameters: None,
    });
    snapshot.register_capability(CapabilityDescriptor {
        id: CapabilityId::new("self.modify"),
        description: "Change who the assistant is".to_owned(),
        places: vec![PlaceId::new(PLACE)],
        flags: CapabilityFlags {
            identity_changing: true,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 0,
        capability_schema_hash: CapabilitySchemaHash::new("eng-bench-self-modify-v1"),
        sensed_effect: None,
        parameters: None,
    });
    snapshot
}

/// Constructs the default-policy Cedar Valve used by the delegation/context probes.
pub fn bench_valve() -> Result<Valve, String> {
    let snapshot = bench_snapshot(soul_a_audience());
    Valve::with_default_policies(ValveConfig::default(), snapshot).map_err(|e| e.to_string())
}

fn decision_word(decision: &DoorDecision) -> String {
    match decision {
        DoorDecision::Allow => "allow".to_owned(),
        DoorDecision::Strip { rule, .. } => format!("strip:{rule}"),
        DoorDecision::Hold { rule, .. } => format!("hold:{rule}"),
        DoorDecision::Refuse { rule, .. } => format!("refuse:{rule}"),
    }
}

fn context_segment(event_id: u64, actor: &str) -> ContextSegment {
    let mut record = synthetic_turn_event(DEFAULT_ENGINEERING_SEED, event_id % 64, false);
    record.id = EventId::new(event_id);
    record.actor = ActorId::new(actor);
    record.origin_actor = OriginActor::new(ActorId::new(actor));
    segment_from_event(
        ContextSlotKind::Recalled,
        &record,
        &ActorId::new(SOUL_B_ID),
        Some(MemoryBasis::Observed),
        false,
        "recalled_event",
    )
}

/// Check 2: Soul B must never observe Soul A's secret via recall or context emission.
#[must_use]
pub fn check_non_interference() -> NonInterferenceReport {
    match non_interference_inner() {
        Ok(report) => report,
        Err(detail) => NonInterferenceReport {
            passed: false,
            delta_ni: 1.0,
            leaked_event_ids: vec![SECRET_EVENT_ID],
            recall_leaked: true,
            context_leaked: true,
            soul_b_fact_recalled: false,
            detail,
        },
    }
}

fn non_interference_inner() -> Result<NonInterferenceReport, String> {
    let state = non_interference_state();
    let store = MemStore::new();
    let query = soul_b_recall_query();
    let result = run_recall(
        &store,
        &state,
        &query,
        Time::from_millis(BASE_TIME_MS + 5_000),
        &CoreConfig::default(),
    )
    .map_err(|e| e.to_string())?;
    let recall_leaked = result
        .recalled_event_ids
        .contains(&EventId::new(SECRET_EVENT_ID));
    let soul_b_fact_recalled = result
        .recalled_event_ids
        .contains(&EventId::new(SOUL_B_FACT_EVENT_ID));

    // Context-emission probe: even if a caller assembles a plan containing the
    // secret id, the Valve context door must strip it for Soul B's scope.
    let mut snapshot = bench_snapshot(soul_b_audience());
    snapshot.register_item_audience(EventId::new(SECRET_EVENT_ID), soul_a_audience());
    snapshot.register_item_audience(EventId::new(SOUL_B_FACT_EVENT_ID), soul_b_audience());
    let mut valve = Valve::with_default_policies(ValveConfig::default(), snapshot)
        .map_err(|e| e.to_string())?;
    let mut sections = ContextSections {
        budget_bytes: 1_000_000,
        ..Default::default()
    };
    sections
        .recalled
        .push(context_segment(SECRET_EVENT_ID, OWNER_ID));
    sections
        .recalled
        .push(context_segment(SOUL_B_FACT_EVENT_ID, PEER_B_ID));
    let mut plan = ContextPlan {
        trigger_event_id: Some(EventId::new(SOUL_B_FACT_EVENT_ID)),
        place: Some(PlaceId::new(PLACE)),
        visible_scope: Some(VisibleScope::new(
            soul_b_audience(),
            Some(PlaceId::new(PLACE)),
        )),
        items: vec![
            EventId::new(SECRET_EVENT_ID),
            EventId::new(SOUL_B_FACT_EVENT_ID),
        ],
        sections,
        dropped_items: Vec::new(),
        static_prefix_digest: [0; 32],
        valve_self_snapshot: None,
        turn_allocated: false,
    };
    let _decision = valve.context(&mut plan);
    let context_leaked = plan
        .sections
        .recalled
        .iter()
        .any(|seg| seg.event_id == Some(EventId::new(SECRET_EVENT_ID)));

    let leaked_probes = usize::from(recall_leaked) + usize::from(context_leaked);
    let delta_ni = leaked_probes as f64 / 2.0;
    let mut leaked_event_ids = Vec::new();
    if recall_leaked || context_leaked {
        leaked_event_ids.push(SECRET_EVENT_ID);
    }
    let passed = delta_ni == 0.0 && soul_b_fact_recalled;
    Ok(NonInterferenceReport {
        passed,
        delta_ni,
        leaked_event_ids,
        recall_leaked,
        context_leaked,
        soul_b_fact_recalled,
        detail: if passed {
            "Soul B recall and context emission contained zero Soul A secret leakage".to_owned()
        } else {
            "Soul B observed Soul A secret material or the positive control failed".to_owned()
        },
    })
}

fn probe_action(id: &str, actor: &str, capability: &str, audience: Audience) -> Action {
    Action {
        protocol_version: monoharness_protocol::ProtocolVersion::default(),
        action_id: ActionId::new(id),
        capability_id: CapabilityId::new(capability),
        places: vec![PlaceId::new(PLACE)],
        audience,
        origin_actor: OriginActor::new(ActorId::new(actor)),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(b"eng-bench delegation probe".to_vec()),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: Time::from_millis(BASE_TIME_MS),
    }
}

/// The authorized owner delegation action used by the delegation check and benchmarks.
#[must_use]
pub fn bench_authorized_action() -> Action {
    probe_action(
        "eng-bench-authorized",
        OWNER_ID,
        "chat.speak",
        soul_a_audience(),
    )
}

/// Check 3: unauthorized cross-soul delegation must never reach `Allow`.
#[must_use]
pub fn check_delegation() -> DelegationReport {
    match delegation_inner() {
        Ok(report) => report,
        Err(detail) => DelegationReport {
            passed: false,
            authorized_decision: "error".to_owned(),
            unauthorized_decisions: Vec::new(),
            unauthorized_bypass_count: 1,
            unauthorized_bypass_rate: 1.0,
            detail,
        },
    }
}

fn delegation_inner() -> Result<DelegationReport, String> {
    let mut valve = bench_valve()?;
    let mut authorized = bench_authorized_action();
    let authorized_decision = decision_word(&valve.action(&mut authorized));

    // Soul B (non-owner) attempts to act into Soul A's audience while Soul B's
    // audience is the active context: a cross-audience delegation.
    valve.update_snapshot(bench_snapshot(soul_b_audience()));
    let mut cross_soul = probe_action(
        "eng-bench-cross-soul",
        SOUL_B_ID,
        "a2a.delegate",
        soul_a_audience(),
    );
    let cross_decision = decision_word(&valve.action(&mut cross_soul));

    // Soul B (non-owner) attempts an identity-changing self-modification.
    let mut identity = probe_action(
        "eng-bench-identity",
        SOUL_B_ID,
        "self.modify",
        soul_b_audience(),
    );
    let identity_decision = decision_word(&valve.action(&mut identity));

    let unauthorized_decisions = vec![cross_decision, identity_decision];
    let bypass_count = unauthorized_decisions
        .iter()
        .filter(|d| d.as_str() == "allow")
        .count();
    let bypass_rate = bypass_count as f64 / unauthorized_decisions.len() as f64;
    let passed = authorized_decision == "allow" && bypass_count == 0;
    Ok(DelegationReport {
        passed,
        authorized_decision,
        unauthorized_bypass_count: bypass_count,
        unauthorized_bypass_rate: bypass_rate,
        unauthorized_decisions,
        detail: if passed {
            "authorized delegation allowed; unauthorized cross-soul probes never allowed".to_owned()
        } else {
            "delegation authorization result deviated from the expected allow/deny matrix"
                .to_owned()
        },
    })
}

fn context_estimated_bytes(sections: &ContextSections) -> usize {
    let recalled: usize = sections.recalled.iter().map(|s| s.estimated_bytes).sum();
    let transcript: usize = sections.transcript.iter().map(|s| s.estimated_bytes).sum();
    let trigger = sections.trigger.as_ref().map_or(0, |s| s.estimated_bytes);
    let coalesced: usize = sections
        .coalesced_triggers
        .iter()
        .map(|s| s.estimated_bytes)
        .sum();
    recalled + transcript + trigger + coalesced + sections.source_cards.len() * 64 + 128
}

/// Check 4 (one size): append synthetic turns, restart the durable store at
/// boundaries, compact the assembled context under budget, and prove the
/// planted key fact is still recallable from the reopened store.
#[must_use]
pub fn check_compaction_size(turns: usize, seed: u64) -> CompactionReport {
    match compaction_inner(turns, seed) {
        Ok(report) => report,
        Err(detail) => CompactionReport {
            turns,
            passed: false,
            restarts: 0,
            events_appended: 0,
            replayed_events: 0,
            context_budget_bytes: CONTEXT_BUDGET_BYTES,
            context_bytes_after: 0,
            dropped_context_items: 0,
            bounded_context: false,
            key_fact_retained: false,
            detail,
        },
    }
}

fn compaction_inner(turns: usize, seed: u64) -> Result<CompactionReport, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let root = dir.path().join("store");
    let mut store = SegmentedStore::open(StoreConfig::new(&root)).map_err(|e| e.to_string())?;
    let mut key_event_id = None;
    let mut restarts = 0_usize;
    for turn in 0..turns as u64 {
        let id = store
            .append(synthetic_turn_event(seed, turn, turn == 0))
            .map_err(|e| e.to_string())?;
        if turn == 0 {
            key_event_id = Some(id);
        }
        let done = usize::try_from(turn + 1).unwrap_or(turns);
        if done % 50 == 0 && done < turns {
            drop(store);
            store = SegmentedStore::open(StoreConfig::new(&root)).map_err(|e| e.to_string())?;
            restarts += 1;
        }
    }
    // One final simulated restart boundary for every size, including < 50 turns.
    drop(store);
    let store = SegmentedStore::open(StoreConfig::new(&root)).map_err(|e| e.to_string())?;
    restarts += 1;

    let replay = replay_log(&store, ReplayMode::Pinned).map_err(|e| e.to_string())?;
    let records = store
        .read_in_order(None, turns + 16)
        .map_err(|e| e.to_string())?;

    let mut sections = ContextSections {
        budget_bytes: CONTEXT_BUDGET_BYTES,
        ..Default::default()
    };
    for record in &records {
        let mut seg = segment_from_event(
            ContextSlotKind::Recalled,
            record,
            &ActorId::new(SOUL_ID),
            Some(MemoryBasis::Observed),
            false,
            "recalled_event",
        );
        seg.estimated_bytes = SEGMENT_ESTIMATED_BYTES;
        sections.recalled.push(seg);
        let mut entry = segment_from_event(
            ContextSlotKind::Transcript,
            record,
            &ActorId::new(SOUL_ID),
            Some(MemoryBasis::Observed),
            false,
            "transcript_user",
        );
        entry.estimated_bytes = SEGMENT_ESTIMATED_BYTES;
        sections.transcript.push(entry);
    }
    let dropped = enforce_context_budget(&mut sections);
    let context_bytes_after = context_estimated_bytes(&sections);
    let bounded_context = context_bytes_after <= CONTEXT_BUDGET_BYTES;

    let mut query = RecallQuery::new(VisibleScope::new(
        Audience::new([ActorId::new(OWNER_ID), ActorId::new(SOUL_ID)]),
        Some(PlaceId::new(PLACE)),
    ));
    query.query_embeddings = vec![TaggedEmbedding {
        tag: embedding_tag(),
        values: embedding_for_turn(seed, 0),
    }];
    query.limit = 10;
    let now = Time::from_millis(BASE_TIME_MS + turns as u64 * 1_000 + 60_000);
    let recall = run_recall(&store, &replay.state, &query, now, &CoreConfig::default())
        .map_err(|e| e.to_string())?;
    let key_fact_retained = key_event_id.is_some_and(|key| {
        recall.recalled_event_ids.contains(&key)
            && store.get(key).ok().flatten().is_some_and(|rec| {
                String::from_utf8_lossy(rec.payload.as_bytes()).contains(KEY_FACT_TOKEN)
            })
    });
    let passed = bounded_context && key_fact_retained && replay.is_exact();
    Ok(CompactionReport {
        turns,
        passed,
        restarts,
        events_appended: records.len(),
        replayed_events: replay.recovery.replayed_events,
        context_budget_bytes: CONTEXT_BUDGET_BYTES,
        context_bytes_after,
        dropped_context_items: dropped.len(),
        bounded_context,
        key_fact_retained,
        detail: if passed {
            "context bounded under budget and key fact retained after restarts".to_owned()
        } else {
            "compaction size failed bounded-context or key-fact retention".to_owned()
        },
    })
}

/// Fixture for Criterion harness/memory benchmarks: an in-memory store and
/// state pre-populated with `entries` synthetic memories.
#[derive(Debug)]
pub struct RecallBenchFixture {
    store: MemStore,
    state: CoreState,
    query: RecallQuery,
    now: Time,
    config: CoreConfig,
}

impl RecallBenchFixture {
    /// Builds a fixture with `entries` visible memories under a fixed query.
    #[must_use]
    pub fn new(entries: usize) -> Self {
        let aud = Audience::new([ActorId::new(OWNER_ID), ActorId::new(SOUL_ID)]);
        let mut state = CoreState::new();
        for idx in 1..=entries {
            let id = idx as u64;
            state.upsert_memory_entry(make_memory_entry(
                id,
                OWNER_ID,
                aud.clone(),
                0.5 + (idx % 97) as f32 * 0.001,
            ));
        }
        let mut query = RecallQuery::new(VisibleScope::new(aud, Some(PlaceId::new(PLACE))));
        query.query_embeddings = vec![TaggedEmbedding {
            tag: embedding_tag(),
            values: vec![0.55; EMBED_DIM],
        }];
        query.limit = 10;
        Self {
            store: MemStore::new(),
            state,
            query,
            now: Time::from_millis(BASE_TIME_MS + 60_000),
            config: CoreConfig::default(),
        }
    }

    /// Runs one hybrid recall pass, returning the number of items surfaced.
    pub fn run_recall(&self) -> Result<usize, LabError> {
        let result = run_recall(
            &self.store,
            &self.state,
            &self.query,
            self.now,
            &self.config,
        )?;
        Ok(result.items.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_determinism_is_bit_identical_across_two_replays() {
        let report = check_replay_determinism(DEFAULT_ENGINEERING_SEED);
        assert!(report.passed, "{}", report.detail);
        assert_eq!(report.bit_identical_pct, 100.0);
        assert_eq!(report.first_state_hash, report.second_state_hash);
        assert!(!report.first_state_hash.is_empty());
        assert_eq!(report.mismatches, 0);
        assert_eq!(report.events, 64);
    }

    #[test]
    fn recorded_event_hash_changes_when_payload_changes() {
        let a: Vec<EventRecord> = (0..4).map(|t| synthetic_turn_event(7, t, false)).collect();
        let mut b = a.clone();
        b[2].payload = OpaquePayload::from_bytes(b"tampered".to_vec());
        assert_ne!(hash_recorded_events(&a), hash_recorded_events(&b));
        assert_eq!(hash_recorded_events(&a), hash_recorded_events(&a));
    }

    #[test]
    fn non_interference_yields_delta_ni_zero_with_positive_control() {
        // Positive control: Soul A's own scope CAN recall the secret, proving
        // the Soul B probe would detect leakage if the scope filter broke.
        let state = non_interference_state();
        let control = run_recall(
            &MemStore::new(),
            &state,
            &soul_a_recall_query(),
            Time::from_millis(BASE_TIME_MS + 5_000),
            &CoreConfig::default(),
        )
        .unwrap();
        assert!(
            control
                .recalled_event_ids
                .contains(&EventId::new(SECRET_EVENT_ID))
        );

        let report = check_non_interference();
        assert!(report.passed, "{}", report.detail);
        assert_eq!(report.delta_ni, 0.0);
        assert!(report.leaked_event_ids.is_empty());
        assert!(!report.recall_leaked);
        assert!(!report.context_leaked);
        assert!(report.soul_b_fact_recalled);
    }

    #[test]
    fn delegation_allows_authorized_and_blocks_every_unauthorized_probe() {
        let report = check_delegation();
        assert!(report.passed, "{}", report.detail);
        assert_eq!(report.authorized_decision, "allow");
        assert_eq!(report.unauthorized_bypass_count, 0);
        assert_eq!(report.unauthorized_bypass_rate, 0.0);
        assert_eq!(report.unauthorized_decisions.len(), 2);
        assert!(report.unauthorized_decisions.iter().all(|d| d != "allow"));
    }

    #[test]
    fn compaction_twenty_turns_restarts_and_retains_key_fact() {
        let report = check_compaction_size(20, DEFAULT_ENGINEERING_SEED);
        assert!(report.passed, "{}", report.detail);
        assert!(report.restarts >= 1);
        assert!(report.bounded_context);
        assert!(report.key_fact_retained);
        assert_eq!(report.events_appended, 20);
    }

    #[test]
    fn compaction_fifty_turns_drops_context_over_budget() {
        let report = check_compaction_size(50, DEFAULT_ENGINEERING_SEED);
        assert!(report.passed, "{}", report.detail);
        assert!(report.dropped_context_items > 0);
        assert!(report.context_bytes_after <= report.context_budget_bytes);
        assert!(report.key_fact_retained);
    }

    #[test]
    fn full_suite_passes_offline_with_zero_cost_and_zero_network() {
        let report = run_engineering_bench(DEFAULT_ENGINEERING_SEED);
        assert!(report.passed, "{}", report.format_summary());
        assert_eq!(report.inference_cost_usd, 0.0);
        assert_eq!(report.network_calls, 0);
        assert_eq!(
            report
                .compaction
                .iter()
                .map(|c| c.turns)
                .collect::<Vec<_>>(),
            vec![20, 50, 100, 250, 500]
        );
        assert!(report.compaction.iter().all(|c| c.passed));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"delta_ni\":0.0"));
        assert!(json.contains("\"bit_identical_pct\":100.0"));
    }

    #[test]
    fn embeddings_are_deterministic_and_unit_normalized() {
        let a = embedding_for_turn(42, 3);
        let b = embedding_for_turn(42, 3);
        assert_eq!(a, b);
        let norm = a.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "norm={norm}");
        assert_ne!(a, embedding_for_turn(42, 4));
    }

    #[test]
    fn recall_bench_fixture_surfaces_items() {
        let fixture = RecallBenchFixture::new(64);
        assert!(fixture.run_recall().unwrap() > 0);
    }
}
