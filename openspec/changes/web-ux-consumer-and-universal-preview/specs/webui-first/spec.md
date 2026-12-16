# webui-first Delta Spec

## ADDED Requirements

### Requirement: Active chat no-refresh guard and clean provider labels
`selectSession(place, soulId)` SHALL skip clearing `messages` and skip calling `api.listMessages(place)` when the requested `(place, soulId)` is already cleanly loaded (`!loadingSessionPlace && !error`), while still clearing unread and promise alert badges for that place. `ProviderBrand` and `ScopedSettings` SHALL render `<ProviderLogo />` without a redundant `<Folder />` icon beside provider labels.

#### Scenario: Clicking the already-active session preserves messages without refetching
- **WHEN** the user clicks the currently active session row and no load or error is active
- **THEN** `selectSession` clears unread/alert indicators for that place and returns without clearing messages or calling `api.listMessages`

### Requirement: Linear-time reasoning sentence boundary spacing
`join_reasoning_chunks` (`crates/web/src/turn_registry.rs`) and `appendReasoningChunk` / `normalizeReasoningSpacing` SHALL insert a single space between adjacent reasoning chunks when the previous chunk ends with `.`, `!`, or `?` and the next begins with an ASCII letter without leading whitespace, while preserving decimals, version tags, filenames, and URLs.

#### Scenario: Missing spaces between reasoning sentences are repaired without corrupting tokens
- **WHEN** reasoning streams or restores `["Checking app.tsx.", "Next I will verify v1.0 at https://docs.amqs.net."]`, or `["Done!Now running."]`, or `["1.", "5"]`
- **THEN** spaces are inserted before `Next` and `Now`, while `app.tsx`, `v1.0`, `https://docs.amqs.net`, and `1.5` remain intact

### Requirement: Mobile sidebar zero-overlap drawer behavior
`MultiBotSidebar` SHALL detect viewports `<= 639px` via `window.matchMedia("(max-width: 639px)")`, keep `effectiveCollapsed` false on mobile, size the mobile drawer to `"min(85vw, 300px)"`, and apply `-translate-x-full pointer-events-none invisible sm:visible sm:pointer-events-auto sm:translate-x-0` when `!mobileOpen`.

#### Scenario: Mobile viewport ignores desktop collapse rail
- **WHEN** `MultiBotSidebar` renders closed on a `<= 639px` viewport with desktop `collapsed=true`
- **THEN** the mobile drawer stays off-screen and non-interactive instead of overlapping chat content with a 56px rail

### Requirement: Compact auto-resized inline HTML previews
`InlineDiagram` with `autoResize` SHALL inject `html,body{height:auto!important;min-height:0!important;}`, measure bounding height from `document.body.children`, start at `240px` (`minHeight: 160px`), and cap height at `560px` while verifying both `event.origin` and `event.source` on `message` events.

#### Scenario: Compact HTML card ignores viewport height inflation
- **WHEN** `InlineDiagram` renders a compact card styled with `min-h-screen` or `100vh`
- **THEN** the measured frame height fits content tightly between `160px` and `560px`

### Requirement: Consumer-grade deploymentMode ("local" | "managed") across Kit
`MonoKitComposition` and `useStore` SHALL accept `deploymentMode?: "local" | "managed"` (defaulting to `"local"`). In `"managed"` mode, `ScopedSettings` SHALL omit `providers`/`runtime` from default `visibleTabs`, label Plugins as `Connectors`, show `Active`/`Inactive` status, and hide runtime controls, Git installs, TOML editors, and raw IDs; `ChatCanvas` SHALL show friendly errors with `[Retry]`/`[Switch Model]` and a composer `Connectors` popover.

#### Scenario: Managed mode presents consumer Connectors UX and friendly errors
- **WHEN** `deploymentMode="managed"` is active and the user opens Settings, views a failed turn, or clicks the composer Connectors trigger
- **THEN** Settings shows Connectors with Active/Inactive toggles without runtime or TOML controls, error cards offer Retry and Switch Model, and the composer toggles connectors cleanly

### Requirement: Hierarchical @ composer menu with Artifacts drill-down
The `@` composer menu in `ChatCanvas` SHALL render an `Artifacts` category row with a count badge and chevron arrow alongside bots. Activating or pressing `ArrowRight` on `Artifacts` SHALL drill into a searchable artifact submenu, with `← Back`, `ArrowLeft`, or `Escape` returning to the root menu.

#### Scenario: User drills into and searches workspace artifacts from @
- **WHEN** the user types `@`, selects or presses `ArrowRight` on `Artifacts`, and types a filter query
- **THEN** the menu switches to matching artifacts and returns to the root `@` menu on Back, `ArrowLeft`, or `Escape`

### Requirement: Universal File Preview and Inline Asset Cards
`UniversalFilePreview` and `ChatCanvas` inline asset cards SHALL preview images, video, audio, PDF, HTML, SVG, Markdown, delimited tables, Excel workbooks, `.docx`, `.pptx`, 3D models (`.stl`, `.obj`, `.gltf`, `.glb`), and code using lazy-loaded viewers with Blob URL revocation and WebGL cleanup on unmount.

#### Scenario: Inline asset card opens UniversalFilePreview with one-click download
- **WHEN** an assistant turn references a workspace file or the user selects a file in Workspace Files
- **THEN** an inline card or panel opens `UniversalFilePreview` with format-appropriate rendering and one-click download

### Requirement: HTTP Range binary workspace file streaming endpoint
`GET /api/workspace/file` SHALL enforce soul RBAC (`workspace.read_binary`), serve inline previews with `Content-Security-Policy: sandbox` for HTML/SVG, support `download=1` sanitized attachment downloads, and handle single-byte `Range` headers with `206 Partial Content` (`Content-Range`) and `416 Range Not Satisfiable`.

#### Scenario: Range streaming returns exact byte slices with 206 Partial Content
- **WHEN** a client sends `GET /api/workspace/file` with `Range: bytes=0-9`
- **THEN** the server responds `206 Partial Content` with the requested 10-byte slice and matching `Content-Range` header
