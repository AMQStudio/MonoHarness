# Tasks

- [x] 1. Golden request test: two different messages in one conversation give byte-identical `tools` and system
      text. Fails today. `cargo test -p monoharness-gateway tools_are_byte_stable_across_messages`
- [x] 2. Sort tools by id; drop `[DYNAMIC_CAPABILITIES]` when native tools are sent.
- [x] 3. Remove envelope fields from schemas; fill defaults when parsing. Keep accepting them.
      `cargo test -p monoharness-reason tool_call_without_envelope`
- [x] 4. `on_demand` flag, index lines, `tool.describe`, `tool.call`. Test that Guardrails, approval card and
      receipt show the real capability. `cargo test -p monoharness-gateway on_demand_tool_is_gated_as_itself`
- [x] 5. Permission test: a guest's index lists only what the guest may use.
      `cargo test -p monoharness-gateway on_demand_index_respects_permissions`
- [x] 6. Cost gate: fixed "hello" request, request bytes at or below 17,000 (about 4,500 tokens).
      `cargo test -p monoharness-gateway hello_request_stays_within_budget`
- [ ] 7. Live check with the allowed model: "hello" tokens, cached tokens on the second turn, ten administration
      requests. Write the numbers in the pull request.
- [ ] 8. Docs, `CHANGELOG.md`, MonoDocs EN/ID, `openspec validate prompt-cost --strict`,
      `bash scripts/ci-local.sh --full`.
