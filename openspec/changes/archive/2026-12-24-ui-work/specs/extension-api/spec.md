## ADDED Requirements

### Requirement: Tool results can declare how they are shown
A tool result MAY carry `display` items of type `diff`, `terminal` or `file`. The shell SHALL render items by type alone, for every plugin equally, and MUST treat their content as untrusted text. A result with no valid item SHALL show its raw content.

#### Scenario: Third-party plugin edits a file
- **WHEN** a third-party plugin returns a valid `diff` item
- **THEN** the turn shows the changed-files card and the Changes tab without any change in the web shell

#### Scenario: Markup inside output
- **WHEN** a `terminal` item contains HTML or terminal escape codes
- **THEN** the page shows them as harmless text or removes the codes, and nothing executes

#### Scenario: Unknown type
- **WHEN** an item has a type outside the closed set
- **THEN** the item is dropped with a log entry and the raw result stays available

### Requirement: A plugin can attach one context to a conversation
A plugin view MAY send `mono:set_context` with a label and an opaque value of at most 4 KiB after a user action in that view. The host SHALL keep at most one context per plugin and conversation, SHALL return the value only to that plugin, and MUST NOT accept a context from a tool result, a message or the model.

#### Scenario: Context reaches the plugin
- **WHEN** a conversation has a context from a plugin and the assistant calls one of that plugin's capabilities
- **THEN** the call carries the value beside its payload, and calls to other plugins do not

#### Scenario: Model invents a context
- **WHEN** the model writes a `context` field in a call payload
- **THEN** the plugin receives the stored context, or none, and the invented one has no effect

#### Scenario: Context changes while an approval waits
- **WHEN** the user changes or removes the context before answering an approval of that plugin
- **THEN** the approval is no longer valid and nothing runs
