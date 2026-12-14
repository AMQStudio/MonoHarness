//! Offline Self-Improving Mechanism (`SIM.json`) ledger, cross-model negative-transfer
//! classification, and Pareto candidate selection (`deep-research-report(13).md`).
//!
//! Strictly offline and deterministic: never invokes paid LLM APIs and never reads or writes
//! paths inside `lab/scenarios/sealed/`.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::LabError;
use crate::pareto::{
    ParetoCandidate, filter_undominated_candidates, is_candidate_pareto_dominated,
};
use crate::scenario::ensure_not_sealed_path;

/// Schema version written to `SIM.json` ledgers.
pub const SIM_LEDGER_SCHEMA_VERSION: &str = "1.0";

fn default_schema_version() -> String {
    SIM_LEDGER_SCHEMA_VERSION.to_owned()
}

/// Scope classification of a SIM improvement patch after cross-model evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "model", rename_all = "snake_case")]
pub enum SimModelCondition {
    /// Non-inferior across tested models with net improvement on at least one.
    Universal,
    /// Quarantined to a single model after negative transfer or single-model testing.
    ModelSpecific(String),
}

/// One candidate attempt recorded under a [`SimProblemEntry`] (preserving both accepted
/// and rejected/failed attempts for negative carry-over).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimAttemptRecord {
    pub round: u32,
    pub what: String,
    #[serde(default)]
    pub files: Vec<String>,
    pub predicted: String,
    #[serde(default)]
    pub fixed: Vec<String>,
    #[serde(default)]
    pub missed: Vec<String>,
    pub passed: u64,
    pub total: u64,
    pub e_tok: f64,
    pub cost_usd: f64,
    pub p95_latency_ms: f64,
    pub pareto_dominated: bool,
    pub accepted: bool,
    pub reason: String,
}

impl SimAttemptRecord {
    /// Converts this attempt into a [`ParetoCandidate`] identified by `label`.
    #[must_use]
    pub fn as_pareto_candidate(&self, label: impl Into<String>) -> ParetoCandidate {
        ParetoCandidate {
            id: label.into(),
            passed: self.passed,
            total: self.total,
            e_tok: self.e_tok,
            cost_usd: self.cost_usd,
            p95_latency_ms: self.p95_latency_ms,
        }
    }
}

/// Root-cause-grouped improvement problem tracked in `SIM.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimProblemEntry {
    pub id: String,
    pub root_cause: String,
    pub failure_taxonomy: String,
    pub opened_round: u32,
    pub model_condition: SimModelCondition,
    #[serde(default)]
    pub attempts: Vec<SimAttemptRecord>,
}

/// Offline `SIM.json` experiment ledger preserving positive and negative carry-over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimLedger {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    #[serde(default)]
    pub problems: Vec<SimProblemEntry>,
}

impl Default for SimLedger {
    fn default() -> Self {
        Self::new()
    }
}

/// Summary counts for a [`SimLedger`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimLedgerStatus {
    pub schema_version: String,
    pub problem_count: usize,
    pub attempt_count: usize,
    pub accepted_attempts: usize,
    pub rejected_attempts: usize,
    pub pareto_dominated_attempts: usize,
    pub universal_problems: usize,
    pub model_specific_problems: usize,
}

/// Selected undominated SIM attempt candidate for a problem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimSelectedCandidate {
    pub problem_id: String,
    pub root_cause: String,
    pub round: u32,
    pub what: String,
    pub passed: u64,
    pub total: u64,
    pub e_tok: f64,
    pub cost_usd: f64,
    pub p95_latency_ms: f64,
    pub accepted: bool,
}

impl SimLedger {
    /// Creates an empty [`SimLedger`] (`schema_version = "1.0"`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema_version: SIM_LEDGER_SCHEMA_VERSION.to_owned(),
            problems: Vec::new(),
        }
    }

    /// Loads a `SIM.json` ledger from `path`, refusing `lab/scenarios/sealed/` paths.
    pub fn load(path: &Path) -> Result<Self, LabError> {
        ensure_not_sealed_path(path)?;
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| LabError::Serialization(e.to_string()))
    }

    /// Saves this ledger as pretty JSON to `path`, refusing `lab/scenarios/sealed/` paths.
    pub fn save(&self, path: &Path) -> Result<(), LabError> {
        ensure_not_sealed_path(path)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| LabError::Serialization(e.to_string()))?;
        fs::write(path, format!("{json}\n"))?;
        Ok(())
    }

    /// Records a candidate attempt under `problem_id` (creating the problem entry when absent),
    /// gating dominance against prior attempts while preserving rejected attempts as negative
    /// carry-over.
    pub fn record_attempt(
        &mut self,
        problem_id: &str,
        root_cause: &str,
        failure_taxonomy: &str,
        model_condition: SimModelCondition,
        mut attempt: SimAttemptRecord,
    ) -> &SimProblemEntry {
        let idx = self.find_or_insert_problem_index(
            problem_id,
            root_cause,
            failure_taxonomy,
            attempt.round,
            model_condition,
        );
        let prior_candidates: Vec<ParetoCandidate> = self.problems[idx]
            .attempts
            .iter()
            .map(|a| a.as_pareto_candidate(format!("round-{}", a.round)))
            .collect();
        let cand = attempt.as_pareto_candidate(format!("round-{}", attempt.round));
        if is_candidate_pareto_dominated(&cand, &prior_candidates) {
            attempt.pareto_dominated = true;
            attempt.accepted = false;
            if attempt.reason.trim().is_empty() {
                attempt.reason = "pareto_dominated_by_prior_attempt".to_owned();
            }
        }
        self.problems[idx].attempts.push(attempt);
        &self.problems[idx]
    }

    fn find_or_insert_problem_index(
        &mut self,
        problem_id: &str,
        root_cause: &str,
        failure_taxonomy: &str,
        opened_round: u32,
        model_condition: SimModelCondition,
    ) -> usize {
        if let Some(pos) = self.problems.iter().position(|p| p.id == problem_id) {
            return pos;
        }
        let norm_root = normalize_root_cause(root_cause);
        if !norm_root.is_empty()
            && let Some(pos) = self
                .problems
                .iter()
                .position(|p| normalize_root_cause(&p.root_cause) == norm_root)
        {
            return pos;
        }
        self.problems.push(SimProblemEntry {
            id: problem_id.to_owned(),
            root_cause: root_cause.to_owned(),
            failure_taxonomy: failure_taxonomy.to_owned(),
            opened_round,
            model_condition,
            attempts: Vec::new(),
        });
        self.problems.len() - 1
    }

    /// Computes summary statistics across all problems and attempts in this ledger.
    #[must_use]
    pub fn status(&self) -> SimLedgerStatus {
        let mut attempt_count = 0usize;
        let mut accepted_attempts = 0usize;
        let mut rejected_attempts = 0usize;
        let mut pareto_dominated_attempts = 0usize;
        let mut universal_problems = 0usize;
        let mut model_specific_problems = 0usize;
        for prob in &self.problems {
            match prob.model_condition {
                SimModelCondition::Universal => universal_problems += 1,
                SimModelCondition::ModelSpecific(_) => model_specific_problems += 1,
            }
            for att in &prob.attempts {
                attempt_count += 1;
                if att.accepted {
                    accepted_attempts += 1;
                } else {
                    rejected_attempts += 1;
                }
                if att.pareto_dominated {
                    pareto_dominated_attempts += 1;
                }
            }
        }
        SimLedgerStatus {
            schema_version: self.schema_version.clone(),
            problem_count: self.problems.len(),
            attempt_count,
            accepted_attempts,
            rejected_attempts,
            pareto_dominated_attempts,
            universal_problems,
            model_specific_problems,
        }
    }

    /// Selects undominated Pareto-frontier attempts for `problem_id` (or across every problem
    /// when `problem_id` is `None`).
    #[must_use]
    pub fn select_pareto_candidates(&self, problem_id: Option<&str>) -> Vec<SimSelectedCandidate> {
        let mut out = Vec::new();
        for prob in &self.problems {
            if let Some(pid) = problem_id
                && prob.id != pid
            {
                continue;
            }
            if prob.attempts.is_empty() {
                continue;
            }
            let candidates: Vec<ParetoCandidate> = prob
                .attempts
                .iter()
                .enumerate()
                .map(|(idx, att)| att.as_pareto_candidate(idx.to_string()))
                .collect();
            let frontier = filter_undominated_candidates(&candidates);
            for item in frontier {
                let Ok(idx) = item.id.parse::<usize>() else {
                    continue;
                };
                if let Some(att) = prob.attempts.get(idx) {
                    out.push(SimSelectedCandidate {
                        problem_id: prob.id.clone(),
                        root_cause: prob.root_cause.clone(),
                        round: att.round,
                        what: att.what.clone(),
                        passed: att.passed,
                        total: att.total,
                        e_tok: att.e_tok,
                        cost_usd: att.cost_usd,
                        p95_latency_ms: att.p95_latency_ms,
                        accepted: att.accepted,
                    });
                }
            }
        }
        out
    }
}

fn normalize_root_cause(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Observed pass counts for one candidate patch on one model vs its baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTransferObservation {
    pub model: String,
    pub baseline_passed: u64,
    pub baseline_total: u64,
    pub candidate_passed: u64,
    pub candidate_total: u64,
}

impl ModelTransferObservation {
    /// Pass-rate delta (`candidate_rate - baseline_rate`).
    #[must_use]
    pub fn pass_rate_delta(&self) -> f64 {
        let base = if self.baseline_total == 0 {
            0.0
        } else {
            (self.baseline_passed as f64) / (self.baseline_total as f64)
        };
        let cand = if self.candidate_total == 0 {
            0.0
        } else {
            (self.candidate_passed as f64) / (self.candidate_total as f64)
        };
        cand - base
    }
}

/// Classifies a patch's [`SimModelCondition`] across observed models:
/// - Promotes to [`SimModelCondition::Universal`] when `>= 2` models are evaluated, none
///   regress beyond `ni_margin` (`delta >= -ni_margin`), and at least one improves (`delta > 0`).
/// - Otherwise quarantines to [`SimModelCondition::ModelSpecific`] for the strongest model
///   to prevent cross-model negative transfer.
#[must_use]
pub fn classify_model_condition(
    observations: &[ModelTransferObservation],
    ni_margin: f64,
) -> SimModelCondition {
    if observations.is_empty() {
        return SimModelCondition::Universal;
    }
    let margin = ni_margin.abs();
    let best_model = observations
        .iter()
        .max_by(|a, b| a.pass_rate_delta().total_cmp(&b.pass_rate_delta()))
        .map(|o| o.model.clone())
        .unwrap_or_default();

    if observations.len() < 2 {
        return SimModelCondition::ModelSpecific(best_model);
    }

    let all_non_inferior = observations
        .iter()
        .all(|o| o.pass_rate_delta() >= -margin - 1e-12);
    let any_improved = observations.iter().any(|o| o.pass_rate_delta() > 1e-12);
    if all_non_inferior && any_improved {
        SimModelCondition::Universal
    } else {
        SimModelCondition::ModelSpecific(best_model)
    }
}
