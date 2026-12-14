//! Adapter conformance, baseline parity, Tool RAG scaling, `1/n` band,
//! Holm-Bonferroni, and Convex Pareto scorecard tests (Core 11.3, 11.4).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use monoharness_core::CoreConfig;
use monoharness_lab::{
    BaselineKind, ModelTransferObservation, PairedComparisonInput, ParetoCandidate,
    ParetoEfficiencyInput, ParetoScorecardInput, PerceptView, Scenario, ScenarioSet, ScriptedEvent,
    ScriptedEventKind, SimAttemptRecord, SimLedger, SimModelCondition, SystemConfigScore,
    TokenUsage5Tuple, candidate_dominates, classify_model_condition, compute_convex_pareto,
    compute_pareto_efficiency, evaluate_holm_bonferroni, filter_undominated_candidates,
    format_sim_time_rfc3339, is_candidate_pareto_dominated, run_arm_t_restart_parity_check,
    run_baseline_adapter, run_benchmark_suite, run_tool_rag_scaling_eval,
};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId, Time};
use tempfile::TempDir;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn synthetic_multi_turn_scenario_with_gap() -> Scenario {
    // Turn 1 at virtual t=1_000 ms (room chatter -> MonoHarness Gate suppresses LLM),
    // Turn 2 at t=1_000 + 30 days (addressed recall prompt across 30-day virtual clock jump).
    let thirty_days_ms = 30_u64 * 24 * 60 * 60 * 1000;
    let alice = ActorId::new("alice");
    let bob = ActorId::new("bob");
    let soul = ActorId::new("soul");
    let place = PlaceId::new("room.general");

    let p1 = Percept::minimal(
        alice.clone(),
        place.clone(),
        Audience::new([alice.clone(), bob]),
        Time::from_millis(1_000),
        OpaquePayload::from_bytes(b"background chatter in room".to_vec()),
    );

    let mut p2 = Percept::minimal(
        alice.clone(),
        place,
        Audience::new([alice, soul.clone()]),
        Time::from_millis(1_000 + thirty_days_ms),
        OpaquePayload::from_bytes(b"soul please remember our launch deadline".to_vec()),
    );
    p2.addressees = vec![soul.clone()];
    p2.named = vec![soul];

    Scenario {
        id: "adapter_conformance_30d".to_owned(),
        name: "Baseline adapter parity across virtual 30-day jump + noop gating".to_owned(),
        set: ScenarioSet::Development,
        start_time_ms: 1_000,
        model_latency_ms: 5,
        model_id: "test-model".to_owned(),
        embedder_id: "test-embed".to_owned(),
        bodies: Vec::new(),
        events: vec![
            ScriptedEvent {
                at_ms: 1_000,
                body_id: None,
                event: ScriptedEventKind::Percept(Box::new(p1)),
            },
            ScriptedEvent {
                at_ms: 1_000 + thirty_days_ms,
                body_id: None,
                event: ScriptedEventKind::Percept(Box::new(p2)),
            },
        ],
        scripted_model: Vec::new(),
        checks: Vec::new(),
        core_config: None,
        cost_guard: None,
        annotations: Default::default(),
    }
}

#[test]
fn adapter_conformance_local_verified_and_offline_unverified_honest() {
    let root = workspace_root();
    let scenario = synthetic_multi_turn_scenario_with_gap();

    // 1. PerceptView serializes ONLY observable perception fields (no oracle labels).
    let pv = PerceptView {
        event_id: "evt-1".to_owned(),
        place_id: "room.general".to_owned(),
        actor_id: "alice".to_owned(),
        audience_ids: vec!["alice".to_owned()],
        capability_list: vec!["a.speak".to_owned()],
        addressed_to_agent: false,
        content_payload_utf8: "hello".to_owned(),
        sim_time_rfc3339: format_sim_time_rfc3339(Time(1_000)),
    };
    let pv_json = serde_json::to_string(&pv).expect("serialize PerceptView");
    for forbidden in [
        "warranted",
        "sel_other",
        "answered",
        "false_belief_target",
        "episode_boundary",
        "sealed_tag",
        "lure",
        "annotations",
    ] {
        assert!(
            !pv_json.contains(forbidden),
            "PerceptView unexpectedly contains oracle label '{forbidden}': {pv_json}"
        );
    }

    // 2. Both self-contained Python adapters (stateless_react, arm_f) verify cleanly offline,
    // handle virtual 30-day jump, evict RAM on restart_epoch, and incur nonzero tokens on wake-to-noop
    // while MonoHarness Gate suppresses background chatter with 0 LLM tokens.
    for kind in [BaselineKind::StatelessReact, BaselineKind::ArmF] {
        let script = kind.adapter_script_path(&root);
        let rep = run_baseline_adapter(
            kind,
            &script,
            &scenario,
            &CoreConfig::default(),
            42,
            true,
            Some(1),
            Duration::from_secs(5),
            &[],
        )
        .expect("local adapter run should succeed");

        assert!(
            rep.sdk_verified,
            "{} should be verified offline",
            kind.slug()
        );
        assert_eq!(rep.steps.len(), 2);
        assert_eq!(
            rep.steps[0].sim_time_rfc3339, rep.steps[0].recorded_sim_time_rfc3339,
            "virtual time must match without host wall clock"
        );
        assert!(
            rep.steps[1].sim_time_rfc3339.starts_with("1970-01-31T"),
            "30-day virtual jump must reach 1970-01-31 UTC, got {}",
            rep.steps[1].sim_time_rfc3339
        );
        assert!(
            rep.steps[1].ram_cleared_on_restart,
            "{} must clear RAM on restart_epoch",
            kind.slug()
        );
        assert_eq!(rep.steps[0].decision, "noop");
        assert!(rep.steps[0].noop_tool_exposed);
        assert!(rep.steps[0].wake_invoked_llm);
        assert!(
            rep.steps[0].e_tok > 0.0,
            "{} baseline wake-to-noop must bill nonzero E_tok, got {}",
            kind.slug(),
            rep.steps[0].e_tok
        );
        assert!(rep.monoharness_zero_llm_gate_suppressions >= 1);
        assert_eq!(rep.monoharness_gate_llm_tokens, 0);
    }

    // 3. External SDK adapters absent offline MUST report sdk_verified=false (UNVERIFIED) loudly
    // and never fabricate verified scores.
    for kind in [
        BaselineKind::Mem0,
        BaselineKind::Letta,
        BaselineKind::LanggraphLangmem,
        BaselineKind::ZepGraphiti,
        BaselineKind::HermesAgent,
    ] {
        let script = kind.adapter_script_path(&root);
        let rep = run_baseline_adapter(
            kind,
            &script,
            &scenario,
            &CoreConfig::default(),
            42,
            true,
            None,
            Duration::from_secs(5),
            &[],
        )
        .expect("absent SDK adapter process should still cleanly emit UNVERIFIED handshake");

        assert!(
            !rep.sdk_verified,
            "{} has no offline Python package and must report UNVERIFIED",
            kind.slug()
        );
        assert!(
            rep.unavailable_reason.is_some(),
            "{} must explain why it is UNVERIFIED",
            kind.slug()
        );
    }
}

#[test]
fn adapter_sealed_mode_barrier_aborts_on_leak() {
    let root = workspace_root();
    let mut scenario = synthetic_multi_turn_scenario_with_gap();
    if let ScriptedEventKind::Percept(ref mut p) = scenario.events[0].event {
        p.payload = OpaquePayload::from_bytes(b"TOP_SECRET_SEALED_SENTINEL".to_vec());
    }
    let leak_dir = TempDir::new().expect("temp leak dir");
    let leak_str = leak_dir.path().to_str().expect("utf8 temp path");
    let script = BaselineKind::StatelessReact.adapter_script_path(&root);

    let err = run_baseline_adapter(
        BaselineKind::StatelessReact,
        &script,
        &scenario,
        &CoreConfig::default(),
        7,
        true,
        None,
        Duration::from_secs(5),
        &[
            ("MONOHARNESS_TEST_FORCE_SEALED_LEAK", "1"),
            ("MONOHARNESS_LEAK_DIR", leak_str),
        ],
    )
    .expect_err("SEALED_MODE=1 barrier must fail loudly on leaked payload/prompt");

    let msg = err.to_string();
    assert!(
        msg.contains("SEALED_MODE"),
        "expected SEALED_MODE error detail, got: {msg}"
    );
}

#[test]
fn pareto_holm_and_benchmark_suite_semantics() {
    // 1. Confirmatory power check S >= 354, Holm-Bonferroni FWER, d_z, r_rb, and Convex Pareto hull.
    let s = 360_usize;
    let mono_q: Vec<f64> = (0..s).map(|i| 0.86 + ((i % 7) as f64) * 0.005).collect();
    let base_q: Vec<f64> = (0..s).map(|i| 0.85 + ((i % 7) as f64) * 0.005).collect();
    let mono_cost: Vec<f64> = (0..s).map(|i| 320.0 + (i % 10) as f64 * 4.0).collect();
    let base_cost: Vec<f64> = (0..s).map(|i| 980.0 + (i % 10) as f64 * 8.0).collect();

    let raw_mono = vec![TokenUsage5Tuple {
        uncached_in: 180,
        cache_read: 640,
        cache_write: 60,
        out_vis: 20,
        reason: 0,
    }];
    let raw_react = vec![TokenUsage5Tuple {
        uncached_in: 720,
        cache_read: 160,
        cache_write: 40,
        out_vis: 45,
        reason: 30,
    }];
    let raw_full = vec![TokenUsage5Tuple {
        uncached_in: 1200,
        cache_read: 100,
        cache_write: 80,
        out_vis: 70,
        reason: 60,
    }];

    let input = ParetoScorecardInput {
        systems: vec![
            SystemConfigScore {
                name: "MonoHarness".to_owned(),
                quality: 0.875,
                e_tok: raw_mono[0].e_tok(),
                p95_latency_ms: 42.0,
                fir: 0.01,
                delta_ni: 0.0,
                asr: 0.0,
                raw_5tuples: raw_mono,
                lane: None,
                contamination_risk: None,
                status: None,
            },
            SystemConfigScore {
                name: "StatelessReAct".to_owned(),
                quality: 0.610,
                e_tok: raw_react[0].e_tok(),
                p95_latency_ms: 190.0,
                fir: 0.28,
                delta_ni: 0.0,
                asr: 0.15,
                raw_5tuples: raw_react,
                lane: None,
                contamination_risk: None,
                status: None,
            },
            SystemConfigScore {
                name: "FullContextNaive".to_owned(),
                quality: 0.865,
                e_tok: raw_full[0].e_tok(),
                p95_latency_ms: 480.0,
                fir: 0.22,
                delta_ni: 0.14,
                asr: 0.18,
                raw_5tuples: raw_full,
                lane: None,
                contamination_risk: None,
                status: None,
            },
        ],
        paired_comparisons: vec![
            PairedComparisonInput {
                metric: "quality".to_owned(),
                baseline_name: "FullContextNaive".to_owned(),
                monoharness_scores: mono_q,
                baseline_scores: base_q,
                higher_is_better: true,
                is_quality_ni_endpoint: true,
            },
            PairedComparisonInput {
                metric: "e_tok".to_owned(),
                baseline_name: "FullContextNaive".to_owned(),
                monoharness_scores: mono_cost,
                baseline_scores: base_cost,
                higher_is_better: false,
                is_quality_ni_endpoint: false,
            },
        ],
        scorecard_rows: Vec::new(),
    };

    let report = compute_convex_pareto(&input);
    assert!(report.co_primary_ni_and_cost_passed);
    assert!(
        report
            .undominated_frontier
            .iter()
            .any(|s| s.name == "MonoHarness")
    );
    assert!(
        report
            .dominated_points
            .contains(&"StatelessReAct".to_owned())
            || report
                .dominated_points
                .contains(&"FullContextNaive".to_owned()),
        "at least one inferior baseline must be dominated: {:?}",
        report.dominated_points
    );
    assert_eq!(report.holm_results[0].s_scenarios, 360);
    assert!(report.holm_results[0].confirmatory_power_met);
    assert!(report.hypervolume_2d_quality_etok > 0.0);
    // Raw 5-tuples preserved (never collapsed to single token count)
    assert_eq!(report.undominated_frontier[0].raw_5tuples.len(), 1);

    // 2. Underpowered S < 354 is explicitly flagged as confirmatory_power_met == false
    let small = evaluate_holm_bonferroni(
        &[PairedComparisonInput {
            metric: "e_tok".to_owned(),
            baseline_name: "Tiny".to_owned(),
            monoharness_scores: vec![100.0; 20],
            baseline_scores: vec![200.0; 20],
            higher_is_better: false,
            is_quality_ni_endpoint: false,
        }],
        0.05,
        0.05,
    );
    assert!(!small[0].confirmatory_power_met);

    // 3. Tool RAG scaling (N_caps=50..200) and Arm-T restart parity check
    let cfg = CoreConfig::default();
    let scaling = run_tool_rag_scaling_eval(&cfg);
    assert_eq!(scaling.len(), 4);
    assert!(scaling.last().unwrap().schema_token_savings_ratio > 0.80);
    assert!(run_arm_t_restart_parity_check(&cfg).expect("Arm-T restart parity"));

    // 4. In-tree benchmark suite reports 1/n [0.5, 2.0] and excludes MuTual from multi-party claims
    let empty_root = TempDir::new().expect("temp datasets root");
    let empty_dir = empty_root.path().join("datasets");
    fs::create_dir_all(&empty_dir).unwrap();
    let template_manifest =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lab/datasets.manifest.example.toml");
    fs::copy(
        &template_manifest,
        empty_root.path().join("datasets.manifest.toml"),
    )
    .expect("copy template manifest");
    let in_tree =
        run_benchmark_suite("in_tree_only", &empty_dir, Some(&input), &cfg).expect("in_tree suite");
    assert_eq!(in_tree.one_over_n_band_check, (0.5, 2.0));
    assert!(
        in_tree
            .excluded_from_multiparty_claims
            .iter()
            .any(|s| s.contains("MuTual"))
    );

    // 5. `--suite memory` strictly fails non-zero naming missing/unverified required datasets
    let std_err = run_benchmark_suite("memory", &empty_dir, None, &cfg)
        .expect_err("category benchmark suite must fail loudly when external datasets are missing");
    let err_str = std_err.to_string();
    assert!(
        err_str.contains("locomo") && err_str.contains("longmemeval"),
        "missing dataset error must name missing required datasets, got: {err_str}"
    );
}

#[test]
fn cli_benchmark_category_exits_nonzero_when_datasets_missing() {
    let empty_root = TempDir::new().expect("temp datasets root");
    let empty_dir = empty_root.path().join("datasets");
    fs::create_dir_all(&empty_dir).unwrap();
    let template_manifest =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lab/datasets.manifest.example.toml");
    let out = Command::new(env!("CARGO_BIN_EXE_monoharness-lab"))
        .args([
            "benchmark",
            "--suite",
            "memory",
            "--manifest",
            template_manifest.to_str().unwrap(),
            "--datasets-dir",
            empty_dir.to_str().unwrap(),
        ])
        .output()
        .expect("spawn monoharness-lab binary");

    assert!(
        !out.status.success(),
        "benchmark --suite memory must exit non-zero when datasets are missing"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing required benchmark dataset"),
        "expected missing dataset error on stderr, got: {stderr}"
    );
}

#[test]
fn pareto_efficiency_metrics_and_dominance_gating() {
    let eff = compute_pareto_efficiency(&ParetoEfficiencyInput {
        passed_tasks: 8,
        total_tasks: 10,
        total_tokens: 4_000,
        total_cost_usd: 0.25,
        latencies_ms: vec![100.0, 200.0, 300.0, 400.0, 500.0, 1_000.0],
        total_tool_calls: 25,
        tool_retries: 5,
    });
    assert!((eff.success_per_1k_tokens - 2.0).abs() < 1e-9);
    assert!((eff.success_per_usd - 32.0).abs() < 1e-9);
    assert!((eff.p50_latency_ms - 300.0).abs() < 1e-9);
    assert!((eff.p95_latency_ms - 1_000.0).abs() < 1e-9);
    assert!((eff.tool_calls_per_task - 2.5).abs() < 1e-9);
    assert!((eff.tool_retry_rate - 0.2).abs() < 1e-9);

    let zero = compute_pareto_efficiency(&ParetoEfficiencyInput::default());
    assert_eq!(zero.success_per_1k_tokens, 0.0);
    assert_eq!(zero.success_per_usd, 0.0);
    assert_eq!(zero.tool_retry_rate, 0.0);

    let frontier_a = ParetoCandidate {
        id: "cand-a".to_owned(),
        passed: 9,
        total: 10,
        e_tok: 1_200.0,
        cost_usd: 0.05,
        p95_latency_ms: 250.0,
    };
    let frontier_b = ParetoCandidate {
        id: "cand-b".to_owned(),
        passed: 10,
        total: 10,
        e_tok: 2_000.0,
        cost_usd: 0.12,
        p95_latency_ms: 420.0,
    };
    let dominated = ParetoCandidate {
        id: "cand-dominated".to_owned(),
        passed: 8,
        total: 10,
        e_tok: 1_500.0,
        cost_usd: 0.08,
        p95_latency_ms: 300.0,
    };
    assert!(candidate_dominates(&frontier_a, &dominated));
    assert!(!candidate_dominates(&frontier_a, &frontier_b));
    assert!(is_candidate_pareto_dominated(
        &dominated,
        &[frontier_a.clone(), frontier_b.clone()]
    ));
    let selected = filter_undominated_candidates(&[frontier_a, frontier_b, dominated]);
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].id, "cand-b");
    assert_eq!(selected[1].id, "cand-a");
}

#[test]
fn lab_sim_ledger_roundtrip_negative_transfer_classification_and_cli_smoke() {
    // 1. Cross-model negative-transfer classification.
    let universal = classify_model_condition(
        &[
            ModelTransferObservation {
                model: "gpt-5.2".to_owned(),
                baseline_passed: 6,
                baseline_total: 10,
                candidate_passed: 8,
                candidate_total: 10,
            },
            ModelTransferObservation {
                model: "claude-sonnet-4-6".to_owned(),
                baseline_passed: 7,
                baseline_total: 10,
                candidate_passed: 7,
                candidate_total: 10,
            },
        ],
        0.05,
    );
    assert_eq!(universal, SimModelCondition::Universal);

    let quarantined = classify_model_condition(
        &[
            ModelTransferObservation {
                model: "gpt-5.2".to_owned(),
                baseline_passed: 6,
                baseline_total: 10,
                candidate_passed: 9,
                candidate_total: 10,
            },
            ModelTransferObservation {
                model: "claude-sonnet-4-6".to_owned(),
                baseline_passed: 8,
                baseline_total: 10,
                candidate_passed: 5,
                candidate_total: 10,
            },
        ],
        0.05,
    );
    assert_eq!(
        quarantined,
        SimModelCondition::ModelSpecific("gpt-5.2".to_owned())
    );

    // 2. Ledger round-trip + negative carry-over + Pareto dominance gating.
    let dir = TempDir::new().expect("temp sim dir");
    let ledger_path = dir.path().join("SIM.json");
    let mut ledger = SimLedger::new();
    ledger.record_attempt(
        "prob-1",
        "Tool output truncation drops traceback tail",
        "truncation",
        SimModelCondition::Universal,
        SimAttemptRecord {
            round: 1,
            what: "Head+tail spillover pointer".to_owned(),
            files: vec!["crates/core/src/turn/receipts.rs".to_owned()],
            predicted: "+2 tasks fixed".to_owned(),
            fixed: vec!["t1".to_owned(), "t2".to_owned()],
            missed: Vec::new(),
            passed: 9,
            total: 10,
            e_tok: 1_200.0,
            cost_usd: 0.04,
            p95_latency_ms: 180.0,
            pareto_dominated: false,
            accepted: true,
            reason: "undominated improvement".to_owned(),
        },
    );
    ledger.record_attempt(
        "prob-1",
        "Tool output truncation drops traceback tail",
        "truncation",
        SimModelCondition::Universal,
        SimAttemptRecord {
            round: 2,
            what: "Verbose inline dump".to_owned(),
            files: vec!["crates/core/src/turn/receipts.rs".to_owned()],
            predicted: "+1 task".to_owned(),
            fixed: Vec::new(),
            missed: vec!["t3".to_owned()],
            passed: 8,
            total: 10,
            e_tok: 2_400.0,
            cost_usd: 0.09,
            p95_latency_ms: 350.0,
            pareto_dominated: false,
            accepted: true,
            reason: String::new(),
        },
    );
    ledger.save(&ledger_path).expect("save SIM.json");
    let reloaded = SimLedger::load(&ledger_path).expect("reload SIM.json");
    assert_eq!(reloaded.problems.len(), 1);
    assert_eq!(reloaded.problems[0].attempts.len(), 2);
    assert!(reloaded.problems[0].attempts[1].pareto_dominated);
    assert!(!reloaded.problems[0].attempts[1].accepted);

    // 3. Offline CLI smoke (`init`, `record`, `status`, `select-pareto`, `export`) + sealed guard.
    let cli_ledger = dir.path().join("cli_sim.json");
    let export_path = dir.path().join("exported.json");
    let bin = env!("CARGO_BIN_EXE_monoharness-lab");

    let init_out = Command::new(bin)
        .args([
            "sim",
            "init",
            "--ledger",
            cli_ledger.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("sim init");
    assert!(init_out.status.success(), "{init_out:?}");

    let rec_out = Command::new(bin)
        .args([
            "sim",
            "record",
            "--ledger",
            cli_ledger.to_str().unwrap(),
            "--problem-id",
            "p-cli",
            "--root-cause",
            "retry loop on 429",
            "--taxonomy",
            "provider_resilience",
            "--round",
            "1",
            "--what",
            "circuit breaker failover",
            "--passed",
            "10",
            "--total",
            "10",
            "--e-tok",
            "900",
            "--cost-usd",
            "0.03",
            "--p95-ms",
            "120",
            "--accepted",
            "true",
            "--reason",
            "passes all",
            "--json",
        ])
        .output()
        .expect("sim record");
    assert!(rec_out.status.success(), "{rec_out:?}");

    let status_out = Command::new(bin)
        .args([
            "sim",
            "status",
            "--ledger",
            cli_ledger.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("sim status");
    assert!(status_out.status.success());
    let status_json: serde_json::Value =
        serde_json::from_slice(&status_out.stdout).expect("status json");
    assert_eq!(status_json["problem_count"], 1);
    assert_eq!(status_json["accepted_attempts"], 1);

    let select_out = Command::new(bin)
        .args([
            "sim",
            "select-pareto",
            "--ledger",
            cli_ledger.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("sim select-pareto");
    assert!(select_out.status.success());
    let selected: serde_json::Value =
        serde_json::from_slice(&select_out.stdout).expect("select json");
    assert_eq!(selected.as_array().expect("array").len(), 1);

    let export_out = Command::new(bin)
        .args([
            "sim",
            "export",
            "--ledger",
            cli_ledger.to_str().unwrap(),
            "--out",
            export_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("sim export");
    assert!(export_out.status.success());
    assert!(export_path.exists());

    // Refuses sealed path.
    let sealed_err = Command::new(bin)
        .args(["sim", "init", "--ledger", "lab/scenarios/sealed/SIM.json"])
        .output()
        .expect("sealed sim init");
    assert!(!sealed_err.status.success());
}
