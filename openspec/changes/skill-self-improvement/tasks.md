# Tasks

## A. Outcomes (can be merged alone)
- [ ] A1. Boundary test: a learned procedure used in ten failing turns is retired; in good turns it becomes active. Fails
      today. `cargo test -p monoharness-core procedure_outcomes`
- [ ] A2. Connect outcomes for procedures, lessons and skills at the end of a turn; owner feedback counts.
- [ ] A3. Show counters in Settings → Skills.

## B. Check
- [ ] B1. Case format, creation from turns, held-back split, audience, untrusted text excluded, hard forget.
      `cargo test -p monoharness-core skill_cases`
- [ ] B2. Replay with recorded tool results; a call without recording never reaches a real tool.
      `cargo test -p monoharness-gateway skill_check_is_isolated`
- [ ] B3. Adoption rule as a pure function with a table of examples. `cargo test -p monoharness-core skill_adoption_rule`

## C. Candidates and versions
- [ ] C1. Version files, adoption and rollback as events, trial, owner edit withdraws a version, replay gives the
      same active version. `cargo test -p monoharness-core skill_versions`
- [ ] C2. Candidate step in the sleep cycle, one per night, within the daily limit.
- [ ] C3. Attack tests with a scripted provider: candidate that asks for permissions, edits another file, names the check,
      or copies untrusted text is refused. `cargo test -p monoharness-gateway skill_candidate_refused`

## D. Owner view
- [ ] D1. Differences, score, Undo, Lock, switch (default off). `cd web && TZ=UTC npm test`, Playwright.
- [ ] D2. Live check with the allowed model on one deliberately bad skill: adopted after improvement; a worse candidate is
      not adopted.
- [ ] D3. Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate skill-self-improvement --strict`,
      `bash scripts/ci-local.sh --full`.
