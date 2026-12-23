# Tasks

- [ ] 1. Gateway tests with production-built Guardrails and a manual clock: monitor message in quiet hours is held and
      delivered in one digest; requested reminder is sent on time; message above the cap waits; restart in between loses
      nothing. `cargo test -p monoharness-gateway proactive_digest`
- [ ] 2. Fill the wake hints from the turn's root.
- [ ] 3. Held acts as commitments; delete the queue and the three digest functions with their unit tests.
- [ ] 4. Bot loop from core state: two automated actors stop at the limit, a person resets it.
      `cargo test -p monoharness-gateway bot_loop_stops`
- [ ] 5. Delete the inputs without a producer. `cargo clippy --workspace -- -D warnings`
- [ ] 6. Show held items and their delivery time in the activity view (existing commitment list).
- [ ] 7. Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate proactive-delivery --strict`,
      `bash scripts/ci-local.sh --full`.
