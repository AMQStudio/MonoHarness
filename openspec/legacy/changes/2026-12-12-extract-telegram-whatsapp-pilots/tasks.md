# Tasks

## 1. Planning artifacts

- [x] 1.1 Record versioning/dependency/SDK plan, Telegram owner-delta accounting, staging layout, and cutover gates in this change (`proposal.md`, `design.md`, `specs/standalone-plugin-repositories/spec.md`)
- [x] 1.2 `openspec validate extract-telegram-whatsapp-pilots --strict` passes

## 2. Staged SDK repository

- [x] 2.1 Create `Mono-SDK` under the staging parent from MonoHarness@`292c7435`: `protocol/` (`monoagens-protocol`), `sdk/rust/` (`monoagens-body-sdk`), `body-kit/` (`monoagens-body-kit`), sibling-relative internal paths with `version = "0.1.0"`, independent lockfile, `EXTRACTION.md` + history attribution
- [x] 2.2 `cargo test` green in `Mono-SDK` (26 tests incl. 15 protocol + 8 body-kit); clippy `-D warnings` green

## 3. Mono-Telegram pilot

- [x] 3.1 Extract `plugins/telegram`@`292c7435` into `Mono-Telegram` (explicit `0.1.0`/`2024`/`Apache-2.0`, own workspace root + lockfile, sibling SDK paths, tests moved verbatim, `.github/workflows/{ci,release}.yml`, `EXTRACTION.md` + `EXTRACTION-HISTORY.txt`, `LICENSE`)
- [x] 3.2 Reconcile owner delta only in staging: separate commit applying the read-only original diff, `docs/owner-delta-telegram.patch` preserved, SHA-256 recorded; original checkout verified untouched (same `M` + 2 untracked)
- [x] 3.3 `cargo test` green in `Mono-Telegram` (3 unit + 15 integration, incl. delta test); offline stdio/`body/discover` smoke green; B-MUST conformance 01–07 pass via MonoHarness `monoagens-conformance`; config/state fixture (env `MONOAGENS_PLUGIN_CONFIG`/`STATE_DIR`) verified

## 4. Mono-WhatsApp pilot

- [x] 4.1 Extract `plugins/whatsapp`@`292c7435` into `Mono-WhatsApp` (already standalone-excluded; sibling SDK paths, independent lockfile, tests moved verbatim, workflows, `EXTRACTION.md` + history, `LICENSE`)
- [x] 4.2 `cargo test` green in `Mono-WhatsApp` (1 lib + 5 bin + 15 integration); offline stdio smoke green; B-MUST conformance 01–07 pass; config/state fixture verified (live pairing/session not exercised — no real account, by design)

## 5. Gates and handoff

- [x] 5.1 Verify MonoHarness untouched: `plugins/telegram|whatsapp` still present and building from the worktree; no edits outside this change's artifacts
- [x] 5.2 Report paths, commits/diffs, SDK compatibility, test results, and blockers (SDK publication, conformance binary, cutover) via `worker_done`; no remote/push/publication performed
