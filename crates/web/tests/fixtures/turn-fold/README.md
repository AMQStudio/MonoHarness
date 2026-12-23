# turn-fold golden fixtures

Each `*.json` is `{ "envelopes": [...], "expected_view": {...} }`:

- `envelopes` is a turn's SSE frames (`TurnEnvelope`, contract v2) in arrival order. Ephemeral
  `part.delta` / `turn.activity` frames are included and must not change the folded view.
- `expected_view` is `fold(envelopes)` (`status`, `reason`, `error`, `parts`, `last_seq`).

The page's fold must reproduce `expected_view` with sorted keys (canonical JSON), which the vitest
`web/src/lib/turnParts.test.ts` checks. The Rust test `turn_fold_fixtures_parse` checks that the
server can read and write every frame.
