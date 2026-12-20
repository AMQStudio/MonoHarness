# Design

## Context

MonoHarness at `292c7435` (workspace version `0.1.0`, edition 2024):

- `plugins/telegram` — package/binary `body-telegram`, workspace member; deps: `monoagens-body-kit` (workspace), `monoagens-body-sdk` (`sdk/rust`, path), reqwest/clap/tokio/base64/serde.
- `plugins/whatsapp` — package/binary `body-whatsapp`, **excluded** from the workspace (`exclude = ["plugins/whatsapp", ...]`), own lockfile; deps: `monoagens-body-kit` (`../kit`), `monoagens-body-sdk` (`../../sdk/rust`), `whatsapp-rust 0.7`, crossterm/qrcode/toml.
- `plugins/kit` (`monoagens-body-kit 0.1.0`): runtime, cues, split-bubble; deps SDK + protocol.
- `sdk/rust` (`monoagens-body-sdk 0.1.0`): Waist-2 shim over `monoagens-protocol` (`crates/protocol`, `CURRENT_PROTOCOL_VERSION = 1.0`, wire `monoagens.body.v1`; compatibility `(M_msg == M_gw) && (m_msg <= m_gw)`).
- Gateway discovery (`crates/gateway/src/plugin_presets.rs`): preset ids `telegram`/`whatsapp`, binary file names `body-telegram`/`body-whatsapp` searched in exe dir, workspace `target/{release,debug}`, WhatsApp's own `plugins/whatsapp/target/`, then `PATH`. Config via `MONOAGENS_PLUGIN_CONFIG` (→ `plugins/<id>.toml`), state via `MONOAGENS_PLUGIN_STATE_DIR`/`MONOAGENS_BODY_STATE_DIR` (`load_state_dir_from_env` in Kit).
- Conformance (`crates/conformance`, binary `monoagens-conformance`) stays authoritative in MonoHarness.

Pre-existing original-checkout delta (owner, uncommitted, **must not be touched**):

- `M plugins/telegram/src/lib.rs` (+102/−8 vs `292c7435`): adds `resolve_tg_user_actor_with_map` / `resolve_tg_user_actor` honoring `MONOAGENS_TG_USERNAME_ACTORS` (`username=actor_id,...`, case-insensitive, `@` optional) before falling back to `tg:user:<id>`; applied at 7 call sites (admin list, message actor, group-member record/join/leave, approval callback resolver/actor, message-reaction actor) plus a unit test.
- Untracked `lab/adapters/venv-freeze.txt`, `training/venv-freeze.txt` — unrelated freeze inventories, ignored by this change.

## Goals / Non-Goals

Goals: two independent local repos (`Mono-Telegram`, `Mono-WhatsApp`) + shared staged SDK repo, each buildable/testable standalone (with SDK sibling), preserving IDs/binaries/config/state/wire; reusable CI + release workflow per repo; reversible (delete staging dirs, MonoHarness untouched).

Non-goals: removing `plugins/telegram|whatsapp` from MonoHarness, crates.io/GitHub publication, remote creation, real pairing/accounts, installer/updater changes (release-hardening worker owns those), protocol/conformance relocation.

## Decisions

### 1. Staging parent (outside any checkout, no collisions)

`/home/muqsith/orca/workspaces/MonoHarness/` contains only the two Orca worktrees; sibling staging there is outside every Git checkout:

- `.../MonoHarness/Mono-SDK` — shared SDK repo
- `.../MonoHarness/Mono-Telegram`
- `.../MonoHarness/Mono-WhatsApp`

Verified no pre-existing directories with those names before creation.

### 2. Versioning and SDK plan

| Crate | Package | Version at extraction | Consumer form |
|---|---|---|---|
| `crates/protocol` | `monoagens-protocol` | `0.1.0` | SDK-internal path |
| `sdk/rust` | `monoagens-body-sdk` | `0.1.0` | `version = "0.1.0"`, sibling path |
| `plugins/kit` | `monoagens-body-kit` | `0.1.0` | `version = "0.1.0"`, sibling path |
| `plugins/telegram` | `body-telegram` | `0.1.0` (own repo) | binary `body-telegram` |
| `plugins/whatsapp` | `body-whatsapp` | `0.1.0` (own repo) | binary `body-whatsapp` |

- Mono-SDK repo layout mirrors source: `protocol/` (from `crates/protocol`, minus nothing), `sdk/rust/` (`monoagens-body-sdk`), `body-kit/` (from `plugins/kit`). Internal deps rewritten to sibling-relative paths with `version` requirements retained.
- Extracted plugins depend on SDK crates as `{ version = "0.1.0", path = "../Mono-SDK/body-kit" }` etc. Cargo strips `path` on publish, so the crates.io move removes only the path. Relative paths only — portable across machines where the three repos are cloned side by side; no `$HOME`-absolute paths anywhere.
- Independent semver after extraction: plugin patches/minors may advance independently; any protocol change is additive-minor under the existing `(M_msg == M_gw) && (m_msg <= m_gw)` rule and lands in MonoHarness first (protocol authority stays there), then flows to Mono-SDK as a versioned release.
- **Dependency gate (reported, not hidden):** until `monoagens-protocol`/`monoagens-body-sdk`/`monoagens-body-kit` are published, a lone plugin clone without the SDK sibling will not build. The staged sibling layout is the validated interim; the publish step is a follow-up owner action.

### 3. Extraction mechanics and history

`git-filter-repo` is not installed; `git filter-branch`/`subtree split` against the shared MonoHarness repo was rejected (pollutes source refs, entangled workspace-shared history). Feasible-history approach used:

- Copy the plugin tree **from committed `HEAD` in the isolated `mono-plugin-extraction` worktree** (the worktree is clean at `292c7435`; the original checkout's uncommitted delta is not in this tree).
- First commit in each staged repo carries `Source: MonoHarness@<sha> path <path>` trailers; `EXTRACTION.md` records source commit, path history (`git log --follow` for the path, preserved in `EXTRACTION-HISTORY.txt`), license (Apache-2.0, `LICENSE` copied), and the dependency/compatibility contract.
- Rewrite only manifests: drop `[workspace]` inheritance (`version.workspace`/`edition.workspace`/`license.workspace`/`[lints] workspace`) to explicit `0.1.0`/`2024`/`Apache-2.0`, add `[workspace]` so each repo (and the SDK repo) is its own root, point SDK deps at the sibling, and regenerate an independent `Cargo.lock` (`cargo generate-lockfile` / first build). WhatsApp already stands alone (excluded from workspace) — manifest changes are only the SDK paths.

### 4. Telegram owner-delta reconciliation

The delta is reconciled **only** in staged `Mono-Telegram`, as a second commit on top of the extraction commit, derived read-only from `git -C /home/muqsith/Projects/MonoHarness diff -- plugins/telegram/src/lib.rs`:

- Commit 1: `chore: extract body-telegram from MonoHarness@292c7435`
- Commit 2: `fix(telegram): honor MONOAGENS_TG_USERNAME_ACTORS username mapping` (owner delta, same diff, plus `docs/owner-delta-telegram.patch` preserved verbatim in-repo for audit; patch SHA-256 recorded in `EXTRACTION.md`).

Fallback behavior is unchanged when the env var is unset (`tg:user:<id>`), so wire/config compatibility holds with and without the delta. At any future cutover, whoever removes `plugins/telegram` from MonoHarness must first land this delta (or the staged commit) there — recorded as a cutover precondition, not performed here. Untracked freeze inventories are not copied anywhere.

### 5. Reusable release/conformance workflow

Each staged repo gets `.github/workflows/ci.yml` (clippy/test on stable, sibling-SDK checkout step) and `.github/workflows/release.yml` (tag `v*` → build the body binary per-OS matrix adapted from MonoHarness `release.yml`, package `body-<id>` archive + SHA256SUMS). These run only after a remote exists; locally they are validated by executing the same commands directly. The fmt gate is omitted initially: MonoHarness sources at `292c7435` are fmt-dirty under current stable rustfmt (verified upstream), and staged sources are kept verbatim; re-add `cargo fmt --check` after an upstream normalization. Clippy `-D warnings` and tests are gated from day one.

Conformance gate: `monoagens-conformance body --level must` remains run from MonoHarness (authority). Each repo documents the exact command and a `scripts/conformance.sh` that expects `MONOHARNESS_DIR` (or a published conformance binary) — reported paste-up dependency, never a faked pass.

### 6. Install/upgrade compatibility fixtures (cutover gate, local)

Before any future removal from MonoHarness, verify with local fixtures only:

1. `cargo test` green in the staged repo (existing integration suites moved verbatim; Telegram suite includes the delta's unit test).
2. Offline stdio smoke: built `body-telegram`/`body-whatsapp` with no token/session stays pure NDJSON on stdout and answers `body/discover` with the same capability ids/hashes as the MonoHarness build.
3. Config/state fixture: temp `MONOAGENS_PLUGIN_CONFIG` + `MONOAGENS_PLUGIN_STATE_DIR` pointing at pre-existing state copies are read in place (no migration, no renamed files).
4. Binary discovery: place the staged binary where Gateway searches (exe dir/`PATH`) under the same file name and confirm preset resolution picks it up unchanged.

This change performs 1–3 for the staged builds and records them; step 4's cutover (swapping the discovered binary) awaits owner approval because it changes which binary the live Gateway runs.

## Risks

- Sibling-path build breaks a standalone clone → mitigated above (publish gate explicitly reported).
- Owner delta diverges further before cutover → staged patch + SHA makes drift obvious; re-reconcile by re-deriving the diff, never by editing the original checkout from the staging side.
- Duplicate maintenance while both copies exist → cutover gate forbids removal until verification passes; MonoHarness copies remain canonical until then.
