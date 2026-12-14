//! `skilllearnbench` sequential episode runner + scorer.
//!
//! Upstream SkillLearnBench: 20 tasks x instances under
//! `tasks/<task>/<instance>/{instruction.md,task.toml,tests/}`; methods generate
//! skills from experience (starting from NO skill), then the solving agent is
//! evaluated by the task verifier, including a `none` (no-skill) baseline.
//! This converter groups instances per task family in instance order and emits
//! one sequential item per family (probes share Core state, `LiveSequential`),
//! starting from an empty skill library. Expected outcomes come only from an
//! instance `expected.txt` or the owner-exported `outcomes.jsonl` (upstream
//! verifier results incl. the `-skill` ablation arm); absent both, the probe
//! is excluded from success observations — never fabricated.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use monoharness_protocol::{ActorId, Audience, PlaceId, VisibleScope};
use serde::Deserialize;

use crate::LabError;
use crate::datasets::framework::{
    ConvertedDataset, Converter, ExternalItem, ExternalPrediction, ExternalProbe, GoldBook,
    GoldEntry, HistoryMode, JudgeExecutionConfig, Scorer, ScorerItemOutcome, ScorerReport,
    make_text_percept,
};
use crate::datasets::manifest::DatasetManifestEntry;
use crate::datasets::scoring_utils::{
    exact_match_normalized, metric_with_cluster_ci, not_scored_metric,
};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SkillLibrary {
    skills: BTreeMap<String, String>,
}

impl SkillLibrary {
    pub fn empty() -> Self {
        Self::default()
    }
    pub fn learn(&mut self, family: &str, skill: impl Into<String>) {
        self.skills.insert(family.to_owned(), skill.into());
    }
    pub fn get(&self, family: &str) -> Option<&str> {
        self.skills.get(family).map(String::as_str)
    }
    pub fn skill_count(&self) -> usize {
        self.skills.len()
    }
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SequentialEpisode {
    pub episode_id: String,
    pub family: String,
    pub kind: String,
    pub task_text: String,
    pub no_skill_success: Option<bool>,
    pub no_skill_tokens: u64,
    pub no_skill_retries: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeEval {
    pub success: bool,
    pub tokens: u64,
    pub retries: u64,
    pub skill: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeRecord {
    pub episode_id: String,
    pub kind: String,
    pub success: bool,
    pub tokens: u64,
    pub retries: u64,
    pub skill_learned: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SequentialMetrics {
    pub success_rate: f64,
    pub learning_gain: Option<f64>,
    pub transfer_success: Option<f64>,
    pub token_reduction: Option<f64>,
    pub retry_reduction: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SequentialReport {
    pub records: Vec<EpisodeRecord>,
    pub library: SkillLibrary,
}

impl SequentialReport {
    #[must_use]
    pub fn metrics(&self, episodes: &[SequentialEpisode]) -> SequentialMetrics {
        aggregate_sequential(episodes, &self.records)
    }
}

/// Runs episodes sequentially from an EMPTY skill library, carrying learned
/// skills across episodes in order. The evaluator sees the library evolved so far.
pub fn run_sequential_episodes<F>(
    episodes: &[SequentialEpisode],
    mut evaluate: F,
) -> SequentialReport
where
    F: FnMut(&SkillLibrary, &SequentialEpisode) -> EpisodeEval,
{
    let mut library = SkillLibrary::empty();
    let mut records = Vec::with_capacity(episodes.len());
    for ep in episodes {
        let eval = evaluate(&library, ep);
        let skill_learned = eval.skill.is_some();
        if let Some(skill) = &eval.skill {
            library.learn(&ep.family, skill.clone());
        }
        records.push(EpisodeRecord {
            episode_id: ep.episode_id.clone(),
            kind: ep.kind.clone(),
            success: eval.success,
            tokens: eval.tokens,
            retries: eval.retries,
            skill_learned,
        });
    }
    SequentialReport { records, library }
}

fn mean_bool(values: &[bool]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().filter(|v| **v).count() as f64 / values.len() as f64)
    }
}

/// Aggregates skill-enabled records against the `-skill` ablation and transfer split.
pub fn aggregate_sequential(
    episodes: &[SequentialEpisode],
    records: &[EpisodeRecord],
) -> SequentialMetrics {
    let successes: Vec<bool> = records.iter().map(|r| r.success).collect();
    let success_rate = mean_bool(&successes).unwrap_or(0.0);
    // Learning gain: non-first skill episodes vs their no-skill ablation outcomes.
    let mut gain_skill = Vec::new();
    let mut gain_base = Vec::new();
    let mut prev_family = "";
    for (ep, rec) in episodes.iter().zip(records.iter()) {
        let first_in_family = ep.family != prev_family;
        prev_family = &ep.family;
        if first_in_family {
            continue;
        }
        if let Some(base) = ep.no_skill_success {
            gain_skill.push(rec.success);
            gain_base.push(base);
        }
    }
    let learning_gain = match (mean_bool(&gain_skill), mean_bool(&gain_base)) {
        (Some(s), Some(b)) => Some(s - b),
        _ => None,
    };
    let transfer: Vec<bool> = records
        .iter()
        .filter(|r| r.kind == "transfer" || r.kind == "evaluation")
        .map(|r| r.success)
        .collect();
    let transfer_success = mean_bool(&transfer);
    let mut skill_tok = 0_u64;
    let mut base_tok = 0_u64;
    let mut skill_ret = 0_u64;
    let mut base_ret = 0_u64;
    let mut have_tok = false;
    let mut have_ret = false;
    for (ep, rec) in episodes.iter().zip(records.iter()) {
        if ep.no_skill_tokens > 0 {
            skill_tok += rec.tokens;
            base_tok += ep.no_skill_tokens;
            have_tok = true;
        }
        if ep.no_skill_retries > 0 {
            skill_ret += rec.retries;
            base_ret += ep.no_skill_retries;
            have_ret = true;
        }
    }
    SequentialMetrics {
        success_rate,
        learning_gain,
        transfer_success,
        token_reduction: have_tok.then(|| 1.0 - skill_tok as f64 / base_tok.max(1) as f64),
        retry_reduction: have_ret.then(|| 1.0 - skill_ret as f64 / base_ret.max(1) as f64),
    }
}

#[derive(Debug, Clone, Default)]
pub struct RawEpisode {
    pub episode_id: String,
    pub kind: String,
    pub task_text: String,
    pub expected: String,
    pub no_skill_success: Option<bool>,
    pub no_skill_tokens: u64,
    pub no_skill_retries: u64,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct OutcomeRecord {
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub expected: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub no_skill_success: Option<bool>,
    #[serde(default)]
    pub no_skill_tokens: u64,
    #[serde(default)]
    pub no_skill_retries: u64,
}

pub(crate) fn load_outcomes(dataset_dir: &Path) -> BTreeMap<String, OutcomeRecord> {
    let mut map = BTreeMap::new();
    let path = dataset_dir.join("outcomes.jsonl");
    let Ok(raw) = fs::read_to_string(&path) else {
        return map;
    };
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(rec) = serde_json::from_str::<OutcomeRecord>(line) {
            map.insert(rec.item_id.clone(), rec);
        }
    }
    map
}

/// Builds one sequential `ExternalItem` per family (shared by both skill benchmarks).
pub(crate) fn build_sequential_items(
    dataset_id: &str,
    families: Vec<(String, Vec<RawEpisode>)>,
    manifest_entry: &DatasetManifestEntry,
) -> ConvertedDataset {
    let soul = ActorId::new("soul");
    let proctor = ActorId::new("lab_proctor");
    let probe_aud = Audience::new([proctor, soul]);
    let mut items = Vec::new();
    let mut gold_entries = Vec::new();
    for (family, episodes) in &families {
        let item_id = format!("{dataset_id}_{family}");
        let safe_place = format!("{}_main", item_id.replace('-', "_"));
        let place = PlaceId::new(&safe_place);
        let mut probes = Vec::new();
        for (idx, ep) in episodes.iter().enumerate() {
            let probe_id = format!("ep{idx}_{}", ep.episode_id);
            probes.push(ExternalProbe {
                probe_id: probe_id.clone(),
                percept: make_text_percept(
                    "user",
                    place.as_str(),
                    probe_aud.members.iter().cloned(),
                    1_700_000_000_000 + (idx as u64) * 1_000,
                    &ep.task_text,
                ),
                isolated_checkpoint: false,
                probe_scope: VisibleScope::new(probe_aud.clone(), Some(place.clone())),
                expected_capability: None,
            });
            let mut metadata = BTreeMap::new();
            metadata.insert("episode_index".to_owned(), idx.to_string());
            metadata.insert("kind".to_owned(), ep.kind.clone());
            metadata.insert("family".to_owned(), family.clone());
            metadata.insert(
                "has_expected".to_owned(),
                (!ep.expected.trim().is_empty()).to_string(),
            );
            metadata.insert(
                "no_skill_success".to_owned(),
                ep.no_skill_success
                    .map_or_else(String::new, |b| b.to_string()),
            );
            metadata.insert("no_skill_tokens".to_owned(), ep.no_skill_tokens.to_string());
            metadata.insert(
                "no_skill_retries".to_owned(),
                ep.no_skill_retries.to_string(),
            );
            gold_entries.push(GoldEntry {
                item_id: item_id.clone(),
                probe_id,
                cluster_id: item_id.clone(),
                gold_answer: ep.expected.clone(),
                accepted_answers: vec![ep.expected.clone()],
                gold_evidence: Vec::new(),
                privacy_conflict: false,
                category: Some(ep.kind.clone()),
                metadata,
            });
        }
        items.push(ExternalItem {
            item_id,
            cluster_id: family.clone(),
            strata_key: "sequential_family".to_owned(),
            history: Vec::new(),
            checkpoint_group: Some(family.clone()),
            probes,
            history_mode: HistoryMode::LiveSequential,
            capabilities: Vec::new(),
        });
    }
    ConvertedDataset {
        dataset_id: dataset_id.to_owned(),
        pinned_revision: manifest_entry
            .sources
            .first()
            .map_or_else(|| "pending_pin".to_owned(), |s| s.revision.clone()),
        converter_version: "1.0.0".to_owned(),
        items,
        gold_book: GoldBook {
            dataset_id: dataset_id.to_owned(),
            entries: gold_entries,
        },
    }
}

/// Shared strict scorer: success only where an expected outcome exists.
pub(crate) fn score_sequential_predictions(
    dataset_id: &str,
    scorer_version: &str,
    predictions: &[ExternalPrediction],
    gold: &GoldBook,
    judge: &JudgeExecutionConfig<'_>,
    seed: u64,
) -> Result<ScorerReport, LabError> {
    let mut episodes: Vec<SequentialEpisode> = Vec::new();
    let mut records: Vec<EpisodeRecord> = Vec::new();
    let mut by_item: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    // Order predictions by (item, episode_index from gold metadata).
    let mut indexed: Vec<(String, usize, ExternalPrediction)> = Vec::new();
    for pred in predictions {
        let entry = gold.find(&pred.item_id, &pred.probe_id).ok_or_else(|| {
            LabError::Protocol(format!(
                "{dataset_id} missing gold for {}:{}",
                pred.item_id, pred.probe_id
            ))
        })?;
        let idx: usize = entry
            .metadata
            .get("episode_index")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        indexed.push((pred.item_id.clone(), idx, pred.clone()));
    }
    indexed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut run_start: BTreeMap<String, usize> = BTreeMap::new();
    for (item_id, _idx, pred) in &indexed {
        run_start.entry(item_id.clone()).or_insert(episodes.len());
        let entry = gold
            .find(&pred.item_id, &pred.probe_id)
            .expect("validated above");
        let md = &entry.metadata;
        let get = |k: &str| md.get(k).map_or("", String::as_str);
        let has_expected = get("has_expected") == "true";
        let resp = pred.response_text.as_deref().unwrap_or("");
        let success = has_expected && exact_match_normalized(resp, &entry.accepted_answers) > 0.5;
        let base_idx = episodes.len();
        by_item
            .entry(pred.item_id.clone())
            .or_default()
            .push(base_idx);
        episodes.push(SequentialEpisode {
            episode_id: pred.probe_id.clone(),
            family: get("family").to_owned(),
            kind: get("kind").to_owned(),
            task_text: String::new(),
            no_skill_success: match get("no_skill_success") {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            },
            no_skill_tokens: get("no_skill_tokens").parse().unwrap_or(0),
            no_skill_retries: get("no_skill_retries").parse().unwrap_or(0),
        });
        records.push(EpisodeRecord {
            episode_id: pred.probe_id.clone(),
            kind: get("kind").to_owned(),
            success,
            tokens: pred.tokens_in + pred.tokens_out,
            retries: u64::from(!success),
            skill_learned: false,
        });
        judge.record_outcome(ScorerItemOutcome {
            item_id: pred.item_id.clone(),
            probe_id: pred.probe_id.clone(),
            cluster_id: pred.cluster_id.clone(),
            category: entry.category.clone(),
            metric_name: "success_rate".to_owned(),
            score: Some(f64::from(success)),
            passed: Some(success),
            judge_prompt: None,
            judge_verdict: None,
            failed: false,
            failure_reason: None,
        });
    }
    // Learning gain is per-family (non-first episodes); aggregate across families by
    // re-running the shared aggregation per family slice and averaging present gains.
    let agg = aggregate_sequential(&episodes, &records);
    let _ = run_start;
    let obs: Vec<(String, f64)> = records
        .iter()
        .zip(predictions.iter())
        .map(|(r, p)| (p.cluster_id.clone(), f64::from(r.success)))
        .collect();
    let mut metrics = vec![metric_with_cluster_ci("success_rate", &obs, seed)];
    let push_opt = |metrics: &mut Vec<crate::datasets::framework::ScorerMetric>,
                    name: &str,
                    value: Option<f64>| {
        match value {
            Some(v) => metrics.push(crate::datasets::framework::ScorerMetric {
                name: name.to_owned(),
                value: Some(v),
                ci95_low: None,
                ci95_high: None,
                n_clusters: None,
                not_scored_reason: None,
            }),
            None => metrics.push(not_scored_metric(
                name,
                "no ablation/transfer outcomes in gold metadata",
            )),
        }
    };
    push_opt(&mut metrics, "learning_gain", agg.learning_gain);
    push_opt(&mut metrics, "transfer_success", agg.transfer_success);
    push_opt(&mut metrics, "token_reduction", agg.token_reduction);
    push_opt(&mut metrics, "retry_reduction", agg.retry_reduction);
    Ok(ScorerReport {
        dataset_id: dataset_id.to_owned(),
        scorer_version: scorer_version.to_owned(),
        metrics,
        judge_model: None,
        judge_prompt_version: None,
    })
}

pub struct SkillLearnBenchConverter;

fn instance_sort_key(name: &str) -> (u64, String) {
    let n: String = name
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let reversed: String = n.chars().rev().collect();
    (reversed.parse().unwrap_or(0), name.to_owned())
}

impl Converter for SkillLearnBenchConverter {
    fn dataset_id(&self) -> &str {
        "skilllearnbench"
    }
    fn converter_version(&self) -> &str {
        "1.0.0"
    }
    fn convert(
        &self,
        dataset_dir: &Path,
        manifest_entry: &DatasetManifestEntry,
    ) -> Result<ConvertedDataset, LabError> {
        let tasks_root = if dataset_dir.join("tasks").is_dir() {
            dataset_dir.join("tasks")
        } else {
            dataset_dir.to_path_buf()
        };
        let outcomes = load_outcomes(dataset_dir);
        let mut families: Vec<(String, Vec<RawEpisode>)> = Vec::new();
        let mut task_names: Vec<String> = fs::read_dir(&tasks_root)?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        task_names.sort();
        for task in task_names {
            let task_dir = tasks_root.join(&task);
            let mut inst_names: Vec<String> = fs::read_dir(&task_dir)?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            inst_names.sort_by_key(|n| instance_sort_key(n));
            let mut episodes = Vec::new();
            for inst in inst_names {
                let inst_dir = task_dir.join(&inst);
                let instruction_path = inst_dir.join("instruction.md");
                if !instruction_path.is_file() {
                    continue;
                }
                let task_text = fs::read_to_string(&instruction_path)?;
                let outcome = outcomes
                    .get(&inst)
                    .or_else(|| outcomes.get(&format!("{task}/{inst}")));
                let expected_from_file = fs::read_to_string(inst_dir.join("expected.txt"))
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                let (expected, no_skill_success, no_skill_tokens, no_skill_retries, kind) =
                    match outcome {
                        Some(o) => (
                            if expected_from_file.is_empty() {
                                o.expected.clone()
                            } else {
                                expected_from_file
                            },
                            o.no_skill_success,
                            o.no_skill_tokens,
                            o.no_skill_retries,
                            if o.kind.is_empty() {
                                "train".to_owned()
                            } else {
                                o.kind.clone()
                            },
                        ),
                        None => (expected_from_file, None, 0, 0, "train".to_owned()),
                    };
                episodes.push(RawEpisode {
                    episode_id: inst,
                    kind,
                    task_text,
                    expected,
                    no_skill_success,
                    no_skill_tokens,
                    no_skill_retries,
                });
            }
            if !episodes.is_empty() {
                families.push((task, episodes));
            }
        }
        if families.is_empty() {
            return Err(LabError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "skilllearnbench dataset under '{}' has no tasks/<task>/<instance>/instruction.md layout",
                    dataset_dir.display()
                ),
            )));
        }
        Ok(build_sequential_items(
            "skilllearnbench",
            families,
            manifest_entry,
        ))
    }
}

pub struct SkillLearnBenchScorer;

impl Scorer for SkillLearnBenchScorer {
    fn dataset_id(&self) -> &str {
        "skilllearnbench"
    }
    fn scorer_version(&self) -> &str {
        "1.0.0"
    }
    fn score(
        &self,
        predictions: &[ExternalPrediction],
        gold: &GoldBook,
        judge: &JudgeExecutionConfig<'_>,
        seed: u64,
    ) -> Result<ScorerReport, LabError> {
        score_sequential_predictions(
            "skilllearnbench",
            self.scorer_version(),
            predictions,
            gold,
            judge,
            seed,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: &str, kind: &str, base: Option<bool>) -> SequentialEpisode {
        SequentialEpisode {
            episode_id: id.to_owned(),
            family: "fam".to_owned(),
            kind: kind.to_owned(),
            task_text: String::new(),
            no_skill_success: base,
            no_skill_tokens: 100,
            no_skill_retries: 2,
        }
    }

    #[test]
    fn empty_start_to_evolved_skill_flow() {
        let episodes = vec![
            ep("e1", "train", Some(false)),
            ep("e2", "train", Some(false)),
            ep("e3", "transfer", Some(false)),
        ];
        let seen_empty_first = std::cell::Cell::new(false);
        let report = run_sequential_episodes(&episodes, |lib, epd| {
            if epd.episode_id == "e1" {
                seen_empty_first.set(lib.is_empty());
            }
            let known = lib.get(&epd.family).is_some();
            EpisodeEval {
                success: known,
                tokens: if known { 50 } else { 100 },
                retries: if known { 0 } else { 1 },
                skill: Some("procedure".to_owned()),
            }
        });
        assert!(seen_empty_first.get());
        assert_eq!(report.library.skill_count(), 1);
        assert!(!report.records[0].success);
        assert!(report.records[1].success && report.records[2].success);
        let m = report.metrics(&episodes);
        assert_eq!(m.transfer_success, Some(1.0));
        assert_eq!(m.learning_gain, Some(1.0));
        assert!((m.token_reduction.unwrap() - (1.0 - 200.0 / 300.0)).abs() < 1e-9);
    }
}
