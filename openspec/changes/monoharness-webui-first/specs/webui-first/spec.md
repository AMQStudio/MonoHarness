# Spec Delta

## Purpose

Defines the WebUI-first single-binary contract (loopback serving, boot-token session, CSRF/Origin guard, write-only secrets, sandboxed artifact preview, TUI freeze), the per-bot full config contract with free-text instructions, deterministic delegation completion reporting, multimodal attachment pass-through, and `GatewayOwner` session/history/upload helpers.

## ADDED Requirements

### Requirement: WebUI-first single-binary serving on loopback
The `crates/web` server SHALL bind Axum HTTP/SSE only on `127.0.0.1`, serve the embedded Vite React SPA from `web/dist/` from the same binary as the Gateway, and expose the typed `GatewayOwner` surface to the SPA. It SHALL NOT bind wildcard addresses or require a separate backend process.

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

### Requirement: Write-only secrets and sandboxed artifact preview
HTTP responses SHALL never echo secret values (secret writes return success flags only). HTML/JS/SVG artifacts SHALL render in a sandboxed frame without same-origin script access to the authenticated session.

#### Scenario: Secret write returns no secret material
- **WHEN** a client sets a provider secret through the WebUI API
- **THEN** the response confirms success without containing the secret value

#### Scenario: Artifact preview is sandboxed
- **WHEN** a generated HTML/SVG artifact is previewed
- **THEN** it renders in a sandboxed iframe that cannot read the session cookie or call authenticated APIs

### Requirement: TUI freeze policy
`crates/tui` SHALL receive no new features under WebUI-first; it SHALL remain compiling and passing CI as the explicit `monoharness tui` fallback surface.

#### Scenario: Frozen TUI stays green as fallback
- **WHEN** CI builds the workspace
- **THEN** `crates/tui` compiles and its tests pass unchanged, with new human-surface work landing in `crates/web` instead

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
