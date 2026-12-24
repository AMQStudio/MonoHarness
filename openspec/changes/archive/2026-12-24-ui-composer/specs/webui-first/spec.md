## ADDED Requirements

### Requirement: Composer controls say what they do
Every composer control SHALL be understandable from its visible text or a universally known icon with an accessible name. The permission control SHALL state the behaviour in words at every screen width, and its wording MUST match what the kernel enforces.

#### Scenario: Phone width in Indonesian
- **WHEN** the composer renders at 390 px in Indonesian
- **THEN** the permission control still shows words on one line and no control is cut off

### Requirement: Thinking levels come from the model
The model popover SHALL offer only the thinking levels the selected model declares and SHALL omit the thinking control when it declares none.

#### Scenario: Model without levels
- **WHEN** the selected model declares no thinking levels
- **THEN** the popover shows no thinking control and the request carries no thinking level

#### Scenario: Popover near the screen edge
- **WHEN** the popover opens near the bottom of the window
- **THEN** every option is visible or reachable by scrolling inside it, and the text being written stays visible

### Requirement: Messages can be queued while Mono works
While a turn is active, the composer SHALL stay usable. Sending SHALL queue the message for when the turn ends, show it above the box, and allow removing it or sending it at once.

#### Scenario: Queue then finish
- **WHEN** the user sends a message during an active turn and the turn completes
- **THEN** the queued message is sent as the next message in the same conversation

#### Scenario: Send now
- **WHEN** the user presses Send now on a queued message
- **THEN** the active turn stops as a normal ending and the queued message is sent next

#### Scenario: Turn fails while a message waits
- **WHEN** the active turn fails
- **THEN** the queued message stays above the box and is not sent until the user decides

### Requirement: Unsent text is kept per conversation
Text that has not been sent SHALL stay with its conversation when the user switches chats and after a reload, and SHALL be cleared once it is sent.

#### Scenario: Switch chats and reload
- **WHEN** the user writes in one conversation, opens another, reloads and returns
- **THEN** the first conversation shows the unsent text and the other one does not

### Requirement: The message field is one step away
The page SHALL offer a skip link to the message field as its first focus stop, and opening a chat with a keyboard or mouse SHALL place focus in the field.

#### Scenario: Keyboard user opens the app
- **WHEN** the page loads on a desktop browser
- **THEN** typing goes into the message field without any Tab press
