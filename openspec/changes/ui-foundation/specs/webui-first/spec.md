## ADDED Requirements

### Requirement: The chat list shows what needs attention first
The sidebar SHALL list conversations grouped as waiting for the user, pinned, and by time. A row SHALL show at most one state in the order waiting, working, new reply, and each state MUST have a text equivalent.

#### Scenario: A background conversation needs an answer
- **WHEN** a conversation that is not open holds an approval or a question
- **THEN** it moves to "Waiting for you" at the top, and the group disappears when nothing waits

#### Scenario: One assistant
- **WHEN** only the main assistant exists
- **THEN** the sidebar shows no assistant tree, badge or filter

### Requirement: The shell hides controls that lead nowhere
A control SHALL be rendered only when it can do something in the current state.

#### Scenario: No panel available
- **WHEN** no plugin contributes a panel and the conversation has nothing to preview
- **THEN** the side-panel button is absent

### Requirement: The address reflects the view
The conversation, the settings section and the open panel tab SHALL be part of the URL.

#### Scenario: Reload with a panel open
- **WHEN** the user reloads while a conversation and a panel tab are open
- **THEN** the same conversation and tab open again

## MODIFIED Requirements

### Requirement: VS Code-style plugin UI contribution points
Plugins SHALL declare optional UI surfaces in the manifest `[contributes.ui]` table with unique ids and relative, non-traversing `entry` paths, validated in `monoharness-gateway`. Contributions SHALL list across enabled plugins, and assets SHALL stay confined to the plugin `ui/` root (`nosniff` + CSP). `invoke` SHALL refuse undeclared capabilities, apply RBAC, and surface pending Valve approvals.

#### Scenario: Contributions listed and assets confined
- **WHEN** an enabled plugin declares a sidebar view and the UI fetches its entry and a `../` traversal attempt
- **THEN** the contribution is listed, the entry serves with hardened headers, and traversal is rejected without leaking files outside `ui/`

#### Scenario: Invoke never bypasses the Valve
- **WHEN** the UI invokes an undeclared capability, and when the capability is already held at the Valve door
- **THEN** the first is refused as unknown and the second returns `approval_required` with the pending approval id, executing nothing

### Requirement: Strict web:<soul_id> session scoping and draft-first bot switching
`sessions_list_handler`, `events_stream_handler` (`turns.is_running`), and `placeBelongsToSoul` SHALL enforce strict `web:<soul_id>` place ownership across `:` and `-` separators without leaking another assistant's sessions. The sidebar SHALL list conversations of all assistants together and SHALL filter by one assistant on request; choosing an assistant for a new chat SHALL start a clean draft with that assistant.

#### Scenario: Switching bots opens a clean draft and isolates sessions/files per soul
- **WHEN** the owner starts a new chat with another assistant
- **THEN** a clean draft opens for that assistant, plugin panels receive the new context, and no state of the previous assistant remains

### Requirement: Mobile sidebar zero-overlap drawer behavior
Below 768 px the chat list SHALL be a full-width layer that is closed by default, removed from the focus order while closed, and closed again when a conversation is chosen.

#### Scenario: Mobile viewport ignores desktop collapse rail
- **WHEN** the page opens at 390 px while the desktop list was hidden or shown
- **THEN** the chat fills the screen and the closed list takes no space and no focus

## REMOVED Requirements

### Requirement: Sidebar Footer Hint Presentation
**Reason**: The sidebar footer holds only the account row; shortcuts show as plain text beside their action.
**Migration**: None.
