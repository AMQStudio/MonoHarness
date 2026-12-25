# Tasks

- [x] 1. Core tests with the scripted provider: one worker returns a report; three in parallel plus a fourth that waits;
      worker ends without report; parent stopped. `cargo test -p monoharness-core worker`
- [x] 2. `task.start`, `task.report`, `task:` places, depth and number limits, settle into the parent's receipt.
- [x] 3. Permission tests: tool outside the parent's rights is refused; untrusted parent gives untrusted worker and
      report; worker cannot speak. `cargo test -p monoharness-gateway worker_permissions`
- [x] 4. Budget share and "report now" step. `cargo test -p monoharness-gateway worker_budget`
- [x] 5. User message while workers run; report after the turn has ended; restart with a running worker.
      `cargo test -p monoharness-core worker_waiting`
- [x] 6. Use the settle path for named-soul delegation; delete the log-reading watcher.
      `cargo test -p monoharness-gateway delegation`
- [x] 7. Web: task card, transcript view, stop; texts EN and ID; live view equals reloaded view.
      `cd web && TZ=UTC npm test`, Playwright replay.
- [x] 8. Greeting budget still holds. `cargo run -p monoharness-conformance -- eval`
- [x] 9. Live check: "compare these three pages" with three workers; parent prompt contains reports only.
- [ ] 10. Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate ephemeral-workers --strict`,
      `bash scripts/ci-local.sh --full`.
