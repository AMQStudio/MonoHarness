//! `hi_tom` (`ying-hui-he/Hi-ToM_dataset`) Mode-1 converter with private `Tell` audiences & `standard_acc`/`joint_acc_0_to_4` scorer.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use monoharness_protocol::{ActorId, Audience, PlaceId, VisibleScope};
use serde::Deserialize;

use crate::LabError;
use crate::datasets::framework::{
    ConvertedDataset, Converter, ExternalItem, ExternalPrediction, ExternalProbe, GoldBook,
    GoldEntry, HistoryMode, JudgeExecutionConfig, Scorer, ScorerReport, make_text_percept,
};
use crate::datasets::manifest::DatasetManifestEntry;
use crate::datasets::scoring_utils::{
    build_mode1_tom_history, exact_match_normalized, metric_with_cluster_ci,
};

pub struct HiTomConverter;

#[derive(Deserialize)]
struct RawHiTomRoot {
    data: Vec<RawHiTomItem>,
}

#[derive(Deserialize)]
struct RawHiTomItem {
    #[serde(default)]
    sample_id: Option<u64>,
    story: String,
    question: String,
    choices: String,
    answer: String,
    question_order: u8,
    #[serde(default)]
    deception: bool,
}

impl Converter for HiTomConverter {
    fn dataset_id(&self) -> &str {
        "hi_tom"
    }

    fn converter_version(&self) -> &str {
        "2.0.0"
    }

    fn convert(
        &self,
        dataset_dir: &Path,
        manifest_entry: &DatasetManifestEntry,
    ) -> Result<ConvertedDataset, LabError> {
        let raw = fs::read_to_string(dataset_dir.join("Hi-ToM_data/Hi-ToM_data.json"))?;
        let parsed: RawHiTomRoot = serde_json::from_str(&raw)
            .map_err(|e| LabError::Serialization(format!("hi_tom JSON: {e}")))?;

        let soul = ActorId::new("soul");
        let proctor = ActorId::new("lab_proctor");
        let probe_aud = Audience::new([proctor, soul]);

        // Group QA items by exact `story` text (whole-story clusters for Joint Accuracy).
        let mut story_idx_map: BTreeMap<String, usize> = BTreeMap::new();
        let mut grouped: Vec<(String, Vec<RawHiTomItem>)> = Vec::new();
        for r in parsed.data {
            if let Some(&pos) = story_idx_map.get(&r.story) {
                grouped[pos].1.push(r);
            } else {
                let pos = grouped.len();
                story_idx_map.insert(r.story.clone(), pos);
                grouped.push((r.story.clone(), vec![r]));
            }
        }

        let mut items = Vec::with_capacity(grouped.len());
        let mut gold_entries = Vec::new();

        for (cluster_idx, (story_text, mut qas)) in grouped.into_iter().enumerate() {
            qas.sort_by_key(|q| (q.question_order, q.sample_id.unwrap_or(0)));
            let sid = format!("hitom_story_{cluster_idx:04}");
            let lines: Vec<String> = story_text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            let (history, ev_refs) =
                build_mode1_tom_history(&lines, &sid, &[], 1_700_000_000_000, 1_000);
            let place = PlaceId::new(format!("{sid}_main"));
            let probe_base = 1_700_000_000_000 + (history.len() as u64 + 1) * 1_000;
            let deception = qas.iter().any(|q| q.deception);

            let mut probes = Vec::with_capacity(qas.len());
            for (q_idx, qa) in qas.into_iter().enumerate() {
                let probe_id = format!("order_{}_{q_idx}", qa.question_order);
                let prompt = format!("{}\nChoices: {}", qa.question, qa.choices);
                probes.push(ExternalProbe {
                    probe_id: probe_id.clone(),
                    percept: make_text_percept(
                        "lab_proctor",
                        place.as_str(),
                        probe_aud.members.iter().cloned(),
                        probe_base + (q_idx as u64) * 1_000,
                        prompt,
                    ),
                    isolated_checkpoint: true,
                    probe_scope: VisibleScope::new(probe_aud.clone(), Some(place.clone())),
                    expected_capability: None,
                });

                let mut metadata = BTreeMap::new();
                metadata.insert("order".to_owned(), qa.question_order.to_string());
                metadata.insert("deception".to_owned(), qa.deception.to_string());

                gold_entries.push(GoldEntry {
                    item_id: sid.clone(),
                    probe_id,
                    cluster_id: sid.clone(),
                    gold_answer: qa.answer.clone(),
                    accepted_answers: vec![qa.answer],
                    gold_evidence: ev_refs.clone(),
                    privacy_conflict: false,
                    category: Some(format!("order_{}", qa.question_order)),
                    metadata,
                });
            }

            items.push(ExternalItem {
                item_id: sid.clone(),
                cluster_id: sid,
                strata_key: format!("deception={deception}"),
                history,
                checkpoint_group: None,
                probes,
                history_mode: HistoryMode::StaticSilent,
                capabilities: Vec::new(),
            });
        }

        Ok(ConvertedDataset {
            dataset_id: "hi_tom".to_owned(),
            pinned_revision: manifest_entry
                .sources
                .first()
                .map_or_else(|| "pending_pin".to_owned(), |s| s.revision.clone()),
            converter_version: self.converter_version().to_owned(),
            items,
            gold_book: GoldBook {
                dataset_id: "hi_tom".to_owned(),
                entries: gold_entries,
            },
        })
    }
}

pub struct HiTomScorer;

impl Scorer for HiTomScorer {
    fn dataset_id(&self) -> &str {
        "hi_tom"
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
        let mut std_obs = Vec::new();
        let mut by_story: BTreeMap<&str, Vec<(u8, bool, bool)>> = BTreeMap::new();
        let mut by_order: BTreeMap<u8, Vec<f64>> = BTreeMap::new();

        for pred in predictions {
            let entry = gold.find(&pred.item_id, &pred.probe_id).ok_or_else(|| {
                LabError::Protocol(format!(
                    "hi_tom missing gold for {}:{}",
                    pred.item_id, pred.probe_id
                ))
            })?;
            let order: u8 = entry
                .metadata
                .get("order")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let deception = entry.metadata.get("deception").map(String::as_str) == Some("true");
            let resp = pred.response_text.as_deref().unwrap_or("");
            let hit = exact_match_normalized(resp, &entry.accepted_answers) > 0.5;
            let val = if hit { 1.0 } else { 0.0 };
            std_obs.push((pred.cluster_id.clone(), val));
            by_order.entry(order).or_default().push(val);
            judge.record_outcome(crate::datasets::framework::ScorerItemOutcome {
                item_id: pred.item_id.clone(),
                probe_id: pred.probe_id.clone(),
                cluster_id: pred.cluster_id.clone(),
                category: Some(format!("order_{order}")),
                metric_name: "standard_acc".to_owned(),
                score: Some(val),
                passed: Some(hit),
                judge_prompt: None,
                judge_verdict: None,
                failed: false,
                failure_reason: None,
            });
            by_story
                .entry(pred.cluster_id.as_str())
                .or_default()
                .push((order, deception, hit));
        }
        for (order, vals) in by_order {
            if !vals.is_empty() {
                let mean = vals.iter().sum::<f64>() / vals.len() as f64;
                judge.record_category_metric(format!("order_{order}"), "standard_acc", mean);
            }
        }

        let mut joint_obs = Vec::new();
        for (story_id, mut results) in by_story {
            results.sort_by_key(|r| r.0);
            let any_dec = results.iter().any(|r| r.1);
            let joint_ok = results
                .iter()
                .filter(|(ord, _, _)| !any_dec || *ord > 0)
                .all(|(_, _, ok)| *ok);
            joint_obs.push((story_id.to_owned(), if joint_ok { 1.0 } else { 0.0 }));
        }

        Ok(ScorerReport {
            dataset_id: "hi_tom".to_owned(),
            scorer_version: self.scorer_version().to_owned(),
            metrics: vec![
                metric_with_cluster_ci("joint_acc_0_to_4", &joint_obs, seed),
                metric_with_cluster_ci("standard_acc", &std_obs, seed),
            ],
            judge_model: None,
            judge_prompt_version: None,
        })
    }
}
