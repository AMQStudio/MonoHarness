# Proposal

## Why

MonoHarness v0.1.0 ships a terminal operator interface (`crates/tui`) as the only human surface, while the Gateway engine already exposes a stable typed control surface (`GatewayOwner` in `crates/gateway`) consumed identically over the admin socket and in-process. A WebUI-first release needs a browser surface served by the same single binary, plus four Gateway engine capabilities that both MonoHarness WebUI and downstream SaaS embedding require but that do not exist yet: (1) per-bot full configuration (`soul.instructions`, per-plugin config, per-soul RBAC narrowing, per-soul limits) beyond the current model-centric patch allowlist, (2) deterministic completion reporting for delegated turns (`result_summary` is never populated today — delegations stay `running` forever), (3) multimodal image/PDF attachment pass-through into provider requests (handles are stored in custody but never resolved into `ModelRequest` parts by the gateway), and (4) typed session/history/upload helpers on `GatewayOwner` for chat places scoped per soul.

## What Changes

- Add the canonical `webui-first` capability: single-binary WebUI-first architecture (`crates/web` Axum HTTP/SSE server bound to loopback `127.0.0.1` serving the embedded Vite React SPA from `web/dist/`), loopback security model (one-time boot token exchanged for an `HttpOnly; SameSite=Strict` cookie, CSRF/Origin guard on every mutating request, write-only secrets, sandboxed HTML/JS/SVG artifact preview), and the TUI freeze policy (`crates/tui` receives no new features, stays compiling and green in CI as the explicit `monoharness tui` fallback).
- Extend per-soul config in `crates/gateway/src/souls.rs`: free-text `soul.instructions` (UTF-8, ≤ 16,384 bytes, newlines/tabs allowed, other control characters rejected) wired into that soul's system context on every reasoning wake; per-plugin `plugins.<id>.config` objects with secret-like keys rejected via the existing `is_secret_key` predicate; per-soul `rbac.allow` / `rbac.deny` capability-pattern lists applied as a strictly narrowing intersection over global Valve policy; per-soul `limits` (`daily_token_budget`, `max_output_tokens`, `max_concurrent_turns`) applied as caps. All fields persist through the existing souls journal and backward-compatibly merge with older records.
- Populate delegation `result_summary` deterministically: when a delegated turn completes or fails, a completion watcher derives the final assistant response (or a concise error summary) from the receiver soul's event log, bounds it safely, and persists it in the delegation ledger so `delegations.get` and `delegations.list` always return it.
- Enable multimodal attachment pass-through in the gateway provider path: image (`image/png`, `image/jpeg`, `image/webp`, `image/gif`) and PDF (`application/pdf`) handles in the wake plan are resolved from `AttachmentCustodyStore` after `VisibleScope` and context-door checks, MIME-sniffed from blob magic bytes, size-capped, and attached to the provider request (OpenAI-compatible `image_url` data URI and Messages-API base64 image/document source blocks in the reason dialects). Expired, missing, cross-scope, or oversized blobs degrade to text metadata parts; the turn never fails because of an unavailable attachment.
- Expose `GatewayOwner` session helpers for Wave-2 WebUI consumption: list/create/rename/delete chat places (sessions) scoped to a `soul_id`, ordered chat history for a `(soul_id, place)`, and upload staging into `AttachmentCustodyStore` returning handle metadata.

## Capabilities

### New Capabilities
- `webui-first`: WebUI-first single-binary serving and loopback security contract, TUI freeze policy, per-bot full config with free-text instructions, deterministic delegation results, multimodal attachment pass-through, and owner session/history/upload helpers.

### Modified Capabilities
<!-- None: gateway-multi-soul, gateway-admin, and attachment-custody invariants are preserved; this change widens the souls config allowlist and populates previously-always-null delegation results. -->

## Impact

- `crates/gateway`: `src/souls.rs` (config allowlist, accessors, list result projection), `src/runtime.rs` (limits/RBAC overlay, custody attach), `src/provider.rs` (instructions injection, concurrency limit, attachment resolution), `src/attachments.rs` (MIME sniffing, store registry, handle lookup), `src/owner.rs` (delegation watcher, chat helpers), `tests/it/` (integration coverage).
- `crates/web` and `web/` (Wave 2, not in this change): Axum server + embedded SPA consuming the new owner helpers.
- `crates/tui`: frozen for new features; kept compiling and passing CI as fallback surface.
- No schema/version change: release stays `0.1.0` (`v0.1`); souls journal format is additive (config is a JSON value).
