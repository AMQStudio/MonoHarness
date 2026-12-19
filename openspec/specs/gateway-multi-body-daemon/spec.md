# gateway-multi-body-daemon Specification

## Purpose

Defines the long-lived multi-body Gateway daemon, dynamic place ownership anti-hijack guards, bounded queues, soul timezone propagation, and bidirectional Waist-2 SDK clients.

## Requirements

### Requirement: Dynamic place ownership registration and anti-hijack guard on percept/emit
`BodyRouter::handle_percept_emit` SHALL dynamically register an unclaimed `percept.place` to the emitting authenticated `BodyId`, SHALL reject cross-body claims with `ERR_PLACE_OWNED_BY_OTHER_BODY` and a `Warn` diagnostic without forwarding to Core, and SHALL release dynamic places on disconnect. `BodyRouter` SHALL expose `connected_bodies()` and `owned_places(&BodyId)`.

#### Scenario: Body discovers empty places and dynamically claims a place via percept/emit
- **WHEN** an authenticated body connects with `places: []` in `body/discover` and emits a valid `percept/emit` for `wa:group:120363@g.us`
- **THEN** `BodyRouter::owned_places` for that body includes `wa:group:120363@g.us` and `BodyRouter::dispatch_action` routes subsequent actions targeting `wa:group:120363@g.us` to that body instead of returning `ERR_UNKNOWN_PLACE`

#### Scenario: Cross-body place hijack attempt is rejected
- **WHEN** Body A owns `wa:group:120363@g.us` and Body B emits `percept/emit` for `wa:group:120363@g.us`
- **THEN** the Gateway returns a JSON-RPC error containing `ERR_PLACE_OWNED_BY_OTHER_BODY`, logs a `Warn` diagnostic on `"gateway.waist2"`, preserves Body A's ownership, and does not submit Body B's percept to Core

#### Scenario: Disconnecting a body releases its dynamically claimed places
- **WHEN** Body A disconnects after claiming `wa:group:120363@g.us`
- **THEN** `wa:group:120363@g.us` is removed from `place_to_body` and a newly connected Body B can claim it via `percept/emit`

### Requirement: Crash-isolated multi-body startup
`GatewayHandle::connect_configured_bodies` SHALL attempt to connect every `BodyPluginConfig` entry (`Stdio` or `UnixSocket`) in order, returning a `Vec<BodyConnectOutcome>` containing each `config_id` and its `Result<BodyId, BodyRpcError>`, and SHALL log a `LogLevel::Warn` diagnostic on `"gateway.body"` when an entry fails without aborting Gateway startup or preventing sibling bodies from connecting.

#### Scenario: One failing configured body does not block a valid sibling body
- **WHEN** `GatewayHandle::connect_configured_bodies` is called with an invalid stdio binary path followed by a valid Unix socket body
- **THEN** the returned outcomes contain `Err` for the invalid entry and `Ok(body_id)` for the valid sibling, a `Warn` diagnostic is recorded on `"gateway.body"`, and the valid body remains connected and operational

### Requirement: Long-lived monoharness serve daemon and modular CLI commands
The CLI SHALL organize subcommand handlers under `commands` in `monoharness-cli` and SHALL provide a `monoharness serve` subcommand that starts `GatewayRuntime`, connects all configured `[[bodies]]` via `GatewayHandle::connect_configured_bodies`, runs until `SIGINT`/`SIGTERM`, and shuts down cleanly.

#### Scenario: monoharness serve runs configured bodies until shutdown
- **WHEN** `monoharness serve` starts with a valid configuration containing `[[bodies]]`
- **THEN** it connects configured bodies with crash isolation, keeps the Gateway runtime alive to process percepts and actions, and triggers `GatewayRuntime::shutdown` upon termination signal

### Requirement: Bidirectional Waist-2 NDJSON client support across SDKs
The TypeScript (`sdk/typescript`), Python (`sdk/python`), and Rust (`sdk/rust`) SDKs SHALL each provide a bidirectional Waist-2 NDJSON client capable of handling Gateway-initiated requests (`body/discover`, `action/execute`, `action/cancel`, `state/query`, `body/shutdown`) while concurrently sending body-initiated requests (`percept/emit`, `action/receipt`, `body/heartbeat`) and correlating responses by JSON-RPC `id`.

#### Scenario: SDK client handles inbound action/execute while emitting outbound percept/emit
- **WHEN** an external body built with `sdk/typescript`, `sdk/python`, or `sdk/rust` connects over stdio or Unix socket to the Gateway
- **THEN** it completes `body/discover`, sends `percept/emit` requests awaiting correlated JSON-RPC responses, and handles inbound `action/execute` requests concurrently

### Requirement: Gateway Async Queues Enforce Bounded Backpressure and Avoid Poison Panics
Gateway outbound, control, usage, telemetry/UI fan-out, and adapter stdio pipelines SHALL use bounded channels with non-blocking `try_send` saturation diagnostics (never blocking inside locks or bidirectional stdio reader loops), and runtime locks in `monoharness-gateway` SHALL recover from poison with diagnostics instead of panicking via `.expect(...)`.

#### Scenario: Slow plugin stdout consumer triggers non-blocking bounded backpressure instead of OOM or deadlock
- **WHEN** a plugin stops reading stdin while the gateway dispatches actions or replies on the bidirectional stdio pipe
- **THEN** the bounded outbound channel reaches capacity, fails/drops non-blockingly via `try_send`, and emits a structured warning/error diagnostic without growing heap memory without bound or deadlocking the reader loop

### Requirement: Configured Soul Timezone Feeds Prompt Rendering and Valve Quiet Hours
`monoharness.toml` SHALL support an optional `[soul].timezone` IANA timezone string (defaulting to `"UTC"` and validated on load). Gateway SHALL pass this timezone deterministically into prompt rendering and into Valve quiet-hours evaluation rather than falling back to `"UTC"` when configured.

#### Scenario: Valid and invalid `[soul].timezone` handling
- **WHEN** `monoharness.toml` sets `[soul].timezone = "Asia/Jakarta"`
- **THEN** config loading succeeds, Valve quiet hours evaluate in `Asia/Jakarta`, and rendered prompts display `Asia/Jakarta` local times
- **WHEN** `monoharness.toml` sets `[soul].timezone = "Mars/Olympus"`
- **THEN** config loading fails with a clear invalid-value error on `soul.timezone`

### Requirement: Platform-Agnostic Data-Driven Place Labels and RBAC-Scoped Runtime Telemetry
Gateway SHALL build prompt-rendering metadata (`place_labels`, active model/effort, cached `context_length`, daily budget, context budget/drops, caller role, and owner-scoped connected/stopped plugin readiness, Valve mode and 8 rule toggles, and RBAC guest-access summary) strictly from plugin metadata, router/supervisor state, and config—without hardcoded platform tables or secret/topology leaks to non-owners.

#### Scenario: Custom adapter display name propagates to prompt without hardcoded Gateway platform tables
- **WHEN** a custom body `body-matrix` declares `_meta.display_name = "Matrix"` (or `plugins.matrix.display_name`) and owns `mx:dm:1`
- **THEN** Gateway passes the data-driven label `"Matrix"` for `mx:dm:1` into prompt rendering without requiring any hardcoded `"mx"` branch in `monoharness-gateway`

#### Scenario: Non-owner wake omits owner-only runtime topology and budget internals
- **WHEN** a `guest` or `member` triggers a reasoning wake
- **THEN** the dynamic `[RUNTIME]` block exposes only non-sensitive caller-scoped state (such as caller role and language) and omits owner-only plugin lists, readiness reasons, Valve toggle details, RBAC summary, daily budget totals, and degraded internal bodies

#### Scenario: Owner wake receives concise plugin readiness and Valve summary without secrets
- **WHEN** the owner triggers a reasoning wake while `whatsapp` is `NeedsSetup(pairing)`, `telegram` is running, and `valve.quiet_hours` is enabled
- **THEN** the dynamic `[RUNTIME]` block includes soul basics (`name`, `language`, `timezone`), active provider/model, plugin states with readiness reasons, active Valve mode and rule toggles, and RBAC guest status while keeping `static_prefix` byte-identical and containing zero plaintext secrets

### Requirement: Zero-LLM `/status` and Owner-Only `/context` Gateway Commands
Gateway SHALL provide deterministic, zero-LLM `/status` (RBAC-scoped: owners see active model, reasoning mode, daily budget used/limit, timezone, connected plugins/bodies; non-owners see only permitted status summary) and owner-only `/context` (reporting last wake's context budget usage, recalled count, dropped-item count, and static-prefix cache digest) slash commands localized in `en` and `id`.

#### Scenario: Owner runs `/status` and `/context` with zero model calls
- **WHEN** an owner sends `/status` or `/context` from any connected adapter
- **THEN** Gateway replies immediately with zero LLM calls, showing accurate runtime/context telemetry and zero secret values

#### Scenario: Guest cannot inspect owner-only `/context` or budget topology
- **WHEN** an unregistered guest sends `/context`
- **THEN** Gateway refuses the command via RBAC with zero LLM calls and leaks no owner runtime telemetry

### Requirement: Gateway Serve and TUI Wire Attachment Custody (`blob/put` and `blob/get`)
`monoharness serve` and the interactive TUI runtime SHALL initialize `AttachmentStore` under `<data_dir>/attachments` and wire `GatewayAttachmentBridge` into `GatewaySeams.attachments` so messaging adapters can upload and retrieve attachments over Waist-2 `blob/put` and `blob/get`.

#### Scenario: Adapter uploads a 440 KB PDF via `blob/put` on `monoharness serve`
- **WHEN** a connected messaging adapter invokes Waist-2 `blob/put` with a PDF exceeding the 256 KiB inline limit
- **THEN** Gateway stages the blob with SHA-256 verification and returns a valid `blob_ref` instead of rejecting with `"blob/put capability is not wired"`

### Requirement: PDF Reader Resolves `blob_ref` Handles and Workspace Returns Sandbox Paths
`plugin-pdf-reader` (`pdf.index`) SHALL accept `"blob_ref"` and fetch bytes via Waist-2 `blob/get` alongside `"path"` and `"bytes_base64"`. `plugin-workspace` SHALL return `"abs_path"` from `workspace.write` and `"cwd"` from `workspace.run` so generated sandbox files can be handed to `chat.send_media`.

#### Scenario: `pdf.index` indexes a `blob_ref` uploaded by an adapter
- **WHEN** `pdf.index` is invoked with `{"blob_ref":"blob://...","title":"paper.pdf"}`
- **THEN** `plugin-pdf-reader` fetches and verifies the PDF bytes via `blob/get` and returns indexed metadata cleanly

#### Scenario: `workspace.run` and `workspace.write` return sandbox path metadata
- **WHEN** `workspace.write` creates a file or `workspace.run` runs a command inside an actor's sandbox
- **THEN** the tool result includes `abs_path` (for `workspace.write`) and `cwd` (for `workspace.run`) pointing inside that actor's sandbox directory

### Requirement: No built-in `body-cli` preset
The built-in plugin preset registry SHALL NOT contain a `cli` preset or a `body-cli` binary entry. Plugin listing/install surfaces (CLI `plugin list` and TUI plugin settings) SHALL NOT offer `body-cli`.

#### Scenario: Preset listing excludes cli/body-cli
- **WHEN** the operator lists built-in presets through `monoharness plugin list` or the preset registry API
- **THEN** no preset with id `cli` and no preset whose binary is `body-cli` is present, and all remaining production and experimental presets are still listed

### Requirement: Persisted body and place naming survives chat retirement
Retiring `body-cli` and `monoharness chat` SHALL NOT rename or invalidate persisted identifiers: stored `BodyId` values (including historical `"body-cli"`), `cli:terminal` / `cli:chat:*` place ids, and recorded event kinds/details SHALL remain readable by `monoharness log`, `monoharness replay`, and `export-learning` over existing data directories.

#### Scenario: Archive replay over a log containing body-cli events succeeds
- **WHEN** `monoharness replay` runs against a data directory whose recorded events reference `BodyId` `"body-cli"` or place `cli:terminal`
- **THEN** replay completes without unknown-body or unknown-place errors caused by the retirement

### Requirement: Soul registry with independent per-soul bundles
The gateway SHALL maintain a soul registry under the tenant data_dir where each soul owns an independent Core, store directory, resolved CoreConfig, SoulConfig, identity epoch, Valve/RBAC snapshot derivation, budget tracker, and wake stats. The Mono default soul SHALL exist from first boot (migrated in place) and be flagged undeletable.

#### Scenario: Existing single-soul install migrates to default soul
- **WHEN** a pre-existing single-soul data_dir starts under the new gateway
- **THEN** a registry entry for the default soul binds the existing store and config with no event rewrite, and turns without soul_id behave as before

#### Scenario:Soul state never leaks across bundles
- **WHEN** two souls process turns in the same process
- **THEN** each soul log, memory, commitments, and Valve snapshot reflect only its own events and configuration

### Requirement: Single ingress and single dispatcher consumer
The gateway SHALL keep one bounded ingress queue and one consumer task for all souls: dequeue one input, route by soul_id, process serially via the target Core. Per-soul queues or consumers SHALL NOT be introduced without an owner architecture amendment. Unknown or deleted soul targets SHALL be refused before enqueue.

#### Scenario: Dispatch preserves one-at-a-time processing
- **WHEN** inputs for two souls arrive interleaved
- **THEN** inputs are processed one at a time in dispatch order and each soul observes its own inputs in submission order

#### Scenario: Unknown soul refused before enqueue
- **WHEN** turn.submit names a soul_id that does not exist or is tombstoned
- **THEN** the request is refused with ERR_SOUL_NOT_FOUND and nothing is enqueued

### Requirement: Per-soul fairness and idle ticking
The dispatcher SHALL enforce per-soul queued-input partitions and schedule idle/sleep ticks round-robin across souls so no soul starves. Partition overflow SHALL refuse explicitly with a recorded reason, never silently truncate queued input.

#### Scenario: One busy soul cannot starve another
- **WHEN** one soul continuously submits inputs while another has due idle ticks
- **THEN** tick scheduling interleaves souls and the second soul still consolidates and wakes on schedule

### Requirement: Crash recovery with create quarantine
Registry activation SHALL be journaled (create intent, init, activation). On restart, unactivated intents SHALL be quarantined non-routable and owner-visible; activated souls SHALL recover via existing per-soul snapshot replay. Idempotent retries SHALL reconcile by idempotency key.

#### Scenario: Crash mid-create never exposes a half soul
- **WHEN** the process dies after create intent but before activation
- **THEN** restart shows the soul quarantined/incomplete, routing refuses it, and retrying the same idempotency key resolves deterministically (complete or discard, never duplicate)

### Requirement: Per-soul plugin scope over shared binaries
Each soul SHALL own its enabled plugins, plugin settings and permissions, plugin instance state, secrets references, and capability/body routing. Plugin binaries MAY be shared; instances, environments, and state SHALL be independent per soul with no shared global secret broadcast. Plugin enable or permission changes SHALL be soul configure operations subject to grant/approval rules, settable independently via TUI and API.

#### Scenario: Plugin state and secrets stay per soul
- **WHEN** two souls enable the same plugin binary with different settings and secrets references
- **THEN** each instance runs with only its own settings and secret references, and neither soul can read the other instance state or credentials

#### Scenario: Unauthorized cross-soul plugin access denied
- **WHEN** a soul, body, or plugin instance attempts another soul plugin config, state, or credential access without owner-configured sharing
- **THEN** access is refused fail-closed and the attempt is audited without logging secret values

#### Scenario: Plugin scope persists across restart per soul
- **WHEN** the tenant process restarts
- **THEN** each soul reloads only its own plugin settings and state, and routing resumes per soul without cross-soul carryover

### Requirement: OS enforcement for untrusted plugins
Untrusted out-of-process plugins SHALL run only under OS sandboxing (dedicated UID and/or mediated filesystem/network/secret access) operated by the supervisor; logical soul scoping alone SHALL NOT be claimed as confidentiality. When required sandbox support is unavailable, untrusted plugins SHALL fail closed refused to start (independent of any storage quota). The owner admin socket SHALL never be exposed to plugins.

#### Scenario: Same-UID plugin code is denied by OS, not by routing logic
- **WHEN** an untrusted plugin attempts to read a sibling soul file, credential reference, or the admin socket
- **THEN** the OS sandbox denies access (verified by integration test on supported platforms), the attempt is audited, and no secret value is exposed

#### Scenario: Unsandboxable plugin refuses to start
- **WHEN** sandbox enforcement is unavailable for an untrusted plugin in this deployment
- **THEN** the plugin is refused to start fail-closed with an explicit reason, never run unsandboxed

#### Scenario: Plugin setup under wrong soul refused
- **WHEN** a plugin pair or setup flow for soul A attempts to run under soul B context or reach the admin socket
- **THEN** it is refused fail-closed by gateway association, and held approvals for that setup remain side-effect free until bound retry under the correct soul
