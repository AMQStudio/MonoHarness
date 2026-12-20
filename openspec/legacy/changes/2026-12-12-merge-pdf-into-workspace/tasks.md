# Tasks

- [x] 1.1 Copy/adapt PDF sources into staged Mono-Workspace (`pdf_body`, `pdf_config`, `pdf_rag`), combined `WorkspacePdfBody`, canonical `[pdf]` workspace config, merged main with blob bridge
- [x] 1.2 New `tests/workspace_pdf_tests.rs` (discover union, index/search/read/list/delete, blob_ref, disabled, refusals, TOML) — DONE: file present in standalone Mono-Workspace (`tests/workspace_pdf_tests.rs`, verified in reconciliation session); 6/6 PDF tests green recorded in prior-session retest at Mono-Workspace `73d676c`
- [x] 1.3 `cargo test` + clippy for merged Mono-Workspace green under serial flock (jobs=1, threads=1) — DONE: cargo test green recorded (retest at `73d676c`); clippy re-run in mono-workspace at `Projects/Mono/mono-workspace` via `scripts/lowres-cargo.sh clippy --all-targets -- -D warnings` — clean (Finished dev profile, no warnings)
- [x] 1.4 B-MUST conformance for merged binary + offline discover smoke — DONE: B-MUST-01..07 pass recorded for merged Mono-Workspace binary in prior-session retest output
- [x] 1.5 Standalone `Mono-PDFReader` staging left untouched/superseded; MonoHarness sources untouched
