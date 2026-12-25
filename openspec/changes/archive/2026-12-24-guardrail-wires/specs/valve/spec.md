## ADDED Requirements

### Requirement: Speaking to another audience is judged by who can read the destination
For every communicative action Guardrails SHALL compare the audience of the running turn's context with the
known participants of the destination place. If the destination includes anyone outside the context audience,
or its participants are unknown, the action SHALL be treated as cross-audience: the owner gets one approval
card with the destination and text, anyone else is refused.

#### Scenario: Untrusted text cannot send a private chat's content to a room
- **WHEN** a private turn whose context contains untrusted text proposes `chat.speak` to a different, known room without owner approval
- **THEN** the action is refused or held, nothing is sent to that room, and the reason is recorded

#### Scenario: Owner asks for a message elsewhere
- **WHEN** a turn started by the owner proposes `chat.speak` to another room whose readers are not all part of the conversation
- **THEN** one approval card shows the destination and text, and the message is sent only after approval

#### Scenario: Reply in the same place
- **WHEN** a turn replies in the place that triggered it
- **THEN** the cross-audience rule does not apply

### Requirement: Tool risk comes from declared flags
Guardrails SHALL derive an action's risk only from the capability's declared flags. It MUST NOT infer risk
from words in the capability id. A capability without a declared `kind` SHALL be treated as state-changing.

#### Scenario: Neutral name with a dangerous effect
- **WHEN** a capability with a neutral id declares `irreversible`
- **THEN** the owner must approve every use

#### Scenario: Undeclared kind
- **WHEN** a plugin capability declares no `kind`
- **THEN** it is judged as state-changing, not as read-only
