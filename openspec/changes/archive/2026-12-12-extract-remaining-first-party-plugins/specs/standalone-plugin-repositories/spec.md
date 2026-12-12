# standalone-plugin-repositories

## Purpose

Extends the pilot contract to the remaining first-party plugins: `Mono-Workspace`, `Mono-WebSearch`, `Mono-PDFReader`, `Mono-MCPBridge`, `Mono-Voice`, `Mono-A2ABridge`, `Mono-ROS2Bridge`, `Mono-SimActuator`, and `Mono-CLI`, each preserving its Gateway plugin id, binary name, config/state contracts, and Waist-2 v1 wire compatibility against sibling `Mono-SDK`.

## ADDED Requirements

### Requirement: Remaining First-Party Plugins Stage Independently

Each of the nine repositories SHALL build its identical binary name (`plugin-workspace`, `plugin-web-search`, `plugin-pdf-reader`, `body-mcp-bridge`, `body-voice`, `plugin-a2a-bridge`, `plugin-ros2-bridge`, `body-sim-actuator`, `body-cli`) with independent Cargo metadata/lockfile and tests moved verbatim, consuming `Mono-SDK` via portable sibling-relative paths while the SDK remains unpublished.

#### Scenario: Staged capability plugin answers discovery offline
- **WHEN** staged `plugin-workspace` (or web-search/pdf-reader/mcp-bridge/voice/sim-actuator) starts with no live provider, session, or hardware
- **THEN** stdout carries only NDJSON and `body/discover` returns the same capability ids as the MonoHarness build

#### Scenario: Bridges use explicit mock modes only
- **WHEN** staged `plugin-a2a-bridge` or `plugin-ros2-bridge` is started for offline verification
- **THEN** it runs with `--mock-in-memory` (announced on stderr) and never contacts a live A2A peer or ROS 2 DDS runtime

### Requirement: Bundled Runtime Entry Points Survive CLI Staging

Staging `Mono-CLI` SHALL NOT remove or alter MonoHarness `plugins/cli` or its consumers: `crates/cli` keeps linking the `body_cli` library in-process and the Gateway `cli` preset keeps discovering `body-cli` by file name; the staged repository is an external standalone-binary copy only.

#### Scenario: Runtime still builds its bundled body-cli
- **WHEN** MonoHarness is built after `Mono-CLI` staging
- **THEN** `crates/cli` compiles against the bundled `plugins/cli` library exactly as before, with no manifest or source change

### Requirement: Cutover Remains Gated and Reversible for This Batch

This batch SHALL NOT remove any plugin source from MonoHarness, change the production install path, create remotes, publish, or release; deletion of any staged repository SHALL leave MonoHarness builds unchanged.

#### Scenario: Staging deletion is a no-op for MonoHarness
- **WHEN** any staged batch-2 repository is deleted before an owner-approved cutover
- **THEN** all eleven Gateway presets resolve their binaries from MonoHarness exactly as before
