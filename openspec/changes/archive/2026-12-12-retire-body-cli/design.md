# Design

## Context

See proposal.md. Inventory evidence (Gortex `explore`/`relations`/`change impact`
plus repo-wide grep, 2026-12-12):

- `body-cli` (crate `plugins/cli`, bin `body-cli`) had exactly two consumers: the
  `monoagens chat` command (`crates/cli/src/commands/chat.rs`, in-process
  `CliBody` over a duplex pipe) and the `cli` built-in preset in
  `crates/gateway/src/plugin_presets.rs` (`BUILTIN_PLUGIN_SPECS`, binary `body-cli`).
- Gortex pre-change impact for `run_chat_with_provider`: 7 direct dependents, all
  inside `crates/cli` (`lib.rs` dispatch/re-exports, `commands/mod.rs`, and
  `crates/cli/tests/{cli_tests,serve_tests}.rs`). No crate outside `crates/cli`
  uses `monoagens_cli` at all.
- The TUI (`crates/tui`) does not depend on `body-cli` or `monoagens-cli`: it
  serves its own Waist-2 body (`serve_tui_body` in `crates/tui/src/client.rs`)
  over the Gateway admin socket / in-memory duplex. It already references the
  shared `all_plugin_presets()` registry, so removing the preset entry removes
  it from TUI plugin settings with no TUI code change.
- Persisted naming overlaps the retired surface: TUI chats persist under places
  `cli:terminal` / `cli:chat:<slug>` (`crates/tui/src/config.rs`), and Gateway
  governance maps place prefix `cli` alongside `tui`/`lab`
  (`crates/gateway/src/governance/{activity,approvals}.rs`). Protocol/core/gateway
  tests use `BodyId::new("body-cli")` as a fixture identity string only.

## Goals / Non-Goals

**Goals:**

- Delete `body-cli` crate, `cli` preset, and `monoagens chat` cleanly (no shims).
- Keep every essential operational subcommand and the TUI byte-for-byte behaviorally
  unchanged.
- Keep CI/TCK conformance coverage meaningful against remaining bodies.
- Preserve stored-log readability (archive replay) over pre-retirement data dirs.

**Non-Goals:**

- No replacement plain-text adapter, no `chat` → `tui` alias/redirect.
- No A3S TUI split; `crates/tui` stays in-tree and functional.
- No changes to `crates/cli/src/commands/update.rs`, the release workflow,
  Telegram edits, plugin extraction/PDF consolidation, or marketplace feature
  (other workers own those; this worktree shares only the base commit).
- No config migration for existing `[plugins.cli]` entries (pre-release).

## Decisions

1. **Delete `chat` outright; clap's unknown-subcommand error is the migration
   behavior.** Alternative considered: alias `chat` to `tui`. Rejected — owner
   explicitly forbade aliases/shims, and batch `--message`/`--json` semantics have
   no TUI equivalent to alias to honestly.
2. **Delete the `plugins/cli` crate and workspace member**, rather than leaving an
   unwired crate in-tree. The generic SDK (`sdk/rust`) and body kit
   (`plugins/kit`) stay; other bodies use them. Alternative: keep crate but remove
   from workspace — rejected as dead code that still invites re-wiring.
3. **Remove only the preset spec entry** from `BUILTIN_PLUGIN_SPECS` (registry
   count 11 → 10, production list loses `cli`). `find_plugin_preset("cli")` then
   returns `None` everywhere (CLI plugin install, TUI settings), with no
   downstream code changes. A config that still declares `[plugins.cli]` becomes
   an ordinary unknown/custom plugin entry and fails to spawn as a missing binary
   if enabled — accepted pre-release behavior, no migration code.
4. **Retain persisted-name strings.** `BodyId::new("body-cli")` fixtures in
   protocol/core/gateway tests and `cli:*` place ids/prefix handling in TUI and
   governance stay untouched. They are data, not wiring: renaming them would break
   the archive-replay guarantee for stored logs. Alternative (rename fixtures to a
   neutral id) rejected for that reason; the strings are documented-retained in
   the delta spec.
5. **Retarget, don't just delete, the multi-purpose CLI tests.** Tests that used
   `chat` purely as a boot/seeding vehicle move to the shared boot path that
   `serve` also uses (`crates/cli/src/common.rs::boot_gateway_runtime`):
   - first-run unconfigured bootstrap → `serve` binary (same
     `load_ready_gateway_env` gate, same stderr contract);
   - missing `[soul] core_config` startup failure → `serve` binary;
   - two-session config-change + offline replay → two `serve --allow-empty
     --exit-after-ms` boots (both append `config_loaded` via Core open) + `replay`;
   - conformance-against-body test → `body-mcp-bridge` binary (already in the CI
     matrix at `should`; test asserts `must`, verified locally before choosing —
     fallback is `cleanroom-body` if `body-mcp-bridge` fails `must`).
   Chat-only behavior tests (batch failure JSON, think-only prompt exit,
   `chat.log` redaction, REPL parsing inside `chat.rs`, `chat --with-plugins`
   spawning) are deleted: their capability-plugin spawning coverage remains in
   `serve_tests` unified-plugin tests (mock stdio bodies, RBAC env, dependency
   skip), and REPL behavior has no remaining surface.
6. **CI/justfile**: remove `body-cli` from both `--bin` build lists and the
   conformance body loop; the matrix keeps 4 direct bodies + 2 mock-mode bodies,
   so B-MUST coverage is unchanged in kind.

## Risks / Trade-offs

- [Scripts/users invoking `mono chat`] → accepted pre-release breakage; clap exits
  2 with usage, and `--help` no longer lists `chat`. No silent fallback.
- [`body-mcp-bridge` may not pass conformance `--level must`] → verified by a
  targeted local run before finalizing the retarget; switch target to
  `cleanroom-body` if it fails.
- [`serve`-boot rewrites of chat-seeded tests may surface boot differences]
  (embed sidecar gate only runs when `provider_override.is_none()`; binary-boot
  tests already pass in `serve_tests` with the same scripted config shape) →
  run the rewritten tests under the RAM lock and adjust assertions to the shared
  boot contract, not to chat specifics.
- [Cargo.lock churn] → confined to removing the `body-cli` package node and the
  `monoagens-cli` dependency edge; regenerated by the first post-change cargo run.

## Migration Plan

None (pre-release clean cutover, no compatibility shims). Rollback is a plain
revert of this change's diff. Deployment is local-only (no push/release in scope).

## Open Questions

None. Owner correction (clean cutover, no shims, TUI kept until independent
replacement) resolves the compatibility questions this design would otherwise raise.
