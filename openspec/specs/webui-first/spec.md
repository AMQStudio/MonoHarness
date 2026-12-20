# webui-first Specification

## Purpose

Defines the WebUI-first single-binary contract (loopback serving, boot-token session, CSRF/Origin guard, write-only secrets, sandboxed artifact preview, TUI freeze), the per-bot full config contract with free-text instructions, deterministic delegation completion reporting, multimodal attachment pass-through, and `GatewayOwner` session/history/upload helpers.

## Requirements

### Requirement: WebUI-first single-binary serving on loopback
The `monoharness-web` server SHALL bind Axum HTTP/SSE only on `127.0.0.1`, serve the embedded Vite React SPA from `web/dist/` from the same binary as the Gateway, and expose the typed `GatewayOwner` surface to the SPA. It SHALL NOT bind wildcard addresses or require a separate backend process.

#### Scenario: Loopback-only single-binary boot
- **WHEN** the binary starts the WebUI server
- **THEN** it listens exclusively on `127.0.0.1`, serves `web/dist/` assets without a second process, and serves API/SSE endpoints on the same listener

### Requirement: Boot-token session with HttpOnly SameSite cookie and CSRF/Origin guard
Authentication SHALL use a one-time, short-lived boot token printed once at process start, exchanged via `POST /session` for a `HttpOnly; SameSite=Strict` cookie. Every mutating request SHALL additionally require a loopback `Origin`/`Referer` and a CSRF token; cookie possession alone SHALL NOT authorize writes.

#### Scenario: One-time token exchange and guarded mutation
- **WHEN** a client exchanges the boot token once and then issues a mutating request with the cookie plus valid CSRF/Origin headers
- **THEN** the session is established and the mutation succeeds; reusing the token, or mutating without CSRF/Origin, is refused

#### Scenario: Cross-origin mutation refused
- **WHEN** a mutating request arrives with a non-loopback `Origin` or missing CSRF token
- **THEN** the request is refused before reaching `GatewayOwner`

### Requirement: Write-only secrets and hardened sandboxed artifact/diagram preview
HTTP responses SHALL never echo secret values (secret writes return success flags only). HTML/JS/SVG artifacts SHALL render via `SandboxedHtmlPreview` (`allow-scripts` without `allow-same-origin`, verifying `event.origin` and `event.source` on `message` resize events). Markdown rendering SHALL use `MarkdownErrorBoundary` and `isSafeHref`, and `InlineDiagram` SHALL reject bomb-sized Mermaid SVGs.

#### Scenario: Secret write returns no secret material
- **WHEN** a client sets a provider secret through the WebUI API
- **THEN** the response confirms success without containing the secret value

#### Scenario: Artifact preview is sandboxed
- **WHEN** a generated HTML/SVG artifact is previewed
- **THEN** it renders in a sandboxed iframe that cannot read the session cookie or call authenticated APIs

### Requirement: TUI freeze policy
`monoharness-tui` SHALL receive no new features under WebUI-first; it SHALL remain compiling and passing CI as the explicit `monoharness tui` fallback surface.

#### Scenario: Frozen TUI stays green as fallback
- **WHEN** CI builds the workspace
- **THEN** `monoharness-tui` compiles and its tests pass unchanged, with new human-surface work landing in `monoharness-web` instead

### Requirement: Per-bot full config contract
Per-soul config SHALL support `soul.instructions`, `plugins.<id>.{enabled,config}`, `rbac.{allow,deny}`, and `limits.{daily_token_budget,max_output_tokens,max_concurrent_turns}`. `souls.get`, `souls.list`, `souls.create`, and `souls.update` SHALL persist, return, and merge-patch these fields backward-compatibly. Field bounds: instructions ≤ 16,384 bytes with only `\n`/`\t` control chars allowed; secret-like keys inside plugin `config` reject the patch; limits are positive integers.

#### Scenario: Full config round-trips through create, update, restart
- **WHEN** a soul is created with instructions, a plugin config, RBAC patterns, and limits, then updated and the gateway restarts
- **THEN** `souls.get` returns all fields, merge-patch updates only the named fields, and pre-existing soul records without the new fields still load

#### Scenario: Invalid instructions and plugin config secrets are rejected
- **WHEN** a patch carries control characters in `soul.instructions`, exceeds 16,384 bytes, or contains a secret-like key inside `plugins.<id>.config`
- **THEN** the patch is refused with `invalid_params` and the stored soul is unchanged

### Requirement: Instructions wired into the soul system context
`soul.instructions` SHALL be injected as a system message into that soul's reasoning context on every `Reason` wake (not `Classify`/`Consolidate`), without requiring callers to use a fake initial percept.

#### Scenario: Instructions reach the provider request
- **WHEN** a turn runs for a soul with `soul.instructions` set
- **THEN** the captured `ModelRequest` contains the instructions text as a system message after the static prefix

### Requirement: Strictly narrowing per-soul RBAC and limits
Per-soul `rbac.allow`/`rbac.deny` SHALL compose with global Valve policy as an intersection that never widens: role allows are retained only when covered by soul allow patterns, and soul deny patterns are unioned (deny wins). Per-soul `limits` SHALL cap effective config at `min(global, soul)` for token budgets, and `max_concurrent_turns` SHALL fail excess in-flight turns closed without invoking a provider.

#### Scenario: Soul RBAC cannot widen global policy
- **WHEN** global roles allow `chat.speak` and `tool.shell` but the soul allows only `chat.*` and denies `tool.shell`
- **THEN** the effective config permits `chat.*` paths and denies `tool.shell`, and no soul pattern grants a capability the global config denied

#### Scenario: Concurrency limit fails closed
- **WHEN** a soul at `max_concurrent_turns` in-flight reasoning calls receives another turn
- **THEN** the excess call returns a model failure without any provider invocation

### Requirement: Deterministic delegation result_summary
When a delegated turn completes or fails, the delegation task's `result_summary` SHALL be populated deterministically with the final assistant response (bounded to 8,192 UTF-8-safe bytes) or a concise error summary, persisted in the ledger, and returned by both `delegations.get` and `delegations.list`. Submit SHALL still return promptly with state `running`.

#### Scenario: Completed delegation reports its summary everywhere
- **WHEN** a delegated turn produces a `chat.speak` reply
- **THEN** `delegations.get` and `delegations.list` both return state `completed` with `result.summary` containing the reply text

#### Scenario: Failed delegation reports a concise error summary
- **WHEN** a delegated turn fails in the model call
- **THEN** the task is `failed` with `result_summary` and error fields populated, in both get and list projections

### Requirement: Multimodal attachment pass-through
Plan-visible image/PDF attachments SHALL be resolved from custody after `VisibleScope` and context-door checks, MIME-sniffed, size-capped, and attached to the provider request (`image_url` data URIs in the OpenAI-compatible dialect; base64 `image`/`document` source blocks in the Messages-API dialect). Expired, missing, cross-scope, or oversized blobs SHALL degrade to text metadata and never fail the turn or leak other scopes' bytes.

#### Scenario: Image attachment reaches the provider request
- **WHEN** a chat turn carries a PNG handle stored for that soul
- **THEN** the provider request contains an image attachment part with the sniffed `image/png` MIME type

#### Scenario: Missing blob degrades gracefully
- **WHEN** a turn references an expired or unknown handle
- **THEN** the turn proceeds with a text metadata part naming the unavailable attachment and no provider error occurs

#### Scenario: Cross-scope attachment never resolves
- **WHEN** a turn for soul A references a handle stored only under soul B (and not under the uploading actor)
- **THEN** the bytes are not fetched into the request and only text metadata is attached

### Requirement: GatewayOwner session, history, and upload helpers
`GatewayOwner` SHALL expose typed helpers to list/create/rename/delete chat places scoped to a `soul_id`, read ordered chat messages for a `(soul_id, place)`, and stage uploaded attachment blobs into `AttachmentCustodyStore` returning handle metadata (`handle_id`, `modality_slot`, `mime_type`, `byte_len`, `expires_at_ms`).

#### Scenario: Place lifecycle and ordered history
- **WHEN** a place is created, renamed, receives two turns, and history is read
- **THEN** the place lists with its new title and history returns the messages in event order; deleting the place removes it from lists while events remain auditable

#### Scenario: Upload staging returns handle metadata
- **WHEN** a PNG blob is staged for a soul
- **THEN** the result carries the custody handle id and sniffed metadata, and a subsequent chat turn can reference the handle

### Requirement: Local owner registration, login, and logout
The WebUI SHALL persist one local owner (`web_auth.json`, mode `0600`, atomic write) as a PBKDF2-HMAC-SHA256 hash (16-byte salt, ≥100,000 iterations), verified in constant time; plaintext passwords SHALL never be stored. `register` succeeds only once (409 after); `login` rate-limits failures (429); `logout` revokes the session. Auth endpoints stay loopback-pinned; `auth/state` exposes credentials only when authenticated.

#### Scenario: First visit registers exactly once
- **WHEN** an unregistered browser registers and any client registers again
- **THEN** the first succeeds with a session cookie and CSRF token, and the second is refused with 409

#### Scenario: Login, logout, and rate limiting
- **WHEN** credentials are wrong repeatedly, then correct, then the session logs out
- **THEN** wrong attempts are 401 until the budget trips 429, a correct login issues a fresh session, and the revoked cookie no longer authenticates

### Requirement: VS Code-style plugin UI contribution points
Plugins SHALL declare optional UI surface in a manifest `[ui]` table: `sidebar_views`, `right_panels`, `status_bar`, `settings_sections`, `commands` — unique ids, relative non-traversing `entry` paths (validated in `monoharness-gateway`). Contributions SHALL list across enabled plugins; assets SHALL stay confined to the plugin `ui/` root (`nosniff` + CSP); `invoke` SHALL refuse undeclared capabilities, apply RBAC, and surface pending Valve approvals.

#### Scenario: Contributions listed and assets confined
- **WHEN** an enabled plugin declares a sidebar view and the UI fetches its entry and a `../` traversal attempt
- **THEN** the contribution is listed, the entry serves with hardened headers, and traversal is rejected without leaking files outside `ui/`

#### Scenario: Invoke never bypasses the Valve
- **WHEN** the UI invokes an undeclared capability, and when the capability is already held at the Valve door
- **THEN** the first is refused as unknown and the second returns `approval_required` with the pending approval id, executing nothing

### Requirement: Bot profile fields
Souls SHALL support `soul.bio` (≤280 chars, no control chars except `\n`) and `soul.avatar_url` (≤350,000 chars; only `/api/attachments/<handle>` or `data:image/(png|jpeg|webp|gif);base64,…`), settable nested or flat, clearable with `null`, and exposed in `souls.list`/`get`/`create`/`update`.

#### Scenario: Profile round-trips and external avatars refuse
- **WHEN** a bot is created with a bio and an attachment-handle avatar, then patched with a `javascript:` avatar
- **THEN** create/update return the stored profile fields and the script-URL patch is refused with `invalid_params`, leaving the stored avatar unchanged

### Requirement: TUI-parity operator endpoints
The WebUI SHALL expose the TUI operator surface via `GatewayOwner`/`governance_call`: usage, people/links, promises, activity, events query/explain, policy, doctor, RBAC get/patch, update check, and soul reset (`confirm:true`; `soft`=owner-linked actors, `hard`=all actors, via `memory.forget`). `GET /api/approvals` SHALL pass through `human_prompt`, `soul_name`, and derived `soul_id` per pending approval.

#### Scenario: Operator reads and guarded reset
- **WHEN** the UI reads usage/people/promises/activity/events/policy/doctor without a model call, patches RBAC, and resets a soul without confirmation
- **THEN** reads return the governance projections, the RBAC patch reads back enabled, and the unconfirmed reset is refused while a confirmed hard reset succeeds

#### Scenario: Approval carries its human question
- **WHEN** an approval is pending whose payload carries a `human_prompt`
- **THEN** `GET /api/approvals` returns that prompt with the owning soul's display name so the panel can ask in natural language

### Requirement: Persistent web auth sessions and unified readiness flags
Authenticated register/login sessions SHALL persist to `<data_dir>/web_auth_sessions.json` (`0600`, atomic writes) with SHA-256 token hashes, bound CSRF tokens, 30-day TTL, and `MAX_PERSISTED_SESSIONS = 32`. `GET /api/status` and `GET /api/setup/status` SHALL compute `owner_registered`, `provider_configured`, and `needs_setup` via `readiness_status()`, and default `"soul"` reads SHALL merge `[soul]` and `[model]` defaults via `default_soul_config_merged`.

#### Scenario: Authenticated session survives restart and readiness stays consistent
- **WHEN** an owner logs in, the web server restarts, and the browser loads `GET /api/status` and `GET /api/setup/status`
- **THEN** the persisted cookie remains valid and both endpoints report identical `owner_registered`, `provider_configured`, and `needs_setup` flags

### Requirement: Attachment upload ceiling, custody ingest, and inline diagrams
Web uploads SHALL accept up to `50 MiB` (`MAX_UPLOAD_ATTACHMENT_BYTES`) into `AttachmentCustodyStore`, promote handles to actor scope on owner turns, disclose `pdf.*` on `SensorBlob` triggers and `workspace.*` on staged `.uploads/` files, and render `mermaid`/`html` blocks inline via `InlineDiagram`. Chat deletion SHALL require confirmation via `DeleteChatModal`.

#### Scenario: 50 MiB PDF upload and inline Mermaid rendering
- **WHEN** an owner uploads a PDF attachment under `50 MiB` and triggers a turn, or receives a `mermaid` fenced code block in App Mono
- **THEN** the attachment is ingested into custody with `pdf.*` capabilities disclosed to the turn and Mermaid diagrams render inline with preview/code toggle

### Requirement: Backend-owned ActiveTurnRegistry and client reload restoration
`ActiveTurnRegistry` (keyed by `(soul_id, place)`, `TOMBSTONE_TTL = 60s`) SHALL drive turns independently of HTTP/SSE disconnects via `GET /api/turns/active` and `GET /api/turns/{turn_id}/stream`, while `GET /api/events/stream` emits `turn.started`, `turn.completed`, `approval.created`, and `approval.resolved`. The SPA SHALL persist `activeSoulId`/`activePlace` (`localStorage`) and scroll (`sessionStorage`), re-attach turns on reload/switch, and reconnect with backoff.

#### Scenario: Reload mid-turn re-attaches stream without losing progress
- **WHEN** the browser reloads while a turn is running or switches sessions and returns
- **THEN** the client restores the active place/scroll and re-attaches via `GET /api/turns/{turn_id}/stream`

### Requirement: Cross-chat Global Pending Approval Banner and keyed-BLAKE3 OOB signing
`GET /api/approvals` and `ChatCanvas` SHALL aggregate pending approvals across all souls and surface `global-approval-banner` when another chat or soul holds a pending action. `POST /api/approvals/{id}/resolve` SHALL accept `{ approved }`, `{ approve }`, or `{ decision }`, sign via `sign_approval_resolution` (`load_approval_secrets` + `resolve_approval_mac_key`), and pass `out_of_band_channel: true`.

#### Scenario: Background soul approval resolves out-of-band from another chat
- **WHEN** a background soul holds an action for approval while the owner is viewing another chat
- **THEN** `global-approval-banner` appears and resolving it sends a keyed-BLAKE3 signed `approval/resolve`

### Requirement: Single-emit SSE streaming, single toolbar, and streaming idle timeouts
`action_text()` SHALL extract scalar, boolean, and JSON `chat.speak` payloads, `dedup_flush_deltas` SHALL suppress duplicate emissions across `PreviewEvent::End`, and `ChatCanvas` SHALL render `MessageToolbar` once per completed assistant bubble. Model requests SHALL default to `120_000 ms`, while OpenAI streaming SHALL apply `stream_idle_timeout_ms` (`45_000 ms` default) as the per-read timeout with `DeadlineReader` enforcing `MAX_STREAM_TOTAL_CAP_MS` so steady multi-minute streams succeed.

#### Scenario: Multi-chunk stream finishes with one bubble and one toolbar
- **WHEN** a streaming turn delivers multiple chunks longer than `2 * stream_idle_timeout_ms` total (each under the idle threshold) followed by `PreviewEvent::End`
- **THEN** the stream completes without total-request timeout, emits the assistant reply once without duplicate `delta` text, and renders a single `MessageToolbar`

### Requirement: Persistent web turn traces, duplicate assistant dedup, and retry cancel
`TurnDriver` SHALL persist turn traces (`turn_id`, `user_text`, `reasoning`, `tool_calls`, timestamps, terminal error metadata) atomically to `<data_dir>/web_turn_traces.json`. `messages_handler` SHALL merge traces onto matching assistant turns, synthesize error cards for failed turns without `chat.speak`, and deduplicate consecutive identical assistant echoes alongside `reattachActiveTurn`. `regenerate` SHALL cancel any active turn on that place before retrying.

#### Scenario: Reload restores thinking/errors without duplicates and retry cancels stale turns
- **WHEN** a turn completes with reasoning or fails without `chat.speak` and the browser reloads, or the user triggers `regenerate`
- **THEN** persisted thinking/tool calls or synthesized error cards restore without consecutive duplicate assistant bubbles, and retrying cancels any lingering active turn first

### Requirement: Strict web:<soul_id> session scoping and draft-first bot switching
`sessions_list_handler`, `events_stream_handler` (`turns.is_running`), and `placeBelongsToSoul` SHALL enforce strict `web:<soul_id>` place ownership across `:` and `-` separators without leaking another soul's sessions or stale `turn.started` banners. Clicking a bot row in `MultiBotSidebar` SHALL always call `startDraftSession`, expand the bot's sessions, and close mobile drawers; `WorkspaceFilesPanel` SHALL reset directory/preview state on `activeSoulId` changes.

#### Scenario: Switching bots opens a clean draft and isolates sessions/files per soul
- **WHEN** the owner clicks a bot row that already has sessions or switches `activeSoulId`
- **THEN** `MultiBotSidebar` starts a clean draft session without cross-soul session/status bleed and `WorkspaceFilesPanel` resets its current path and preview state

### Requirement: Mono Continuum Thinking UI, non-JSON/abort safety, and ephemeral artifact fallback
`ThinkingTimeline` SHALL render the animated Mono Continuum infinity SVG (`mono-continuum-breathe`, `mono-continuum-flow`), linear `.mono-thinking-shimmer`, and a quiet left-bordered trace without pill borders or raw `phase_detail` model slugs, omitting message entrance delays. `PluginIcon` SHALL use CSS `maskImage` (`bg-current`); `request()` SHALL handle non-JSON errors; `403 artifact_writes_disabled` SHALL open an in-memory `ephemeral-*` preview (`artifactPreviewOnly` toast).

#### Scenario: Continuum Thinking UI, dark-mode plugin icons, abort safety, and ephemeral artifact preview
- **WHEN** a turn streams Thinking, `PluginIcon` renders in Dark Mode, an active stream uses `AbortController` / closes `+` menu on focus, or `Open as artifact` hits `403 artifact_writes_disabled`
- **THEN** Thinking shows the Continuum SVG and quiet trace without model slugs, `PluginIcon` adapts to `text-fg`, aborted streams never drop silently, and the artifact opens in an ephemeral in-memory Workspace preview

### Requirement: Managed provider distinction and AI Model tab/selector cleanup
`ProvidersTab` SHALL pin `managed` providers at the top with a `Managed` badge, zero Disable/Update key/Delete controls, `1 Model` vs `{n} Models` pluralization, and auto-discovery on empty cache. `ModelTab` SHALL remove the top `Provider / Model / Thinking depth` dropdowns in favor of `Models by provider` (`enabled_in_selector`, `default_effort` `off`..`max`) and `Show advanced`; `ModelSelect` SHALL deduplicate IDs and omit duplicate `inheritedModel` rows.

#### Scenario: Managed providers stay locked and ModelTab/ModelSelect avoid duplicates
- **WHEN** an owner opens Providers or AI Model settings, or opens the chat `ModelSelect`
- **THEN** managed providers display locked styling with discovered models, `ModelTab` shows `Models by provider` + `Show advanced`, and `ModelSelect` shows each model once

### Requirement: App Mono naming, TimezonePicker, and grouped model selection
User-facing UI surfaces SHALL name the workspace `"App Mono"` (avoiding `"WebUI"` or `"SaaS"`). `TimezonePicker` SHALL auto-detect the browser IANA timezone on first load with a live `Intl.DateTimeFormat` preview across Appearance, Soul settings, and New Bot modal. Chat `ModelSelect` and Model Settings SHALL group models under collapsible Provider Folders with right-aligned `ProviderLogo`, honoring `enabled_in_selector` and `default_effort`.

#### Scenario: Timezone auto-detects and models group under provider folders
- **WHEN** an owner opens Appearance/Soul settings or opens the chat `ModelSelect`
- **THEN** `TimezonePicker` shows the live local preview and `ModelSelect` displays enabled models grouped under provider headers with `ProviderLogo`

### Requirement: Unified Workspace pane for multi-file Artifacts and File Manager
`ArtifactSplitPane` SHALL expose a unified `"Workspace"` pane with **Artifacts** and **Files** tabs. **Artifacts** SHALL support single and multi-file `project` bundles (file tree + `buildProjectSrcDoc` inside a sandboxed `<iframe>` via `artifact.preview_info`); **Files** (`WorkspaceFilesPanel`) SHALL browse, upload, drag-drop, create folders, rename, preview/download, and delete sandbox files via `workspace.{list_dir,mkdir,rename,delete,read_binary,write_binary}`.

#### Scenario: Unified Workspace previews a multi-file project and browses sandbox files
- **WHEN** the owner opens the Workspace pane on a `project` artifact bundle or switches to the Files tab
- **THEN** the Artifacts tab renders the bundled entry HTML/CSS/JS inside a sandboxed iframe with file tree switching, and the Files tab lists, uploads, renames, and deletes workspace files safely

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

### Requirement: Visible Waiting Status During a Turn

While an assistant turn is pending, the web chat SHALL show a clearly visible
process status: an animated loader (static dots under reduced motion) and a
headline naming the phase (thinking, searching, or the running tool) with
elapsed seconds. The phase SHALL be announced to assistive technology
without the ticking seconds.

#### Scenario: Waiting before the first token
- **WHEN** the user sends a message and no assistant text has arrived yet
- **THEN** the pending assistant message shows the loader animation and the
  "Thinking" headline with ticking elapsed seconds, and a screen reader
  announces the thinking phase once (without per-second updates)

#### Scenario: Live reasoning on the existing channel
- **WHEN** reasoning text streams in while the turn is running and the
  reader has not toggled the disclosure
- **THEN** the reasoning text is visible expanded during the turn and the
  disclosure collapses when the turn completes

#### Scenario: Reduced motion
- **WHEN** the user prefers reduced motion
- **THEN** the loader does not animate and the reasoning disclosure expand
  animation is disabled, while the ticking headline still updates

### Requirement: Sidebar Footer Hint Presentation

Short sidebar footer hints (keyboard shortcuts) SHALL render as compact
`kbd` chips. Long descriptive hints SHALL render as a readable tooltip
bubble in the UI font with bounded width, shown on hover and keyboard
focus, included in the button's accessible description, and not duplicated
by a native `title` tooltip.

#### Scenario: Long concierge hint
- **WHEN** the pointer hovers or keyboard focus lands on the concierge
  footer button
- **THEN** a readable tooltip bubble shows the hint text beside the button
  and the button's accessible name/description includes it, in both English
  and Indonesian wording that keeps the confirmation information

#### Scenario: Shortcut hint stays a chip
- **WHEN** a footer button carries the "Ctrl+K" hint
- **THEN** it still renders as the compact monospace shortcut chip and no
  tooltip bubble appears

### Requirement: Composer Picker Shows the Inherited Effective Model

The composer model picker SHALL label its empty inherit option with the
effective inherited model (the active soul's model, else `current.model`
of the current provider), including the brand mark for known model ids.
Loading providers SHALL NOT auto-select any model as an explicit override.

#### Scenario: Effective model known, nothing explicit chosen
- **WHEN** providers load with `current.model` set and the user has chosen
  no model
- **THEN** the picker shows that model's formatted name (with brand logo)
  instead of "Auto", and sending a message sends no model override

#### Scenario: Explicit choice wins
- **WHEN** the user explicitly picks a model in the picker
- **THEN** that model is the selected value and is sent as the override on
  the next message

### Requirement: Server web hanya mengalirkan event turn tanpa melipat state
Server `web` SHALL hanya menerbitkan, menyimpan, dan mengalirkan event turn (termasuk delta streaming yang berbagi identitas event finalnya) serta melayani replay berdasarkan urutan `seq`, dan SHALL NOT menjalankan fungsi fold turn maupun menyimpan snapshot `TurnView` terlipat di server.

#### Scenario: Delta streaming berbagi identitas event final dan dilipat di klien
- **WHEN** server mengirim beberapa frame `part.delta` diikuti event final untuk sebuah teks atau reasoning pada satu turn
- **THEN** seluruh frame delta membawa identitas event/part yang sama dengan event finalnya dan server tidak memelihara proyeksi `TurnView` terlipat

#### Scenario: Reload riwayat dilipat oleh klien dari aliran event durable
- **WHEN** klien web memuat ulang halaman dan mengambil riwayat percakapan dari server
- **THEN** server mengembalikan aliran event durable turn tanpa hasil fold server-side, dan klien membangun tampilan pesan menggunakan satu fungsi fold di klien

### Requirement: Reasoning ditampilkan per putaran
WebUI SHALL menampilkan reasoning sebagai satu blok collapse per putaran model, dengan timer yang dimulai dari 0 di setiap putaran.

#### Scenario: Reasoning setelah tool call
- **WHEN** model berpikir, memanggil tool, lalu berpikir lagi
- **THEN** chat menampilkan dua blok reasoning terpisah di sekitar blok tool, masing-masing dengan durasinya sendiri

### Requirement: WebUI dan registry tersedia sejak instalasi pertama
MonoHarness SHALL menyajikan WebUI asli dari aset tertanam atau dari lokasi yang terdeteksi otomatis, dan SHALL menulis registry awal pada first run hanya bila belum ada.

#### Scenario: Build dari source tanpa build web
- **WHEN** pengguna menjalankan binary hasil `cargo build` dari checkout yang sudah punya `web/dist`
- **THEN** WebUI asli disajikan tanpa rebuild, bukan halaman placeholder
