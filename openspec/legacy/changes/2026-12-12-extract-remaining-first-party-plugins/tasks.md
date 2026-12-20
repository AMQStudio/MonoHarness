# Tasks

## 1. Inventory + planning

- [x] 1.1 Inventory all first-party plugin executables (11 Gateway presets), SDK fit per manifest, `plugins/cli` bundling (`crates/cli` lib link + binary preset), offline/mock modes
- [x] 1.2 Artifacts for this change; `openspec validate extract-remaining-first-party-plugins --strict` passes

## 2. Priority batch (capability plugins)

- [x] 2.1 Stage `Mono-Workspace` + `Mono-WebSearch` source trees (manifest standalone, sibling Mono-SDK, EXTRACTION/history, CI/release/conformance scripts, committed locally); runtime verification deferred to coordinator (RAM pause) — see VERIFICATION.md
- [x] 2.2 `Mono-MCPBridge` staged (loopback default; `mock-mcp-server` fixture bin preserved). Standalone PDF superseded: PDF merged into Mono-Workspace (see `merge-pdf-into-workspace`); temporary `Mono-PDFReader` tree left untouched

## 3. Experimental bridges + CLI

- [x] 3.1 Stage `Mono-Voice` + `Mono-SimActuator` (committed locally; verification deferred)
- [x] 3.2 Stage `Mono-A2ABridge` + `Mono-ROS2Bridge` (`--mock-in-memory` smoke commands prepared; ros2 `rclrs` feature preserved, default off; verification deferred)
- [x] 3.3 `Mono-CLI` superseded by owner decision (body-cli retired by another worker): temporary tree left untouched, no distribution commit; bundled `plugins/cli` + `crates/cli` consumers untouched

## 4. Metadata

- [x] 4.1 Add `plugin-metadata.json` (en+id, fallback requested→en→canonical_name, no Mono prefix) + contract test to all 9 plugin repos (pilots included); JSON/TOML static validation passed; cargo contract tests deferred

## 5. Conformance + handoff

- [x] 5.1 B-MUST conformance + cargo test/clippy/smoke per repo — **deferred to coordinator** (owner RAM pause; precise commands in VERIFICATION.md) — DONE by coordinator in prior session: cargo test + strict clippy green and regular-binary B-MUST 7/7 recorded per standalone repo (incl. lockfile-verification commits); not re-run in reconciliation session (RAM)
- [x] 5.2 MonoHarness verified untouched (only OpenSpec artifacts here); existing pilots only additively extended (metadata commits); `Mono-SDK` untouched; report via `worker_done`; no remote/push/publication performed
