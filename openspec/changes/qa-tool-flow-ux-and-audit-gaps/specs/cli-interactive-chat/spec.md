# Spec Delta

## ADDED Requirements

### Requirement: `monoagens chat` Supports Optional Capability Plugin Loading
`monoagens chat` SHALL support a `--with-plugins` flag that connects configured `kind = "capability"` plugins from `monoagens.toml` alongside `body-cli` without starting external messaging adapters (`kind = "adapter"`).

#### Scenario: Batch CLI chat invokes `workspace.write` with `--with-plugins`
- **WHEN** the owner runs `monoagens chat --with-plugins --message "..."` with `[plugins.workspace]` configured
- **THEN** `plugin-workspace` connects, its capabilities are disclosed to the model subject to RBAC, and `body-whatsapp`/`body-telegram` are not started
