# AGENTS.md

`openspec/specs/` is the source of truth for behavior. Every feature or behavior change goes
through a change in `openspec/changes/`. Never implement unapproved work or broad unrelated
refactors.

## OpenSpec

- `openspec list`
- `openspec validate <change-name> --strict`
- `openspec archive <change-name>`
- Domain index: `openspec/specs/INDEX.md` (maps all 43 active specs into 7 canonical domains; legacy archive in `openspec/legacy/`)
- Official docs & AI knowledge portal: `https://docs.amqs.net` (`/llms.txt`, `/mcp`, `/architecture.json`, `/file-map.json`)

## Lean Kernel, Everything Else Is an Extension

- MonoHarness is a lean kernel that provides everything extensions need, like VS Code with its extensions. The kernel holds only the event log and replay, Runner + Commitment book, Gate, Guardrails (three-door quarantine, permissions, approvals), Audience/privacy, and the plugin host. Privacy and security stay in the kernel; plugins cannot replace them.
- Every plugin gets the same rights through its manifest `contributes` (UI surfaces, capabilities with kind metadata, providers, channel rules, event subscriptions, time-bounded hooks that can only narrow permissions, activation events) and the same host services (storage/blobs, secrets, scheduler, notifications, logs, theme/locale, UI bridge). Plugins run out of process over Waist-2, in any language.
- No plugin is special: kernel, gateway and web shell code never name a plugin id, a plugin's capability names or its error codes. Official plugins are entries in the data catalog only. HTTP routes for plugins are only the generic `/api/plugins/{id}/…`. `scripts/check-architecture.py` enforces this.

## Workspace Boundaries

- **Runtime core crates**: `crates/{protocol,core,store,valve,reason,gateway,web,cli}`. Keep runtime changes minimal and strictly within these crates.
- **Interactive WebUI**: `crates/web` (localhost Axum HTTP/SSE server with embedded SPA) + `web/` (Vite + React 19 + `@assistant-ui/react` + reusable `web/src/kit/` boundary, following `assets/Mono_Brand_Kit/` and `web/DESIGN.md`). Legacy `crates/tui` is archived outside this repository.
- **Evaluation & conformance**: `crates/lab` and `crates/conformance` (ablation, dataset converters, black-box TCK; excluded from runtime dependency DAG).
- **External plugins & SDKs**: Extracted to standalone `AMQStudio/mono-*` repositories (`mono-sdk`, `mono-telegram`, `mono-whatsapp`, `mono-web-search`). Do not re-add in-tree `plugins/` or `sdk/` directories here.
- **Plugins that an assistant writes**: `crates/script` runs one JavaScript file as a plugin in a process of its own.
- **Built-in workspace**: `crates/workspace` is a plugin like any other, but it ships in the binary: files, commands, artifacts and PDF search.

## Commands

- One test: `cargo test -p monoharness-core <test_name>`
- Lint: `cargo clippy --workspace -- -D warnings`
- Local CI (before every `git commit` or `git push`): `bash scripts/ci-local.sh --full` (`--fast` for mid-iteration checks only, `--all` to include Desloppify)

## Code Intelligence Policy

- **Every harness** (Claude Code, Codex, Gemini/Antigravity, OpenCode, `omp`, Orca workers): **CodeGraph first** for understanding or locating code and before every edit — `codegraph explore "<symbols or question>"` CLI, or the `codegraph_explore` MCP tool with `projectPath` = this repo. In a fresh worktree run `codegraph init -y --local-only .` once. Treat the source it returns as already read.
- Then **`ast-grep`** for structural search and refactoring, and **LSP** (`rust-analyzer`, `typescript-language-server`, `cargo check`, `tsc --noEmit`) for exact types, references and diagnostics.
- Do not list or walk directories (`ls -la`, `find`) to discover code, and do not re-read a file you already read. Read large files by symbol through CodeGraph, not in fixed line chunks.
- All harnesses: **`debugmcp` CLI** (DAP) for runtime bugs, crashes, hangs, and state inspection; `cargo test` / `vitest` for fast verification.
- Use Context7 for up-to-date library and API documentation.
- Use Engram to persist architectural decisions, discovered bugs, and verified findings.
- Prefer targeted semantic and structural queries over indiscriminate file reading.
- Fall back to `rg` and direct file inspection when specialized tools are unavailable or unsuitable.
- Validate every code modification through compilation, relevant tests, and static analysis.
- Never claim a bug is fixed without reproducible evidence.

## Quality Gates (Mandatory)

- **SonarCloud Pass A / A / A**: Every change pushed to `main` **MUST** pass the SonarCloud Quality Gate with **A** ratings across all three dimensions (**Security = A**, **Reliability = A**, **Maintainability = A**) and zero open security/reliability issues. Verify with `sonar list issues` (or SonarCloud API) and fix root causes rather than suppressing warnings.
  - **SonarCloud & CI Hygiene Checklist (Mandatory)**:
    - Run Web SPA tests under UTC: `TZ=UTC npm test` in `web/` (matching GitHub Actions `ubuntu-latest` runners; mock `Intl.DateTimeFormat.prototype.resolvedOptions` in timezone-sensitive tests).
    - `typescript:S2819`: every `window.addEventListener("message", ...)` handler MUST validate both `event.origin` (e.g. `"null"` for opaque `sandbox="allow-scripts"` iframes or `window.location.origin`) AND `event.source` (`iframeRef.current?.contentWindow`).
    - `typescript:S8786`: avoid super-linear/backtracking regexes (prefer linear-time regexes or string helpers like `trimSlashes`).
    - Keep `new_duplicated_lines_density < 3.0%` (extract shared helpers in Rust/TS rather than duplicating blocks across handlers or test files).
    - Zero JS/TS reliability bugs: no `new Promise(async ...)`, no floating/unhandled promises, and no comparator-less `.sort()` on non-string/numeric arrays.
- **Run Local CI Before Commit & Push**: **NEVER `git commit` or `git push` until `bash scripts/ci-local.sh --full` passes 100%** (use `--fast` only for mid-iteration checks, `--all` to include Desloppify, plus optional `--sonar` / `--codeql`) so issues are caught locally instead of causing GitHub Actions churn.
- **Mandatory Production-Parity E2E Gate Before Commit & Push**: Before committing or pushing changes that touch runtime, gateway, or WebUI behavior, pass a **Production-Parity E2E Gate** using real compiled binaries (`monoharness`, `plugin-workspace`, `plugin-web-search`) + real `MonoSaaS` proxy + real browser E2E smoke verification (zero mocked-only sign-off). Whenever `MonoHarness` or official plugins change, update `MonoSaaS/deploy/runtime-manifest.json` and ensure the `monosaas-tenant` image is rebuilt & rolled out cleanly.
- **GitHub Actions CI 100% Green**: All CI jobs (`Clippy, Tests & Conformance`, `Web SPA`, `Security`, `Architecture & Abstraction Guard`, `Code Quality`, `CodeQL`, `Install & CLI E2E`) must pass before considering work complete.
- **Wait for All CI Workflows Before Fixing**: Never patch or push fixes while CI workflows are still running; wait until all active workflows complete so fixing one job does not introduce regressions or churn in another.
- **Fair & Full Benchmark Adapters (Scientific Integrity — No Cheating / No Assumptions)**: Every competitor and baseline adapter in `lab/adapters/` (`OpenClaw`, `Moltis`, `Hermes Agent`, `Letta`, `Mem0`, `LangGraph/LangMem`, `Zep/Graphiti`, `Stateless ReAct`, etc.) **MUST** be a complete, authentic integration configured strictly per its official documentation (verified via `context7` or official repo docs) — NEVER stub, cripple, misconfigure, or make assumptions about a competitor or about MonoHarness. Use identical model versions, comparable tool surfaces, and fair budgets across all evaluated systems.
- **Pre-Release Full-System E2E Gate (All 48 Mechanisms)**: Before tagging any release (`v0.1.0`, etc.), EVERY mechanism tracked in `docs/mechanisms-and-cases.md` (and `docs/mechanisms-and-cases.id.md`) **MUST** pass a real, non-mocked Pre-Release Full-System E2E Gate — covering real LLM + real local embeddings + SQLite `hot.db` persistence/hard-forget inspection, live external `mono-*` plugins, real Playwright Chromium desktop/mobile E2E, concurrent HTTP/SSE load stress, and Waist-2 conformance — before freezing for final benchmarks and release.

## Simplicity & Docs Hygiene (KISS)

- **One change, one fix**: a change to one thing should need edits in one place. Prefer narrow interfaces over passing big config/owner structs around; one shared fixture/builder per domain in tests; assert behaviour at boundaries, not internals.
- **No speculative abstraction**: a new trait, interface, wrapper or generic needs at least 2 real callers today. Inline single-use abstractions.
- **Human-readable naming**: names and comments say what a thing is *now*. No history labels (`V1`, `V2`, `v4`, `Wave N`, `new_`, `legacy_`, "replacing X…") in identifiers, comments or docs; git holds the history. Strings that reach the wire, prompts, hashes or persisted data are behaviour: change them only as a recorded breaking change.
- **Docs stand alone**: write in plain language (what it is, how to use it, caveats), no hype. A doc links only to other pages in the same docs set or its index, never to `research/`, findings, worktree paths or line numbers. Name code by module/command, not file path. `research/` is free-form scratch space: keep it unlinked so it can be moved or pruned freely.

## Dependencies & Documentation

- **Mandatory Docs Sync (`docs.amqs.net`)**: Whenever any feature, behavior, CLI/TUI command, config schema, plugin contract, memory pipeline, or architecture changes, you **MUST** update both in-repo documentation (`docs/`, `README.md`, `openspec/specs/`) **and** the official documentation site **`https://docs.amqs.net`** (local repo `../MonoDocs`, keeping bilingual EN/ID pages and AI portal artifacts `/llms.txt`, `/architecture.json`, `/file-map.json` in sync) before considering the change complete.
- Always target the **latest stable release** of Rust (`rustup` stable, Edition 2024), TypeScript/Python runtimes, and Cargo/npm/PyPI dependencies pinned in lockfiles (`Cargo.lock`, `uv.lock`, `package-lock.json`) rather than freezing stale patch versions in specs.
- Query the **`context7`** MCP (`resolve-library-id` -> `query-docs`) for up-to-date official documentation and APIs before implementing code, SDK adapters, or external benchmark wrappers (`cedar-policy`, `cedar-policy-symcc`, `rusqlite`, `usearch`, `hnsw_rs`, `ort`, `jsonrpsee`, `schemars`, `proptest`, `criterion`, `mem0`, `letta-client`, `langgraph`, `graphiti`, etc.).

## Gotchas

- **No Language or Scenario Hardcoding (Multilingual / i18n First)**: NEVER hardcode language-specific wordlists (e.g. stopword tables), language-locked heuristics, or scenario-specific strings in core/store/reason/gateway logic. Always use language-agnostic mechanisms (such as corpus BM25 IDF + multilingual embeddings like EmbeddingGemma 2) and proper i18n. Internal system prompts, anchors, contracts, and default templates MUST default to **English**.
- Load Rust toolchain with `source "$HOME/.cargo/env"` before running `cargo` commands.
- Only the owner changes the invariants in `ARCHITECTURE.md`.
- Never read `lab/scenarios/sealed/`.
- Live Lab runs call a paid model. Run them only when asked.
