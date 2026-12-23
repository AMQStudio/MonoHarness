# Tasks

Groups are independent except where noted. Merge in this order.

## 1. Messages during a turn
- [ ] 1.1 Core tests that fail today: message while a tool runs, during the last step, two messages, another person
      in a group. `cargo test -p monoharness-core steering`
- [ ] 1.2 `pending_input` on the turn; no end while it is not empty.
- [ ] 1.3 Web: a second message joins the running turn instead of waiting for the per-place lock. Playwright replay
      with live view equal to reloaded view.

## 2. Same turn on every channel
- [ ] 2.1 Test: two tools on a messaging place give one wake. `cargo test -p monoharness-core channel_turn_joins_tools`
- [ ] 2.2 Core assigns turn ids; delete the per-receipt wake path.

## 3. Notes about progress
- [ ] 3.1 Test: after three failures the prompt names the capability, the count and the last error.
      `cargo test -p monoharness-core progress_note`
- [ ] 3.2 Marker payload, `[PROGRESS]` note, repeat notice; polling with changing results gets no notice.

## 4. Before ending (after 3)
- [ ] 4.1 Tests: failed write then "done" gives one more step; honest "it failed" ends; chat without tools never gets
      an extra step; works for a reply in any language. `cargo test -p monoharness-core unresolved_before_end`
- [ ] 4.2 Delete `speak_only.rs`, its failover branch and its tests that assert phrases. Move the tests that assert
      behaviour (attachment not opened, tool work announced) to 4.1.
- [ ] 4.3 Speak/silent and cost gates unchanged. `cargo run -p monoharness-conformance -- eval`

## 5. Parallel tools
- [ ] 5.1 Gateway test with a concurrent mock plugin: three 300 ms reads finish in under 600 ms; two writes to one
      path never overlap; results keep call order. `cargo test -p monoharness-gateway parallel_reads_serial_writes`
- [ ] 5.2 Resource locks, `resource` pointer, `concurrent` in discovery.
- [ ] 5.3 `mono-sdk`: concurrent `run_stdio`, immediate cancel; conformance case for both. Then release the plugins.

## 6. Finish
- [ ] 6.1 Live check with the allowed model: message during a long command; failing command; two reads.
- [ ] 6.2 Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate loop-behaviour --strict`,
      `bash scripts/ci-local.sh --full`.
