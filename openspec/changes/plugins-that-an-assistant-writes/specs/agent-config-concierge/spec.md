## ADDED Requirements

### Requirement: A written plugin works only after the owner's card
`system.plugin_write` SHALL keep a draft that runs nowhere, and SHALL accept it only in a turn that a message of the owner started. `plugin.publish` SHALL show what the draft may do, in words that the program derives from the file, and SHALL put to work only the draft that the card showed. A key SHALL be asked for on the card and never reach the model.

#### Scenario: The draft changes after the card was shown
- **WHEN** the owner applies a card and the draft is no longer the one that it showed
- **THEN** nothing is put to work and a new card is needed

#### Scenario: A schedule asks for a plugin
- **WHEN** a turn that a schedule started calls `system.plugin_write`
- **THEN** the call is refused

### Requirement: Published versions can be restored
The gateway SHALL keep every published version and SHALL go back to an older one with `plugin.restore`. It SHALL refuse to rewrite a plugin that no assistant wrote.

#### Scenario: Going back
- **WHEN** the owner asks for the version before the present one
- **THEN** that version works again, and the change can be undone
