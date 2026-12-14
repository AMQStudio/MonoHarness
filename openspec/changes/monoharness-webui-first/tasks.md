# Tasks

## 1. OpenSpec Governance
- [x] 1.1 Create `proposal.md`, `design.md`, `tasks.md`, and `specs/webui-first/spec.md` under `openspec/changes/monoharness-webui-first/`.
- [x] 1.2 Validate the change strictly with `openspec validate monoharness-webui-first --strict`.

## 2. Per-Bot Full Config & Free-Text Instructions (`crates/gateway/src/souls.rs`, `runtime.rs`)
- [x] 2.1 Extend `allowlist_patch` in `souls.rs`: `soul.instructions` (≤ 16,384 bytes, `\n`/`\t` allowed, other control chars rejected), `plugins.<id>.config` (recursive secret-key rejection via `is_secret_key`), `rbac.allow`/`rbac.deny` pattern lists, `limits` (positive `daily_token_budget`/`max_output_tokens`, `max_concurrent_turns` in `1..=1024`); `null` clears each field via merge-patch.
- [x] 2.2 Add `SoulRecord`/`SoulRegistry` accessors (`instructions`, `soul_limits`, `rbac_narrowing`, `plugin_config`) preserving backward compatibility with existing journal records.
- [x] 2.3 Apply `limits` as narrowing caps and `rbac.allow`/`rbac.deny` as strictly narrowing intersection in `apply_soul_config_overlay` / `apply_rbac_override` (`runtime.rs`); wholesale RBAC replacement is skipped when allow/deny keys are present.
- [x] 2.4 Wire `soul.instructions` into the soul's system context for `Reason` wakes and enforce `max_concurrent_turns` in the executor (`provider.rs`), resolving from the registry read-only at wake time with `RenderRuntimeConfig` overrides as test seam.

## 3. Deterministic Delegation `result_summary` (`souls.rs`, `owner.rs`)
- [x] 3.1 Add a bounded (8,192-byte, UTF-8-safe) `result_summary` derivation helper and include `result` in `delegations.list` projection.
- [x] 3.2 Spawn a completion watcher on dispatch in `GatewayOwner::delegations_submit_as`: scan receiver events from the pre-dispatch baseline, finalize `completed` (chat.speak text / silent decision), `failed` (failure events), `unknown` (timeout), respect `cancel_requested`, and persist via `set_task_state`.

## 4. Multimodal Attachment Pass-Through (`provider.rs`, `attachments.rs`, `runtime.rs`)
- [x] 4.1 Add `sniff_attachment_mime`, a process-wide custody-store registry with `data_dir` root match, and `AttachmentStore::handle_for_scope_id` lookup in `attachments.rs`.
- [x] 4.2 Resolve plan segment handles in `prepare_request_with_route` after VisibleScope/expiry pre-checks, scope-bound fetch (`[soul_id, origin actor]`), MIME/caps enforcement, and `resolve_authorized_attachment`; attach parts to the cleared user message with graceful text-metadata fallback; attach the registered store in `GatewayRuntime::start`.

## 5. GatewayOwner Session & History Helpers (`owner.rs`)
- [x] 5.1 Implement chat place metadata sidecar plus `chat_places_list/create/rename/delete` and ordered `chat_history(soul_id, place)` projections.
- [x] 5.2 Implement `chat_attachment_stage` (MIME allowlist, ≤ 10 MiB, inline ingest or staged promotion, scope = `soul_id`) and `chat_turn_submit` carrying resolved attachment handles.

## 6. Tests & Verification
- [x] 6.1 Unit tests: instructions/limits/rbac/plugins.config validation and persistence in `souls.rs`; RBAC narrowing coverage in `runtime.rs`; MIME sniffing in `attachments.rs`; instructions injection + concurrency limit + attachment resolution in `provider.rs`.
- [x] 6.2 Integration tests in `crates/gateway/tests/it/webui_first_tests.rs`: full per-soul config round-trip, delegation completes with `result_summary`, attachment staged via owner helper reaches the provider request, chat place CRUD + history ordering.
- [x] 6.3 Run `cargo fmt --all -- --check`, `cargo clippy -p monoharness-gateway --all-targets -- -D warnings`, `cargo test -p monoharness-gateway`, `cargo test -p monoharness-reason source_scan_provider_and_gateway_sources_are_provider_neutral`, and `python3 scripts/check-architecture.py`; validate OpenSpec strictly and commit cleanly.

## 7. Local Owner Auth (`crates/web/src/auth.rs`, `routes.rs`, `server.rs`)
- [x] 7.1 Persist owner credentials in `<data_dir>/web_auth.json` (mode `0600`, atomic temp+rename): PBKDF2-HMAC-SHA256 with 100,000 iterations over a 16-byte `getrandom` salt, constant-time verification (including unknown usernames), plaintext never stored or logged.
- [x] 7.2 Public loopback-pinned endpoints `GET /api/auth/state`, `POST /api/auth/register` (409 once registered), `POST /api/auth/login` (10 failed attempts/minute → 429), `POST /api/auth/logout`; sessions are per-login `mono_session` cookies with per-session CSRF tokens.
- [x] 7.3 Boot exchange: unregistered visitors redirect to `/` with no session cookie (Register screen); registered owners receive the boot session cookie (direct `/` visits without a cookie see Login).

## 8. VS Code-Style Plugin UI Contribution Points (`crates/gateway/src/plugins.rs`, `crates/web/src/plugin_ui.rs`)
- [x] 8.1 Parse and strictly validate optional `[ui]` manifest contributions (`sidebar_views`, `right_panels`, `status_bar`, `settings_sections`, `commands`) from `[ui]` or `[package.metadata.mono.ui]`; reject empty/duplicate ids and non-relative or traversing `entry` paths.
- [x] 8.2 `GET /api/plugins/contributions` across enabled plugins; `GET /api/plugins/{id}/ui/{*path}` confined to the canonical `<plugin_dir>/ui/` root (traversal rejected) with `mime_guess`, `nosniff`, and a restrictive CSP.
- [x] 8.3 `POST /api/plugins/{id}/ui/invoke` validates the capability is declared/exposed, applies the RBAC decision, surfaces a matching pending Valve approval (`approval_required`), and otherwise routes through the governed gateway command registry — never bypassing RBAC/HITL.

## 9. Bot Profile Fields (`crates/gateway/src/souls.rs`)
- [x] 9.1 Allow `soul.bio` (≤280 chars, no control chars except `\n`) and `soul.avatar_url` (≤350,000 chars; only `/api/attachments/<handle>` or `data:image/(png|jpeg|webp|gif);base64,…`; external/`javascript:` URLs rejected) in `soul_section_ok`; accept them nested or as flat create/update params; `null` clears.
- [x] 9.2 Expose `bio`/`avatar_url` in `souls.list`, `souls.get`, `souls.create`, and `souls.update` projections.

## 10. TUI-Parity Operator Endpoints (`crates/web/src/routes.rs`)
- [x] 10.1 Wire `GET /api/usage`, `GET /api/people`, `POST /api/people/links`, `DELETE /api/people/links/{id}`, `GET /api/promises`, `GET /api/activity`, `GET /api/events/query`, `GET /api/events/{id}/explain`, `GET /api/policy` through `GatewayOwner`/`governance_call`, the same dispatch the TUI/CLI admin socket uses.
- [x] 10.2 Add `GET /api/doctor` (structured checks), `GET|PATCH /api/rbac` (roles/domains/capability rules/actors/places; PATCH translated into the `[roles]`/`[places]`/`[permission_bases]`/`[[persons]]` config sections the parser reads), `POST /api/souls/{id}/reset` (`soft`=`yours`, `hard`=`all` via `memory.forget`, typed `confirm:true` required), and `GET /api/update/check`.
- [x] 10.3 Pass `human_prompt` and `soul_name` (plus derived `soul_id`) through `GET /api/approvals`; sessions/messages continue to use the `GatewayOwner` event-backed helpers.

## 11. Wave 3A Tests & Verification
- [x] 11.1 Unit tests: PBKDF2 vectors, credential register/verify/rate-limit, session issue/revoke (`crates/web/src/auth.rs`); `[ui]` parsing/validation (`crates/gateway/src/plugins.rs`); bio/avatar validation and round-trip (`crates/gateway/src/souls.rs`).
- [x] 11.2 Integration tests (`crates/web/tests/web_tests.rs`): register-once/409/login/logout/429 lifecycle, boot cookie semantics, plugin UI contributions + confined assets + traversal rejection + governed invoke refusals, bot profile round-trip, operator endpoint smoke, RBAC patch read-back, soul reset guards.
- [x] 11.3 Run `cargo clippy -p monoharness-gateway -p monoharness-web --all-targets -- -D warnings`, `cargo test -p monoharness-gateway`, `cargo test -p monoharness-web`, `cargo deny check`, `python3 scripts/check-architecture.py`, `rustfmt --edition 2024 --check` on modified files, and OpenSpec strict validation.
