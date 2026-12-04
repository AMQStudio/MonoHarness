# Spec Delta

## MODIFIED Requirements

### Requirement: Core Remains Capability-Agnostic (Architecture Invariant #3)
`crates/core` SHALL NOT branch on hardcoded capability ID strings such as `"chat.speak"` or `"approval.prompt"`. Pinning a communicative capability in static core slots and hiding gateway-internal primitives from model disclosure SHALL be driven by generic metadata flags declared on `CapabilityDescriptor` (owner-gated protocol addition).

#### Scenario: Core pins communicative capabilities via generic flag
- **WHEN** a plugin registers a capability with its communicative/static-core flag set under any capability ID (not necessarily `"chat.speak"`)
- **THEN** Core treats it identically without matching literal `"chat.speak"`

### Requirement: Gateway Remains Platform-Agnostic (Architecture Invariant #7)
`crates/gateway` SHALL NOT hardcode platform place prefixes (`"wa"`, `"tg"`) or platform display-name tables (`"WhatsApp"`, `"Telegram"`, `"Discord"`, `"Slack"`). Place-to-plugin attribution SHALL be resolved from `BodyRouter`'s registered place ownership, and plugin display labels SHALL come from plugin metadata with generic humanization fallback.

#### Scenario: Unknown adapter prefix resolves through `BodyRouter`
- **WHEN** an approval is held for a place owned by a custom adapter `body-matrix` (prefix `mx:`)
- **THEN** Gateway attributes the place to `body-matrix` via `BodyRouter` without requiring a hardcoded `"mx"` branch in `crates/gateway`
