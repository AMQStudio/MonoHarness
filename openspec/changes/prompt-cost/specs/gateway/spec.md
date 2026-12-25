## ADDED Requirements

### Requirement: The tool list is small, described once and stable
For a model with native tools the runtime SHALL describe each capability once. Direct tools and the one-line
index of on-demand tools SHALL be sorted by id and SHALL depend only on enabled plugins, permissions and place,
never on the text of a message. The runtime SHALL NOT ask the model for envelope values it can fill in itself.

#### Scenario: Two messages in one conversation
- **WHEN** a user sends two different messages in the same place and nothing was enabled or disabled in between
- **THEN** the tool definitions and system text of both requests are byte-identical

#### Scenario: Greeting without plugins
- **WHEN** a user sends "hello" to a soul with no plugins
- **THEN** the request is within the recorded "hello" budget and one model call produces the reply

### Requirement: On-demand tools stay reachable and guarded
A capability marked `on_demand` SHALL be listed by id and short description, readable through `tool.describe`
and callable through `tool.call`. Guardrails, approvals, receipts and the UI SHALL treat such a call as a call
of the real capability. The index MUST list only capabilities the current actor may use.

#### Scenario: Administration request
- **WHEN** the owner asks to change a setting whose capability is on demand
- **THEN** the model reads its description, calls it, and the approval card names the real capability

#### Scenario: Guest
- **WHEN** a guest without administration rights starts a turn
- **THEN** no administration capability appears in the index and `tool.call` for one is refused
