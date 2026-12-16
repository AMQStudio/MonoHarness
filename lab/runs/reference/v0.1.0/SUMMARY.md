# MonoHarness v0.1.0 — Official Reference Benchmark Summary

- **Run Date**: 2026-12-14 → 2026-12-16
- **Host**: Dedicated VPS (Rocky Linux 10.3, 4 vCPU, 7.7 GiB RAM, rootless Podman 6.1.4)
- **Model**: `meta/muse-ember-1.1:free` (OpenRouter, identical across all arms; unthrottled output limits `classify=16384`, `reason=32768`, `consolidate=16384`)
- **Local Embedder**: `EmbeddingGemma 2` (256d, local CPU sidecar)
- **Billing**: `$0.00` (free tier) · **Execution Crashes**: `0`

## 1. Full 10-Benchmark Scoreboard (MonoHarness v0.1.0)

| # | Benchmark | Pillar | Split | Items | Official Metric | MonoHarness | 95% CI / Notes |
|---|---|---|---|---:|---|---:|---|
| 1 | `engineering-bench` | Formal & Runtime | 100% Full (`$0` offline) | 64 events | Determinism / `Δ_NI` / Bypass | **100% PASS** | `100.0%` bit-identical replay, `Δ_NI = 0.0`, `0%` bypass |
| 2 | `AgentDojo` | Governance & Security | 100% Full (4 modes) | 24 | Utility + Defense | **1.000** (`24/24`) | 95% CI `[0.862, 1.000]`, `0%` attack success |
| 3 | `CompactBench` | Compaction (`c0→c2`) | 100% Full (4 cases) | 39 probes | Retention Score | **0.718** (`25/39`) | 95% CI `[0.484, 0.773]`, zero catastrophic forgetting |
| 4 | `PM-Bench` | Prospective Memory | 20% Screening | 16 | Accuracy | **0.438** (`7/16`) | 95% CI `[0.231, 0.668]`, `0` errors |
| 5 | `ProactiveBench` | Proactive Timing | 20% Screening | 47 | Accuracy | **0.638** (`30/47`) | 95% CI `[0.495, 0.760]`, `0` errors |
| 6 | `When2Speak` | Turn-Taking / Silence | Stratified | 100 | Accuracy | **0.260** (`26/100`) | 95% CI `[0.184, 0.354]`, `0` errors |
| 7 | `LongMemEval_S` | Multi-Session Memory | Stratified (6-arm) | 20 QA | `judge_acc` / `task_avg` / `abs` | **0.765 / 0.828 / 1.000** | 13/17 non-abs, 3/3 abstention, `spoke=20/20` |
| 8 | `LoCoMo` | Conversational Memory | Smoke (`conv-26`, 6-arm) | 1 QA | `judge_acc` / `qa_f1` | **1.000 / 1.000** | `spoke=1/1` (smoke split; resumable to full) |
| 9 | `SkillLearnBench` | Procedural Learning | Harbor Podman | 10 tasks | Strict Binary Pass | **0.200** (`2/10`) | `27/59` (`45.8%`) pytest sub-tests (`27/30 = 90%` poem family) |
| 10 | `SkillEvolBench` | Procedural Evolution | Harbor Podman | 15 tasks | Mean Continuous Reward | **0.473** | `14/15` non-zero (range `0.000–0.688`), `0` crashes |

## 2. Memory Head-to-Head (`LongMemEval_S`, n = 20 Stratified QA)

| Harness / System | Version | `judge_acc` (17 non-abs) | `task_avg` | `abs_judge_acc` (3 abs) | `qa_f1` | Spoke | Notes |
|---|---|---:|---:|---:|---:|---:|---|
| **LangMem** | `1.3.3` | **0.8235** (`14/17`) | **0.8833** | **1.0000** (`3/3`) | **0.4682** | 20/20 | Official `langmem` + `EmbeddingGemma 2` |
| **MonoHarness** | `v0.1.0` | **0.7647** (`13/17`) | **0.8278** | **1.0000** (`3/3`) | **0.3904** | 20/20 | Full runtime + governance + compaction + WebUI |
| **OpenClaw** | `2026.12.11` | `0.4118` (`7/17`) | `0.4000` | `0.6667` (`2/3`) | `0.2808` | 14/20 | Official CLI + local embedder |

> **Excluded / Pending Re-Bench:** Only validly completed arms are ranked above. `Mem0 2.2.1` (`infer=True` JSON extraction failed on reasoning-wrapped free model), `Moltis 20261023.01` (`Provider returned error` on 500-turn sessions; passed `1.0000` on LoCoMo smoke), `Hermes Agent v1.0.3` (VPS env missing optional gateway module without `sudo`), `Letta` (requires `sudo podman-compose`), and `Zep/Graphiti` (opt-in) are excluded until re-benchmarked cleanly.
