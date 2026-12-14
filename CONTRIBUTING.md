# Contributing to MonoHarness

MonoHarness is an opinionated, local-first autonomous agent harness built for deterministic, inspectable, policy-governed execution. We value architectural integrity, measurable quality, and concise, well-verified changes over raw code volume.

> **Important:** Unsolicited new feature PRs or broad unrelated refactors will be closed without review unless discussed and approved first via an [Issue](https://github.com/AMQStudio/MonoHarness/issues), [Discussion](https://github.com/AMQStudio/MonoHarness/discussions), or an approved [`openspec/changes/`](openspec/changes/) proposal.

---

## Table of Contents

1. [Scope & What We Accept](#scope--what-we-accept)
2. [Mandatory Quality Gates](#mandatory-quality-gates)
3. [Architecture, OpenSpec & Workspace Boundaries](#architecture-openspec--workspace-boundaries)
4. [Development Environment & Verification](#development-environment--verification)
5. [Running Desloppify Locally](#running-desloppify-locally)
6. [Pull Request Rules & Checklist](#pull-request-rules--checklist)
7. [Documentation Sync Policy](#documentation-sync-policy)
8. [Security & Responsible Disclosure](#security--responsible-disclosure)
9. [Forks, Licensing & Brand Assets](#forks-licensing--brand-assets)

---

## Scope & What We Accept

The primary reason to open a pull request is **fixing a reproducible bug** (crash, regression, determinism break, spec violation, security issue, or measurable performance regression).

### Explicitly Out of Scope Without Prior Maintainer Approval

- Unsolicited features or behavior changes (must go through [`openspec/changes/`](openspec/changes/) first)
- Core invariant changes in [`ARCHITECTURE.md`](ARCHITECTURE.md) (owner-only)
- Relaxing `crates/valve` / `crates/core` safety guarantees (`Δ_NI == 0`, `#![forbid(unsafe_code)]`, secret isolation, Cedar policy enforcement)
- Broad unrelated refactors, style sweeps, or UI/theme overhauls
- Re-adding extracted external plugins or SDKs (`AMQStudio/mono-*`) back into this repository
- Touching or reading `lab/scenarios/sealed/`

### High-Value Non-Code Contributions

- **Minimal repros:** Redacted config/log snippets that make a bug effortless to reproduce
- **Triage & duplicates:** Linking duplicate issues/PRs or confirming whether an older issue still reproduces on the latest release (`mono update`)
- **Review feedback:** Concrete test reports on existing open PRs

---

## Mandatory Quality Gates

Every PR targeting `main` **MUST** pass **100%** of the automated quality gates below. Do not suppress warnings or bypass checks — fix root causes.

| Gate | Requirement | Enforcement |
| :--- | :--- | :--- |
| **GitHub Actions CI** | 100% green across all jobs (`Clippy, Tests & Conformance`, `Web SPA`, `Security`, `Architecture & Abstraction Guard`, `Code Quality`, `CodeQL`) | [`.github/workflows/ci.yml`](.github/workflows/ci.yml), [`.github/workflows/codeql.yml`](.github/workflows/codeql.yml) |
| **SonarCloud Quality Gate** | **Pass A / A / A** (**Security = A**, **Reliability = A**, **Maintainability = A**) with zero open security/reliability issues | Official SonarCloud Code Analysis ([`.sonarcloud.properties`](.sonarcloud.properties)) |
| **Desloppify Health Scan** | Mechanical codebase health scan passes for both Rust runtime (`crates/`) and Web SPA (`web/src/`) | [`.github/workflows/desloppify.yml`](.github/workflows/desloppify.yml) |
| **Rust Lint & Format** | Zero warnings under `cargo clippy --workspace --all-targets -- -D warnings` and clean `rustfmt --edition 2024 --check` on changed files | CI (`Code Quality` & `Clippy`) |
| **Web SPA Verification** | Clean `npm run typecheck`, `npm run lint`, `npm run test` (Vitest), and `npm run build` | CI (`Web SPA`) |
| **Supply Chain & Workflow Security** | Clean `cargo deny check`, `cargo audit`, `gitleaks`, and `zizmor` (all GitHub Actions SHA-pinned) | CI (`Security`) |
| **Architecture Guard** | Hourglass DAG, `#![forbid(unsafe_code)]` confinement, zero orphan modules, docs hygiene | `python3 scripts/check-architecture.py` |
| **Phase-3 Waist-2 Conformance** | Core and Body black-box TCK conformance matrices pass 100% | `cargo run -p monoharness-conformance` |

---

## Architecture, OpenSpec & Workspace Boundaries

- **Source of Truth:** [`openspec/specs/`](openspec/specs/) defines canonical behavior (see [`openspec/specs/INDEX.md`](openspec/specs/INDEX.md)). Any approved behavior change must start with a validated OpenSpec change (`openspec validate <change-name> --strict`).
- **Runtime Core Crates:** `crates/{protocol,core,store,valve,reason,gateway,web,cli}`. Keep runtime changes minimal and strictly scoped.
- **Interactive WebUI:** `crates/web` (localhost Axum HTTP/SSE server with embedded SPA) + `web/` (Vite + React 19 + `@assistant-ui/react` + `motion/react` + reusable `web/src/kit/` boundary following [`web/DESIGN.md`](web/DESIGN.md)). Legacy `crates/tui` is archived outside this repository.
- **Evaluation & Conformance:** `crates/lab` and `crates/conformance` (excluded from the runtime dependency DAG).
- **External Plugins & SDKs:** Maintained in standalone `AMQStudio/mono-*` repositories (`mono-sdk`, `mono-telegram`, `mono-whatsapp`, `mono-workspace`, `mono-web-search`, `mono-mcp-bridge`).
- **Multilingual / i18n-First Rule:** Never hardcode language-specific wordlists (e.g. stopword tables), language-locked heuristics, or scenario-specific strings in runtime crates. Internal system prompts, contracts, and default templates must default to **English**.

---

## Development Environment & Verification

### Prerequisites

- **Rust:** Latest stable toolchain (`rustup`, Edition 2024)
- **Node.js:** v22+ (for `web/` SPA)
- **Python:** 3.11+ (for architecture guard, scripts, and Desloppify)

### Local Verification Suite

Run the full verification suite before opening or updating a PR:

```bash
# 1. Load Rust toolchain
source "$HOME/.cargo/env"

# 2. Web SPA checks & production bundle (embedded into crates/web)
cd web
npm ci --ignore-scripts
npm run typecheck
npm run lint
npm run test
npm run build
cd ..

# 3. Architecture & abstraction guard
python3 scripts/check-architecture.py

# 4. Rust formatting, strict clippy, dependency/license checks & tests
rustfmt --edition 2024 --check $(git diff --name-only -- '*.rs')
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
cargo test --workspace --exclude monoharness-lab
cargo test -p monoharness-lab --lib
```

---

## Running Desloppify Locally

MonoHarness uses [Desloppify](https://github.com/peteromallet/desloppify) to continuously detect dead code, duplication, structural smells, and complexity drift across the Rust runtime and Web SPA.

```bash
# Install (Python 3.11+)
python -m pip install --upgrade "desloppify[full]"

# Scan each coherent project target separately (monorepo best practice)
desloppify --lang rust scan --path crates --profile ci --no-badge
desloppify --lang typescript scan --path web/src --profile ci --no-badge

# Inspect machine-readable health status
desloppify status --json
```

> **Note:** Local `.desloppify/` state is gitignored and must never be committed.

---

## Pull Request Rules & Checklist

These rules apply to every external PR, including drafts. Following every rule does not guarantee a merge.

- **One problem per PR:** Include only the code, tests, and docs required for that single fix.
- **Evidence required:** Explain how you found the bug, how you verified the fix, and what you observed. *"Tests pass" alone is not sufficient evidence.*
- **UI changes:** WebUI changes require **before and after screenshots** attached to the PR description (never commit screenshots into the repository).
- **Open PR limit:** At most **3 open PRs** per contributor at any time.
- **Rebase discipline:** PRs with merge conflicts receive `needs-rebase` and are closed after **7 days** of inactivity.
- **Anti-spam policy:** Automated PR/issue spam, repeated pings, or bypassing limits with alternate accounts results in an immediate ban.

### Pre-Submission Checklist

- [ ] Scope is a reproducible bug fix or references an approved Issue / OpenSpec change
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings
- [ ] `cargo test` passes for all affected crates (and `web/` tests pass if UI changed)
- [ ] `python3 scripts/check-architecture.py` passes
- [ ] No secrets, `.env`, `key.txt`, `.desloppify/`, or `lab/scenarios/sealed/` edits included
- [ ] New or changed behavior is reflected in `openspec/specs/`, `docs/`, and `README.md` (and `../MonoDocs` when applicable)
- [ ] All GitHub Actions CI checks, SonarCloud (**A / A / A**), and Desloppify health checks are green

---

## Documentation Sync Policy

Whenever any feature, CLI command, config schema, plugin contract, memory pipeline, or architecture changes, contributors and maintainers must keep documentation synchronized across:

1. In-repo docs: [`openspec/specs/`](openspec/specs/), [`docs/`](docs/), and [`README.md`](README.md)
2. Official documentation portal: **`https://docs.amqs.net`** (bilingual EN/ID pages and AI portal artifacts `/llms.txt`, `/architecture.json`, `/file-map.json`)

---

## Security & Responsible Disclosure

**Never** open a public issue or PR for an unpatched security vulnerability. Follow [`SECURITY.md`](SECURITY.md) for private disclosure instructions.

---

## Forks, Licensing & Brand Assets

The source code is licensed under **Apache-2.0**. Per **Section 6 of Apache-2.0**, the license covers source code only and explicitly excludes trademarks and brand assets.

The **Mono**, **MonoHarness**, and **Harness** names, the **Continuum** symbol, wordmarks, lockups, and brand kit in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) are proprietary assets owned by **Abdul Muqsith (AMQStudio)** (All Rights Reserved). Any public fork or derivative distribution must remove proprietary brand assets, use its own distinct name and logos, and clearly state that it is unofficial. See [`TRADEMARK.md`](TRADEMARK.md).

---

For deeper architectural references, see [`AGENTS.md`](AGENTS.md), [`ARCHITECTURE.md`](ARCHITECTURE.md), and [`docs/README.md`](docs/README.md).
