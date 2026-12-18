//! One task at a time, keyed by seed. Never pair unrelated runs by position.
use crate::metrics::{PairedAblationDelta, RunMetricsSummary, compare_paired_ablation};
use crate::pareto::{HolmComparisonResult, PairedComparisonInput, evaluate_holm_bonferroni};
use std::collections::BTreeMap;

pub struct Comparison {
    pub deltas: Vec<PairedAblationDelta>,
    pub secondary: Vec<HolmComparisonResult>,
    pub underpowered: bool,
}

pub fn compare(
    a: &BTreeMap<u64, RunMetricsSummary>,
    b: &BTreeMap<u64, RunMetricsSummary>,
    secondary: &[(&str, bool)],
) -> super::Result<Comparison> {
    if a.is_empty() || !a.keys().eq(b.keys()) {
        return Err("expected matched seeds".into());
    }
    let baseline = a.values().cloned().collect::<Vec<_>>();
    let treatment = b.values().cloned().collect::<Vec<_>>();
    let mut deltas = compare_paired_ablation(&treatment, &baseline);
    for d in &mut deltas {
        if d.n_seeds < 2 {
            d.ci95_half_width = None;
            d.within_seed_noise = true;
        }
    }
    let mut underpowered = a.len() < 3;
    let mut inputs = Vec::new();
    for &(metric, higher_is_better) in secondary {
        let value = |run: &RunMetricsSummary| run.detailed.as_ref()?.entries.get(metric)?.value;
        let (baseline_scores, monoharness_scores): (Vec<_>, Vec<_>) = baseline
            .iter()
            .zip(&treatment)
            .filter_map(|(x, y)| value(x).zip(value(y)))
            .unzip();
        if baseline_scores.len() < 3 {
            underpowered = true;
            continue;
        }
        inputs.push(PairedComparisonInput {
            metric: metric.into(),
            baseline_name: "A".into(),
            monoharness_scores,
            baseline_scores,
            higher_is_better,
            is_quality_ni_endpoint: false,
        });
    }
    Ok(Comparison {
        deltas,
        secondary: evaluate_holm_bonferroni(&inputs, 0.05, 0.0),
        underpowered,
    })
}

#[test]
fn product_stats_require_matched_seeds() {
    let run = crate::metrics::compute_run_metrics(&[], 0, 0, 0);
    let a = BTreeMap::from([(1, run.clone())]);
    let b = BTreeMap::from([(2, run)]);
    assert!(compare(&a, &b, &[]).is_err());
    let result = compare(&a, &a, &[]).unwrap();
    assert!(result.underpowered);
    let runs = |offset: u64| {
        (1..=4)
            .map(|seed| {
                let mut run = crate::metrics::compute_run_metrics(&[], 0, 0, 0);
                let mut report = crate::metrics::DetailedMetricsReport::default();
                report.entries.insert(
                    "score".into(),
                    crate::metrics::MetricReportEntry {
                        name: "score".into(),
                        row: None,
                        value: Some((seed + offset * seed) as f64),
                        unavailable_reason: None,
                        formula: "fixture".into(),
                    },
                );
                run.detailed = Some(report);
                (seed, run)
            })
            .collect()
    };
    let paired = compare(&runs(0), &runs(1), &[("score", true)]).unwrap();
    assert!(!paired.underpowered);
    assert_eq!(paired.deltas[0].mean_delta, Some(2.5));
    assert_eq!(paired.secondary[0].s_scenarios, 4);
    assert!(result.deltas.iter().all(|d| d.ci95_half_width.is_none()));
}
