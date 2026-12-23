# Tasks

- [ ] 1. Prefix test: request N without its last part is a byte prefix of request N+1, across three messages and two
      tool steps. `cargo test -p monoharness-reason transcript_is_append_only`
- [ ] 2. Build the transcript from `read_place_tail` plus the turn's events; delete the working-set and tail builders.
- [ ] 3. Render messages with natural roles and the "now" part last, for all three dialects.
      `cargo test -p monoharness-reason dialect`
- [ ] 4. Privacy: place with a new member, linked account, hard forget of a summarised message.
      `cargo test -p monoharness-core transcript_visibility`
- [ ] 5. `context.compacted` event, 80% rule, retry after a "too long" error with a scripted provider.
      `cargo test -p monoharness-gateway compaction`
- [ ] 6. Recall and cost gates. `cargo run -p monoharness-conformance -- eval`; update golden files in one commit.
- [ ] 7. Live check: ten-message chat, cached tokens per message; a long chat with a small configured window.
- [ ] 8. Docs, `CHANGELOG.md` (breaking prompt layout), MonoDocs EN/ID,
      `openspec validate conversation-transcript --strict`, `bash scripts/ci-local.sh --full`.
