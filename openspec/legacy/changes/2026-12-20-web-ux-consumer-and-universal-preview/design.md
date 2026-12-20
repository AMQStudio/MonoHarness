# Design: Consumer WebUI UX Polish & Universal File Preview

## Context

- `MonoHarness` WebUI (`web/src/kit/`) is exported as a reusable UI kit (`MonoKitComposition`) embedded into hosted turnkey distributions as well as the local App Mono daemon.
- All consumer UX differences must live upstream in `MonoHarness` via a generic `deploymentMode?: "local" | "managed"` flag without SaaS-specific copy or provider coupling.

## Decisions

### Linear-Time Reasoning Boundary Spacing
- Rust (`crates/web/src/turn_registry.rs::join_reasoning_chunks`) and TypeScript (`web/src/lib/utils.ts::appendReasoningChunk`, `normalizeReasoningSpacing`) scan only adjacent boundary characters without backtracking regexes (SonarCloud `S8786` safe).
- A space is inserted after `.`, `!`, or `?` followed directly by an ASCII letter only when the character before `.` is not part of a number (`1.5`), short version (`v1.0`), known extension/identifier token (`app.tsx`), or `://` domain (`https://docs.amqs.net`).

### Consumer `deploymentMode` & Connectors Surface
- `deploymentMode` defaults to `"local"` in `useStore` and `MonoKitComposition`.
- When `"managed"`, `ScopedSettings` omits `providers` and `runtime` from default `visibleTabs`, labels the Plugins tab `Connectors` (`Konektor`), maps status labels to `Active` / `Inactive`, and hides lifecycle buttons (`Start`/`Stop`/`Restart`), Git install, `Raw TOML`, and raw binary/version tags.
- `ChatCanvas` switches failed-turn UI in `"managed"` mode to human-friendly copy with `[Retry]` and `[Switch Model]` (which opens/focuses the model selector) and adds a composer `Connectors` toggle popover.

### HTTP `Range` Binary Streaming & Lazy Universal Previewers
- `GET /api/workspace/file` (`crates/web/src/routes.rs`) accepts `soul`, `path`, and optional `download=1`, enforces soul RBAC (`workspace.read_binary`), parses single-byte `Range` headers (`206 Partial Content`, `Content-Range`, `416 Range Not Satisfiable`), sets `Content-Security-Policy: sandbox` on inline HTML/SVG, and sanitizes `Content-Disposition` filenames.
- `UniversalFilePreview` (`web/src/kit/UniversalFilePreview.tsx`) classifies extensions/MIME types into image, video, audio, PDF, HTML, SVG, Markdown, delimited tables (`DataTableView`), spreadsheets (`SpreadsheetViewer`), `.docx` (`DocxViewer`), `.pptx` (`PptxViewer`), 3D models (`ThreeDViewer`), code, or binary fallback, lazily importing heavy libraries and revoking Blob URLs / disposing WebGL contexts on unmount.
