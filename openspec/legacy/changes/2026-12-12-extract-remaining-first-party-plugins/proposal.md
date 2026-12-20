# Proposal

## Why

The Telegram/WhatsApp pilots (`extract-telegram-whatsapp-pilots`) proved the standalone pattern: sibling `Mono-SDK`, preserved IDs/binaries/config/state, independent lockfiles, B-MUST conformance from MonoHarness. The owner-approved one-repository-per-plugin migration continues with every remaining first-party plugin executable, staged locally next to the pilots — no MonoHarness source removed, no production install path changed.

## What Changes

- Inventory (complete): MonoHarness has 11 first-party plugin executables (Gateway presets in `crates/gateway/src/plugin_presets.rs`): `telegram`, `whatsapp` (piloted), plus this batch — `workspace` (`plugin-workspace`), `web-search` (`plugin-web-search`), `pdf-reader` (`plugin-pdf-reader`), `mcp-bridge` (`body-mcp-bridge`), `voice` (`body-voice`), `a2a-bridge` (`plugin-a2a-bridge`), `ros2-bridge` (`plugin-ros2-bridge`), `sim-actuator` (`body-sim-actuator`), `cli` (`body-cli`). Shared `plugins/kit` already lives in `Mono-SDK`. `examples/cleanroom-body` is an example, not a plugin executable — inventoried, not staged.
- Stage the remaining plugin distributions beside the pilots: `Mono-Workspace` (with PDF consolidated in — see `merge-pdf-into-workspace`), `Mono-WebSearch`, `Mono-MCPBridge`, `Mono-Voice`, `Mono-A2ABridge`, `Mono-ROS2Bridge`, `Mono-SimActuator` — each from MonoHarness@`292c7435` (plugin sources unchanged since), independent Cargo metadata/lockfile, sibling-relative `Mono-SDK` deps (`version = "0.1.0"` + `path`), `EXTRACTION.md` + `EXTRACTION-HISTORY.txt` attribution, CI (clippy/test) + release workflow drafts, `scripts/conformance.sh`.
- `plugins/cli` evaluation (superseded by later owner decision): `body-cli` is bundled with the runtime two ways — `crates/cli` links its library (`use body_cli::CliBody`) for in-process chat, and the standalone binary is Gateway preset `cli`. It is SDK-clean, but the owner retired `body-cli` as a plugin (essential `mono` commands stay in MonoHarness; retirement owned by another worker), so **no `Mono-CLI` distribution is created**. The temporary staged tree is left untouched and superseded.
- PDF: owner decided PDF belongs in `Mono-Workspace`, not its own distribution (clean canonical only — no legacy `pdf-reader` id/config/state/aliases; Mono unreleased). The temporary standalone `Mono-PDFReader` staging tree is left untouched and superseded; PDF merges into Workspace under `merge-pdf-into-workspace`.
- Localized metadata: every plugin repo (pilots included) owns `plugin-metadata.json` — display name, summary, description, setup guidance, permissions, capability labels in `en` + `id` initially, deterministic fallback requested→en→canonical_name, extensible locales, no Mono prefix in display names, brand names (Telegram/WhatsApp) invariant; validated by a per-repo contract test. One shared contract coordinated with the marketplace worker via the coordinator.
- Preserve plugin ids, binary names, config names (`<id>.toml` via `MONOAGENS_PLUGIN_CONFIG` where applicable), state dirs (`MONOAGENS_PLUGIN_STATE_DIR`/`MONOAGENS_BODY_STATE_DIR`), Waist-2 `monoagens.body.v1` wire (protocol `1.0`), capabilities/places.
- Verification per repo: `cargo test` (moved verbatim), clippy `-D warnings`, offline stdio `body/discover` smoke (mock modes: `--mock-in-memory` for a2a/ros2 bridges, loopback/no-command for mcp-bridge, no live provider/hardware), and B-MUST conformance via MonoHarness `monoagens-conformance` where the body supports it. No real hardware actuation, accounts, paid calls, or sealed scenarios.
- **Non-breaking:** nothing removed from MonoHarness, no install-path change, no remote/push/publish/release. Existing pilots and `Mono-SDK` are not modified. Marketplace worker's worktree untouched.

## Capabilities

### New Capabilities

- None. This batch extends `standalone-plugin-repositories`.

### Modified Capabilities

- `standalone-plugin-repositories`: applies the pilot contract to the remaining plugins, including the `body-cli` bundled-runtime evaluation rule as superseded (retired plugin: no external repo; bundled copies untouched pending the owning worker's retirement change) and the per-repo localized metadata contract.

## Impact

- Nine new local-only repos under `/home/muqsith/orca/workspaces/MonoHarness/`; MonoHarness files changed: only this change's OpenSpec artifacts in the `mono-plugin-extraction` worktree.
- Risks: experimental bridges (voice/a2a/ros2/sim) may not pass full B-MUST — reported as-is, not weakened; web-search live providers stay unexercised (offline only).
