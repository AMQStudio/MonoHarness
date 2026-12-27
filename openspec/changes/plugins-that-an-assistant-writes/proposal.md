# Change: Plugins that an assistant writes

## Why

A person who wants something that no tool can do, such as a connection to a shop, has to find a plugin
or a programmer. An assistant can write the plugin, but until now it had no place to put it, and the key
of the service had nowhere to go but the chat.

## What changes

- `system.plugin_write`: a draft of one JavaScript file, checked at once, that runs nowhere.
- `plugin.publish` and `plugin.restore` in `harness.change`: a card with what the plugin may do and a
  field for its key; every published version is kept.
- `crates/script`: runs such a file as a plugin in a process of its own, with the hosts and keys it names.
- Every plugin, whoever wrote it, starts only with the keys that it names.
- The skills of built-in plugins are listed to the assistant.

## Impact

- Specs: `extension-api`, `agent-config-concierge`.
- A plugin that reads a key without naming it has to name it. The official plugins name theirs.
- New dependency: `rquickjs` (MIT), about 1.2 MB in the program.

## Not in this change

Panels, rules that stop other actions, and plugins that watch or listen by themselves.
