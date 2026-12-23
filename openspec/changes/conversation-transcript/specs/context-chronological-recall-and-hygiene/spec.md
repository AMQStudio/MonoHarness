## ADDED Requirements

### Requirement: A place has one append-only transcript
The prompt SHALL consist of stable instructions and tools, then the visible transcript of the place in time order, then
one last block with values that change every step. Between two steps the transcript SHALL only grow at its end, except
after compaction, hard forget, or a change of who may see the place.

#### Scenario: Next message in a chat
- **WHEN** a user sends another message in the same chat
- **THEN** the new request begins with exactly the bytes of the previous request up to its last block

#### Scenario: Someone joins the place
- **WHEN** a person joins who may not see earlier items
- **THEN** those items are absent from the next prompt

### Requirement: Compaction happens only near the real window and keeps the user's words
The runtime SHALL compact a transcript only when the prompt is near the model's own context window or the provider
rejects it as too long. It SHALL replace older turns by one recorded summary with event references, and keep the
current turn and the most recent user messages word for word. The event log MUST stay complete.

#### Scenario: Long conversation
- **WHEN** a conversation comes near the model's window
- **THEN** older turns are replaced by one summary, recent user messages are unchanged, and the turn continues

#### Scenario: Provider rejects the length
- **WHEN** the provider reports that the context is too long
- **THEN** the runtime compacts and repeats the same step without showing an error to the user

#### Scenario: Forgetting a summarised message
- **WHEN** the owner hard-forgets a message that a summary was built from
- **THEN** the summary is removed as well
