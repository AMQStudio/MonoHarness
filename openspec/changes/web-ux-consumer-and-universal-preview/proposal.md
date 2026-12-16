# Change: Consumer WebUI UX Polish & Universal File Preview

## Why

Several friction points affected App Mono end-user polish, mobile usability, and multi-format workspace previews:
1. Re-clicking an active chat cleared messages and triggered a redundant reload.
2. Folder icons duplicated `<ProviderLogo />` beside provider labels.
3. Reasoning chunks lacked spaces at sentence boundaries (`.`, `!`, `?` followed directly by letters) across live streaming and persisted traces.
4. Collapsed desktop sidebar mode left a 56px rail overlapping mobile chat views (`<= 639px`).
5. `autoResize` inline HTML previews inflated to full viewport height on `100vh`/`min-h-screen` templates.
6. Managed hosting deployments exposed raw local-runtime controls (Start/Stop/Restart, Git repo installs, TOML editors, technical provider errors) instead of a consumer-ready Connectors and friendly error experience.
7. Flat `@` composer menus became noisy when workspaces accumulated many artifacts.
8. Workspace Files and chat asset links only offered simple text/image/PDF/HTML previews, and binary files were fetched strictly via JSON base64 without HTTP `Range` streaming for audio, video, or large documents.

## What Changes

- **Active Chat & Provider Visual Polish**: `selectSession` skips redundant clearing/fetches when already viewing a cleanly loaded session; redundant `<Folder />` icons beside `<ProviderLogo />` are removed.
- **Reasoning Boundary Spacing**: Rust `join_reasoning_chunks` and TypeScript `appendReasoningChunk` / `normalizeReasoningSpacing` insert spaces at sentence boundaries in linear time while preserving decimals (`1.5`, `v1.0`), filenames (`app.tsx`), and URLs (`https://docs.amqs.net`).
- **Mobile Sidebar & Compact HTML Preview**: `MultiBotSidebar` tracks `(max-width: 639px)` (`effectiveCollapsed = isMobile ? false : collapsed`), uses `"min(85vw, 300px)"` width on mobile, and hides closed drawers off-screen (`pointer-events-none invisible`). `InlineDiagram` overrides `100vh`/`100%` inflation during `autoResize`, measuring child bounding boxes between `160px` (`240px` initial) and `560px` max.
- **Consumer `deploymentMode?: "local" | "managed"`**: Exposed across `MonoKitComposition`, `useStore`, `ScopedSettings`, and `ChatCanvas`. In `"managed"` mode, plugins become Connectors (`Active`/`Inactive`), technical runtime/provider controls are omitted by default, error cards show calm copy with `[Retry]` and `[Switch Model]`, and the composer exposes a `Connectors` quick-toggle popover.
- **Hierarchical `@` Composer Submenu**: Root `@` menu renders an `Artifacts` category row with count badge and `>` chevron, drilling into a searchable artifacts submenu (`ArrowRight`/`Enter` in, `ArrowLeft`/`Escape`/Back out).
- **Universal File Preview & HTTP `Range` Streaming**: Added `GET /api/workspace/file` in `monoharness-web` (RBAC-enforced `workspace.read_binary` with `206 Partial Content` / `416`, `download=1`, and sandbox CSP on HTML/SVG), plus `UniversalFilePreview`, `InlineAssetCards`, and lazy-loaded viewers (`DataTableView`, `SpreadsheetViewer`, `DocxViewer`, `PptxViewer`, `ThreeDViewer`).

## Impact

- Affected specs: `webui-first`
- Affected crates/packages: `crates/web`, `web/`
- Backward compatibility: `deploymentMode` defaults to `"local"`, preserving existing local CLI/daemon UI behavior. `GET /api/workspace/file` adds streaming support alongside existing JSON workspace RPCs.
