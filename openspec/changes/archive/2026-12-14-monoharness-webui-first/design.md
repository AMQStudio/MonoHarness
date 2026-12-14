# Design: WebUI-First + Gateway Engine Upgrades (Track 1)

## Context

The Gateway process owns all runtime state behind `GatewayOwner` (`crates/gateway/src/owner.rs`): the multi-soul registry (`souls.rs`, journalled JSONL), the Core owner task with per-soul bundles (`runtime.rs`), the model executor (`provider.rs`), and AEAD attachment custody (`attachments.rs`). Wave 2 (`crates/web`, Wave-2 SPA in `web/`) will embed a Gateway in-process and serve a React SPA; it must not re-implement registry, delegation, custody, or provider logic. Track 1 therefore fixes the four engine gaps in `crates/gateway` only, and records the WebUI-first serving/security/TUI-freeze contract as the governing spec delta.

## Goals / Non-Goals

- **Goals**:
  - Per-bot full config contract persisted in the souls journal: `soul.instructions`, `plugins.<id>.{enabled,config}`, `rbac.{allow,deny}`, `limits.{daily_token_budget,max_output_tokens,max_concurrent_turns}` — validated in `souls.rs::allowlist_patch`, surfaced by `souls.get/list/create/update`, overlaid in `runtime.rs::apply_soul_config_overlay`, and enforced in `provider.rs`.
  - `soul.instructions` injected as a system message for that soul's `Reason` wakes only (never `Classify`/`Consolidate`), after the static prefix; no fake-percept hacks.
  - Deterministic delegation completion: `result_summary` populated on complete/fail from receiver events, bounded to 8,192 UTF-8-safe bytes, persisted via `JournalRecord::TaskState`, returned by both `delegations.get` and `delegations.list`.
  - Multimodal pass-through: plan segment handles resolved after `VisibleScope` + context-door gating, MIME sniffed from magic bytes (PNG/JPEG/WebP/GIF/PDF), capped (≤ 5 MiB per blob, ≤ 8 blobs, ≤ 20 MiB total per request), attached as `MessagePart::Attachment`; any failure degrades to a text metadata part.
  - `GatewayOwner` chat helpers: place list/create/rename/delete scoped by `soul_id`, ordered `(soul_id, place)` history, attachment upload staging returning handle metadata.
- **Non-Goals**:
  - No `crates/web` server or SPA in this change (Wave 2); no `crates/tui` features (frozen).
  - No wire-format changes in `crates/reason` dialects: the gateway attaches resolved parts with sniffed MIME types; OpenAI-compatible `image_url` data URIs and Messages-API base64 `image` blocks encode them today, and PDF parts carry `application/pdf` for dialect document-block support.
  - No new custody schema: upload staging reuses inline ingest (≤ 256 KiB) and staged-blob promotion for larger blobs.

## Decisions

### 1. Per-soul config lives in `config_redacted` (additive, backward compatible)

`SoulRecord.config_redacted` is already a free-form JSON value persisted in the journal and merged with JSON merge-patch semantics. New fields therefore need only allowlist validation in `allowlist_patch` plus typed accessors on `SoulRecord`/`SoulRegistry` (`instructions()`, `limits()`, `rbac_narrowing()`, `plugin_config(id)`); older journals without the fields deserialize unchanged and merge cleanly.

- `soul.instructions`: string ≤ 16,384 bytes (byte length), `\n` and `\t` allowed, any other control character (incl. NUL) or oversize rejects the whole patch with `invalid_params`. A top-level `instructions` alias is accepted with the same validation; nested `soul.instructions` wins. Empty string clears.
- `plugins.<id>.config`: object, recursively bounded (depth ≤ 8, nodes ≤ 256); any key matching `is_secret_key` at any depth rejects the patch. Values are otherwise opaque JSON and persist verbatim (plugin settings already redact secret-looking keys on store; `config` rejects instead, because config is operator-authored intent, not runtime state).
- `rbac.allow` / `rbac.deny`: arrays ≤ 64 capability patterns (`wellformed` ≤ 128 chars from `[A-Za-z0-9._\-/:*]`, no `..`). Null clears via merge-patch.
- `limits`: object with positive integers only — `daily_token_budget: u64`, `max_output_tokens: u64 > 0`, `max_concurrent_turns: u32 in 1..=1024`.

### 2. Overlay semantics are narrowing-only

`apply_soul_config_overlay` (runtime.rs) applies, after the existing model/valve/rbac/plugin overlay:

- `limits.daily_token_budget` → `min(base.model.daily_token_budget, soul)`, likewise `max_output_tokens` (min with base when base is set). A soul can only lower its budget, never raise it.
- `rbac.allow`/`rbac.deny` → for every role in the effective `RbacConfig`: `allow` entries are kept only when their match set is covered by some soul allow pattern (`*` covers all; exact covers exact; `pre*` covers exact values and patterns under `pre`); `deny` gains the soul deny patterns (deduped). Deny is evaluated before allow in Valve, so soul deny also narrows tier-base grants. Wholesale `RbacConfig` replacement is skipped when `allow`/`deny` keys are present so narrowing always composes with the global config instead of replacing it.
- `max_concurrent_turns` has no `GatewayConfig` field and is enforced by the executor (Decision 4).

### 3. Instructions and concurrency limits resolve from the registry at wake time

`GatewayModelExecutor` gains `RenderRuntimeConfig.soul_instructions` / `soul_max_concurrent_turns` override fields (test seam). Production resolution: in `prepare_request_for_soul` / `execute_prepared_inner`, when no override is set, the executor loads the registry read-only from the already-attached data root (same pattern as shared user-memory injection) and reads the soul's accessors. This keeps instructions fresh after `souls.update` without bundle eviction and confines the change to owned files. Instructions are inserted as one system message immediately after the static prefix for `Reason` purpose only. Concurrency is enforced in `execute_prepared_inner` before registering the in-flight call: `TurnRegistry::in_flight_for_soul(soul)` counts unclaimed+claimed calls for the soul; at the limit the call returns `Input::ModelFailure { reason: "soul concurrency limit reached" }` without invoking any provider.

### 4. Delegation completion watcher (owner.rs)

`souls.rs` already persists `TaskState { result_summary, error_code, error_message }`. The gap is purely that nothing ever writes a result. `GatewayOwner::delegations_submit_as` captures the receiver's event count before dispatch, then spawns a bounded watcher (poll 100 ms, deadline `max(30 s, 2 × model_timeout_ms)`) that scans new receiver events in order:

- `Action` event with `capability_id == "chat.speak"` and non-empty extracted text → `completed`, `result_summary = bounded(text)`.
- `Failure` event (excluding none) → `failed`, `result_summary = bounded("component: detail")`, `error_code = "turn_failed"`.
- `Decision` outcome `Silent`/`DoorBlocked` after a dispatched turn → `completed` with the last speak text seen in `Thought` payloads, else empty summary.
- Deadline without a terminal signal → `unknown`, `error_code = "completion_timeout"`.

Cancelled tasks are never overwritten with a success state: if `cancel_requested` is set, the watcher finalizes as `cancelled`. Submit still returns `running` immediately (existing contract/tests), so completion is observed via `delegations.get/list`. `list_tasks` now projects `result` (but still omits message text).

Text extraction from a `chat.speak` Action payload: UTF-8 decode; JSON objects yield `text`/`content`/`message` fields; ThoughtBatch JSON yields speak-act payloads via the existing `preview::draft_text_of` for the event's place; otherwise raw text. All paths bound to 8,192 bytes on a char boundary.

### 5. Attachment pass-through (provider.rs + attachments.rs)

Gateway custody is process-singleton per data dir: `open_attachment_seam` registers its store in a process-wide registry (`attachments::registered_attachment_store()`); `GatewayRuntime::start` attaches it to the executor only when the store root matches the configured `data_dir`. The executor resolves attachments inside `prepare_request_with_route` (which now also receives the executing `soul_id`):

1. Collect deduped handles from plan segments (working set, recalled, place tail, coalesced triggers, trigger, task segments) — only segments that survived context-door stripping remain in the plan.
2. Per handle: pre-check expiry and `VisibleScope::allows(audience, event_id, now)` (audience from the stored event record); skip with metadata part on failure. No `VisibleScope` on the plan → metadata fallback (fail closed).
3. Fetch bytes through `ScopedAttachmentBlobReader` trying scopes `[soul_id, segment origin actor]` (ingest scope for WebUI uploads is the soul; for body percepts it is the uploading actor). Cross-scope ids simply miss in both scopes.
4. Sniff MIME from magic bytes (`sniff_attachment_mime` in attachments.rs): PNG, JPEG, WebP, GIF → image part (handle slot normalized to `Image` for resolution); `%PDF` → `application/pdf` part. Anything else → metadata fallback.
5. Enforce caps (handle `byte_len` pre-check, actual bytes post-fetch): ≤ 5 MiB/blob, ≤ 8 blobs, ≤ 20 MiB total; excess → metadata fallback for the excess handles. Then `resolve_authorized_attachment` (reason) re-verifies expiry/scope/door and byte length before the part is attached to the user message.

Metadata fallback is a text part `[attachment:<handle_id> unavailable: <reason>]` appended to the user message; turns never fail on attachment errors, and no bytes leave the gateway except inside a provider request for a plan-visible, door-cleared handle.

### 6. Owner chat helpers (owner.rs)

Chat places are `(soul_id, place_id)` pairs. Because events are immutable audit history, place metadata (title, tombstone) lives in a small sidecar `chat_places.json` under `data_dir` (atomic write, `0600`), while list/history derive activity from the soul's event log:

- `chat_places_list(soul_id)` merges event-derived places (percept counts, last activity) with metadata; tombstoned places are excluded.
- `chat_places_create/rename/delete(soul_id, place_id, title?)` validate ids (`≤128` chars, no control chars, no `..`) and titles (`≤128`, no control chars); delete only tombstones metadata — events remain auditable and history stays readable.
- `chat_history(soul_id, place, from, limit)` (async) projects ordered events at the place to `{event_id, kind, actor_id, role, text, timestamp_ms, attachment_handle_ids}`; `role` is `assistant` for `chat.speak` actions, `user` for percepts, else `event`.
- `chat_attachment_stage(soul_id, bytes, mime_type)` validates the MIME allowlist and ≤ 10 MiB cap, ingests inline (≤ 256 KiB) or via staged-blob promotion under scope `soul_id`, and returns `{handle_id, modality_slot, mime_type, byte_len, expires_at_ms}`. `chat_turn_submit(soul_id, place, text, attachment_handle_ids)` resolves handles in scope and submits one percept carrying them.

### 7. WebUI serving and security contract (Wave 2, specified here)

- `crates/web` serves Axum on `127.0.0.1` only (never `0.0.0.0`), embedding the Vite React build from `web/dist/` in the single binary; API + SSE share the loopback listener with the embedded `GatewayOwner`.
- Boot: the process prints a one-time boot token once; `POST /session` exchanges it for a `Set-Cookie: HttpOnly; SameSite=Strict` session cookie (token single-use, short-lived). Every mutating request additionally requires a matching `Origin`/`Referer` loopback host and CSRF token header; cookie auth alone is never sufficient for writes.
- Secrets are write-only over HTTP: responses never echo secret values (provider key set returns `{ok:true}` only). Artifact previews (HTML/JS/SVG) render in a sandboxed iframe (`sandbox` attribute without `allow-same-origin` for untrusted artifacts) and never inherit the session cookie scope.
- TUI freeze: `crates/tui` gets no new features in v0.1.x; it remains the explicit `monoharness tui` fallback and must keep compiling and passing CI.

## Risks

- Registry reload per wake (Decision 3) replays the souls journal; journals are small (≤ 8 souls/tenant) and the pattern already exists for user-memory injection, but a corrupt journal must fail safe: instructions/limits simply resolve to `None` and the wake proceeds with global config.
- The completion watcher is in-process only; a gateway restart mid-delegation keeps today's `unknown` reconciliation semantics.
- The custody store registry is process-wide; the `data_dir` root match in `GatewayRuntime::start` prevents attaching a foreign store in multi-gateway test processes, and parallel tests that need a store register their own explicitly.
