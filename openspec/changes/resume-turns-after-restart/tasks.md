# Tasks

- [x] 1. Core tests that fail today: restart with one of two tools in flight; restart during a model call;
      restart with an unanswered message; restart while waiting for approval (must not wake).
      `cargo test -p monoharness-core restart_resumes`
- [x] 2. Core: list open turns and actions after replay; stop marking unanswered addressed inputs as processed;
      write `turn.recovery` with its reason; fail at the second restart without progress.
- [x] 3. Gateway: call `query_body_state` once per plugin after readiness, submit receipts, `unknown` on timeout.
      `cargo test -p monoharness-gateway startup_settles_open_actions`
- [x] 4. Prove nothing is sent twice: a mock plugin counts executions across a restart.
      `cargo test -p monoharness-gateway restart_never_repeats_an_action`
- [x] 5. Render the restart line and `unknown` receipts. `cargo test -p monoharness-reason restart_note`
- [x] 6. Real-binary check: kill the process during a long tool, start it, see the reply in the browser.
- [x] 7. Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate resume-turns-after-restart --strict`.
- [ ] 8. `bash scripts/ci-local.sh --full`, once for the whole pull request.
