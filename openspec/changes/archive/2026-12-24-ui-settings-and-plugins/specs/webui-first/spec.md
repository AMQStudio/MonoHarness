## ADDED Requirements

### Requirement: Settings are organised by what people change
Settings SHALL have the sections General, Models, Assistants, Permissions, Plugins and Advanced. The first five MUST NOT show capability ids, configuration keys, file names or wire format names. Every setting in the config schema SHALL be reachable from a section or from the search in Advanced.

#### Scenario: Setting without a dedicated control
- **WHEN** the config schema gains a key that no section shows
- **THEN** Advanced lists it with its description and it can be found by search, without a change to the web code

#### Scenario: Person permissions
- **WHEN** the owner opens a person in Permissions
- **THEN** abilities are listed by the label their owner declared, grouped by plugin, and exact ids appear only in Advanced

### Requirement: Account state is observed, not assumed
An account row SHALL show its state from the most recent real call or test and SHALL offer the action that fixes a problem.

#### Scenario: Key stopped working
- **WHEN** the last call to a provider was rejected because of its key
- **THEN** the row says the key is no longer accepted and offers Update key, and a successful test clears the message

### Requirement: Switches show the truth
A switch SHALL show the value in force. When a change fails or an outside permission blocks it, the switch MUST return to the value in force and the row MUST say why.

#### Scenario: Browser blocks notifications
- **WHEN** the browser has refused notification permission
- **THEN** the notification switches are off and unavailable, and the row says where to allow them

### Requirement: Plugins have one home
All plugin tasks SHALL be on the Plugins page: find, install, set up, pair, turn off, update and remove. Plugin `settings_sections` SHALL render on that plugin's page.

#### Scenario: Plugin needs setup
- **WHEN** an installed plugin cannot start because a required value is missing
- **THEN** its row says what is missing in the plugin's own field label and the action opens that field

## MODIFIED Requirements

### Requirement: Managed provider distinction and AI Model tab/selector cleanup
In managed mode the Models section SHALL show the available models and thinking levels without accounts, keys or provider controls. In local mode it SHALL list connected accounts, each opening its models with a switch per model. Model lists SHALL show each model once.

#### Scenario: Managed providers stay locked and ModelTab/ModelSelect avoid duplicates
- **WHEN** a person opens Models in managed mode or the model popover in either mode
- **THEN** managed mode offers no key or account control, and each model appears once

### Requirement: App Mono naming, TimezonePicker, and grouped model selection
User-facing text SHALL call the product "Mono". `TimezonePicker` SHALL use the browser time zone on first load and show the current local time. Models SHALL be grouped by account when more than one account is connected.

#### Scenario: Timezone auto-detects and models group under provider folders
- **WHEN** the owner opens General on first use, or the model popover with two accounts connected
- **THEN** the time zone shows the detected zone with its current time, and models are grouped by account

### Requirement: Consumer-grade deploymentMode ("local" | "managed") across Kit
`MonoKitComposition` and `useStore` SHALL accept `deploymentMode?: "local" | "managed"` (defaulting to `"local"`). In `"managed"` mode, Settings SHALL omit Advanced, provider accounts, Git installs and process controls. All other screens and wording SHALL be the same in both modes.

#### Scenario: Managed mode presents consumer Connectors UX and friendly errors
- **WHEN** `deploymentMode="managed"` is active and the user opens Settings or views a failed turn
- **THEN** no key, account, process or raw configuration control is offered, and failure actions never lead to one
