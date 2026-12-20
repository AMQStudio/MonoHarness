# Design

## Context

Inventory at MonoHarness@`292c7435` (plugin sources identical at worktree HEAD; `git diff 292c7435 HEAD -- plugins/` is empty):

| Source | Staged repo | Package / binary | Gateway id | SDK deps |
|---|---|---|---|---|
| `plugins/workspace` | `Mono-Workspace` | `plugin-workspace` | `workspace` | kit+sdk |
| `plugins/web-search` | `Mono-WebSearch` | `plugin-web-search` | `web-search` | kit+sdk |
| `plugins/pdf-reader` | `Mono-PDFReader` | `plugin-pdf-reader` | `pdf-reader` | kit+sdk |
| `plugins/mcp-bridge` | `Mono-MCPBridge` | `body-mcp-bridge` (+`mock-mcp-server` fixture bin) | `mcp-bridge` | kit+sdk |
| `plugins/voice` | `Mono-Voice` | `body-voice` | `voice` | kit+sdk |
| `plugins/a2a-bridge` | `Mono-A2ABridge` | `plugin-a2a-bridge` | `a2a-bridge` | kit+sdk |
| `plugins/ros2-bridge` | `Mono-ROS2Bridge` | `plugin-ros2-bridge` | `ros2-bridge` | kit+sdk (+optional `rclrs`) |
| `plugins/sim-actuator` | `Mono-SimActuator` | `body-sim-actuator` | `sim-actuator` | kit+sdk |
| `plugins/cli` | `Mono-CLI` | `body-cli` | `cli` | kit+sdk |

All nine depend **only** on `monoagens-body-kit` + `monoagens-body-sdk` (+crates.io crates) — no `core`/`gateway`/`store` deps — so every one stages against sibling `Mono-SDK` exactly like the pilots. `plugins/kit` is already in `Mono-SDK` (unchanged). Gortex (daemon, tracked original repo) was queried for `body-cli`/`CliBody` relations; graph symbol results were inconclusive for this symbol, so bundling evidence is from source: `crates/cli/src/commands/chat.rs` (`use body_cli::{CliBody, TerminalOutputSink}`) links the library in-process, `crates/cli/tests` also spawn the `body-cli` binary, and Gateway preset `cli` discovers it by file name.

Config/state (unchanged contracts): workspace/web-search/pdf-reader load `MONOAGENS_PLUGIN_CONFIG` (auto-generating `<id>.toml`) and resolve state via `MONOAGENS_PLUGIN_STATE_DIR`→`MONOAGENS_BODY_STATE_DIR` (Kit `load_state_dir_from_env`). mcp/voice/a2a/ros2/sim/cli use Kit runtime state from the same env chain. Env-specific knobs retained verbatim (e.g. `MONOAGENS_MCP_CMD`, `MONOAGENS_A2A_HOST`, `MONOAGENS_SILERO_VAD_PATH`).

Mock/offline modes (no live systems in verification):
- a2a-bridge: `--mock-in-memory` (required; otherwise needs `--a2a-host`).
- ros2-bridge: `--mock-in-memory`; default build has no `ros2-rclrs` feature, and bare invocation exits 1 with an explicit missing-runtime error (expected behavior, preserved).
- mcp-bridge: loopback transport when no `--mcp-cmd`; `mock-mcp-server` fixture binary ships in `tests/fixtures/`.
- web-search: discover/smoke only; live provider calls (Tavily/Brave/SearXNG/DuckDuckGo) not exercised.
- voice/sim-actuator/workspace/pdf-reader/cli: plain NDJSON stdio, in-memory/offline by construction.

## Decisions

1. **Same staging parent, same mechanics as pilots.** `/home/muqsith/orca/workspaces/MonoHarness/Mono-{Workspace,WebSearch,PDFReader,MCPBridge,Voice,A2ABridge,ROS2Bridge,SimActuator,CLI}` — verified no collisions and pilots/`Mono-SDK` untouched. Copy from clean worktree @`292c7435` plugin trees; first commit `chore: extract <pkg> from MonoHarness@292c7435` with `Source:` trailer; `EXTRACTION-HISTORY.txt` = `git log --follow` per path (filter-repo unavailable, as pilots).
2. **Manifest rewrite (only changes):** drop workspace inheritance → explicit `0.1.0`/`2024`/`Apache-2.0`, own `[workspace]` root, per-package lints matching MonoHarness workspace lints, kit/sdk → `{ version = "0.1.0", path = "../Mono-SDK/..." }`, independent `Cargo.lock` generated. Preserve extra targets/features verbatim (`mock-mcp-server` bin; ros2 `ros2-rclrs` optional feature). Fmt gate omitted in CI for the pilot-documented reason (upstream sources fmt-dirty under current stable rustfmt; sources kept verbatim) — clippy `-D warnings` + tests gated.
3. **`Mono-CLI` dual-role rule.** Stage the external `body-cli` binary repo (SDK-clean). Do NOT remove/alter `plugins/cli` in MonoHarness: `crates/cli` links the `body_cli` library, so the bundled copy remains the runtime's in-process body; the staged repo is the standalone-binary distribution copy. Cutover for `cli` additionally requires decoupling/replacing that library link — explicitly out of scope here.
4. **Verification ladder per repo:** `cargo test` → clippy → offline discover smoke (mock args above) → B-MUST conformance via MonoHarness `monoagens-conformance body --level must` (`scripts/conformance.sh`, `--target-arg --mock-in-memory` for a2a/ros2). Experimental bodies that fail B-MUST checks are reported with the failing check ids; checks are never weakened or skipped silently. Conformance/protocol authority stays in MonoHarness.
5. **No marketplace/installer overlap:** another worker owns the marketplace (`mono-official-marketplace` worktree observed, untouched); Gateway presets/build hints in MonoHarness unchanged (production install path identical).

## Risks

- Voice (webrtc-vad native build) / ros2 (rclrs optional) build variance on other machines — default features only staged; `ros2-rclrs` remains opt-in behind the preserved feature.
- `body-cli` divergence risk between bundled lib and staged binary — mitigated by EXTRACTION.md stating the bundled copy is authoritative until a decoupling change exists.
