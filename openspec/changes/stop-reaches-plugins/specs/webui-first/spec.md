## MODIFIED Requirements

### Requirement: Persistent web turn traces, duplicate assistant dedup, and retry cancel
When a turn ends, the parts the client was shown and the turn's status SHALL be recorded in the soul's event log, with the origin and audience of the user's message. `messages_handler` SHALL show each ended turn as exactly one assistant message carrying those parts. A stopped turn SHALL be `interrupted` and carry no error. `regenerate` SHALL cancel any active turn on that place before retrying.

#### Scenario: Reload restores thinking/errors without duplicates and retry cancels stale turns
- **WHEN** a turn completes with reasoning or fails without `chat.speak` and the browser reloads, or the user triggers `regenerate`
- **THEN** the reloaded turn shows the same parts and status as the live one in a single assistant message, and retrying cancels any lingering active turn first

#### Scenario: Stopped turn after a reload
- **WHEN** the user stops a turn while its reply is being written and then reloads
- **THEN** the turn is shown as stopped with the partial text and the steps it had, without an error

#### Scenario: Reload after Regenerate
- **WHEN** the user regenerates a reply and reloads the chat
- **THEN** the history shows the question once, with the new reply only

#### Scenario: Forgetting a person
- **WHEN** a hard forget erases the person who asked
- **THEN** the recorded parts of their turns are erased with their other events
