# Spec Delta: `tui-plugin-management`

## MODIFIED Requirements

### Requirement: Guided Install and Confirmed Remove
Installing a catalog plugin SHALL consume the unified built-in plugin preset registry from `crates/gateway` (shared with `monoagens plugin` CLI), run a guided flow (command path detection, kind, enable) and show a build hint when the binary is missing, and removing a plugin SHALL ask for confirmation.

#### Scenario: Missing binary
- **WHEN** the user installs a catalog plugin whose binary is not found
- **THEN** the flow shows the expected path and a build hint instead of enabling it.

#### Scenario: Remove asks first
- **WHEN** the user removes a plugin
- **THEN** a confirmation is shown and the plugin remains if the user declines.

#### Scenario: Built-in catalog matches Gateway preset registry
- **WHEN** `/settings` -> Plugins renders the installable built-in plugin catalog
- **THEN** every built-in entry comes from the shared Gateway preset registry with no TUI-local hardcoded preset duplication, displaying `Production` presets (`telegram`, `whatsapp`, `web-search`, `workspace`, `pdf-reader`, `mcp-bridge`, `cli`) by default and revealing `Experimental` presets (`a2a-bridge`, `ros2-bridge`, `voice`) when `Show Advanced` is toggled on (or via search).
