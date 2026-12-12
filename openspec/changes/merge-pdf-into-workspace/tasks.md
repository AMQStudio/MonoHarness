# Tasks

- [x] 1.1 Copy/adapt PDF sources into staged Mono-Workspace (`pdf_body`, `pdf_config`, `pdf_rag`), combined `WorkspacePdfBody`, canonical `[pdf]` workspace config, merged main with blob bridge
- [ ] 1.2 New `tests/workspace_pdf_tests.rs` (discover union, index/search/read/list/delete, blob_ref, disabled, refusals, TOML) — **deferred: owner RAM pause, no cargo until authorized**
- [ ] 1.3 `cargo test` + clippy for merged Mono-Workspace green under serial flock (jobs=1, threads=1) — **deferred per RAM pause**
- [ ] 1.4 B-MUST conformance for merged binary + offline discover smoke — **deferred per RAM pause**
- [x] 1.5 Standalone `Mono-PDFReader` staging left untouched/superseded; MonoHarness sources untouched
