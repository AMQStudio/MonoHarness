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

A PR must fix a bug. A crash, a regression, a determinism break, a spec violation, or a measurable performance regression are bugs. Changing how the product behaves is a feature, even if the PR title calls it a fix.

- A small fix for an obvious bug needs no prior issue.
- For any larger fix, link the issue that demonstrates the bug.
- If a maintainer explicitly asked you to open a non-bug PR (or approved an OpenSpec change), link that discussion or issue.

### One problem per PR

Fix **one** problem per PR. Include everything that single fix requires across crates, tests, and docs. Cleanup, unrelated refactors, and secondary fixes belong in separate PRs.

### Respect workspace & OpenSpec boundaries

- [`openspec/specs/`](openspec/specs/) is the source of truth for behavior.
- Never modify [`ARCHITECTURE.md`](ARCHITECTURE.md) invariants or relax `crates/valve` / `crates/core` safety guarantees (`Δ_NI == 0`, `unsafe_code = deny`, secret isolation).
- Keep runtime changes strictly inside the affected crate(s). Never commit secrets or modify `lab/scenarios/sealed/`.

### Show that it works

Explain how you found the bug, how you verified the fix, and what you actually observed. **"Tests pass" alone is not evidence.**

- Include exact `cargo test` and `cargo clippy --workspace --all-targets -- -D warnings` results for the affected crates.
- TUI changes require **before and after screenshots** uploaded to the PR description (do not commit screenshots into the repo).

### 3 open PRs per person

You may have at most **3 open PRs** at a time. A fourth will be closed upon opening. Get one merged or closed before opening another.

### Keep your PR mergeable

A PR with merge conflicts against `main` gets a `needs-rebase` label. If conflicts remain unresolved for **7 days** with no activity, the PR will be closed.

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

That license covers the **source code only** — **Section 6 of Apache-2.0 explicitly excludes trademarks and brand assets**. The **Mono**, **MonoHarness**, **MonoHarness**, and **Harness** names, the **Continuum** symbol, wordmarks, lockups, and brand board in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) are proprietary assets owned by **Abdul Muqsith (AMQStudio)** (All Rights Reserved).

Any public fork or derivative distribution **must remove the proprietary brand assets, use its own distinct name and logos, and make it unmistakably clear that it is unofficial and not affiliated with Abdul Muqsith (AMQStudio)**. Truthful, plain-text attribution is fine; see [`TRADEMARK.md`](TRADEMARK.md).

---

## Development Setup

```bash
git clone https://github.com/AMQStudio/MonoHarness.git
cd MonoHarness
source "$HOME/.cargo/env"

# Run targeted tests
cargo test -p monoharness-core
cargo test -p monoharness-gateway --lib
cargo test -p monoharness-tui
cargo test -p monoharness-cli

# Strict lint (must pass with zero warnings)
cargo clippy --workspace --all-targets -- -D warnings

# Build & run local release binary
cargo build --release -p monoharness-cli
./target/release/monoharness
```

See [`AGENTS.md`](AGENTS.md) and [`docs/README.md`](docs/README.md) for workspace boundaries, OpenSpec commands, and conformance testing.
