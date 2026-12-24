# Tasks

- [x] 1. Gateway tests with production-built Guardrails and a manual clock: monitor message in quiet hours is held and
      delivered in one digest; requested reminder is sent on time; message above the cap waits; restart in between loses
      nothing. `cargo test -p monoharness-gateway proactive_digest`
- [x] 2. Fill the wake hints from the turn's root.
- [x] 3. Held acts as commitments; delete the queue and the three digest functions with their unit tests.
- [x] 4. Bot loop from core state: two automated actors stop at the limit, a person resets it.
      `cargo test -p monoharness-gateway bot_loop_stops`
- [x] 5. Delete the inputs without a producer. `cargo clippy --workspace -- -D warnings`
- [x] 6. Show held items and their delivery time in the activity view (existing commitment list).
- [x] 7. Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate proactive-delivery --strict` (note: `scripts/ci-local.sh --full` deferred to final coordinator CI).
