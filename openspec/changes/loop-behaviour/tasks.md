# Tasks

Groups are independent except where noted. Merge in this order.

## 1. Messages during a turn
- [x] 1.1 Core tests that fail today: message while a tool runs, during the last step, two messages, another person
      in a group. `cargo test -p monoharness-core steering`
- [x] 1.2 `pending_input` on the turn; no end while it is not empty.
- [x] 1.3 Web: a second message joins the running turn instead of waiting for the per-place lock. Playwright replay
      with live view equal to reloaded view.

## 2. Same turn on every channel
- [x] 2.1 Test: two tools on a messaging place give one wake. `cargo test -p monoharness-core channel_turn_joins_tools`
- [x] 2.2 Core assigns turn ids; delete the per-receipt wake path.

## 3. Notes about progress
- [x] 3.1 Test: after three failures the prompt names the capability, the count and the last error.
      `cargo test -p monoharness-core progress_note`
- [x] 3.2 Marker payload, `[PROGRESS]` note, repeat notice; polling with changing results gets no notice.

## 4. Before ending (after 3)
- [x] 4.1 Tests: failed write then "done" gives one more step; honest "it failed" ends; chat without tools never gets
      an extra step; works for a reply in any language. `cargo test -p monoharness-core unresolved_before_end`
- [x] 4.2 Delete `speak_only.rs`, its failover branch and its tests that assert phrases. Move the tests that assert
      behaviour (attachment not opened, tool work announced) to 4.1.
- [x] 4.3 Speak/silent and cost gates unchanged. `cargo run -p monoharness-conformance --bin monoharness-conformance -- eval`

## 5. Parallel tools
- [x] 5.1 Gateway test with a concurrent mock plugin: three 300 ms reads finish in under 600 ms; two writes to one
      path never overlap; each result names its call. `cargo test -p monoharness-gateway parallel_tools`
- [x] 5.2 Resource locks, `resource` pointer, `concurrent` in discovery.
- [x] 5.3 `mono-sdk`: concurrent `run_stdio`, immediate cancel; conformance case for both.
- [ ] 5.4 Release the SDK and the plugins that declare `concurrent`.

## 6. Finish
- [x] 6.1 Live check with the allowed model: message during a long command; failing command; two reads.
- [x] 6.2 Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate loop-behaviour --strict`.
- [ ] 6.3 `bash scripts/ci-local.sh --full`, once for all work of the pull request.
