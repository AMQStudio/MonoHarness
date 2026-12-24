## ADDED Requirements

### Requirement: Approval requests show the real action
Every approval request shown in the WebUI SHALL state the action kind in host-written text and SHALL display the exact subject of the held action, taken from the canonical payload that will run. Text written by the model MUST be marked as the model's words and MUST NOT replace the subject. A request whose payload cannot be displayed MUST NOT offer Allow.

#### Scenario: Model describes a command vaguely
- **WHEN** the model asks "May I clean up?" for a held command `rm -rf build`
- **THEN** the request is titled as a command request, shows `rm -rf build` in full, and shows the model's sentence as a quote

#### Scenario: Request without a declared subject
- **WHEN** a held capability declares no subject argument
- **THEN** the request shows all arguments of the action

### Requirement: Held actions stay on the record
Each held action SHALL appear in its turn as a step with its final result: ran, did not work, not allowed, or expired.

#### Scenario: Approved command that fails
- **WHEN** the owner allows a command and it exits with code 2
- **THEN** the turn lists that command as a step that didn't work, live and after a reload

#### Scenario: Denied action
- **WHEN** the owner chooses Don't allow
- **THEN** the turn lists the action as not allowed, and nothing was executed
