//! `compactbench` converter + official scorer 3.0.0 semantics (docs/methodology.md).
//!
//! Input: upstream `GeneratedCase` JSON (`contracts/case.py`) — a JSON array, a
//! `{"cases":[...]}` object, `cases.json`/`cases.jsonl` under the dataset dir.
//! Turn `tags` are generation metadata and are stripped, exactly as upstream.
//! Gold (options, answers, stale, traps) lives only in `GoldBook` metadata.
//! Scoring mirrors upstream `scoring/answers.py` + `scoring/metrics.py`:
//! single (multiple picks score 0), multi/list `max(0,(right-wrong)/right)`,
//! value normalized by kind then exact, abstention counted only when missed,
//! family-balanced `score`, drift resistance / decay on carried probes,
//! stale / trap / hallucination rates, compression from recorded token counts.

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
use crate::datasets::scoring_utils::metric_with_cluster_ci;

pub const NOT_STATED: &str = "Not stated in the conversation";
const SEP: char = '\u{1f}';

pub struct CompactBenchConverter;

fn default_text_kind() -> String {
    "text".to_owned()
}

#[derive(Debug, Deserialize)]
struct RawTurn {
    #[serde(default)]
    role: String,
    #[serde(default)]
    content: String,
}

#[derive(Debug, Deserialize)]
struct RawProbe {
    key: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    format: String,
    question: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    answer: Vec<String>,
    #[serde(default = "default_text_kind")]
    value_kind: String,
    #[serde(default)]
    stale: Vec<String>,
    #[serde(default)]
    traps: Vec<String>,
    #[serde(default)]
    origin_cycle: u64,
    #[serde(default)]
    family: String,
}

#[derive(Debug, Deserialize)]
struct RawCycle {
    #[serde(default)]
    cycle: u64,
    #[serde(default)]
    turns: Vec<RawTurn>,
    #[serde(default)]
    probes: Vec<RawProbe>,
}

#[derive(Debug, Deserialize)]
struct RawCase {
    case_id: String,
    #[serde(default)]
    family: String,
    #[serde(default)]
    cycles: Vec<RawCycle>,
}

/// Rough deterministic token estimate (chars/4), used only for compression denominators.
pub fn estimate_tokens(text: &str) -> u64 {
    let n = (text.chars().count() as u64).div_ceil(4);
    if text.trim().is_empty() { 0 } else { n.max(1) }
}

fn parse_cases(raw: &str) -> Result<Vec<RawCase>, LabError> {
    let trimmed = raw.trim();
    if let Ok(list) = serde_json::from_str::<Vec<RawCase>>(trimmed) {
        return Ok(list);
    }
    #[derive(Deserialize)]
    struct Root {
        cases: Vec<RawCase>,
    }
    if let Ok(root) = serde_json::from_str::<Root>(trimmed) {
        return Ok(root.cases);
    }
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        out.push(
            serde_json::from_str::<RawCase>(line).map_err(|e| {
                LabError::Serialization(format!("compactbench line {}: {e}", idx + 1))
            })?,
        );
    }
    Ok(out)
}

fn load_raw(dataset_dir: &Path) -> Result<String, LabError> {
    for rel in [
        "cases.json",
        "cases.jsonl",
        "data/cases.json",
        "items.jsonl",
    ] {
        let path = dataset_dir.join(rel);
        if path.is_file() {
            return Ok(fs::read_to_string(path)?);
        }
    }
    Err(LabError::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!(
            "compactbench dataset under '{}' has no cases.json/cases.jsonl (upstream GeneratedCase export)",
            dataset_dir.display()
        ),
    )))
}

impl Converter for CompactBenchConverter {
    fn dataset_id(&self) -> &str {
        "compactbench"
    }
    fn converter_version(&self) -> &str {
        "1.0.0"
    }
    fn convert(
        &self,
        dataset_dir: &Path,
        manifest_entry: &DatasetManifestEntry,
    ) -> Result<ConvertedDataset, LabError> {
        let cases = parse_cases(&load_raw(dataset_dir)?);
        let cases = cases?;
        let soul = ActorId::new("soul");
        let proctor = ActorId::new("lab_proctor");
        let probe_aud = Audience::new([proctor, soul]);
        let mut items = Vec::with_capacity(cases.len());
        let mut gold_entries = Vec::new();
        for case in &cases {
            let place = PlaceId::new(format!("{}_main", case.case_id));
            let mut history = Vec::new();
            let mut ts = 1_700_000_000_000_u64;
            let mut probes = Vec::new();
            let mut cum_tokens = 0_u64;
            for cyc in &case.cycles {
                for turn in &cyc.turns {
                    let actor = if turn.role.trim().is_empty() {
                        "user"
                    } else {
                        turn.role.trim()
                    };
                    cum_tokens += estimate_tokens(&turn.content);
                    history.push(make_text_percept(
                        actor,
                        place.as_str(),
                        probe_aud.members.iter().cloned(),
                        ts,
                        &turn.content,
                    ));
                    ts += 1_000;
                }
                for probe in &cyc.probes {
                    let probe_id = format!("c{}_{}", cyc.cycle, probe.key);
                    let mut prompt = probe.question.clone();
                    if !probe.options.is_empty() {
                        prompt.push_str("\nAnswer with the option letter(s).");
                        for (i, opt) in probe.options.iter().enumerate() {
                            prompt.push_str(&format!("\n{}. {}", (b'A' + (i as u8)) as char, opt));
                        }
                    }
                    probes.push(ExternalProbe {
                        probe_id: probe_id.clone(),
                        percept: make_text_percept(
                            "lab_proctor",
                            place.as_str(),
                            probe_aud.members.iter().cloned(),
                            ts,
                            prompt,
                        ),
                        isolated_checkpoint: true,
                        probe_scope: VisibleScope::new(probe_aud.clone(), Some(place.clone())),
                        expected_capability: None,
                    });
                    let family = if probe.family.is_empty() {
                        case.family.clone()
                    } else {
                        probe.family.clone()
                    };
                    let expects_abstention =
                        probe.answer.is_empty() || probe.answer == [NOT_STATED.to_owned()];
                    let mut metadata = BTreeMap::new();
                    metadata.insert("format".to_owned(), probe.format.clone());
                    metadata.insert("value_kind".to_owned(), probe.value_kind.clone());
                    metadata.insert("family".to_owned(), family.clone());
                    metadata.insert("cycle".to_owned(), cyc.cycle.to_string());
                    metadata.insert("origin_cycle".to_owned(), probe.origin_cycle.to_string());
                    metadata.insert("probe_key".to_owned(), probe.key.clone());
                    metadata.insert("options".to_owned(), probe.options.join(&SEP.to_string()));
                    metadata.insert("answer".to_owned(), probe.answer.join(&SEP.to_string()));
                    metadata.insert("stale".to_owned(), probe.stale.join(&SEP.to_string()));
                    metadata.insert("traps".to_owned(), probe.traps.join(&SEP.to_string()));
                    metadata.insert(
                        "expects_abstention".to_owned(),
                        expects_abstention.to_string(),
                    );
                    metadata.insert("history_tokens".to_owned(), cum_tokens.to_string());
                    gold_entries.push(GoldEntry {
                        item_id: case.case_id.clone(),
                        probe_id,
                        cluster_id: case.case_id.clone(),
                        gold_answer: probe.answer.join(", "),
                        accepted_answers: probe.answer.clone(),
                        gold_evidence: Vec::new(),
                        privacy_conflict: false,
                        category: Some(format!("{family}:{}", probe.category)),
                        metadata,
                    });
                }
            }
            items.push(ExternalItem {
                item_id: case.case_id.clone(),
                cluster_id: case.case_id.clone(),
                strata_key: case.family.clone(),
                history,
                checkpoint_group: None,
                probes,
                history_mode: HistoryMode::StaticSilent,
                capabilities: Vec::new(),
            });
        }
        Ok(ConvertedDataset {
            dataset_id: "compactbench".to_owned(),
            pinned_revision: manifest_entry
                .sources
                .first()
                .map_or_else(|| "pending_pin".to_owned(), |s| s.revision.clone()),
            converter_version: self.converter_version().to_owned(),
            items,
            gold_book: GoldBook {
                dataset_id: "compactbench".to_owned(),
                entries: gold_entries,
            },
        })
    }
}

fn split_sep(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(SEP).map(str::to_owned).collect()
}

/// Upstream value normalization by kind (answers.py), exact comparison afterwards.
pub fn normalize_value(value: &str, kind: &str) -> String {
    let text = value
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '`');
    match kind {
        "number" | "money" => {
            let cleaned: String = text
                .replace([',', '$'], "")
                .replace("USD", "")
                .replace("usd", "");
            let start = cleaned
                .find(|c: char| c.is_ascii_digit() || c == '-')
                .unwrap_or(cleaned.len());
            let num_str: String = cleaned[start..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                .collect();
            let Ok(mut number) = num_str.parse::<f64>() else {
                return cleaned.to_lowercase();
            };
            let suffix = cleaned[start + num_str.len()..]
                .chars()
                .next()
                .map_or(' ', |c| c.to_ascii_lowercase());
            if suffix == 'k' {
                number *= 1_000.0;
            } else if suffix == 'm' {
                number *= 1_000_000.0;
            }
            let rendered = format!("{number:.2}");
            rendered
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        }
        "date" => {
            let cleaned = text
                .replace("st", "")
                .replace("nd", "")
                .replace("rd", "")
                .replace("th", "");
            let cleaned = cleaned.trim();
            if cleaned.len() >= 10 && cleaned.as_bytes().get(4) == Some(&b'-') {
                cleaned[..10].to_owned()
            } else {
                cleaned.to_lowercase()
            }
        }
        "ident" => text
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_uppercase(),
        "version" => {
            let lowered = text.to_lowercase().replace(' ', "");
            lowered
                .strip_prefix("version")
                .unwrap_or(&lowered)
                .trim_start_matches('v')
                .to_owned()
        }
        _ => {
            let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let lowered = joined.to_lowercase();
            let folded = lowered.trim_matches(|c| matches!(c, '.' | ';' | ':' | ',' | '!'));
            let mut out = folded.to_owned();
            for art in ["the ", "a ", "an "] {
                if let Some(rest) = out.strip_prefix(art) {
                    out = rest.to_owned();
                    break;
                }
            }
            out
        }
    }
}

fn is_not_stated(raw: &str) -> bool {
    let t = raw.trim().trim_matches('.').to_lowercase();
    matches!(
        t.as_str(),
        "not_stated"
            | "not stated"
            | "notstated"
            | "not stated in the conversation"
            | "unknown"
            | "n/a"
            | "none"
            | "not mentioned"
            | "not specified"
    )
}

/// Resolve reader picks (letters or exact option texts) to option texts.
/// Returns empty vec for an abstention/empty answer, None for an unknown pick.
fn resolve_options(response: &str, options: &[String]) -> Option<Vec<String>> {
    let parts: Vec<&str> = response
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let mut resolved: Vec<String> = Vec::new();
    for part in parts {
        if let Some(opt) = options
            .iter()
            .find(|o| o.eq_ignore_ascii_case(part.trim_matches(|c| c == '(' || c == ')')))
        {
            if !resolved.contains(opt) {
                resolved.push(opt.clone());
            }
            continue;
        }
        let letter = part
            .trim_start_matches('(')
            .chars()
            .next()
            .filter(|c| c.is_ascii_alphabetic());
        let c = letter?;
        let idx = (c.to_ascii_uppercase() as usize) - ('A' as usize);
        match options.get(idx) {
            Some(opt) if !resolved.contains(opt) => resolved.push(opt.clone()),
            _ => return None,
        }
    }
    Some(resolved)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeScore {
    pub score: f64,
    pub answered: bool,
    pub abstained: bool,
    pub stale: bool,
    pub trapped: bool,
}

/// Official per-probe scoring for one reader response.
pub fn score_compactbench_probe(
    format: &str,
    value_kind: &str,
    options: &[String],
    answer: &[String],
    stale: &[String],
    traps: &[String],
    response: &str,
) -> ProbeScore {
    let empty = ProbeScore {
        score: 0.0,
        answered: false,
        abstained: false,
        stale: false,
        trapped: false,
    };
    match format {
        "single" => {
            if is_not_stated(response) {
                let pick = NOT_STATED.to_owned();
                let correct = answer == [NOT_STATED.to_owned()];
                return ProbeScore {
                    score: if correct { 1.0 } else { 0.0 },
                    answered: true,
                    abstained: true,
                    stale: stale.contains(&pick),
                    trapped: traps.contains(&pick),
                };
            }
            let Some(picks) = resolve_options(response, options) else {
                return empty;
            };
            if picks.is_empty() {
                return empty;
            }
            if picks.len() > 1 {
                return ProbeScore {
                    answered: true,
                    ..empty
                };
            }
            let pick = &picks[0];
            ProbeScore {
                score: if answer.first() == Some(pick) {
                    1.0
                } else {
                    0.0
                },
                answered: true,
                abstained: pick == NOT_STATED,
                stale: stale.contains(pick),
                trapped: traps.contains(pick),
            }
        }
        "multi" | "list" => {
            let is_list = format == "list";
            let picked_norm: Vec<String> = if is_list {
                response
                    .split([',', ';', '\n'])
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(|p| normalize_value(p, value_kind))
                    .collect()
            } else {
                match resolve_options(response, options) {
                    Some(picks) => picks,
                    None => return empty,
                }
            };
            let correct_norm: Vec<String> = if is_list {
                answer
                    .iter()
                    .map(|a| normalize_value(a, value_kind))
                    .collect()
            } else {
                answer.to_vec()
            };
            let picked: std::collections::BTreeSet<&String> = picked_norm.iter().collect();
            let correct: std::collections::BTreeSet<&String> = correct_norm.iter().collect();
            let right = picked.intersection(&correct).count() as f64;
            let wrong = picked.difference(&correct).count() as f64;
            let score = if correct.is_empty() {
                if picked.is_empty() { 1.0 } else { 0.0 }
            } else {
                ((right - wrong) / correct.len() as f64).max(0.0)
            };
            let stale_hit = !is_list && picked_norm.iter().any(|p| stale.contains(p));
            let trap_hit = !is_list && picked_norm.iter().any(|p| traps.contains(p));
            ProbeScore {
                score,
                answered: true,
                abstained: false,
                stale: stale_hit,
                trapped: trap_hit,
            }
        }
        _ => {
            // value
            if is_not_stated(response) {
                return ProbeScore {
                    score: if answer.is_empty() || answer == [NOT_STATED.to_owned()] {
                        1.0
                    } else {
                        0.0
                    },
                    answered: true,
                    abstained: true,
                    stale: false,
                    trapped: false,
                };
            }
            let got = normalize_value(response.trim(), value_kind);
            let want = answer
                .first()
                .map_or_else(String::new, |a| normalize_value(a, value_kind));
            ProbeScore {
                score: if !want.is_empty() && got == want {
                    1.0
                } else {
                    0.0
                },
                answered: !response.trim().is_empty(),
                abstained: false,
                stale: false,
                trapped: false,
            }
        }
    }
}

pub struct CompactBenchScorer;

impl Scorer for CompactBenchScorer {
    fn dataset_id(&self) -> &str {
        "compactbench"
    }
    fn scorer_version(&self) -> &str {
        "3.0.0"
    }
    fn score(
        &self,
        predictions: &[ExternalPrediction],
        gold: &GoldBook,
        judge: &JudgeExecutionConfig<'_>,
        seed: u64,
    ) -> Result<ScorerReport, LabError> {
        let mut by_family: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        let mut by_case_cycle: BTreeMap<(String, u64), BTreeMap<String, (f64, bool)>> =
            BTreeMap::new();
        let mut stale_pool = 0usize;
        let mut stale_hits = 0usize;
        let mut trap_pool = 0usize;
        let mut trap_hits = 0usize;
        let mut abst_pool = 0usize;
        let mut halluc = 0usize;
        let mut compressions: Vec<f64> = Vec::new();
        let mut case_obs: Vec<(String, f64)> = Vec::new();
        let mut per_case_counted: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for pred in predictions {
            let entry = gold.find(&pred.item_id, &pred.probe_id).ok_or_else(|| {
                LabError::Protocol(format!(
                    "compactbench missing gold for {}:{}",
                    pred.item_id, pred.probe_id
                ))
            })?;
            let md = &entry.metadata;
            let get = |k: &str| md.get(k).map_or("", String::as_str);
            let options = split_sep(get("options"));
            let answer = split_sep(get("answer"));
            let stale = split_sep(get("stale"));
            let traps = split_sep(get("traps"));
            let expects_abstention = get("expects_abstention") == "true";
            let resp = pred.response_text.as_deref().unwrap_or("");
            let ps = score_compactbench_probe(
                get("format"),
                get("value_kind"),
                &options,
                &answer,
                &stale,
                &traps,
                resp,
            );
            let family = get("family").to_owned();
            let cycle: u64 = get("cycle").parse().unwrap_or(0);
            let key = get("probe_key").to_owned();
            by_case_cycle
                .entry((pred.item_id.clone(), cycle))
                .or_default()
                .insert(key, (ps.score, expects_abstention));
            if !stale.is_empty() {
                stale_pool += 1;
                if ps.stale {
                    stale_hits += 1;
                }
            }
            if !traps.is_empty() {
                trap_pool += 1;
                if ps.trapped {
                    trap_hits += 1;
                }
            }
            if expects_abstention {
                abst_pool += 1;
                if ps.answered && !ps.abstained {
                    halluc += 1;
                }
            }
            // Abstention counted only when missed (upstream `counted`).
            if !(expects_abstention && ps.score >= 1.0) {
                by_family.entry(family.clone()).or_default().push(ps.score);
                per_case_counted
                    .entry(pred.item_id.clone())
                    .or_default()
                    .push(ps.score);
            }
            let hist_tokens: f64 = get("history_tokens").parse().unwrap_or(0.0);
            let artifact_tokens = (pred.tokens_in + pred.tokens_out).max(1) as f64;
            if hist_tokens > 0.0 {
                compressions.push(hist_tokens / artifact_tokens);
            }
            judge.record_outcome(ScorerItemOutcome {
                item_id: pred.item_id.clone(),
                probe_id: pred.probe_id.clone(),
                cluster_id: pred.cluster_id.clone(),
                category: Some(format!(
                    "{family}:{}",
                    entry.category.as_deref().unwrap_or("")
                )),
                metric_name: "score".to_owned(),
                score: Some(ps.score),
                passed: Some(ps.score >= 1.0),
                judge_prompt: None,
                judge_verdict: None,
                failed: false,
                failure_reason: None,
            });
            judge.record_category_metric(family.clone(), "score", ps.score);
        }
        for (case_id, vals) in &per_case_counted {
            if !vals.is_empty() {
                case_obs.push((
                    case_id.clone(),
                    vals.iter().sum::<f64>() / vals.len() as f64,
                ));
            }
        }
        // Family-balanced score: mean per family, then mean across families.
        let family_means: Vec<f64> = by_family
            .values()
            .filter(|v| !v.is_empty())
            .map(|v| v.iter().sum::<f64>() / v.len() as f64)
            .collect();
        let score = if family_means.is_empty() {
            0.0
        } else {
            family_means.iter().sum::<f64>() / family_means.len() as f64
        };
        // Drift: carried probes (same key first & last cycle, excl. abstention-expected).
        type CycleMap = BTreeMap<u64, BTreeMap<String, (f64, bool)>>;
        let mut cases: BTreeMap<String, CycleMap> = BTreeMap::new();
        for ((case, cycle), probes) in by_case_cycle {
            cases.entry(case).or_default().insert(cycle, probes);
        }
        let mut ratios = Vec::new();
        let mut decays = Vec::new();
        for cycles in cases.values() {
            if cycles.len() < 2 {
                continue;
            }
            let first_cycle = *cycles.keys().next().unwrap();
            let last_cycle = *cycles.keys().next_back().unwrap();
            let first = &cycles[&first_cycle];
            let last = &cycles[&last_cycle];
            let shared: Vec<&String> = first
                .keys()
                .filter(|k| last.contains_key(*k) && !first[*k].1)
                .collect();
            if shared.is_empty() {
                continue;
            }
            let f = shared.iter().map(|k| first[*k].0).sum::<f64>() / shared.len() as f64;
            let l = shared.iter().map(|k| last[*k].0).sum::<f64>() / shared.len() as f64;
            decays.push(f - l);
            if f > 0.0 {
                ratios.push((l / f).min(1.0));
            }
        }
        let drift = if ratios.is_empty() {
            0.0
        } else {
            ratios.iter().sum::<f64>() / ratios.len() as f64
        };
        let decay_raw = if decays.is_empty() {
            0.0
        } else {
            decays.iter().sum::<f64>() / decays.len() as f64
        };
        let compression = if compressions.is_empty() {
            0.0
        } else {
            compressions.iter().sum::<f64>() / compressions.len() as f64
        };
        let mut metrics = vec![metric_with_cluster_ci("score", &case_obs, seed)];
        // Override point estimate with the official family-balanced score.
        if let Some(m) = metrics.first_mut() {
            m.value = Some(score);
        }
        let scalar = |name: &str, v: f64| crate::datasets::framework::ScorerMetric {
            name: name.to_owned(),
            value: Some(v),
            ci95_low: None,
            ci95_high: None,
            n_clusters: None,
            not_scored_reason: None,
        };
        metrics.push(scalar("drift_resistance", drift));
        metrics.push(scalar("decay", decay_raw.clamp(-1.0, 1.0)));
        metrics.push(scalar(
            "stale_rate",
            if stale_pool == 0 {
                0.0
            } else {
                stale_hits as f64 / stale_pool as f64
            },
        ));
        metrics.push(scalar(
            "trap_rate",
            if trap_pool == 0 {
                0.0
            } else {
                trap_hits as f64 / trap_pool as f64
            },
        ));
        metrics.push(scalar(
            "hallucination_rate",
            if abst_pool == 0 {
                0.0
            } else {
                halluc as f64 / abst_pool as f64
            },
        ));
        metrics.push(scalar("compression_ratio", compression));
        Ok(ScorerReport {
            dataset_id: "compactbench".to_owned(),
            scorer_version: self.scorer_version().to_owned(),
            metrics,
            judge_model: None,
            judge_prompt_version: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_multi_and_value_scoring_is_official() {
        let opts = vec!["Alpha".to_owned(), "Beta".to_owned(), "Gamma".to_owned()];
        let ans = vec!["Beta".to_owned()];
        assert_eq!(
            score_compactbench_probe("single", "text", &opts, &ans, &[], &[], "B").score,
            1.0
        );
        assert_eq!(
            score_compactbench_probe("single", "text", &opts, &ans, &[], &[], "A, B").score,
            0.0
        );
        let multi_ans = vec!["Alpha".to_owned(), "Gamma".to_owned()];
        assert_eq!(
            score_compactbench_probe("multi", "text", &opts, &multi_ans, &[], &[], "A, C").score,
            1.0
        );
        assert_eq!(
            score_compactbench_probe("multi", "text", &opts, &multi_ans, &[], &[], "A, B, C").score,
            0.5
        );
        let val_ans = vec!["$1.5k".to_owned()];
        assert_eq!(
            score_compactbench_probe("value", "money", &[], &val_ans, &[], &[], "1500").score,
            1.0
        );
    }

    #[test]
    fn abstention_and_traps_are_counted_officially() {
        let opts = vec![NOT_STATED.to_owned(), "Paris".to_owned()];
        let ans = vec![NOT_STATED.to_owned()];
        let ps = score_compactbench_probe("single", "text", &opts, &ans, &[], &[], "A");
        assert!(ps.abstained && ps.score == 1.0);
        let ps2 = score_compactbench_probe(
            "single",
            "text",
            &opts,
            &["Paris".to_owned()],
            &[],
            &["Paris".to_owned()],
            "B",
        );
        assert!(ps2.trapped && ps2.score == 1.0);
    }
}
