## ADDED Requirements

### Requirement: First run connects a tested model
After the owner account exists and no model is usable, the WebUI SHALL show one screen to connect a model and SHALL open an empty chat as soon as a connection succeeds. The connection MUST be tested with a real completion before anything is saved.

#### Scenario: Valid key on a fresh install
- **WHEN** the owner picks a provider preset, enters a valid key and presses Connect
- **THEN** the server tests the key, saves it, enables and selects one model, and the owner lands in an empty chat whose first message gets a reply

#### Scenario: Rejected key saves nothing
- **WHEN** the provider rejects the key during the test
- **THEN** the screen stays open, the message beside the key field names the provider and the next step, and neither the key nor the provider is saved

#### Scenario: Another account lost its key
- **WHEN** an enabled account in use has no key any more and the owner connects a different one
- **THEN** the connection succeeds, the account without a key is turned off, and connecting it again turns it on

#### Scenario: Setup is skipped
- **WHEN** the owner presses Skip for now
- **THEN** the empty chat shows a card that opens the same connect screen, and sending is not offered until a model is usable

### Requirement: First run detects existing access
`GET /api/setup/detect` SHALL list provider presets whose key is present in the server environment and presets marked local that answer on their loopback address. It MUST NOT return key material and MUST NOT contact any host other than loopback.

#### Scenario: Key already in the environment
- **WHEN** the key variable of a preset is set and no model is usable
- **THEN** the connect screen offers that provider first and one click connects it without typing a key

#### Scenario: Nothing is found
- **WHEN** no key is set and no local model answers within 500 ms
- **THEN** the screen shows the provider buttons and key field directly

### Requirement: Readiness means a usable model
`provider_configured` and the health check SHALL be positive only when the selected model alias resolves to an enabled provider with a key, or to one that needs none.

#### Scenario: Provider saved without a selected model
- **WHEN** a provider exists in the registry but no alias is selected
- **THEN** `provider_configured` is false, the health check reports what is missing, and adding the provider still answers with success

### Requirement: The account page explains a missing boot link first
When the browser has no valid boot token and no owner exists, the account page SHALL say to open the link printed in the terminal, in place of the form.

#### Scenario: Plain address opened first
- **WHEN** a person opens the server address without the boot link on a fresh install
- **THEN** the page shows how to find the link and no form that cannot succeed
