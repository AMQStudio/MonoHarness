# Spec Delta

## Purpose

Defines scientific integrity, authentic configuration, preflight readiness, and progressive benchmarking requirements for all competitor and baseline adapters evaluated in MonoHarness Lab.

## ADDED Requirements

### Requirement: Competitor adapters implement full authentic integrations
Every adapter under `lab/adapters/` (`openclaw`, `moltis`, `hermes_agent`, `mem0`, `letta`, `langgraph_langmem`, `zep_graphiti`, `stateless_react`) SHALL integrate the real upstream runtime or SDK configured per its official documentation, without stubs, crippled defaults, or synthetic shortcuts.

#### Scenario: Adapter preflight rejects misconfigured or stubbed runtimes
- **WHEN** `monoharness-lab adapter-check --adapter <name>` runs before a benchmark
- **THEN** the adapter verifies its real upstream binary or SDK version, active configuration, and round-trip health, failing closed if the runtime is missing or misconfigured

### Requirement: Evaluated systems share identical model, tool surface, and budget ceilings
When comparing MonoHarness against any competitor adapter on a benchmark suite, the Lab runner SHALL pass the identical model identifier, temperature/seed parameters, comparable tool definitions, and identical per-task token/cost limits to every arm and record them in the run manifest.

#### Scenario: Fair comparison metadata is recorded per run
- **WHEN** a multi-arm benchmark completes across MonoHarness and competitor adapters
- **THEN** the generated run record includes each arm's upstream version, exact configuration digest, model id, and budget ceiling

### Requirement: Progressive benchmarking supports smoke, screening, and full stages
`monoharness-lab benchmark` SHALL accept `--stage smoke|screening|full` corresponding to 5%, 20%, and 100% seeded stratified item subsets, support checkpoint/resume across interruptions, and enforce a hard `--max-cost-usd` budget ceiling.

#### Scenario: Screening run is labeled non-final and supports resume
- **WHEN** a benchmark runs with `--stage screening --max-cost-usd 25` and stops mid-run
- **THEN** the partial results are saved as checkpoints labeled `screening` and a subsequent invocation resumes without re-running completed items

### Requirement: Specialized competitive evaluation routes competitors to supported pillars
The Lab runner SHALL allow executing MonoHarness across all evaluation pillars while routing each competitor adapter only to the pillars it natively supports, reporting per-pillar leaderboards without fabricating missing scores.

#### Scenario: Unsupported pillar is omitted rather than scored zero
- **WHEN** a memory-only baseline is evaluated alongside full agent harnesses
- **THEN** its scorecard reports results only for supported memory pillars and marks unsupported execution pillars as `not_applicable`
