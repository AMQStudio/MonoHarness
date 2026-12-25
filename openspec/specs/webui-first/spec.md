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

### Requirement: No TUI runtime crate in workspace
`monoharness-tui` is archived outside this repository; human-surface work lives in `monoharness-web` and `web/`. `monoharness tui` SHALL NOT exist as a CLI subcommand.

#### Scenario: Workspace excludes archived TUI crate
- **WHEN** the workspace builds
- **THEN** human-surface UI is served by `monoharness-web` without a `monoharness-tui` crate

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

### Requirement: Structured delegation TaskReport
When a delegated turn completes or fails, the delegation task's `report` (`Option<TaskReport>`) SHALL be populated from the receiving turn's report (or deterministic `build_fallback_task_report` when absent), persisted in the ledger, and returned by both `delegations.get` and `delegations.list`. Submit SHALL still return promptly with state `running`.

#### Scenario: Completed delegation reports its structured report everywhere
- **WHEN** a delegated turn completes
- **THEN** `delegations.get` and `delegations.list` both return state `completed` with `report` populated

#### Scenario: Failed delegation reports failure state and report
- **WHEN** a delegated turn fails in the model call
- **THEN** the task is `failed` with `report` and error fields populated, in both get and list projections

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
Plugins SHALL declare optional UI surfaces in the manifest `[contributes.ui]` table with unique ids and relative, non-traversing `entry` paths, validated in `monoharness-gateway`. Contributions SHALL list across enabled plugins, and assets SHALL stay confined to the plugin `ui/` root (`nosniff` + CSP). `invoke` SHALL refuse undeclared capabilities, apply RBAC, and surface pending Valve approvals.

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
Web uploads SHALL accept up to `50 MiB` (`MAX_UPLOAD_ATTACHMENT_BYTES`) into `AttachmentCustodyStore`, promote handles to actor scope on owner turns, name every file that is no picture to the assistant by its `blob_ref`, never pass such a file to the model, and render `mermaid`/`html` blocks inline via `InlineDiagram`. Chat deletion SHALL require confirmation via `DeleteChatModal`.

#### Scenario: 50 MiB PDF upload and inline Mermaid rendering
- **WHEN** an owner uploads a PDF attachment under `50 MiB` and triggers a turn, or receives a `mermaid` fenced code block in MonoHarness
- **THEN** the attachment is ingested into custody and the assistant can read its text with `workspace.read` by its `blob_ref` and Mermaid diagrams render inline with preview/code toggle

### Requirement: Backend-owned ActiveTurnRegistry and client reload restoration
`ActiveTurnRegistry` (keyed by `(soul_id, place)`, `TOMBSTONE_TTL = 60s`) SHALL drive turns independently of HTTP/SSE disconnects via `GET /api/turns/active` and `GET /api/turns/{turn_id}/stream`, while `GET /api/events/stream` emits `turn.started`, `turn.completed`, `approval.created`, and `approval.resolved`. The SPA SHALL persist `activeSoulId`/`activePlace` (`localStorage`) and scroll (`sessionStorage`), re-attach turns on reload/switch, and reconnect with backoff.

#### Scenario: Reload mid-turn re-attaches stream without losing progress
- **WHEN** the browser reloads while a turn is running or switches sessions and returns
- **THEN** the client restores the active place/scroll and re-attaches via `GET /api/turns/{turn_id}/stream`

### Requirement: Cross-chat Global Pending Approval Banner and keyed-BLAKE3 OOB signing
`GET /api/approvals` SHALL list pending approvals across all assistants. The chat list SHALL show every conversation with an open request under "Waiting for you", and the request itself SHALL appear joined to the composer of its conversation. `POST /api/approvals/{id}/resolve` SHALL accept `{ approved }`, sign via `sign_approval_resolution` (`load_approval_secrets` + `resolve_approval_mac_key`), and pass `out_of_band_channel: true`.

#### Scenario: Background soul approval resolves out-of-band from another chat
- **WHEN** another assistant holds an action while the owner views a different chat
- **THEN** that conversation appears under "Waiting for you", opening it shows the request, and resolving it sends a keyed-BLAKE3 signed `approval/resolve`

### Requirement: Single-emit SSE streaming, single toolbar, and streaming idle timeouts
`action_text()` SHALL extract scalar, boolean, and JSON `chat.speak` payloads, `dedup_flush_deltas` SHALL suppress duplicate emissions across `PreviewEvent::End`, and `ChatCanvas` SHALL render `MessageToolbar` once per completed assistant bubble. `runtime.model_timeout_ms` SHALL default to `0` (no automatic limit; explicit values up to `600_000 ms` are honored), while streaming idle stalls are detected and retried.

#### Scenario: Multi-chunk stream finishes with one bubble and one toolbar
- **WHEN** a streaming turn delivers multiple chunks longer than `2 * stream_idle_timeout_ms` total (each under the idle threshold) followed by `PreviewEvent::End`
- **THEN** the stream completes without total-request timeout, emits the assistant reply once without duplicate `delta` text, and renders a single `MessageToolbar`

### Requirement: Persistent web turn traces, duplicate assistant dedup, and retry cancel
When a turn ends, the parts the client was shown and the turn's status SHALL be recorded in the soul's event log, with the origin and audience of the user's message. `messages_handler` SHALL show each ended turn as exactly one assistant message carrying those parts. A stopped turn SHALL be `interrupted` and carry no error. `regenerate` SHALL cancel any active turn on that place before retrying.

#### Scenario: Reload restores thinking/errors without duplicates and retry cancels stale turns
- **WHEN** a turn completes with reasoning or fails without `chat.speak` and the browser reloads, or the user triggers `regenerate`
- **THEN** the reloaded turn shows the same parts and status as the live one in a single assistant message, and retrying cancels any lingering active turn first

#### Scenario: Stopped turn after a reload
- **WHEN** the user stops a turn while its reply is being written and then reloads
- **THEN** the turn is shown as stopped with the partial text and the steps it had, without an error

#### Scenario: Reload after Regenerate
- **WHEN** the user regenerates a reply and reloads the chat
- **THEN** the history shows the question once, with the new reply only

#### Scenario: Forgetting a person
- **WHEN** a hard forget erases the person who asked
- **THEN** the recorded parts of their turns are erased with their other events

### Requirement: One chat per assistant
Every assistant SHALL have one private chat that goes on, and a channel SHALL have one chat of its own. There SHALL be no action that starts another chat with the same assistant. The server SHALL check that a place belongs to the assistant it is asked for.

#### Scenario: Choosing another assistant
- **WHEN** the owner chooses another assistant in the list
- **THEN** the chat with that assistant opens where it was left, plugin panels receive the new context, and nothing of the previous assistant remains on screen

### Requirement: Mono Continuum Thinking UI, non-JSON/abort safety, and ephemeral artifact fallback
While a turn works, the WebUI SHALL show the Mono symbol with a transform and opacity animation beside the status line, and no other loader. `PluginIcon` SHALL use CSS `maskImage` (`bg-current`), and `request()` SHALL handle non-JSON errors.

#### Scenario: Continuum Thinking UI, dark-mode plugin icons, abort safety, and ephemeral artifact preview
- **WHEN** a turn is working, a plugin icon renders in dark mode, or a stream is aborted
- **THEN** one animated symbol shows, the icon follows the text colour, and the aborted stream leaves the turn in its stopped state

### Requirement: Managed provider distinction and AI Model tab/selector cleanup
In managed mode the Models section SHALL show the available models and thinking levels without accounts, keys or provider controls. In local mode it SHALL list connected accounts, each opening its models with a switch per model. Model lists SHALL show each model once.

#### Scenario: Managed providers stay locked and ModelTab/ModelSelect avoid duplicates
- **WHEN** a person opens Models in managed mode or the model popover in either mode
- **THEN** managed mode offers no key or account control, and each model appears once

### Requirement: MonoHarness naming, TimezonePicker, and grouped model selection
User-facing text SHALL call the self-hosted product "MonoHarness" (and "Mono" when `brandVariant="mono"` is selected in the kit). `TimezonePicker` SHALL use the browser time zone on first load and show the current local time. Models SHALL be grouped by account when more than one account is connected.

#### Scenario: Timezone auto-detects and models group under provider folders
- **WHEN** the owner opens General on first use, or the model popover with two accounts connected
- **THEN** the time zone shows the detected zone with its current time, and models are grouped by account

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
Below 768 px the chat list SHALL be a full-width layer that is closed by default, removed from the focus order while closed, and closed again when a conversation is chosen.

#### Scenario: Mobile viewport ignores desktop collapse rail
- **WHEN** the page opens at 390 px while the desktop list was hidden or shown
- **THEN** the chat fills the screen and the closed list takes no space and no focus

### Requirement: Compact auto-resized inline HTML previews
`InlineDiagram` with `autoResize` SHALL inject `html,body{height:auto!important;min-height:0!important;}`, measure bounding height from `document.body.children`, start at `240px` (`minHeight: 160px`), and cap height at `560px` while verifying both `event.origin` and `event.source` on `message` events.

#### Scenario: Compact HTML card ignores viewport height inflation
- **WHEN** `InlineDiagram` renders a compact card styled with `min-h-screen` or `100vh`
- **THEN** the measured frame height fits content tightly between `160px` and `560px`

### Requirement: Consumer-grade deploymentMode ("local" | "managed") across Kit
`MonoKitComposition` and `useStore` SHALL accept `deploymentMode?: "local" | "managed"` (defaulting to `"local"`). In `"managed"` mode, Settings SHALL omit Advanced, provider accounts, Git installs and process controls. All other screens and wording SHALL be the same in both modes.

#### Scenario: Managed mode presents consumer Connectors UX and friendly errors
- **WHEN** `deploymentMode="managed"` is active and the user opens Settings or views a failed turn
- **THEN** no key, account, process or raw configuration control is offered, and failure actions never lead to one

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

### Requirement: HTTP Range binary plugin blob streaming endpoint
`GET /api/plugins/{id}/blob/{handle}` SHALL serve plugin-owned blobs via Waist-2 `blob/get`, support single-byte `Range` headers with `206 Partial Content` (`Content-Range`) and `416 Range Not Satisfiable`, reject invalid handles with `400 invalid_blob_handle`, and fail closed with `503 plugin_unavailable` when the plugin is offline.

#### Scenario: Range streaming returns exact byte slices with 206 Partial Content
- **WHEN** a client sends `GET /api/plugins/{id}/blob/{handle}` with `Range: bytes=0-9`
- **THEN** the server responds `206 Partial Content` with the requested 10-byte slice and matching `Content-Range` header

### Requirement: Visible Waiting Status During a Turn
While a turn is active, the WebUI SHALL show exactly one status line that names the current activity with elapsed seconds. The activity SHALL be announced to assistive technology without the seconds.

#### Scenario: Waiting before the first token
- **WHEN** the user sends a message and nothing has arrived yet
- **THEN** within one second one line shows the animated symbol, "Thinking" and the elapsed seconds, and a screen reader announces it once

#### Scenario: Live reasoning on the existing channel
- **WHEN** reasoning text streams in
- **THEN** the status line stays a single line, and opening it shows the reasoning as it arrives

#### Scenario: Reduced motion
- **WHEN** the user prefers reduced motion
- **THEN** the symbol is still, and the text and seconds still update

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
WebUI SHALL menampilkan reasoning sebagai satu langkah per putaran model di dalam daftar langkah turn, dengan durasi putarannya sendiri, dan tertutup secara default.

#### Scenario: Reasoning setelah tool call
- **WHEN** model berpikir, memanggil tool, lalu berpikir lagi
- **THEN** daftar langkah memuat dua langkah reasoning terpisah di sekitar langkah tool, masing-masing dengan durasinya sendiri

### Requirement: WebUI dan registry tersedia sejak instalasi pertama
MonoHarness SHALL menyajikan WebUI asli dari aset tertanam atau dari lokasi yang terdeteksi otomatis, dan SHALL menulis registry awal pada first run hanya bila belum ada.

#### Scenario: Build dari source tanpa build web
- **WHEN** pengguna menjalankan binary hasil `cargo build` dari checkout yang sudah punya `web/dist`
- **THEN** WebUI asli disajikan tanpa rebuild, bukan halaman placeholder

### Requirement: The chat list shows what needs attention first
The sidebar SHALL list conversations grouped as waiting for the user, pinned, and by time. A row SHALL show at most one state in the order waiting, working, new reply, and each state MUST have a text equivalent.

#### Scenario: A background conversation needs an answer
- **WHEN** a conversation that is not open holds an approval or a question
- **THEN** it moves to "Waiting for you" at the top, and the group disappears when nothing waits

#### Scenario: One assistant
- **WHEN** only the main assistant exists
- **THEN** the sidebar shows no assistant tree, badge or filter

### Requirement: The shell hides controls that lead nowhere
A control SHALL be rendered only when it can do something in the current state.

#### Scenario: No panel available
- **WHEN** no plugin contributes a panel and the conversation has nothing to preview
- **THEN** the side-panel button is absent

### Requirement: The address reflects the view
The conversation, the settings section and the open panel tab SHALL be part of the URL.

#### Scenario: Reload with a panel open
- **WHEN** the user reloads while a conversation and a panel tab are open
- **THEN** the same conversation and tab open again

### Requirement: Finished work collapses to one plain line
A finished turn SHALL show its work as muted summary lines built from action kinds, counts and duration. Opening a line SHALL list one sentence per step, and opening a step SHALL show its raw input and output. Capability ids, symbols as counters and repeated "Completed" labels MUST NOT appear.

#### Scenario: A step failed but the answer succeeded
- **WHEN** a command exits with a non-zero code and the model then completes the task
- **THEN** the summary adds that one step didn't work in muted text, the opened list marks that step, and its raw output shows only after the step is opened

#### Scenario: Plugin without activity text
- **WHEN** a plugin capability declares only its `kind` and `label`
- **THEN** the step uses the generic sentence for that kind in the interface language and never the capability id

### Requirement: Failures name the cause and the next step
A failed turn SHALL keep finished text and steps, state the cause in plain language and offer one main action that addresses it. Technical details SHALL stay closed until asked for.

#### Scenario: Provider stops answering after work was done
- **WHEN** the provider connection drops after two completed steps
- **THEN** the steps stay visible, the card says the provider stopped answering and that the work so far is saved, and Continue resumes from that point

#### Scenario: Key rejected
- **WHEN** the provider answers that the key is invalid
- **THEN** the card names the provider and its main action opens the key field for that provider

### Requirement: Stopping is a normal ending
Stopping a turn SHALL end it without error styling, keep its text and steps after reload, and state whether anything had been changed.

#### Scenario: Stop before any change
- **WHEN** the user presses Stop while the model is working and no write or exec step has run
- **THEN** the turn says the user stopped it and nothing was changed, offers Continue, and shows the same after a reload

### Requirement: Replies stream for every model
The server SHALL request streaming for each reply that a client is watching whenever the provider supports it, regardless of whether the model is marked as reasoning.

#### Scenario: Model without reasoning support
- **WHEN** a watched reply uses a model with no declared reasoning support
- **THEN** text appears in the page before the provider has finished the reply

### Requirement: Composer controls say what they do
Every composer control SHALL be understandable from its visible text or a universally known icon with an accessible name. The permission control SHALL state the behaviour in words at every screen width, and its wording MUST match what the kernel enforces.

#### Scenario: Phone width in Indonesian
- **WHEN** the composer renders at 390 px in Indonesian
- **THEN** the permission control still shows words on one line and no control is cut off

### Requirement: Thinking levels come from the model
The model popover SHALL offer only the thinking levels the selected model declares and SHALL omit the thinking control when it declares none.

#### Scenario: Model without levels
- **WHEN** the selected model declares no thinking levels
- **THEN** the popover shows no thinking control and the request carries no thinking level

#### Scenario: Popover near the screen edge
- **WHEN** the popover opens near the bottom of the window
- **THEN** every option is visible or reachable by scrolling inside it, and the text being written stays visible

### Requirement: Unsent text is kept per conversation
Text that has not been sent SHALL stay with its conversation when the user switches chats and after a reload, and SHALL be cleared once it is sent.

#### Scenario: Switch chats and reload
- **WHEN** the user writes in one conversation, opens another, reloads and returns
- **THEN** the first conversation shows the unsent text and the other one does not

### Requirement: The message field is one step away
The page SHALL offer a skip link to the message field as its first focus stop, and opening a chat with a keyboard or mouse SHALL place focus in the field.

#### Scenario: Keyboard user opens the app
- **WHEN** the page loads on a desktop browser
- **THEN** typing goes into the message field without any Tab press

### Requirement: File changes can be reviewed
A turn that changed files SHALL end with a card listing each file with added and removed lines. Opening a file SHALL show its diff in the side panel, with change markers that do not rely on colour.

#### Scenario: Two files changed
- **WHEN** a turn modifies one file and creates another
- **THEN** the card shows both with their counts, marks the new one as new, and shows the same after a reload

### Requirement: Background work stays with its conversation
Work that continues after a reply SHALL show as working in the chat list and in the conversation's status line, and SHALL remain stoppable after the user leaves and returns.

#### Scenario: Job finishes while another chat is open
- **WHEN** a background command ends while the user views another conversation
- **THEN** the original conversation receives the result and shows a new-reply state in the list

### Requirement: Proactive messages say why they arrived
A message that Mono starts on its own SHALL appear in the conversation that requested it, with a line naming its schedule or trigger and an action to change it.

#### Scenario: Weekday summary
- **WHEN** a weekday 09:00 schedule fires
- **THEN** the message appears in its conversation with its schedule and a Change action, and the list marks a new reply

### Requirement: Scheduled work has one page
The Scheduled page SHALL list each schedule with its next time, conversation and state, and SHALL allow pausing, changing and removing it. Its entry SHALL appear in the sidebar once a schedule exists.

#### Scenario: Pause a schedule
- **WHEN** the user pauses a schedule
- **THEN** it stays listed as paused and does not fire until resumed

### Requirement: Notifications are offered when useful
The WebUI SHALL offer browser notifications once, inside the conversation, the first time work moves to the background, and MUST NOT request permission before the user accepts the offer.

#### Scenario: Offer declined
- **WHEN** the user dismisses the offer
- **THEN** it is not shown again and the setting stays available in General

### Requirement: The user can see and choose where Mono works
The composer SHALL show each plugin context of the conversation as a chip that names it and can be removed. An approval for an action of that plugin SHALL state the context in the form "In <label>".

#### Scenario: Work in a project folder
- **WHEN** the user picks "Work in a folder" in the add menu and chooses `~/projects/shop`
- **THEN** the composer shows the folder as a chip, later approvals say "In ~/projects/shop", and both remain after a reload

#### Scenario: Hosted mode
- **WHEN** the same entry opens on a hosted server
- **THEN** it lists folders inside the tenant workspace and shows no server path

### Requirement: A message can be sent while Mono works
While a turn is open the composer SHALL stay usable and sending SHALL reach the server at once. A message the turn takes in SHALL appear once, as the user's own message at its place in the turn. A message the turn does not take SHALL get its own answer after the turn. A message that could not be sent SHALL return to the field.

#### Scenario: Correct a running task
- **WHEN** the user writes "use the other file" while Mono works
- **THEN** the message appears inside the running turn, before and after a reload

### Requirement: Settings are organised by what people change
Settings SHALL have the sections General, Models, Assistants, Permissions, Plugins and Advanced. The first five MUST NOT show capability ids, configuration keys, file names or wire format names. Every setting in the config schema SHALL be reachable from a section or from the search in Advanced.

#### Scenario: Setting without a dedicated control
- **WHEN** the config schema gains a key that no section shows
- **THEN** Advanced lists it with its description and it can be found by search, without a change to the web code

#### Scenario: Person permissions
- **WHEN** the owner opens a person in Permissions
- **THEN** abilities are listed by the label their owner declared, grouped by plugin, and exact ids appear only in Advanced

### Requirement: Account state is observed, not assumed
An account row SHALL show its state from the most recent real call or test and SHALL offer the action that fixes a problem.

#### Scenario: Key stopped working
- **WHEN** the last call to a provider was rejected because of its key
- **THEN** the row says the key is no longer accepted and offers Update key, and a successful test clears the message

### Requirement: Switches show the truth
A switch SHALL show the value in force. When a change fails or an outside permission blocks it, the switch MUST return to the value in force and the row MUST say why.

#### Scenario: Browser blocks notifications
- **WHEN** the browser has refused notification permission
- **THEN** the notification switches are off and unavailable, and the row says where to allow them

### Requirement: Plugins have one home
All plugin tasks SHALL be on the page that people see as "Apps": find, install, set up, pair, turn off, update and remove. Plugin `settings_sections` SHALL render on that plugin's page.

#### Scenario: Plugin needs setup
- **WHEN** an installed plugin cannot start because a required value is missing
- **THEN** its row says what is missing in the plugin's own field label and the action opens that field

### Requirement: Many tabs of one browser work side by side
A page that has been out of sight for 15 seconds SHALL close its live streams and SHALL read what it missed when it is looked at again. One tab of a browser SHALL listen for events that concern every tab, so that eight open tabs leave connections for requests.

#### Scenario: Eight tabs
- **WHEN** eight tabs of the same installation are open and an approval arrives
- **THEN** the tab in view shows the card and its buttons work.

### Requirement: A refused step is not told as done
A step that was not allowed, blocked or ran out of time SHALL be worded as something attempted, followed by why it did not happen. A step whose object is unknown SHALL keep its plain words and SHALL NOT show the name of the tool.

#### Scenario: The owner says no
- **WHEN** the owner refuses to install an app
- **THEN** the step reads as installing it, followed by "not allowed".

### Requirement: The page shows every turn that takes its message
When a message joins a turn that the runtime started itself, such as that of a schedule, the page SHALL show that turn, with the message at its place in it, until it ends.

#### Scenario: Writing while a schedule works
- **WHEN** the owner writes while the assistant reads new messages for a schedule
- **THEN** the answer appears on the page as soon as it is written.

### Requirement: Words in place of a press stay in the chat
When a person writes while a request for approval waits, the request SHALL be denied, and the words SHALL stay in the chat as their message and SHALL be answered once, in the turn that asked.

#### Scenario: Another wish
- **WHEN** the owner answers a request for a daily reminder with "Not every day, only on Monday"
- **THEN** the chat shows that message, and one answer to it.

### Requirement: Nothing moves under the finger
A card that changes by its own button SHALL NOT scroll the chat.

#### Scenario: Apply
- **WHEN** the owner presses Apply on a card below a long answer
- **THEN** the card changes in its place.
