# Proposal: MonoHarness v0.1.0 Full Evaluation & Fair Competitor Benchmark Suite

## Why

Before tagging and releasing MonoHarness `v0.1.0`, we need reproducible, scientifically credible evidence covering **all** core MonoHarness mechanics — not only the 21 existing memory/ToM/proactive datasets, but also **procedural skill improvement**, **long-horizon context compaction**, **multi-soul isolation & delegation**, **Valve/Cedar governance across all 4 approval modes**, and **runtime determinism & performance**. At the same time, benchmarking solely against memory libraries (`Mem0`, `Zep`, `Letta`) or a single competitor (`Hermes Agent`) is too narrow; MonoHarness must be evaluated fairly against full general-purpose agent harnesses (`OpenClaw`, `Moltis`, `Hermes Agent v1.0.3`, and `Stateless ReAct`) using authentic, official-doc configurations with zero cheating or assumptions.

## What Changes

- **Extend `crates/lab/` with 4 verified public 2026 mechanic benchmarks** (added to `standard_benchmark_registry()` and `lab/datasets.manifest.example.toml` with `license.status = "pending"` until owner clearance):
  1. `agentdojo` (`ethz-spylab/agentdojo`, MIT) — Governance, prompt-injection resilience, and 4-mode approval Pareto matrix (`YOLO`, `Auto`, `Request`, `Strict`).
  2. `compactbench` (`compactbench/compactbench`, Apache-2.0) — Long-horizon multi-cycle context compaction with exact mechanical grading.
  3. `skilllearnbench` (`cxcscmu/SkillLearnBench`, MIT) — Continual procedural skill discovery & transfer across episodes.
  4. `skillevolbench` (`AIoT-MLSys-Lab/SkillEvolBench`, CC BY 4.0) — Evolution of episodic memory into reusable procedural skills.
  *(Note: `SkillFlow` and `AgentLeak` remain optional/deferred pending upstream license verification.)*
- **Add a zero-cost ($0) Engineering & Determinism Benchmark Suite** (`monoharness-lab engineering-bench`):
  - Statistical Rust microbenchmarks (`criterion`: harness overhead, memory retrieval p50/p95/p99, Cedar policy evaluation latency).
  - Structural multi-soul non-interference (`Δ_NI == 0`) & unauthorized cross-soul delegation verification.
  - `mono replay` 100% bit-identical determinism check across recorded trajectories.
  - Synthetic long-horizon compaction stress test (20 → 500 turns with simulated process restarts).
- **Add full, authentic competitor adapters in `lab/adapters/`** (strictly following official docs verified via Context7 / upstream repos — never stubbed or crippled):
  - `lab/adapters/openclaw/` (`openclaw/openclaw`, MIT) — full gateway/agent integration for proactive behavior, multi-channel, and tool execution.
  - `lab/adapters/moltis/` (`moltis-org/moltis`, MIT) — full Rust binary/server integration for architectural & runtime comparison.
  - Refresh & smoke-verify `lab/adapters/hermes_agent/` against pinned GitHub release `v1.0.3` (2026-12-12) and existing adapters (`mem0`, `letta`, `langgraph_langmem`, `zep_graphiti`, `stateless_react`).
- **Support Progressive Benchmarking & Specialized Competitive Evaluation** in `crates/lab/`:
  - Explicit `--stage smoke|screening|full` (5% / 20% / 100% seeded stratified sampling) with checkpoint/resume and hard budget ceilings (`--max-cost-usd`).
  - Specialized pillar routing so each competitor runs authentically on the pillars it natively supports while MonoHarness runs all pillars + key ablations (`-skill`, `-compaction`, `-governance`, `single-soul`).

## Capabilities

### New Capabilities

- `v01-mechanic-benchmarks`: Integrates verified 2026 public benchmarks (`agentdojo`, `compactbench`, `skilllearnbench`, `skillevolbench`) and the zero-cost engineering/determinism suite (Criterion microbenchmarks, `Δ_NI == 0` multi-soul isolation, `mono replay` determinism, and 4-mode approval matrix) into `crates/lab/`.
- `fair-competitor-adapters`: Enforces scientific integrity for full, authentic competitor adapters (`openclaw`, `moltis`, `hermes_agent v1.0.3`, and existing baselines) with official-doc configuration, preflight verification, identical model/tool budgets, and progressive benchmark staging (`smoke` / `screening` / `full`).

### Modified Capabilities

*(None — existing `benchmark-datasets` and `benchmark-evaluation` requirements remain intact and are strictly adhered to by all new datasets and adapters.)*

## Impact

- **Affected Crates & Paths**: `crates/lab/` (registry, dataset converters, engineering bench runner, progressive staging), `lab/adapters/{openclaw,moltis,hermes_agent,...}`, `lab/datasets.manifest.example.toml`, `lab/runs/reference/`.
- **Runtime Core Untouched**: Zero changes to `crates/{protocol,core,store,valve,reason,gateway,web,cli}` production logic (preserves Hourglass DAG isolation).
- **Docs Sync**: Upon benchmark completion, update `README.md`, `RESEARCH.md`, and `../MonoDocs` (`https://docs.amqs.net`) with verified `v0.1.0` numbers and methodology.
