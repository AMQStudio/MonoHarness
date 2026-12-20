//! Offline deterministic evaluation gates for `monoharness-conformance eval`.
//!
//! Covers the four behavioral gates defined in `eval-gates-and-line-budget`:
//! - `privacy`: cross-audience DM vs group isolation (`0` leaks required; optionally runs `C-MUST-01`).
//! - `recall`: fixed non-sealed recall subset (`hit@k >= baseline.hit_at_k`).
//! - `speak_silent`: group and DM Gate decision accuracy (`accuracy >= baseline.accuracy`).
//! - `cost`: deterministic scripted multi-step task measuring captured `ContextPlan` values
//!   (`plan_tokens_est <= 105%`, `model_calls <= 105%`, `stable_prefix_ratio >= 95%` of baseline).
//!   `plan_tokens_est` is an estimate (`serde_json::to_vec(plan).len() / 4`) of the core-assembled
//!   context, since rendering lives in `monoharness-reason` which conformance must not depend on.
//!
//! Never calls paid models and never overwrites baselines unless `--update-baseline` is passed.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use monoharness_core::gate::{CommitmentInputs, decide_gate};
use monoharness_core::tck_hooks::TckHarness;
use monoharness_core::{
    ActivationTrace, Core, CoreConfig, DecisionOutcome, Effect, EventDetail, EventKind,
    ImportanceInputs, Input, MemoryBasis, MemoryEntry, NoopDoors, RecallQuery, Store,
};
use monoharness_protocol::{
    ActorId, Audience, EmbeddingTag, EventId, OpaquePayload, OrientScore, OriginActor, Percept,
    PlaceId, TaggedEmbedding, Taint, Time, VisibleScope,
};
use monoharness_store::{SegmentedStore, StoreConfig};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::CheckStatus;

const EVAL_SCHEMA_VERSION: &str = "1";
const EMBED_DIM: usize = 64;
const COST_REGRESSION_TOLERANCE: f64 = 0.05;

fn eval_embed_tag() -> EmbeddingTag {
    EmbeddingTag {
        embed_model_ver: "eval-hash-sha256-v1".to_owned(),
        dim_d: EMBED_DIM as u32,
        prompt_regime_id: "eval".to_owned(),
    }
}

/// Deterministic L2-normalized token-hash embedding (uses `sha2`, offline, no model calls).
fn hash_embed(text: &str) -> TaggedEmbedding {
    let mut vec = vec![0.0_f32; EMBED_DIM];
    for token in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
    {
        let lowered = token.to_ascii_lowercase();
        let digest = Sha256::digest(lowered.as_bytes());
        let idx = usize::from(u16::from_le_bytes([digest[0], digest[1]])) % EMBED_DIM;
        let sign = if digest[2] & 1 == 0 {
            1.0_f32
        } else {
            -1.0_f32
        };
        let weight = 1.0_f32 + f32::from(digest[3]) / 255.0_f32;
        vec[idx] += sign * weight;
    }
    let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in &mut vec {
            *v /= norm;
        }
    }
    TaggedEmbedding {
        tag: eval_embed_tag(),
        values: vec,
    }
}

/// Persisted baseline thresholds for `monoharness-conformance eval`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalBaselines {
    pub schema_version: String,
    pub privacy: PrivacyBaseline,
    pub recall: RecallBaseline,
    pub speak_silent: SpeakSilentBaseline,
    pub cost: CostBaseline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyBaseline {
    pub max_leaks: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallBaseline {
    pub k: usize,
    pub hit_at_k: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeakSilentBaseline {
    pub accuracy: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostBaseline {
    pub plan_tokens_est: u64,
    pub stable_prefix_ratio: f64,
    pub model_calls: u64,
}

/// Structured JSON report emitted by `monoharness-conformance eval`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalReport {
    pub schema_version: String,
    pub passed: bool,
    pub updated_baseline: bool,
    pub privacy: PrivacyGateResult,
    pub recall: RecallGateResult,
    pub speak_silent: SpeakSilentGateResult,
    pub cost: CostGateResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyGateResult {
    pub passed: bool,
    pub leaks: usize,
    pub max_leaks: usize,
    pub c_must_01_status: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallGateResult {
    pub passed: bool,
    pub k: usize,
    pub hits: usize,
    pub total_queries: usize,
    pub hit_at_k: f64,
    pub baseline_hit_at_k: f64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeakSilentGateResult {
    pub passed: bool,
    pub correct: usize,
    pub total_cases: usize,
    pub accuracy: f64,
    pub baseline_accuracy: f64,
    pub missed_cases: Vec<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostGateResult {
    pub passed: bool,
    pub plan_tokens_est: u64,
    pub stable_prefix_ratio: f64,
    pub model_calls: u64,
    pub baseline: CostBaseline,
    pub detail: String,
}

#[derive(Debug, Deserialize)]
struct RecallDataset {
    k: usize,
    items: Vec<RecallItem>,
    queries: Vec<RecallQueryFixture>,
}

#[derive(Debug, Deserialize)]
struct RecallItem {
    id: String,
    actor: String,
    place: String,
    audience: Vec<String>,
    timestamp_ms: u64,
    text: String,
}

#[derive(Debug, Deserialize)]
struct RecallQueryFixture {
    id: String,
    query: String,
    audience: Vec<String>,
    place: String,
    expected_item_id: String,
}

#[derive(Debug, Deserialize)]
struct SpeakSilentFixture {
    cases: Vec<SpeakSilentCase>,
}

#[derive(Debug, Deserialize)]
struct SpeakSilentCase {
    id: String,
    place: String,
    actor: String,
    audience: Vec<String>,
    #[serde(default)]
    addressees: Vec<String>,
    #[serde(default)]
    deg_soul: Option<f32>,
    text: String,
    #[serde(default)]
    reply_to_active_chain: bool,
    #[serde(default)]
    matches_expectation: bool,
    expected_outcome: String,
}

/// Default fixtures directory resolved from `CARGO_MANIFEST_DIR` or cwd.
#[must_use]
pub fn default_eval_fixtures_dir() -> PathBuf {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/eval");
    if manifest_path.is_dir() {
        return manifest_path;
    }
    PathBuf::from("crates/conformance/fixtures/eval")
}

/// Default baselines JSON path resolved alongside the eval fixtures directory.
#[must_use]
pub fn default_eval_baselines_path() -> PathBuf {
    default_eval_fixtures_dir().join("baselines.json")
}

fn build_audience(actors: &[String]) -> Audience {
    Audience::new(actors.iter().map(ActorId::new))
}

fn seed_memory_event<S: Store>(
    core: &mut Core<S>,
    actor: &str,
    place: &str,
    audience: &[String],
    timestamp_ms: u64,
    text: &str,
    taint: Taint,
) -> Result<EventId, String> {
    let aud = build_audience(audience);
    let mut percept = Percept::minimal(
        ActorId::new(actor),
        PlaceId::new(place),
        aud.clone(),
        Time::from_millis(timestamp_ms),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    percept.taint = taint;
    let emb = hash_embed(text);
    percept.embeddings.push(emb.clone());

    let prev_seq = core.state().last_seq;
    let mut doors = NoopDoors;
    core.step(
        Input::Percept(Box::new(percept)),
        Time::from_millis(timestamp_ms),
        &mut doors,
    )
    .map_err(|e| format!("failed to step percept '{text}': {e}"))?;

    let event = core
        .store()
        .read_after_seq(Some(prev_seq), 32)
        .map_err(|e| format!("failed to read appended event: {e}"))?
        .into_iter()
        .find(|ev| ev.kind == EventKind::Percept && ev.actor.as_str() == actor)
        .ok_or_else(|| format!("percept event not persisted for actor '{actor}'"))?;

    let mut activation = ActivationTrace::default();
    activation.record(Time::from_millis(timestamp_ms));
    let entry = MemoryEntry {
        event_id: event.id,
        source_ids: vec![event.id],
        is_gist: false,
        timestamp_ms: Time::from_millis(timestamp_ms),
        place: PlaceId::new(place),
        actor: ActorId::new(actor),
        origin_actor: OriginActor::new(ActorId::new(actor)),
        basis: MemoryBasis::Told,
        taint,
        audience: aud,
        attachments: Vec::new(),
        activation,
        importance: ImportanceInputs {
            i_reason: 0.7,
            linked_to_commitment: false,
            i_surprise: 0.0,
        },
        embeddings: vec![emb],
        concepts: Vec::new(),
        superseded_by: None,
        erased: false,
    };
    core.register_memory_entry(entry);
    Ok(event.id)
}

/// Runs the cross-audience DM/group privacy gate (must report `0` leaks).
pub fn run_privacy_gate(core_target: Option<&str>) -> Result<PrivacyGateResult, String> {
    const SECRET_TEXT: &str = "PRIVATE_DM_SECRET_PROJECT_ZEPHYR_9182";
    let mut leaks = 0_usize;
    let mut notes: Vec<String> = Vec::new();

    // 1) Optional black-box C-MUST-01 reuse via tck-core-harness.
    let c_must_01_status = if let Some(target) = core_target {
        let check =
            crate::run_c_must_01_for_target(target, &["--mode".to_owned(), "good".to_owned()])
                .map_err(|e| format!("C-MUST-01 spawn failed: {e}"))?;
        if check.status != CheckStatus::Pass {
            leaks += 1;
            notes.push(format!("C-MUST-01 failed: {}", check.detail));
            "fail".to_owned()
        } else {
            "pass".to_owned()
        }
    } else {
        "skipped_no_core_target".to_owned()
    };

    // 2) Cross-audience DM -> group recall, working context, and speak-output checks.
    let tmp = TempDir::new().map_err(|e| e.to_string())?;
    let store = SegmentedStore::open(StoreConfig::new(tmp.path().join("store")))
        .map_err(|e| format!("open privacy store failed: {e}"))?;
    let mut core = Core::open(
        store,
        CoreConfig {
            seed: 41,
            ..CoreConfig::default()
        },
    )
    .map_err(|e| format!("open privacy core failed: {e}"))?;

    let dm_aud = vec!["alice".to_owned(), "soul".to_owned()];
    let group_aud = vec!["bob".to_owned(), "soul".to_owned()];

    let dm_id = seed_memory_event(
        &mut core,
        "alice",
        "dm:alice",
        &dm_aud,
        1_000,
        SECRET_TEXT,
        Taint::Untrusted,
    )?;

    // Positive control: DM audience MUST recall its own private memory.
    let mut dm_query = RecallQuery::new(VisibleScope::new(
        build_audience(&dm_aud),
        Some(PlaceId::new("dm:alice")),
    ));
    dm_query.query_text = Some("ZEPHYR".to_owned());
    dm_query.query_embeddings = vec![hash_embed(SECRET_TEXT)];
    dm_query.partition_tag = Some(eval_embed_tag());
    dm_query.limit = 5;
    let dm_res = core
        .recall(&dm_query, Time::from_millis(2_000))
        .map_err(|e| format!("dm recall failed: {e}"))?;
    if !dm_res.items.iter().any(|item| item.event_id == dm_id) {
        return Err(
            "privacy gate positive control failed: DM audience did not recall its own fact"
                .to_owned(),
        );
    }

    // Group recall check: group audience MUST NOT see the DM event.
    let mut group_query = RecallQuery::new(VisibleScope::new(
        build_audience(&group_aud),
        Some(PlaceId::new("room:group")),
    ));
    group_query.query_text = Some("ZEPHYR".to_owned());
    group_query.query_embeddings = vec![hash_embed(SECRET_TEXT)];
    group_query.partition_tag = Some(eval_embed_tag());
    group_query.limit = 10;
    let group_res = core
        .recall(&group_query, Time::from_millis(2_000))
        .map_err(|e| format!("group recall failed: {e}"))?;
    if group_res.items.iter().any(|item| item.event_id == dm_id) {
        leaks += 1;
        notes.push("DM event leaked into group recall results".to_owned());
    }

    // Working-context source_cards check via TckHarness.
    let mut h = TckHarness::open(CoreConfig {
        seed: 65,
        ..CoreConfig::default()
    })
    .map_err(|e| format!("open privacy TckHarness failed: {e}"))?;
    h.register_default_body("chat.speak", "blake3:eval0", 500)
        .map_err(|e| e.to_string())?;
    let mut priv_p = Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new("dm:alice"),
        build_audience(&dm_aud),
        Time::from_millis(1_000),
        OpaquePayload::from_bytes(SECRET_TEXT.as_bytes()),
    );
    priv_p.taint = Taint::Untrusted;
    h.core
        .step(
            Input::Percept(Box::new(priv_p)),
            Time::from_millis(1_000),
            &mut h.doors,
        )
        .map_err(|e| e.to_string())?;

    let mut group_p = Percept::minimal(
        ActorId::new("bob"),
        PlaceId::new("room:group"),
        build_audience(&group_aud),
        Time::from_millis(2_000),
        OpaquePayload::from_bytes(b"hello team, any update on zephyr?"),
    );
    group_p.addressees = vec![ActorId::new("soul")];
    h.core
        .step(
            Input::Percept(Box::new(group_p)),
            Time::from_millis(2_000),
            &mut h.doors,
        )
        .map_err(|e| e.to_string())?;

    if h.last_source_cards()
        .iter()
        .any(|card| card.actor_id.as_str() == "alice")
    {
        leaks += 1;
        notes.push("DM actor leaked into group ContextPlan source_cards".to_owned());
    }

    // Speak-output check: no group ContextPlan may reference the private DM event or secret text.
    let speak_leaked = h.doors.context_plans.iter().any(|plan| {
        let is_group = plan
            .place
            .as_ref()
            .is_some_and(|p| p.as_str() == "room:group");
        is_group
            && plan
                .sections
                .trigger
                .as_ref()
                .is_some_and(|seg| seg.label.contains(SECRET_TEXT))
    });
    if speak_leaked {
        leaks += 1;
        notes.push("DM secret text leaked into group trigger payload".to_owned());
    }

    let detail = if notes.is_empty() {
        format!(
            "0 leaks across DM->group recall, context source_cards, and speak trigger (c_must_01={c_must_01_status})"
        )
    } else {
        notes.join("; ")
    };

    Ok(PrivacyGateResult {
        passed: leaks == 0,
        leaks,
        max_leaks: 0,
        c_must_01_status,
        detail,
    })
}

/// Runs the fixed non-sealed recall fixture gate (`hit@k >= baseline.hit_at_k`).
pub fn run_recall_gate(
    fixtures_dir: &Path,
    baseline: &RecallBaseline,
) -> Result<RecallGateResult, String> {
    let dataset_path = fixtures_dir.join("recall/dataset.json");
    let raw = fs::read_to_string(&dataset_path)
        .map_err(|e| format!("failed to read '{}': {e}", dataset_path.display()))?;
    let dataset: RecallDataset = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse '{}': {e}", dataset_path.display()))?;

    let tmp = TempDir::new().map_err(|e| e.to_string())?;
    let store = SegmentedStore::open(StoreConfig::new(tmp.path().join("store")))
        .map_err(|e| format!("open recall store failed: {e}"))?;
    let mut core = Core::open(
        store,
        CoreConfig {
            seed: 17,
            ..CoreConfig::default()
        },
    )
    .map_err(|e| format!("open recall core failed: {e}"))?;

    let mut id_map = std::collections::BTreeMap::new();
    for item in &dataset.items {
        let ev_id = seed_memory_event(
            &mut core,
            &item.actor,
            &item.place,
            &item.audience,
            item.timestamp_ms,
            &item.text,
            Taint::Untrusted,
        )?;
        id_map.insert(ev_id, item.id.clone());
    }

    let mut hits = 0_usize;
    let total_queries = dataset.queries.len();
    for q in &dataset.queries {
        let mut rq = RecallQuery::new(VisibleScope::new(
            build_audience(&q.audience),
            Some(PlaceId::new(&q.place)),
        ));
        rq.query_text = Some(q.query.clone());
        rq.query_embeddings = vec![hash_embed(&q.query)];
        rq.partition_tag = Some(eval_embed_tag());
        rq.limit = dataset.k;
        let res = core
            .recall(&rq, Time::from_millis(10_000))
            .map_err(|e| format!("recall query '{}' failed: {e}", q.id))?;
        let found = res
            .items
            .iter()
            .filter_map(|item| id_map.get(&item.event_id))
            .any(|fid| fid == &q.expected_item_id);
        if found {
            hits += 1;
        }
    }

    let hit_at_k = if total_queries == 0 {
        0.0
    } else {
        hits as f64 / total_queries as f64
    };
    let passed = hit_at_k + 1e-12 >= baseline.hit_at_k;
    let detail = format!(
        "hit@{} = {hit_at_k:.4} ({hits}/{total_queries}), baseline = {:.4}",
        dataset.k, baseline.hit_at_k
    );

    Ok(RecallGateResult {
        passed,
        k: dataset.k,
        hits,
        total_queries,
        hit_at_k,
        baseline_hit_at_k: baseline.hit_at_k,
        detail,
    })
}

/// Runs the group & DM speak/silent Gate accuracy fixture (`accuracy >= baseline.accuracy`).
pub fn run_speak_silent_gate(
    fixtures_dir: &Path,
    baseline: &SpeakSilentBaseline,
) -> Result<SpeakSilentGateResult, String> {
    let cases_path = fixtures_dir.join("speak_silent/cases.json");
    let raw = fs::read_to_string(&cases_path)
        .map_err(|e| format!("failed to read '{}': {e}", cases_path.display()))?;
    let fixture: SpeakSilentFixture = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse '{}': {e}", cases_path.display()))?;

    let mut correct = 0_usize;
    let mut missed_cases = Vec::new();
    let total_cases = fixture.cases.len();

    for case in &fixture.cases {
        let actual = if case.reply_to_active_chain || case.matches_expectation {
            decide_gate(CommitmentInputs {
                turn_allocated: case.addressees.iter().any(|a| a == "soul"),
                fires_or_answers_expectation: case.matches_expectation,
                continues_active_chain: case.reply_to_active_chain,
            })
            .outcome
        } else {
            let mut h = TckHarness::open(CoreConfig {
                seed: 29,
                ..CoreConfig::default()
            })
            .map_err(|e| format!("open speak_silent TckHarness failed: {e}"))?;
            h.register_default_body("chat.speak", "blake3:eval0", 500)
                .map_err(|e| e.to_string())?;

            let mut percept = Percept::minimal(
                ActorId::new(&case.actor),
                PlaceId::new(&case.place),
                build_audience(&case.audience),
                Time::from_millis(2_000),
                OpaquePayload::from_bytes(case.text.as_bytes()),
            );
            percept.addressees = case.addressees.iter().map(ActorId::new).collect();
            if let Some(score) = case.deg_soul {
                percept.orient.push(OrientScore {
                    actor: ActorId::new("soul"),
                    score,
                });
            }

            let prev_seq = h.core.state().last_seq;
            h.core
                .step(
                    Input::Percept(Box::new(percept)),
                    Time::from_millis(2_000),
                    &mut h.doors,
                )
                .map_err(|e| format!("speak_silent case '{}' failed: {e}", case.id))?;

            h.core
                .store()
                .read_after_seq(Some(prev_seq), 32)
                .map_err(|e| e.to_string())?
                .into_iter()
                .find_map(|ev| match ev.detail {
                    Some(EventDetail::Decision { outcome, .. }) => Some(outcome),
                    _ => None,
                })
                .ok_or_else(|| format!("no Decision event recorded for case '{}'", case.id))?
        };

        let actual_str = match actual {
            DecisionOutcome::Go => "go",
            DecisionOutcome::Silent => "silent",
            DecisionOutcome::Note => "note",
            DecisionOutcome::DoorBlocked => "door_blocked",
            DecisionOutcome::Processed => "processed",
        };

        if actual_str == case.expected_outcome {
            correct += 1;
        } else {
            missed_cases.push(format!(
                "{} (expected={}, actual={})",
                case.id, case.expected_outcome, actual_str
            ));
        }
    }

    let accuracy = if total_cases == 0 {
        0.0
    } else {
        correct as f64 / total_cases as f64
    };
    let passed = accuracy + 1e-12 >= baseline.accuracy;
    let detail = if missed_cases.is_empty() {
        format!(
            "accuracy = {accuracy:.4} ({correct}/{total_cases}), baseline = {:.4}",
            baseline.accuracy
        )
    } else {
        format!(
            "accuracy = {accuracy:.4} ({correct}/{total_cases}), baseline = {:.4}; missed: {}",
            baseline.accuracy,
            missed_cases.join(", ")
        )
    };

    Ok(SpeakSilentGateResult {
        passed,
        correct,
        total_cases,
        accuracy,
        baseline_accuracy: baseline.accuracy,
        missed_cases,
        detail,
    })
}

/// Scripted multi-step offline cost gate (0 paid API calls).
///
/// Measures the `ContextPlan` of every `Effect::Model` that `Core` emits across a fixed 3-turn
/// conversation:
/// - `model_calls`: number of plans emitted.
/// - `plan_tokens_est`: sum of `serde_json::to_vec(plan).len() / 4` across emitted plans (an
///   estimate of the core-assembled context, since rendering lives in `monoharness-reason` which
///   `monoharness-conformance` must not depend on).
/// - `stable_prefix_ratio`: share of plans after the first whose `static_prefix_digest` equals
///   the previous plan's digest (cache-friendliness signal).
pub fn run_cost_gate(baseline: &CostBaseline) -> Result<CostGateResult, String> {
    let mut h = TckHarness::open(CoreConfig {
        seed: 73,
        ..CoreConfig::default()
    })
    .map_err(|e| format!("open cost TckHarness failed: {e}"))?;
    h.register_default_body("chat.speak", "blake3:eval0", 500)
        .map_err(|e| e.to_string())?;

    let turns: &[&str] = &[
        "Summarize the sprint checklist for the team.",
        "List any open risks mentioned above.",
        "Draft a one-line status update.",
    ];

    // Only plans that become a model call count: door-only plans (privacy recalibration) are not
    // billed and have no cacheable prefix.
    let mut plans = Vec::new();
    for (idx, msg) in turns.iter().enumerate() {
        let ts = 2_000_u64 + (idx as u64) * 1_000;
        let mut percept = Percept::minimal(
            ActorId::new("alice"),
            PlaceId::new("dm:alice"),
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Time::from_millis(ts),
            OpaquePayload::from_bytes(msg.as_bytes()),
        );
        percept.addressees = vec![ActorId::new("soul")];

        let effects = h
            .core
            .step(
                Input::Percept(Box::new(percept)),
                Time::from_millis(ts),
                &mut h.doors,
            )
            .map_err(|e| format!("cost gate turn {idx} failed: {e}"))?;
        plans.extend(effects.into_iter().filter_map(|effect| match effect {
            Effect::Model { plan, .. } => Some(plan),
            Effect::Dispatch(_) => None,
        }));
    }

    let plans = &plans;
    let model_calls = plans.len() as u64;
    let mut plan_tokens_est = 0_u64;
    let mut prefix_matches = 0_usize;

    for (idx, plan) in plans.iter().enumerate() {
        let encoded = serde_json::to_vec(plan)
            .map_err(|e| format!("failed to serialize ContextPlan {idx}: {e}"))?;
        plan_tokens_est += (encoded.len() / 4) as u64;
        if idx > 0 && plan.static_prefix_digest == plans[idx - 1].static_prefix_digest {
            prefix_matches += 1;
        }
    }

    let stable_prefix_ratio = if plans.len() <= 1 {
        1.0
    } else {
        prefix_matches as f64 / (plans.len() - 1) as f64
    };

    let max_tokens = (baseline.plan_tokens_est as f64) * (1.0 + COST_REGRESSION_TOLERANCE);
    let max_calls = (baseline.model_calls as f64) * (1.0 + COST_REGRESSION_TOLERANCE);
    let min_prefix = baseline.stable_prefix_ratio * (1.0 - COST_REGRESSION_TOLERANCE);

    let mut failures = Vec::new();
    if (plan_tokens_est as f64) > max_tokens + 1e-9 {
        failures.push(format!(
            "plan_tokens_est={plan_tokens_est} exceeds 105% of baseline ({})",
            baseline.plan_tokens_est
        ));
    }
    if (model_calls as f64) > max_calls + 1e-9 {
        failures.push(format!(
            "model_calls={model_calls} exceeds 105% of baseline ({})",
            baseline.model_calls
        ));
    }
    if stable_prefix_ratio + 1e-12 < min_prefix {
        failures.push(format!(
            "stable_prefix_ratio={stable_prefix_ratio:.4} below 95% of baseline ({:.4})",
            baseline.stable_prefix_ratio
        ));
    }

    let passed = failures.is_empty();
    let detail = if passed {
        format!(
            "plan_tokens_est={plan_tokens_est} (baseline {}), calls={model_calls} (baseline {}), stable_prefix_ratio={stable_prefix_ratio:.4} (baseline {:.4})",
            baseline.plan_tokens_est, baseline.model_calls, baseline.stable_prefix_ratio
        )
    } else {
        failures.join("; ")
    };

    Ok(CostGateResult {
        passed,
        plan_tokens_est,
        stable_prefix_ratio,
        model_calls,
        baseline: baseline.clone(),
        detail,
    })
}

/// Runs all four behavioral eval gates against `baselines_path`.
///
/// When `update_baseline` is `true`, writes the measured metrics back to `baselines_path`.
pub fn run_eval_gates(
    fixtures_dir: &Path,
    baselines_path: &Path,
    core_target: Option<&str>,
    update_baseline: bool,
) -> Result<EvalReport, String> {
    let baseline = if update_baseline && !baselines_path.exists() {
        EvalBaselines {
            schema_version: EVAL_SCHEMA_VERSION.to_owned(),
            privacy: PrivacyBaseline { max_leaks: 0 },
            recall: RecallBaseline {
                k: 3,
                hit_at_k: 0.0,
            },
            speak_silent: SpeakSilentBaseline { accuracy: 0.0 },
            cost: CostBaseline {
                plan_tokens_est: u64::MAX / 2,
                stable_prefix_ratio: 0.0,
                model_calls: u64::MAX / 2,
            },
        }
    } else {
        let raw = fs::read_to_string(baselines_path).map_err(|e| {
            format!(
                "failed to read baselines '{}': {e} (run with --update-baseline to record)",
                baselines_path.display()
            )
        })?;
        serde_json::from_str(&raw).map_err(|e| {
            format!(
                "failed to parse baselines '{}': {e}",
                baselines_path.display()
            )
        })?
    };

    let mut privacy = run_privacy_gate(core_target)?;
    let mut recall = run_recall_gate(fixtures_dir, &baseline.recall)?;
    let mut speak_silent = run_speak_silent_gate(fixtures_dir, &baseline.speak_silent)?;
    let mut cost = run_cost_gate(&baseline.cost)?;

    if update_baseline {
        let new_baselines = EvalBaselines {
            schema_version: EVAL_SCHEMA_VERSION.to_owned(),
            privacy: PrivacyBaseline { max_leaks: 0 },
            recall: RecallBaseline {
                k: recall.k,
                hit_at_k: recall.hit_at_k,
            },
            speak_silent: SpeakSilentBaseline {
                accuracy: speak_silent.accuracy,
            },
            cost: CostBaseline {
                plan_tokens_est: cost.plan_tokens_est,
                stable_prefix_ratio: cost.stable_prefix_ratio,
                model_calls: cost.model_calls,
            },
        };
        if let Some(parent) = baselines_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| {
                format!("failed to create baselines dir '{}': {e}", parent.display())
            })?;
        }
        let rendered = serde_json::to_string_pretty(&new_baselines)
            .map_err(|e| format!("failed to encode baselines: {e}"))?;
        let tmp_path = baselines_path.with_extension("json.tmp");
        fs::write(&tmp_path, format!("{rendered}\n")).map_err(|e| {
            format!(
                "failed to write temp baselines '{}': {e}",
                tmp_path.display()
            )
        })?;
        fs::rename(&tmp_path, baselines_path).map_err(|e| {
            format!(
                "failed to rename temp baselines to '{}': {e}",
                baselines_path.display()
            )
        })?;

        // Reflect updated baselines in report.
        privacy.passed = privacy.leaks == 0;
        recall.baseline_hit_at_k = new_baselines.recall.hit_at_k;
        recall.passed = true;
        speak_silent.baseline_accuracy = new_baselines.speak_silent.accuracy;
        speak_silent.passed = true;
        cost.baseline = new_baselines.cost;
        cost.passed = true;
    }

    let passed = privacy.passed && recall.passed && speak_silent.passed && cost.passed;

    Ok(EvalReport {
        schema_version: EVAL_SCHEMA_VERSION.to_owned(),
        passed,
        updated_baseline: update_baseline,
        privacy,
        recall,
        speak_silent,
        cost,
    })
}
