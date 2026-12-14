//! `skillevolbench` converter + sequential scorer.
//!
//! Upstream SkillEvolBench: 180 tasks under `benchmark/tasks/<slug>/` with
//! `task-spec.yaml` (`family_id`, `phase: learning|evaluation`, `task_index`
//! T1..T6, `role`) and `instruction.md`. Per family, T1-T3 are acquisition
//! (learning) tasks and T4-T6 are frozen evaluation tasks (context shift,
//! adversarial shortcut, composition) testing transfer of evolved skills
//! against no-skill / raw-trajectory controls. This converter groups tasks by
//! `family_id` (sorted by `task_index`) into one sequential item per family,
//! starting from an empty skill library. Expected outcomes only from an
//! instance `expected.txt` or owner-exported `outcomes.jsonl` (upstream
//! verifier + ablation arms); otherwise probes are excluded from success.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::LabError;
use crate::datasets::framework::{
    ConvertedDataset, Converter, ExternalPrediction, GoldBook, JudgeExecutionConfig, Scorer,
    ScorerReport,
};
use crate::datasets::manifest::DatasetManifestEntry;
use crate::datasets::skilllearnbench::{
    RawEpisode, build_sequential_items, load_outcomes, score_sequential_predictions,
};

pub struct SkillEvolBenchConverter;

#[derive(Debug, Default)]
struct TaskSpec {
    task_id: String,
    family_id: String,
    phase: String,
    role: String,
    task_index: u64,
}

/// Minimal top-level scalar parser for upstream `task-spec.yaml` (no YAML dep):
/// reads `key: value` lines at column 0, stripping quotes.
fn parse_task_spec(raw: &str) -> TaskSpec {
    let mut spec = TaskSpec::default();
    for line in raw.lines() {
        if line.starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches(|c| c == '\'' || c == '"');
        match key.trim() {
            "task_id" => spec.task_id = value.to_owned(),
            "family_id" => spec.family_id = value.to_owned(),
            "phase" => spec.phase = value.to_owned(),
            "role" => spec.role = value.to_owned(),
            "task_index" => spec.task_index = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    spec
}

impl Converter for SkillEvolBenchConverter {
    fn dataset_id(&self) -> &str {
        "skillevolbench"
    }
    fn converter_version(&self) -> &str {
        "1.0.0"
    }
    fn convert(
        &self,
        dataset_dir: &Path,
        manifest_entry: &DatasetManifestEntry,
    ) -> Result<ConvertedDataset, LabError> {
        let root = if dataset_dir.join("benchmark/tasks").is_dir() {
            dataset_dir.join("benchmark/tasks")
        } else if dataset_dir.join("tasks").is_dir() {
            dataset_dir.join("tasks")
        } else {
            dataset_dir.to_path_buf()
        };
        let outcomes = load_outcomes(dataset_dir);
        let mut by_family: BTreeMap<String, Vec<(u64, RawEpisode)>> = BTreeMap::new();
        let mut slugs: Vec<String> = fs::read_dir(&root)?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        slugs.sort();
        for slug in slugs {
            let dir = root.join(&slug);
            let spec_path = dir.join("task-spec.yaml");
            let instruction_path = dir.join("instruction.md");
            if !spec_path.is_file() || !instruction_path.is_file() {
                continue;
            }
            let spec = parse_task_spec(&fs::read_to_string(&spec_path)?);
            if spec.family_id.is_empty() {
                continue;
            }
            let task_text = fs::read_to_string(&instruction_path)?;
            let outcome = outcomes.get(&spec.task_id).or_else(|| outcomes.get(&slug));
            let expected_from_file = fs::read_to_string(dir.join("expected.txt"))
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            let (expected, no_skill_success, no_skill_tokens, no_skill_retries) = match outcome {
                Some(o) => (
                    if expected_from_file.is_empty() {
                        o.expected.clone()
                    } else {
                        expected_from_file
                    },
                    o.no_skill_success,
                    o.no_skill_tokens,
                    o.no_skill_retries,
                ),
                None => (expected_from_file, None, 0, 0),
            };
            // T1-T3 learning phase = train; T4-T6 evaluation phase = transfer.
            let kind = if spec.phase.eq_ignore_ascii_case("evaluation") || spec.task_index >= 4 {
                "transfer".to_owned()
            } else if spec.phase.eq_ignore_ascii_case("learning") {
                "train".to_owned()
            } else if outcome.is_some_and(|o| !o.kind.is_empty()) {
                outcome.expect("checked").kind.clone()
            } else {
                "train".to_owned()
            };
            let episode_id = if spec.task_id.is_empty() {
                slug.clone()
            } else {
                spec.task_id.clone()
            };
            by_family.entry(spec.family_id.clone()).or_default().push((
                spec.task_index,
                RawEpisode {
                    episode_id,
                    kind,
                    task_text,
                    expected,
                    no_skill_success,
                    no_skill_tokens,
                    no_skill_retries,
                },
            ));
        }
        if by_family.is_empty() {
            return Err(LabError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "skillevolbench dataset under '{}' has no benchmark/tasks/<slug>/{{task-spec.yaml,instruction.md}} layout",
                    dataset_dir.display()
                ),
            )));
        }
        let families: Vec<(String, Vec<RawEpisode>)> = by_family
            .into_iter()
            .map(|(fam, mut eps)| {
                eps.sort_by_key(|(idx, _)| *idx);
                (fam, eps.into_iter().map(|(_, e)| e).collect())
            })
            .collect();
        Ok(build_sequential_items(
            "skillevolbench",
            families,
            manifest_entry,
        ))
    }
}

pub struct SkillEvolBenchScorer;

impl Scorer for SkillEvolBenchScorer {
    fn dataset_id(&self) -> &str {
        "skillevolbench"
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
            "skillevolbench",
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

    #[test]
    fn parses_upstream_task_spec_scalars() {
        let spec = parse_task_spec(
            "schema_version: '1.0'\ntask_id: E2-LS5-T1\nfamily_id: E2-LS5\ntask_index: 1\nphase: learning\nrole: canonical\nharbor:\n  task_toml: task.toml\n",
        );
        assert_eq!(spec.task_id, "E2-LS5-T1");
        assert_eq!(spec.family_id, "E2-LS5");
        assert_eq!(spec.phase, "learning");
        assert_eq!(spec.task_index, 1);
    }
}
