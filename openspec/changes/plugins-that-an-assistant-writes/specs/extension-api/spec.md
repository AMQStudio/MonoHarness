## ADDED Requirements

### Requirement: A plugin starts with the keys that it names
The gateway SHALL give a plugin only those keys of `secrets.toml` `[env]` that the plugin names as a secret setting, as an argument that ends in `-env`, or as missing in its `status --json`. A key that another plugin names in its settings, its arguments or its `status --json`, or that uses another plugin's `ID__` prefix, SHALL NOT be handed over because of a `status --json`.

#### Scenario: Two plugins with a key each
- **WHEN** two plugins start and each names one key
- **THEN** each receives its own key and not the other one

### Requirement: An assistant can write a plugin
The program SHALL run a plugin that consists of one JavaScript file in a process of its own. The file SHALL reach only the hosts that it names, over https or on this computer, and SHALL have no access to files, programs or keys that it does not name.

#### Scenario: A host that is not named
- **WHEN** the file asks for an address on a host that it does not name
- **THEN** the call fails and nothing is sent

#### Scenario: The plugin is broken
- **WHEN** the file cannot be read
- **THEN** that plugin is shown as failed and the assistant goes on answering
