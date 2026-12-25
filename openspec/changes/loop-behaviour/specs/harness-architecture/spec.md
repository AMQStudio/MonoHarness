## ADDED Requirements

### Requirement: One turn loop for every channel
Every addressed message SHALL start a turn with one identity, whichever channel it came from. A step SHALL wait for
all of its tool calls before the model is asked again.

#### Scenario: Two tools on a messaging channel
- **WHEN** a turn on a messaging channel calls two tools in one step
- **THEN** the model is asked once more after both have finished, not once per result

### Requirement: Messages during a turn reach the next step
A message from a person who may address the running turn SHALL be included in that turn's next step. The turn MUST
NOT complete while such a message has not been shown to the model.

#### Scenario: Correction while a tool runs
- **WHEN** the user sends "use the other file" while a tool of the turn is running
- **THEN** the next prompt contains the tool result followed by that message

#### Scenario: Message during the final step
- **WHEN** the user sends a message while the model writes its last reply
- **THEN** one more step runs and the message is answered

#### Scenario: Another person in a group
- **WHEN** a different person addresses the soul during the turn
- **THEN** their message starts its own turn

### Requirement: The model is told why it is stuck
When a turn makes no progress, the next prompt SHALL state which capability failed, how often and the last error, and
ask for a different approach. The note SHALL be built from recorded events and MUST NOT depend on the language of
the conversation.

#### Scenario: Third failure
- **WHEN** the same capability has failed three times in a turn
- **THEN** the next prompt contains the capability, the number of failures and the last error

### Requirement: Unresolved work gets one more step before the end
When the model ends a turn while the recorded events show an unresolved failure, an open plan item or an announcement
without a tool call, the runtime SHALL run exactly one more step that lists those items. The decision MUST use
recorded events only, never words in the reply. A turn without tools, plan or announcement SHALL NOT get this step.

#### Scenario: Success claimed after a failed write
- **WHEN** the last write to a file failed and the model ends the turn
- **THEN** one more step shows the failure, and the following reply is final

#### Scenario: Plain conversation
- **WHEN** the user greets the soul and the model answers
- **THEN** the turn ends after one model call

### Requirement: Independent reads run in parallel and conflicting writes do not
Within a step the runtime SHALL run calls of `read` and `network` capabilities in parallel, and run `write` and `exec`
calls on the same declared resource one after the other. Each result SHALL be shown to the model
with a reference to its call.

#### Scenario: Three slow reads
- **WHEN** a step calls three independent reads on a plugin that supports concurrent requests
- **THEN** the step takes about as long as the slowest read

#### Scenario: Two writes to one file
- **WHEN** a step calls two writes with the same resource
- **THEN** the second starts after the first has finished
