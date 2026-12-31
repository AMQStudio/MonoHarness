# Contributing

MonoHarness is built for developers and researchers pushing deterministic, inspectable, local-first autonomous agents to the limit.

That said, it is also an opinionated project maintained with a clear architectural vision. We are explicitly **NOT INTERESTED** in unsolicited new feature PRs from outside the maintainers, unless discussed and approved first.

We are far more bottlenecked by review capacity and architectural integrity than by code volume. In most cases, reviewing a PR thoroughly takes more effort than writing it.

If you are looking for a casual first repository to land drive-by PRs, please look elsewhere — unsolicited feature or refactor PRs will almost certainly be closed.

So who should contribute? **Daily users hitting real, reproducible bugs** that haven't been addressed yet.

Things we are explicitly **NOT** interested in without prior maintainer approval (and will auto-close):

- Unsolicited new features or behavior changes (all behavior changes must go through [`openspec/changes/`](openspec/changes/) first)
- UI / theme overhauls
- Broad unrelated refactors or style sweeps
- Architecture overhauls (Core invariant changes — only the owner changes [`ARCHITECTURE.md`](ARCHITECTURE.md))
- New auth schemes or bypasses around Valve / Cedar enforcement
- Re-adding extracted external plugins or SDKs (`AMQStudio/mono-*`) back into this repository
- Support for additional platforms without an existing maintainer commitment

The primary reason to open a PR is **fixing a bug**. If you want to propose anything from the list above, open an [Issue](https://github.com/AMQStudio/MonoHarness/issues) or [Discussion](https://github.com/AMQStudio/MonoHarness/discussions) first.

---

## The best way to help

Help us keep the tracker crisp and actionable:

- **Duplicates.** Comment with a link to the original issue or PR.
- **Fixed bugs.** If an open issue no longer reproduces on the latest release (`mono update`), comment with your version and what you saw.
- **Repros.** Minimal config/log snippets (with secrets redacted) that make a bug effortless to reproduce.

A 👍 or test report on an existing PR is **always** better than opening a duplicate PR. Search open issues and PRs before starting work.

---

## Rules for a PR

These rules apply to every external PR, including drafts. Following every rule does not guarantee a merge — maintainers do not owe a review or merge.

### Fix a bug

A PR must fix a bug. A crash, a regression, a determinism break, a spec violation, a security issue, or a measurable performance regression are bugs. Changing how the product behaves is a feature, even if the PR title calls it a fix.

- A small fix for an obvious bug needs no prior issue.
- For any larger fix, link the issue that demonstrates the bug.
- If a maintainer explicitly asked you to open a non-bug PR (or approved an OpenSpec change), link that discussion or issue.

### One problem per PR

Fix **one** problem per PR. Include everything that single fix requires across crates, tests, and docs. Cleanup, unrelated refactors, and secondary fixes belong in separate PRs.

### Respect workspace, i18n & OpenSpec boundaries

- [`openspec/specs/`](openspec/specs/) is the source of truth for behavior (see [`openspec/specs/INDEX.md`](openspec/specs/INDEX.md)).
- Never modify [`ARCHITECTURE.md`](ARCHITECTURE.md) invariants or relax `crates/valve` / `crates/core` safety guarantees (`Δ_NI == 0`, `#![forbid(unsafe_code)]`, secret isolation).
- Keep runtime changes strictly inside `crates/{protocol,core,store,valve,reason,gateway,web,cli}` or `web/`. Never commit secrets (`.env`, `key.txt`), `.desloppify/`, or touch `lab/scenarios/sealed/`.
- **Multilingual / i18n first:** Never hardcode language-specific wordlists (e.g. stopword tables) or language-locked heuristics in runtime crates. Internal prompts, contracts, and default templates must default to **English**.

### Pass all production quality gates

Every PR targeting `main` must pass **100%** of automated gates — fix root causes rather than suppressing warnings:

- **Run Local CI First (Strongly Recommended):** Run `bash scripts/ci-local.sh` locally (or `--fast` while iterating, `--all` to include Desloppify) and make sure it passes **before opening a PR** to avoid unnecessary CI churn.
- **Eval Gates & Production Line Count Report:** Changes must pass `monoharness-conformance eval` (privacy 0 leaks, recall `hit@k`, speak/silent accuracy, cost within ±5%). Eval baselines live in `crates/conformance/fixtures/eval/baselines.json`. CI is read-only; update them only intentionally with `--update-baseline`, state the reason in the PR description, and obtain owner review. `python3 scripts/check-line-budget.py` runs as a non-blocking report showing per-crate and `web/src` counts plus the delta against `origin/main` (or `main`).
- **GitHub Actions CI (100% green):** `Clippy, Tests & Conformance`, `Web SPA`, `Security` (`cargo-deny`, `cargo-audit`, `gitleaks`, `zizmor`), `Architecture & Abstraction Guard`, `Code Quality` (`cargo-machete`, `jscpd`, `rustfmt`), `Install & CLI E2E`, and `CodeQL`.
- **SonarCloud Pass A / A / A:** **Security = A**, **Reliability = A**, **Maintainability = A** with zero open security/reliability issues.
- **Desloppify Health Scan:** Mechanical codebase health scan passes for both Rust (`crates/`) and Web SPA (`web/src/`).
- **Docs Sync:** Behavior, CLI, config, plugin contract, or architecture changes must update in-repo docs (`openspec/specs/`, `docs/`, `README.md`) and keep **`https://docs.amqs.net`** in sync.

### Sign off your commits

Your contribution is licensed under the [Apache License 2.0](LICENSE), like the rest of the source code. You keep the copyright to what you wrote. There is no contributor license agreement to sign.

We use the [Developer Certificate of Origin](https://developercertificate.org/) (DCO). By signing off a commit you confirm that you wrote the change, or have the right to submit it under this license. Add the sign-off with `-s`:

```bash
git commit -s -m "fix: describe the fix"
```

This adds a line with the name and email from your Git settings:

```text
Signed-off-by: Your Name <you@example.com>
```

- That line stays in the public history. You can use your GitHub `noreply` address if you want to keep your email private.
- Forgot it? Run `git rebase --signoff origin/main` and push your branch again with `--force-with-lease`.
- If you include work from somebody else, name the source and its license in the PR.

### Show that it works

Explain how you found the bug, how you verified the fix, and what you actually observed. **"Tests pass" alone is not evidence.**

- Include exact `cargo test` and `cargo clippy --workspace --all-targets -- -D warnings` results for the affected crates (and `web/` test/build output for WebUI changes).
- WebUI changes (`crates/web` or `web/`) require **before and after screenshots** uploaded to the PR description (do not commit screenshots into the repo).

### Keep your PR mergeable

A PR with merge conflicts against `main` gets a `needs-rebase` label. If conflicts remain unresolved for **7 days** with no activity, the PR will be closed.

---

## Security

Never open a public issue or PR for an unpatched security vulnerability. Follow [`SECURITY.md`](SECURITY.md) for responsible disclosure.

---

## Bans

- Automated PR/issue spam will result in an immediate ban.
- Making maintainers' lives harder — repeated pings, arguing over a closed PR, or using alternate accounts to bypass limits — will result in a ban.

---

## When your PR is closed

If a PR violates a rule, a maintainer will note which rule was broken and how to fix it. If addressed within 72 hours (or via a clean, focused replacement PR linking the original), it can be reconsidered.

---

## Forks and branding

If you want changes outside our scope, you are welcome to fork the Apache-2.0 licensed source code.

That license covers the **source code only** — **Section 6 of Apache-2.0 explicitly excludes trademarks and brand assets**. The **Mono**, **MonoAgens**, **MonoHarness**, and **Harness** names, the **Continuum** symbol, wordmarks, lockups, and brand board in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) are proprietary assets owned by **Abdul Muqsith (AMQStudio)** (All Rights Reserved).

- **Personal, educational, or non-commercial forks** (e.g., forking on GitHub to submit PRs, study, or self-host personally) do not need to strip the brand assets, provided you do not imply official affiliation or endorsement.
- **Commercial redistribution, commercial products, or hosted/SaaS offerings** built from a fork or derivative **must remove the proprietary brand assets, use their own distinct name and logos, and make it unmistakably clear that they are unofficial and not affiliated with Abdul Muqsith (AMQStudio)**. Truthful, plain-text attribution is fine; see [`TRADEMARK.md`](TRADEMARK.md).

---

## Development Setup

```bash
git clone https://github.com/AMQStudio/MonoHarness.git
cd MonoHarness
source "$HOME/.cargo/env"

# Web SPA (typecheck, lint, test & production bundle embedded into crates/web)
cd web && npm ci --ignore-scripts && npm run typecheck && npm run lint && npm run test && npm run build && cd ..

# Architecture & hygiene guard
python3 scripts/check-architecture.py

# Targeted Rust tests
cargo test -p monoharness-core
cargo test -p monoharness-gateway --lib
cargo test -p monoharness-web
cargo test -p monoharness-cli

# Strict lint & dependency checks (must pass with zero warnings)
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check

# Run full local CI mirror before opening a PR (strongly recommended)
bash scripts/ci-local.sh          # full required CI suite
bash scripts/ci-local.sh --fast   # quick pre-commit subset
bash scripts/ci-local.sh --all    # full CI + Desloppify (Rust & Web SPA)

# Optional: run Desloppify mechanical health scan directly (Python 3.11+)
python -m pip install --only-binary :all: --require-hashes -r .github/desloppify-requirements.txt
python scripts/run-desloppify.py --lang rust scan --path crates --profile ci --no-badge
python scripts/run-desloppify.py --lang typescript scan --path web/src --profile ci --no-badge

# Build & run local release binary
cargo build --release -p monoharness-cli
./target/release/mono
```

See [`AGENTS.md`](AGENTS.md), [`ARCHITECTURE.md`](ARCHITECTURE.md), and [`docs/README.md`](docs/README.md) for workspace boundaries, OpenSpec commands, and conformance testing.
