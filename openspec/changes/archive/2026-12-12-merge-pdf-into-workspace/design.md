# Design

## Merge mechanics (in staged Mono-Workspace, on top of extraction commit)

- `src/pdf_rag.rs` ← `plugins/pdf-reader/src/rag.rs` verbatim except `crate::config` → `crate::pdf_config`.
- `src/pdf_config.rs` ← `plugins/pdf-reader/src/config.rs` minus standalone-file loading (`load_or_init_from_env/path` removed, legacy tests removed); keeps `PdfReaderConfig` fields/defaults, adds `validate()` reused by `from_toml_str`. `MONOAGENS_EMBED_ENDPOINT` override retained.
- `src/pdf_body.rs` ← `plugins/pdf-reader/src/lib.rs` adapted: `DEFAULT_BODY_ID = "plugin-workspace"`, `DEFAULT_PLACE_ID = "cap:workspace"`, `from_env()` removed, `descriptors()` made public for composition, `with_body_id`/`with_place`/`holds_action` added, ownership error strings aligned to `plugin-workspace`. All capability logic, chunking/RAG, TCK-probe and access checks verbatim.
- `WorkspaceConfig` gains `pdf_enabled: bool = true` and `pdf: PdfReaderConfig` (`[pdf]` section in `workspace.toml`); `Eq` derive dropped (f64 fields); `from_toml_str` validates `[pdf]`; `to_toml_string` renders `pdf_enabled` before `[role_quotas]` and a `[pdf]` table after it (roundtrips; existing struct-literal tests use `..Default::default()`).
- `WorkspacePdfBody` (in `lib.rs`): `new(config, state_dir)` / `from_workspace(...)` aligns PDF identity to the workspace body/place; `discover` merges sorted capabilities and deduped sorted places under the workspace body id; `discover_meta` merges capability labels; `execute` routes by capability id (unknown-capability error when PDF disabled); `cancel`/`resolve_approval` route to the PDF body only when it holds the action, else workspace; `on_percept` delegates to workspace (same place).
- `main.rs`: workspace `--body-id/--place/--root` handling preserved; stdio loop adopts the PDF main's reader-thread + `StdioBlobBridge` (`blob/get` with `verify_blob_get`) so `pdf.index` blob attachments keep working; builder id `plugin-workspace`.
- Deps added to `plugin-workspace`: `base64 0.23`, `lopdf 0.47`, `reqwest 0.13 (blocking,json)` (PDF embed sidecar).
- Tests (new `tests/workspace_pdf_tests.rs`): merged discover (caps+places+body id), index/search/read_page/list/delete through the combined handler, blob_ref index via fake resolver, pdf-disabled unknown-capability, wrong-place refusal, empty-audience error, `[pdf]` TOML parse+validation+roundtrip. Existing workspace suite must stay green.

## Non-goals

No MonoHarness changes, no `pdf-reader` preset/catalog cleanup (later owner cutover), no legacy config/state migration (owner: unreleased, clean canonical only), no standalone PDF repo commit.
