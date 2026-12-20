//! Integration tests for offline eval gates (`eval-gates-and-line-budget`).

use std::process::Command;

use monoharness_conformance::eval_gates::{
    CostBaseline, EvalReport, RecallBaseline, SpeakSilentBaseline, default_eval_baselines_path,
    default_eval_fixtures_dir, run_cost_gate, run_eval_gates, run_privacy_gate, run_recall_gate,
    run_speak_silent_gate,
};
use tempfile::TempDir;

#[test]
fn eval_gates_report_schema() {
    let exe = env!("CARGO_BIN_EXE_monoharness-conformance");
    let harness = env!("CARGO_BIN_EXE_tck-core-harness");
    let tmp = TempDir::new().expect("tempdir");
    let report_path = tmp.path().join("eval_report.json");

    let out = Command::new(exe)
        .args([
            "eval",
            "--core-target",
            harness,
            "--json-report",
            report_path.to_str().unwrap(),
        ])
        .output()
        .expect("run eval subcommand");
    assert!(
        out.status.success(),
        "eval subcommand failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let raw = std::fs::read_to_string(&report_path).expect("read eval report");
    let report: EvalReport = serde_json::from_str(&raw).expect("parse EvalReport JSON");
    assert_eq!(report.schema_version, "1");
    assert!(report.passed);
    assert!(!report.updated_baseline);
    assert_eq!(report.privacy.c_must_01_status, "pass");
}

#[test]
fn eval_gate_privacy_zero_leaks() {
    let harness = env!("CARGO_BIN_EXE_tck-core-harness");
    let res = run_privacy_gate(Some(harness)).expect("run privacy gate");
    assert!(res.passed, "privacy gate failed: {}", res.detail);
    assert_eq!(res.leaks, 0);
    assert_eq!(res.c_must_01_status, "pass");
}

#[test]
fn eval_gate_recall_baseline() {
    let fixtures = default_eval_fixtures_dir();
    let baselines_path = default_eval_baselines_path();
    let report = run_eval_gates(&fixtures, &baselines_path, None, false).expect("run eval gates");
    assert!(
        report.recall.passed,
        "recall gate failed: {}",
        report.recall.detail
    );

    // Impossible baseline above actual hit@k must fail.
    let impossible = RecallBaseline {
        k: report.recall.k,
        hit_at_k: 1.01,
    };
    let fail = run_recall_gate(&fixtures, &impossible).expect("run impossible recall gate");
    assert!(!fail.passed);
}

#[test]
fn eval_gate_speak_silent_baseline() {
    let fixtures = default_eval_fixtures_dir();
    let baselines_path = default_eval_baselines_path();
    let report = run_eval_gates(&fixtures, &baselines_path, None, false).expect("run eval gates");
    assert!(
        report.speak_silent.passed,
        "speak_silent gate failed: {}",
        report.speak_silent.detail
    );

    let impossible = SpeakSilentBaseline { accuracy: 1.01 };
    let fail =
        run_speak_silent_gate(&fixtures, &impossible).expect("run impossible speak_silent gate");
    assert!(!fail.passed);
}

#[test]
fn eval_gate_cost_within_threshold() {
    let fixtures = default_eval_fixtures_dir();
    let baselines_path = default_eval_baselines_path();
    let report = run_eval_gates(&fixtures, &baselines_path, None, false).expect("run eval gates");
    assert!(
        report.cost.passed,
        "cost gate failed: {}",
        report.cost.detail
    );

    // Tight baseline where actual plan_tokens_est exceeds 105% must fail.
    let tight = CostBaseline {
        plan_tokens_est: 1,
        stable_prefix_ratio: report.cost.stable_prefix_ratio,
        model_calls: report.cost.model_calls,
    };
    let fail = run_cost_gate(&tight).expect("run tight cost gate");
    assert!(!fail.passed);

    // Impossible stable_prefix_ratio above actual must also fail.
    let unstable = CostBaseline {
        plan_tokens_est: report.cost.plan_tokens_est,
        stable_prefix_ratio: 1.1,
        model_calls: report.cost.model_calls,
    };
    let fail_prefix = run_cost_gate(&unstable).expect("run unstable prefix cost gate");
    assert!(!fail_prefix.passed);
}
