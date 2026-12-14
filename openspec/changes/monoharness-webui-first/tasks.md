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
