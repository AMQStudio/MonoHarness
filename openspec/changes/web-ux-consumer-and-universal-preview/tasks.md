# Tasks

- [x] Active chat no-refresh guard in `selectSession` (`web/src/store.ts`) and redundant `Folder` icon removal (`ProviderBrand.tsx`, `ScopedSettings.tsx`).
- [x] Linear-time reasoning spacing in `crates/web/src/turn_registry.rs` (`join_reasoning_chunks`) and `web/src/lib/utils.ts` / `store.ts` / `ThinkingTimeline.tsx`.
- [x] Mobile sidebar zero-overlap (`useIsMobileViewport` in `MultiBotSidebar.tsx`) and compact `InlineDiagram` `autoResize` measurement.
- [x] `deploymentMode?: "local" | "managed"` across `MonoKitComposition`, `useStore`, `ScopedSettings`, `ChatCanvas`, and EN/ID i18n, plus hierarchical `@` composer `Artifacts` drill-down submenu.
- [x] `GET /api/workspace/file` HTTP `Range` binary streaming endpoint in `crates/web/src/routes.rs` with integration test in `crates/web/tests/web_tests.rs`.
- [x] `UniversalFilePreview`, lazy format viewers (`DataTableView`, `SpreadsheetViewer`, `DocxViewer`, `PptxViewer`, `ThreeDViewer`), `WorkspaceFilesPanel`, `ArtifactSplitPane`, and `InlineAssetCards` in `ChatCanvas`.
- [x] Verification: `TZ=UTC npm test`, `npm run typecheck`, `npm run lint`, `npm run build`, `openspec validate --all --strict`, and `scripts/ci-local.sh --full`.
