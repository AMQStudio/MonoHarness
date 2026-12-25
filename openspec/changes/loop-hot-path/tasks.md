# Tasks

- [x] 1. A counting store in the shared test fixtures. Test: a two-tool turn reads at most 200 rows with 1,000 and
      with 10,000 events. Fails today. `cargo test -p monoharness-core turn_reads_are_bounded`
- [x] 2. Web: replace `events_since*` with the cursor read; count with the last sequence number.
      `cargo test -p monoharness-web tool_phase_reads_only_new_events`
- [x] 3. Web: wait on the owner's `watch` channel in the turn driver and event stream; delete both polls.
      `cargo test -p monoharness-web idle_tab_reads_nothing`
- [x] 4. Core: `open_turns`, folded on append. Property test: state after N appends equals state after replay.
      `cargo test -p monoharness-core open_turns_match_replay`
- [x] 5. Store: `(place, seq)` index and `read_place_tail`. `cargo test -p monoharness-store place_tail`
- [x] 6. Core: use both in context assembly. Golden prompts must not change.
      `cargo test -p monoharness-reason` and `cargo test -p monoharness-core context`
- [x] 7. Gateway: delete `refresh_coalesced_plan`'s own tail logic and the replay on soul switch.
      `cargo test -p monoharness-gateway coalesced`
- [x] 8. Repeat the measurement in the proposal and record before and after.
- [ ] 9. `CHANGELOG.md`, docs, `openspec validate loop-hot-path --strict`, `bash scripts/ci-local.sh --full`.

Tasks 2–3 are independent of 4–7 and give the largest gain for an open browser; merge them first.
