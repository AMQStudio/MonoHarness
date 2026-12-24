# Design

## Display items

    { "type": "diff", "path": "src/dates.ts", "change": "modified", "patch": "<unified diff>" }
    { "type": "terminal", "command": "npm test", "exit_code": 1, "output": "…", "truncated": false }
    { "type": "file", "name": "report.pdf", "mime": "application/pdf", "handle": "<blob handle>" }

- A closed set in `crates/protocol`, validated at the gateway. Unknown types are dropped and the raw result shown.
- Content is untrusted plugin data. It renders as text; `file` uses the existing sandboxed preview and the plugin's own blob route.
- Items over 256 KiB go to the blob store and load on demand.
- Two official producers exist for `diff` and `terminal` today (file edits and commands), so the type is not speculative.

## Working folder

**Today.** The folder is a plugin setting, `root`, for the whole installation. Below it the plugin makes one sandbox folder per person, taken from the audience of the call. It is not set per assistant or per chat, the user never sees it, and Mono cannot work in an existing project without that extra sub-folder.

**Smallest generic addition: a conversation context.** `composer_actions` can open a plugin view, but `mono:insert_ref` only puts text in the message, so it cannot carry a folder that stays. One new bridge message fills the gap:

    { "type": "mono:set_context", "context": { "id": "folder", "label": "~/projects/shop", "value": { … } } }
    { "type": "mono:set_context", "context": null }

- The host keeps at most one context per plugin and conversation. It survives a reload and is copied to a fork.
- The host shows `label` as a chip with the plugin's icon and name. The user can remove it.
- `value` is opaque (4 KiB at most). The host returns it only to that plugin: in `mono:context`, and as `context` beside the payload of every call from that conversation. A `context` written by the model in the payload has no effect.
- Only a click in the plugin's own view can set it, never a tool result or a message. The host records who set it.
- An approval shows "In <label>". The context is part of the approved action's hash, so changing the folder invalidates a waiting approval.

**The folder picker belongs to the plugin**: recent folders first, then browsing by one declared read capability. Recent folders live in the plugin's own storage. The plugin resolves the real path, refuses folders it may not use, and uses the chosen folder directly, without a sub-folder per person. Only the owner may choose a folder outside the configured root; other people stay in their sandbox.

**Hosted mode.** The server has one workspace per tenant, and no path of the user's computer exists there. The plugin keeps its configured root as the limit, so the picker lists folders inside the tenant workspace and labels them relative to it ("shop", never a server path). No special case in the shell.

**No folder chosen** means the person's own sandbox. The chip is absent and approvals say "In Mono's own folder", a text the plugin supplies as its default label.

## Undo

Not offered. Undoing a change needs a checkpoint owned by the plugin that wrote it. The card offers Review only, so it promises nothing it cannot do.

## Reaching the user

| Event | In the app | Outside the app |
|---|---|---|
| Needs an answer | Waiting for you | notification, if allowed |
| Long work finished | dot on the row | notification, if the page is hidden |
| Scheduled message | dot on the row | notification, off by default |

Quiet hours apply to every notification.
