# HANDOFF — Behaviour-preserving refactor (Claude Duet)

Owner: AMQStudio. Executor: Claude Duet, opening PRs. Reviewer and auditor: Claude Code (main session), which audits every PR before merge.
Base branch: `main`. Start once PR #4 (turn continuity + model alias registry) is merged.

## 1. Goal

Make MonoHarness smaller and simpler **without changing behaviour or UI**.

| Area | Baseline (at handoff base) | Target |
|---|---|---|
| Web `web/src` (non-test `*.ts`/`*.tsx`) | ~25.3k lines | **≤ 20k** |
| Rust runtime `crates/*/src` (excluding `crates/lab`, excluding `#[cfg(test)]` tails) | ~133k lines | **≤ 110k** |
| Largest file | `crates/web/src/routes.rs` 9.1k, `web/src/kit/ChatCanvas.tsx` 3.7k | no file > ~1.5k |
| Duplication (jscpd) | Rust 2.65%, web 0.67% | < 2% / < 1% |

Do not chase LOC with code-golf, removed features or less readable code. The owner's rule is **"identical or better, no harmful trade-off."**

## 2. Hard rules (a PR that breaks one is rejected)

1. **No behaviour change.** Public HTTP/SSE API shapes, the event/part model, config keys and defaults, CLI flags and prompts sent to models stay byte-identical, unless the task explicitly says otherwise.
2. **No UI change.** Playwright visual baselines (`web/e2e/__screenshots__/**`, 4 projects) must not change. axe must report 0 violations, and live == reload must hold.
3. **Tests are the contract.** Never edit or delete an existing test to make a PR pass. Adding tests is fine; the test-case count must not drop.
4. **Dependencies:** none added, except the ones a task lists (`serde` derive for config is already in the workspace). Removing dependencies is welcome.
5. **Pre-release:** no backward compatibility, shims or migrations. Every breaking change goes in `CHANGELOG.md` → `## v0.1.0-rc.2 (unreleased)` → Breaking changes. A pure refactor should have none.
6. **MH-First:** the core, gateway and web stay generic. No provider- or plugin-specific code.
7. **Sonar A/A/A:** no `new Promise(async…)`, no floating promises, `sort` always with a comparator, no ReDoS-prone regex, `useEffect` returns cleanup only, and every `message` listener checks `event.origin` AND `event.source`. Keep new duplication < 3%.
9. **No speculative abstraction:** a new trait, interface, wrapper or generic needs at least 2 real callers today. One change must need one fix: if a PR makes a future change touch more places, it is rejected.
11. **KISS and human-readable:** the simplest code that keeps behaviour; plain names that say what a thing is now. No history labels (`V1`, `V2`, `v4`, `Wave N`, "replacing X's 184-field…", "new_", "legacy_") in identifiers, comments or docs; the git history holds the past.
10. **Flaky = stop:** if a test fails intermittently, don't retry it until it passes. Report it in the PR, and it gets fixed in a T-PR first.
8. **Secrets:** never read, print or commit `.env`, `key.txt`, `AKUN-MONO.local.md`, `.parity-data/**` or API keys. Never read `lab/scenarios/sealed/`.

## 3. Tools (mandatory)

- **CodeGraph first** for every "where/what/how" question: MCP `codegraph_explore` (projectPath = repo root) or `codegraph explore "<symbols>"`. Run `codegraph init -y --local-only .` once per fresh clone or worktree. `.codegraph/` is gitignored; never commit it.
- **`ast-grep`** for every structural search and codemod (`ast-grep run -p '<pattern>' -l rust|ts|tsx --rewrite '<new>'`). Never use regex `sed` on code.
- **LSP diagnostics after every edit:** `cargo check`, `cargo clippy --workspace --all-targets -- -D warnings`, `npx tsc --noEmit`.
- **DAP** (`debugmcp`, rust adapter → lldb-dap; `node --inspect-brk` for TS) for runtime bugs. No printf guessing.
- `rg` and whole-file reads only as a fallback.

## 4. The gate (run before opening and before updating every PR)

```bash
bash scripts/refactor-gate.sh --base <PR base commit> --allow <task allowlist> [--allow-deps <file>]
```

The gate fails on any of these:
- a path outside the allowlist;
- a modified or deleted test;
- a dropped test-case count;
- an unapproved dependency or lockfile change;
- a changed snapshot or baseline;
- **production LOC that grew**;
- failing `scripts/ci-local.sh --full` or web e2e.

The gate needs `../mono-sdk` next to the checkout; symlink it if it is missing. Paste the gate's summary into the PR body: the test counts before and after, production LOC before → after, and `REFACTOR GATE: PASSED`.

JS test suites run with `TZ=UTC`.

Web e2e runs inside the pinned Playwright image (`web/scripts/e2e.sh`, needs podman or docker) so screenshots match CI. If your environment has neither, run the gate with `--quick` plus `TZ=UTC bash scripts/ci-local.sh --full` and say so in the PR body. The **Web E2E (Playwright)** GitHub job runs the same replay suite (screenshots, axe, live == reload) on every PR that touches `web/`; a web PR is only accepted once that job is green.

## 5. PR rules

- **One task = one PR**, small and reviewable: ideally < 800 changed lines, never mixing tasks.
- Branch name `refactor/<task-id>-<slug>`, based on the latest `main`.
- The PR body contains: the task id, the allowlist used, what moved where, the gate summary, LOC before → after, and anything uncertain.
- Commit messages are plain and end with the executor's `Co-Authored-By` line.
- Don't merge. Claude Code audits, and the owner merges.

## 5b. Problems this refactor removes (owner list → tasks)

| Problem | Effect | Fixed by |
|---|---|---|
| Brittle tests | Real bugs hide among irrelevant failures | T1 fixtures, T3 goldens, T4/T5 shared helpers |
| Tight coupling | One small change ripples through many modules | R1 one config parse point, R3 typed responses, R10 narrow interfaces |
| God files | Thousands of lines to read for a simple change | R3, R4, R7, R9 splits |
| Flaky tests | Re-running with no certainty | deflake done (d41741a0) + hard rule 10 + T-track |
| Overmocking | Tests check implementation, not behaviour | T2 assert at boundaries, T4 one mock-API factory |
| Implicit contracts | AI has to guess how components relate | R0 goldens, R3 typed responses, R12 module headers + shared enums |
| Shared mutable state | Regressions hard to trace and reproduce | R11 single owner per piece of state |
| Over-abstraction | Lots of code to trace through | R13 inline single-use abstractions + hard rule 9, R8 dead code |
| Slop and stiff docs | Version labels and cross-links go stale, hard to read | R14 naming, D1–D3 docs, hard rule 11 |

## 6. Task list (in order)

**Pre-condition (done by Claude Code before the first Duet PR):** deflake the suite so the gate is trustworthy. Make the real-clock vitest deterministic (`bug-regressions-109`, "Thinking · 5s" vs 6s, using fake timers or an injected clock), and find and stabilize the random Playwright `chat-scenarios` failures (wait on state instead of time, and remove scroll and animation races). Exit criterion: `ci-local.sh --full` passes 5 runs in a row with no retries. Duet must not start until this lands.

R0 must land first. After it, R1–R9 are independent unless noted; R10 goes last among R1–R10; R11–R14 follow it. Each line gives the task, then its allowlist.

| ID | Task | Allowlist (globs) |
|---|---|---|
| **R0** | **Golden tests (tests only, no production edits).** Lock current behaviour: (a) prompt assembly snapshot for `crates/core/src/turn/context_emit.rs` over several representative turns; (b) JSON snapshots of the main HTTP API responses and SSE frames in `crates/web` (status, souls, sessions, turn stream incl. `part.*` and `turn.metrics`); (c) gateway config parse → serialized `GatewayConfig` snapshot for a full example `monoharness.toml`. Snapshots and goldens become immutable for R1+. | `crates/*/tests/**`, `crates/*/src/**/tests*.rs` (new files only), `**/golden/**`, `**/*.snap` |
| R1 | Gateway config parser: replace the ~140 hand-written `get_opt_*` / `get_required_*` reads with `serde` derive and a single validation pass. Same keys, same defaults, same error messages. Keep `config_keys.rs` in sync (its test reads parser sources; adapt the test only if it is a source-scraping helper, and say so in the PR). | `crates/gateway/src/config/**`, `crates/gateway/src/config_keys.rs`, `crates/gateway/src/config_schema.rs` |
| R2 | Delete `crates/gateway/src/config/migrate.rs` and its call sites (pre-release, no migrations). Record it under Breaking changes. | `crates/gateway/src/config/**`, `CHANGELOG.md` |
| R3 | Split `crates/web/src/routes.rs` (9.1k, 95 handlers) into modules by resource (`routes/{auth,souls,sessions,turns,artifacts,plugins,config,admin}.rs`). Replace hand-built `json!` responses with typed `#[derive(Serialize)]` structs and axum extractors where that is shorter. R0(b) snapshots must stay byte-identical. | `crates/web/src/**` |
| R4 | Split `web/src/kit/ChatCanvas.tsx` (3.7k) into focused components (message item, composer, popovers, media, questions) with no visual or behaviour change. | `web/src/kit/**` |
| R5 | Remove the legacy `UiMessage` fields that are now derived read-only from `parts` (`reasoning`, `tool_calls`, `steps`, `bg_tasks`, `tasks`, `questions` via `deriveMessageFields`). Consumers read the parts directly. | `web/src/**` (non-test) |
| R6 | Extract the Rust duplication jscpd reports (87 clones, 1.4k lines) into shared helpers, crate by crate. | per PR, one crate: `crates/<crate>/src/**` |
| R7 | Split the remaining > 3k-line Rust files (`gateway/src/{runtime,owner,provider,concierge,waist2,souls}.rs`, `core/src/turn/context_emit.rs`) along existing seams. No logic change. | one file family per PR |
| R8 | Dead code: run `knip` (web) and `cargo +nightly udeps` / `cargo machete` (Rust). Remove unused exports, files and dependencies. | `web/src/**`, `web/package.json`, `crates/*/Cargo.toml`, `crates/*/src/**` |
| R9 | `web/src/store.ts` (2.2k) and `web/src/api/client.ts` (1.8k): split into slices and modules along existing seams. | `web/src/store*.ts`, `web/src/api/**` |
| R10 | Cut coupling (do last, after R1/R3/R7). Use CodeGraph to find the most-depended-on types (`GatewayConfig`, `GatewayOwner`, and the raw config field reads across runtime/owner/concierge/routes). Replace direct field access with narrow per-need interfaces (e.g. `ModelRouting`, `ValvePolicy`, `PluginRegistry`) owned by the module that implements them; callers see only the interface. Measure before/after in the PR body: number of files that read `GatewayConfig` fields directly, and `codegraph` caller counts for each replaced type. Target: at least a 50% drop. No behaviour change, tests untouched. | `crates/gateway/src/**`, `crates/web/src/**`, `crates/cli/src/**` |
| R11 | Shared mutable state: list every `static`/`OnceLock`/`Lazy` holding mutable data, every `Arc<Mutex|RwLock<..>>` reachable from more than one module, and module-level `let` state in `web/src` (CodeGraph + `ast-grep`). For each one, give it a single owner that exposes methods (no raw lock handed out), or pass it explicitly. List before/after counts in the PR body. | one crate or `web/src` area per PR |
| R12 | Implicit contracts: each crate's `lib.rs` and each `web/src` top-level module gets a short header stating what it owns, what it may call and its invariants. Turn stringly-typed contracts (event/kind names, error codes, part types) into enums or constants shared by both sides. | one crate or module per PR |
| R13 | Over-abstraction: use CodeGraph to find traits with exactly one impl and no test double, wrapper fns or types that only forward to one callee, and generic params with a single instantiation. Inline them. No new abstraction may be added unless it has at least 2 real callers. | one crate or module per PR |
| R14 | Naming/comment slop: remove version-history labels and narration from Rust and TS identifiers, doc comments and comments (≈300 hits of `V1`/`V2`/`v4`/`_v2`, "replacing…", "Wave N"). Describe what the thing does now. **Do not change strings that reach the wire, prompts, hashes, persisted data or goldens** (e.g. `monoharness.ctx.prefix.v1`, `guide.v2.*` template keys); list those in the PR body for a separate owner decision. | one crate or `web/src` area per PR |

### Test-refactor track (T-tasks): one change, one fix

Goal, for code and tests alike: **when one thing changes, exactly one place needs fixing.** The R-tasks do that for production code (R1 one config parse point, R3 typed responses, R10 narrow interfaces). The T-tasks do it for tests.

Rules: a T-PR changes tests only. Run the gate with `--tests`, which fails if any production line changes (Rust src files are compared above their `#[cfg(test)]` tail). The test-case count must not drop and the goldens stay untouched. An R-PR still never edits tests. Never mix the two in one PR. Order: **R0 → T1–T5 → R1–R14 → D1–D3**, so the R-tasks run against robust tests.

| ID | Task | Allowlist |
|---|---|---|
| T1 | Rust fixtures: one builder per domain (config/registry, owner/gateway, HTTP server, store) in the existing `tests/it/fixtures.rs` / `tests/common/mod.rs`. Every test that builds config or state inline goes through them. | `crates/*/tests/**`, `crates/*/src/**` (`#[cfg(test)]` tails only) |
| T2 | Assert behaviour at the boundary (public fn, HTTP/SSE response, persisted row), not private fields or internal call order. Rewrite assertions that reach into internals; keep what they prove. | same as T1 |
| T3 | Wire shapes: replace field-by-field JSON asserts that duplicate the R0 goldens with one golden or snapshot assert per endpoint/event. | same as T1 |
| T4 | Web unit tests: one `renderWithStore` helper and one mock-API factory in `web/src/test-utils/`; query by role/label, not CSS classes or exact copy. | `web/src/**/*.test.ts(x)`, `web/src/test-utils/**` |
| T5 | e2e tapes and specs: generate tapes from one fixture builder instead of hand-edited JSON; specs share page objects. | `web/e2e/**` |

Proof in each T-PR body, the **change-impact probe**: pick one representative change (rename one config key, add one field to one response, change one prop) and list how many test files it would force you to edit before the PR and after it. Target: 1–2 files. Revert the probe before pushing.

### Docs track (D-tasks): plain, self-contained, KISS

D-PRs change only `*.md` files (allowlist `**/*.md`, except `CHANGELOG.md` history and `openspec/changes/archive/**`). They run after the code they describe has settled (after R1–R14).

| ID | Task |
|---|---|
| D1 | Rewrite `README.md` and `docs/*.md` in plain, human language: what it is, how to use it, what to watch out for. Drop hype, marketing adjectives, version-history labels ("Memory v4", "V2 Self-Guide") and long run-on bullets. Short sections, examples over adjectives. |
| D2 | Decouple docs: each page stands on its own. Link only to other `docs/` pages or the docs index, never to `research/`, worktree files, findings or line numbers. Name code by module/command, not by file path or line. Remove links that just repeat what the target says. |
| D3 | `openspec/specs/`: same cleanup for the living specs (archive stays untouched). |

MonoDocs (`../MonoDocs`, docs.amqs.net, EN/ID) is a separate repo with its own web layout; it is synced by the owner/Claude after D1–D3 (post-refactor backlog item 11), not by Duet.

Out of scope: `crates/lab` (experiment tooling; the `experiment-driven-harness` lab lane is merged only after the refactor), `openai.rs` removal and compat levels (done in `model-alias-provider-registry`), Radix migration (done in step 4), and any feature work.

### After the refactor (owner backlog — NOT for Duet, do not start in refactor PRs)

1. **Resizable right sidebar** (artifacts, workspace, etc.), matching the left one: one shared `useResizablePanel` hook (pointer drag, min/max clamp, keyboard-operable `role="separator"` handle, persisted width) reused by the left sidebar, the right sidebar and `ArtifactSplitPane`.
2. **UI audit pass** with the installed skills `web-design-guidelines`, `flow-ai-chat` and `impeccable` (audit and polish mode only). Findings that change visuals are shown to the owner as before/after screenshots before they are applied.
3. **Redundant panel header icons**: the `«` (collapse) and `×` (close) pair shown side by side does the same job. Keep one clear affordance.
4. **Keyboard shortcut hints**: hide them on touch/mobile (`(hover: none)` / `pointer: coarse`), and restyle the desktop `kbd` badges (e.g. `Ctrl+K` in Search) to match the UI type and spacing. Same root cause as the earlier artifact/changes-card misalignment, which was a monospace fallback font. Code blocks keep monospace.
5. **YOLO approval mode needs a confirmation step**: choosing "YOLO (allow everything)" asks once, with a clear explanation of what it allows, before it takes effect.
6. **Remaining a11y audit findings from the Radix pass**: arrow-key navigation in `role="menu"`, a focus-visible ring on menu items, timezone list virtualization (80+ items), and a pop-in animation origin that follows the open direction.
7. **Proactive soul + worker-subagent turns**: the soul coordinates, and worker subagents carry the working context and execute. This goes through an OpenSpec proposal and an `experiment-driven-harness` hypothesis (a paired run on T1–T3 against today's direct turn, measured with `turn.metrics`). Proactivity stays gated by the valve (`proactive_cap`, `quiet_hours`, `budget_guard`, approvals).
8. **Long-chat performance**: an 80-message chat renders ~11k DOM nodes and 40 iframes, CLS is 0.42 on open and 0.14 at each turn end, and Quick Search takes ~140 ms per keystroke. Fix in this order and measure after each step: mount artifact iframes only when they scroll into view, `content-visibility: auto` for far-off messages, reserved heights for iframes and blocks; full list virtualization only if the numbers are still bad. Profile Quick Search before choosing any library.
9. **One brand mark**: the sidebar header reads "MonoHarness", the Mono logo appears only on the assistant row, and the monochrome logo in the top chat tab is removed. One product name in the UI.
10. **iOS-like motion**: one set of motion tokens (springs per element type) replaces the 9 ad-hoc easing curves; animations are interruptible, sheets and drawers follow touch drags on mobile (Motion `drag`, no new library), and reduced motion is respected.
11. **Housekeeping and docs (last)**: tidy the workspace-root clutter: `~/Projects/Mono/research/*` (audit reports, benchmark screenshots, `radix-overlay-diff/`, `stash-backup-*.patch`), `WAVE7-AUDIT-TASKS.md`, `REAUDIT-*`. Move what stays into each repo's `docs/` (or an archive folder) and delete what is obsolete. Then the full docs sync: `README.md`, `docs/`, `openspec/specs/` (archive the finished changes), and MonoDocs EN/ID + `/llms.txt`, `/architecture.json`, `/file-map.json`.

## 7. How the audit works (what Claude Code checks on each PR)

1. Rerun the gate on the PR head against its base.
2. Read the diff for hidden behaviour changes: default values, error strings, ordering, serialization field names or order, timeouts, retry counts, and prompt text.
3. Check that golden and snapshot files are untouched, that the test count holds, and that the LOC delta is negative or zero.
4. Spot-check the moved code with `codegraph explore` (callers and blast radius).
5. Verdict per PR: approve, request changes (with exact findings), or reject.
