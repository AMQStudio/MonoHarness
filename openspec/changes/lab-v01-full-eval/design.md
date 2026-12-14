# Design: MonoHarness v0.1.0 Full Evaluation & Fair Competitor Benchmark Suite

## Context

MonoHarness `crates/lab/` already implements 21 external dataset converters, 7 baseline adapters (`stateless_react`, `mem0`, `letta`, `langgraph_langmem`, `zep_graphiti`, `hermes_agent`, `arm_f`), Pareto analysis, and manifest-based dataset pinning (`benchmark-datasets`, `benchmark-evaluation`). See `proposal.md` for motivation.

Constraints:
- `crates/lab/` MUST remain strictly outside the runtime crate dependency DAG (`scripts/check-architecture.py`).
- External datasets MUST stay outside git under `lab/datasets/` and obey `license.status = "cleared"` before download.
- `lab/scenarios/sealed/` MUST never be read or touched.
- Every competitor adapter MUST follow official upstream documentation verified via Context7 or official repo docs — zero stubs, zero crippled defaults, zero assumptions (`AGENTS.md`).

## Goals / Non-Goals

**Goals:**
- Keep `crates/lab/` as the single central orchestrator for `v0.1.0` instead of rewriting evaluation into five separate external frameworks.
- Add 4 verified, open-licensed 2026 public benchmarks (`agentdojo`, `compactbench`, `skilllearnbench`, `skillevolbench`) that directly test MonoHarness's differentiating mechanics.
- Add an offline `$0` `engineering-bench` suite verifying `mono replay` determinism, structural `Δ_NI == 0` multi-soul isolation, compaction endurance, and Criterion runtime latencies.
- Build full, authentic `openclaw` and `moltis` adapters, refresh `hermes_agent` (`v1.0.3`), and audit existing adapters with a mandatory `adapter-check` preflight command.
- Implement `--stage smoke|screening|full` (5% / 20% / 100%) with checkpoint/resume and `--max-cost-usd` guardrails.

**Non-Goals:**
- Integrating 15–26 competitors or 37 suites before `v0.1.0` (deferred to `v0.2.0+` progressive roadmap).
- Replacing `crates/lab/` with `Inspect AI` / `Harbor` / `Promptfoo` / `MLflow` in `v0.1.0` (optional external bridges may be added post-`v0.1.0`).
- Auto-clearing dataset licenses or bundling third-party datasets into git.
- Running live paid LLM evaluations automatically inside CI.

## Decisions

1. **Orchestrator Choice — Extend `crates/lab/` vs Adopting Inspect AI + Harbor + Promptfoo**
   - *Decision*: Keep `crates/lab/` as the authoritative orchestrator for `v0.1.0`, while reusing upstream `agentdojo` / `compactbench` / `skilllearnbench` / `skillevolbench` official evaluators through thin NDJSON/CLI bridges where appropriate.
   - *Rationale*: `crates/lab/` already owns run records, manifest SHA-256 verification, cluster-bootstrap CIs, and Pareto reporting. Rewriting orchestration into multiple new frameworks would delay `v0.1.0` without improving scientific validity.
   - *Alternative*: Full migration to Inspect AI — deferred to `v0.2.0` as an optional secondary runner.

2. **Competitor Adapter Architecture — Out-of-Process Subprocess / Stdio NDJSON Protocol**
   - *Decision*: Keep every competitor adapter isolated under `lab/adapters/<name>/` speaking the existing NDJSON stdio contract (`lab/adapters/common.py` or native Rust/Node wrapper), invoking the real upstream binary/runtime:
     - `openclaw`: Official `openclaw` Node/TS CLI/gateway in an isolated temp home/workspace with identical OpenRouter/OpenAI-compatible provider config.
     - `moltis`: Official `moltis` Rust binary/server in an isolated temp data dir with identical provider & MCP tool config.
     - `hermes_agent`: Real `hermes-agent v1.0.3` (`uv.lock` pinned) via its official Python/CLI interface.
   - *Rationale*: Preserves process/filesystem isolation, avoids dependency conflicts across Rust/Python/Node, and guarantees each competitor runs its real memory, compaction, and tool loop.

3. **Deferring Unlicensed / Custom-License 2026 Repos (`SkillFlow`, `AgentLeak`)**
   - *Decision*: Prioritize MIT / Apache-2.0 / CC BY 4.0 datasets first (`agentdojo`, `compactbench`, `skilllearnbench`, `skillevolbench`). Keep `SkillFlow` (no SPDX LICENSE file) and `AgentLeak` (`NOASSERTION`) behind explicit license review before adding to `standard_benchmark_registry()`.
   - *Rationale*: Enforces clean open-source licensing hygiene matching `benchmark-datasets`.

4. **Progressive Benchmarking & Pillar Routing**
   - *Decision*: Add `--stage smoke|screening|full` (5% / 20% / 100%) and per-adapter declared `supported_pillars` metadata in `lab/adapters/` so unsupported pillars emit `not_applicable` rather than `0.0`.
   - *Rationale*: Prevents 30+ hour monolithic runs and avoids misleading global averages when comparing memory-only libraries against full agent harnesses.

## Risks / Trade-offs

- **Upstream CLI/API drift in `openclaw`, `moltis`, and `hermes-agent v1.0.3`** → Mitigation: Pin exact git tags/versions, verify docs via Context7/upstream README before coding, and require `monoharness-lab adapter-check` to fail closed on protocol or version mismatch.
- **High inference cost during full screening/evaluation** → Mitigation: Separate `$0` `engineering-bench` from live inference, enforce `--max-cost-usd` hard stop, and persist per-item checkpoints for resume.
- **Unfair configuration bias (subtle prompt or tool mismatch)** → Mitigation: Record full normalized config digests, model IDs, and tool schemas in every run record, and require explicit parity checks in `adapter-check`.
