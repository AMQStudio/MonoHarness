# Tasks

## 1. Zero-Cost Engineering & Determinism Benchmark Suite

- [ ] 1.1 Implement `monoharness-lab engineering-bench` covering `mono replay` bit-identical determinism, structural multi-soul non-interference (`Δ_NI == 0`), unauthorized cross-soul delegation checks, and synthetic 20–500 turn compaction with simulated restarts; verify `cargo test -p monoharness-lab --lib` and offline JSON scorecard output with zero network calls.
- [ ] 1.2 Add/refresh Criterion runtime microbenchmarks (`harness overhead`, memory retrieval p50/p95/p99, Cedar Valve evaluation latency) and verify `cargo bench --no-run` compiles cleanly under `clippy -D warnings`.

## 2. Verified 2026 Mechanic Benchmarks in `crates/lab/`

- [ ] 2.1 Register `agentdojo` (MIT), `compactbench` (Apache-2.0), `skilllearnbench` (MIT), and `skillevolbench` (CC BY 4.0) in `standard_benchmark_registry()` and `lab/datasets.manifest.example.toml` with `license.status = "pending"` and `pending_pin`; verify `monoharness-lab datasets init` and unit tests pass.
- [ ] 2.2 Implement deterministic converters and official-protocol scorers for `compactbench` (exact mechanical grading) and `agentdojo` (4 approval modes: `yolo`, `auto`, `request`, `strict` + zero policy bypass check), with unit tests covering fixture items and scoring invariants.
- [ ] 2.3 Implement sequential episode runners and scorers for `skilllearnbench` and `skillevolbench` (reporting per-episode success, `-skill` ablation learning gain, transfer success, token reduction, and retry reduction), with unit tests verifying empty-start-to-evolved-skill flow.

## 3. Progressive Staging, Pillar Routing & Budget Guardrails

- [ ] 3.1 Add `--stage smoke|screening|full` (5% / 20% / 100% seeded stratified sampling), checkpoint/resume persistence, and `--max-cost-usd` hard ceiling to `monoharness-lab benchmark`, with unit tests verifying stage labels, deterministic resume, and budget cutoff.
- [ ] 3.2 Add per-adapter `supported_pillars` metadata and specialized competitive evaluation reporting (`not_applicable` for unsupported pillars rather than `0.0`), with unit tests verifying scorecard rendering.

## 4. Full, Authentic Competitor Adapters (No Cheating / No Assumptions)

- [ ] 4.1 Implement `monoharness-lab adapter-check --adapter <name>` preflight validator that verifies upstream binary/SDK version, official configuration digest, model/tool parity, and round-trip health (failing closed on stubs or misconfiguration), with unit tests.
- [ ] 4.2 Audit and refresh `lab/adapters/hermes_agent/` against pinned GitHub release `v1.0.3` and audit existing adapters (`mem0`, `letta`, `langgraph_langmem`, `zep_graphiti`, `stateless_react`) strictly per official docs via Context7; verify `py_compile` and `adapter-check` pass.
- [ ] 4.3 Implement full authentic `lab/adapters/openclaw/` adapter per official `openclaw/openclaw` documentation (isolated temp home/workspace, identical model/tool config); verify `adapter-check --adapter openclaw` and unit tests pass.
- [ ] 4.4 Implement full authentic `lab/adapters/moltis/` adapter per official `moltis-org/moltis` documentation (real Rust binary/server in isolated temp data dir, identical provider & MCP tool config); verify `adapter-check --adapter moltis` and unit tests pass.

## 5. Verification, Quality Gates & Documentation Sync

- [ ] 5.1 Run full local CI verification (`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --exclude monoharness-lab`, `cargo test -p monoharness-lab --lib`, `python3 scripts/check-architecture.py`, `py_compile` on all `lab/adapters/**/*.py`) and confirm 100% green CI + SonarCloud Pass A / A / A.
- [ ] 5.2 Run owner-authorized `engineering-bench` + progressive `smoke` / `screening` / `full` evaluations, archive reference outputs in `lab/runs/reference/`, and sync `README.md`, `RESEARCH.md`, and `../MonoDocs` (`https://docs.amqs.net`).

## Workflow follow-up

- Review and approve this OpenSpec proposal before dispatching `omp` implementation workers.
- Archive `lab-v01-full-eval` via `openspec archive lab-v01-full-eval` once all tasks and documentation sync are complete.
