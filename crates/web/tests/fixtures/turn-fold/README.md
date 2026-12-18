# turn-fold golden fixtures

Each `*.json` is `{ "envelopes": [...], "expected_view": {...} }`:

- `envelopes` is a turn's SSE frames (`TurnEnvelope`, contract v2) in arrival order. Ephemeral
  `part.delta` / `turn.activity` frames are included and must not change the folded view.
- `expected_view` is `fold(envelopes)` (`status`, `reason`, `error`, `parts`, `last_seq`).

Both folds must reproduce `expected_view` with sorted keys (canonical JSON): the Rust test
`turn_fold_golden` (`crates/web/src/turn_fold.rs`) and the vitest `web/src/lib/turnParts.test.ts`.
To regenerate after an intentional contract change: `MONO_UPDATE_GOLDEN=1 cargo test -p monoharness-web turn_fold_golden`.
