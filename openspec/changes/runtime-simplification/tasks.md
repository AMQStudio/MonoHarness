# Tasks

Each task is one reviewable commit with the full test suite of its crate.

- [ ] 1. Record the present production lines per file and the golden outputs.
- [ ] 2. `Soul` struct; Guardrails per soul; delete `DoorsSlot` and the swap. `cargo test -p monoharness-gateway`
- [ ] 3. Commands with a soul id only; delete the doubled ones. Test with two souls that each command reaches the right
      one. `cargo test -p monoharness-gateway commands_reach_their_soul`
- [ ] 4. One approval path; test default and other soul with the same cases, also after a restart.
      `cargo test -p monoharness-gateway approval_same_for_every_soul`
- [ ] 5. Move `runtime.rs` into its files (moves only).
- [ ] 6. Move `provider.rs` into its files; cut `execute_prepared_inner` into route, call, retry and settle.
- [ ] 7. Core: one function per act. `cargo test -p monoharness-core`
- [ ] 8. Delete `auto_resolve_send_media_paths`.
- [ ] 9. Golden outputs identical; line counts lower and recorded; hot-path measurement not slower.
- [ ] 10. Architecture page and file map in MonoDocs, `openspec validate runtime-simplification --strict`,
      `bash scripts/ci-local.sh --full`, production-parity check.
