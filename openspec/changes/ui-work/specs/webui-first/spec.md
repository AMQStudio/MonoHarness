## ADDED Requirements

### Requirement: File changes can be reviewed
A turn that changed files SHALL end with a card listing each file with added and removed lines. Opening a file SHALL show its diff in the side panel, with change markers that do not rely on colour.

#### Scenario: Two files changed
- **WHEN** a turn modifies one file and creates another
- **THEN** the card shows both with their counts, marks the new one as new, and shows the same after a reload

### Requirement: Background work stays with its conversation
Work that continues after a reply SHALL show as working in the chat list and in the conversation's status line, and SHALL remain stoppable after the user leaves and returns.

#### Scenario: Job finishes while another chat is open
- **WHEN** a background command ends while the user views another conversation
- **THEN** the original conversation receives the result and shows a new-reply state in the list

### Requirement: Proactive messages say why they arrived
A message that Mono starts on its own SHALL appear in the conversation that requested it, with a line naming its schedule or trigger and an action to change it.

#### Scenario: Weekday summary
- **WHEN** a weekday 09:00 schedule fires
- **THEN** the message appears in its conversation with its schedule and a Change action, and the list marks a new reply

### Requirement: Scheduled work has one page
The Scheduled page SHALL list each schedule with its next time, conversation and state, and SHALL allow pausing, changing and removing it. Its entry SHALL appear in the sidebar once a schedule exists.

#### Scenario: Pause a schedule
- **WHEN** the user pauses a schedule
- **THEN** it stays listed as paused and does not fire until resumed

### Requirement: Notifications are offered when useful
The WebUI SHALL offer browser notifications once, inside the conversation, the first time work moves to the background, and MUST NOT request permission before the user accepts the offer.

#### Scenario: Offer declined
- **WHEN** the user dismisses the offer
- **THEN** it is not shown again and the setting stays available in General

### Requirement: The user can see and choose where Mono works
The composer SHALL show each plugin context of the conversation as a chip that names it and can be removed. An approval for an action of that plugin SHALL state the context in the form "In <label>".

#### Scenario: Work in a project folder
- **WHEN** the user picks "Work in a folder" in the add menu and chooses `~/projects/shop`
- **THEN** the composer shows the folder as a chip, later approvals say "In ~/projects/shop", and both remain after a reload

#### Scenario: Hosted mode
- **WHEN** the same entry opens on a hosted server
- **THEN** it lists folders inside the tenant workspace and shows no server path

## REMOVED Requirements

### Requirement: Unified Workspace pane for multi-file Artifacts and File Manager
**Reason**: Files and artifacts belong to the plugin that contributes those panels; the shell provides only the side panel and typed results.
**Migration**: Use the `chat_panels` contributed by the installed plugin.
