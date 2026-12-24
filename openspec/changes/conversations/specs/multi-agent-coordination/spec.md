## ADDED Requirements

### Requirement: Group channels and assistant pairs
The gateway SHALL persist multi-assistant channel records (`web:ch-<id>`) and read-only assistant pairs (`web:pair-<a>+<b>`, sorted ids) atomically in `channels.json`. A person's message in a channel SHALL be recorded once in every member's log and start turns only for addressed members; unaddressed members SHALL produce no gate decision or jitter.

#### Scenario: Unaddressed channel member stays silent with zero model calls
- **WHEN** a person sends a message calling only one member of a multi-member channel
- **THEN** every member records the message once, only the addressed member calls the model, and unaddressed members emit no gate decision

### Requirement: Deterministic and director-backed channel routing
The gateway SHALL resolve channel recipients in priority order (`to`, `@Name`/`@all`/start/comma, single member, reply, last asking) without a model call before invoking the stateless `ModelPurpose::Classify` director. Redirecting a message (`POST /api/messages/{id}/route`) SHALL stop and retract the wrong assistant's output from both the conversation view and future prompts.

#### Scenario: Autonomous peer exchanges terminate with one summary
- **WHEN** assistants exchange messages via structured envelopes with `needs_reply: true`
- **THEN** the harness ends the exchange on duplicate utterance, cost/answer limits, or finished progress and asks the main assistant to summarize without requiring a user continue action

### Requirement: Scoped peer contact with reuse
Assistants SHALL contact peers through `assistant.ask` and `assistant.hand_over` over the delegation queue, refusing with `peers_off` when disabled on either assistant and reusing still-valid durable answers from the pair log before waking the target.

#### Scenario: A question that was answered before
- **WHEN** an assistant asks a peer something that the pair log already answers and the answer is still valid
- **THEN** it gets that answer with its date and the peer makes no model call

#### Scenario: Contact is turned off
- **WHEN** either assistant has contact with others turned off
- **THEN** the call is refused with `peers_off`


### Requirement: Unified action registry and non-light proposals
Every settable `config_schema` key and domain management action SHALL have a risk-classified entry in `action_registry`. Non-`Light` proposals SHALL remain `open` regardless of approval mode until approved by the owner, and supplied secrets SHALL go directly to the secret store without entering logs, prompts, or messages.

#### Scenario: An assistant proposes a deletion
- **WHEN** an assistant that is always approved asks to delete another assistant
- **THEN** a card shows the consequence and nothing is deleted until the owner applies it

#### Scenario: A small change
- **WHEN** an assistant changes its own colour
- **THEN** the change applies at once and the card offers to undo it
