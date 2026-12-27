# Extension API Contract

MonoHarness is a lean kernel. Privacy, security, event replay, Guardrails, and the plugin host
stay in the kernel; every other feature runs out of process over Waist-2 as a plugin with equal
rights. Kernel, gateway, and web shell code never name a plugin id, a plugin's capability names,
or a plugin's error codes.

## Manifest (`[contributes]`)

Plugins declare contributions in `mono.plugin.toml` (or `[package.metadata.mono.contributes]` in
`Cargo.toml`):

```toml
kind = "adapter"     # "adapter" connects a messaging app or a body, "capability" (default) adds tools
activation_events = ["on_startup", "on_place:demo:", "on_capability:demo.read", "on_ui:chat_panels"]

[[contributes.ui.sidebar_views]]
id = "explorer"
title = "Explorer"
titles.id = "Penjelajah"   # optional, by language
entry = "ui/explorer.html"

[[contributes.ui.chat_panels]]
id = "artifacts"
title = "Artifacts"
entry = "ui/artifacts.html"

[[contributes.ui.message_parts]]
id = "card"
title = "Card"
entry = "ui/card.html"

[[contributes.ui.composer_actions]]
id = "attach"
title = "Attach"

[[contributes.ui.commands]]
id = "demo.open"
title = "Open"

[contributes.capabilities."demo.read"]
kind = "read"        # "read" | "write" | "exec" | "network"; left out = changes state
resource = "/path"   # JSON pointer to what a call works on in its payload; left out = the whole plugin
spill = false
label = "Read"
subject = "path"     # the argument that says what the action is about
activity.en = { running = "Reading {subject}", done = "Read {subject}" }
activity.id = { running = "Membaca {subject}", done = "Membaca {subject}" }

[contributes.channel]
place_prefixes = ["demo:"]
text_path = "text"

[contributes.events]
observe = ["session.deleted", "soul.deleted", "turn.completed"]

[[contributes.events.hooks]]
event = "guardrails.before_action"
capability_id = "demo.check"
timeout_ms = 250     # clamped to 1..=5000
on_failure = "allow" # "allow" (default) | "deny": what happens without an answer in time
```

`subject` and `activity` are the words people see. While an action runs, the chat shows the `running`
sentence, afterwards the `done` sentence, in the language of the page. `{subject}` is replaced with
the value of the argument that `subject` names. The same value is shown whole when the owner is asked
to approve the action, so name the argument that matters most: the command, the path, the recipient.
Without `activity` the chat uses a general sentence for the `kind`, and without a `kind` the `label`.

A manifest without `[contributes]` remains valid and runs with no UI contributions.

| UI surface | Where it appears |
|---|---|
| `sidebar_views` | Entry in the sidebar (four, the rest under "More"); opens as a tab of the side panel |
| `chat_panels` | Tab of the side panel next to the chat (set `under = "files"` to place the panel inside the File tab instead of as its own tab) |
| `message_parts` | Card inside an answer |
| `composer_actions` | Item in the add menu of the composer |
| `status_bar` | Short text in the chat header |
| `settings_sections` | Section in Settings |
| `commands` | Search (Ctrl or Cmd K) and `/` in the composer |

Any other surface name makes the manifest invalid, and the error names it.

`icon` names the symbol of a page: `calendar`, `chart`, `code`, `database`, `file`, `file-code`, `folder`,
`globe`, `image`, `layers`, `link`, `list`, `mail`, `map`, `message`, `paperclip`, `search`, `table`,
`terminal` or `users`. Without one, the logo of the plugin is shown.

## UI Bridge (`postMessage`)

Plugin UI panels run inside a sandboxed iframe (`sandbox="allow-scripts"`, without
`allow-same-origin`). The host verifies both `event.source` and `event.origin === "null"` on every
incoming message.

Host to plugin:
- `mono:theme`: `{ type, mode, tokens }` (`tokens` are hex colours: `canvas`, `sidebar`, `surface`, `surface2`, `hover`, `fg`, `fg2`, `mutedfg`, `border`, `borderstrong`, `control`, `accent`, `accentfg`, `ok`, `warn`, `err`, `diffadd`, `diffremove`)
- `mono:context`: `{ type, soul_id, session_place, locale, theme, context, part? }` (`context` is what this plugin attached to the conversation, or `null`; `part` carries `data` for `message_parts` renderers)
- `mono:event`: `{ type, event, payload }`
- `mono:invoke_result`: `{ type, reqId, ok, result?, error? }`

Plugin to host:
- `mono:invoke`: `{ type, reqId, capability, payload }`
- `mono:open_panel`: `{ type, panelId }`
- `mono:set_context`: `{ type, context: { id, label, value? } | null }`: attaches something to the
  conversation, or removes it. See "Context of a conversation".
- `mono:insert_ref`: `{ type, ref: { label?, kind?, value?, id?, title?, text? } }`
- `mono:preview`: `{ type, preview: { name?, mime?, handle?, text? } }`: the host renders the plugin's own blob `/api/plugins/{id}/blob/{handle}` (or the inline `text`) in `UniversalFilePreview`. A plugin cannot pass a URL.
- `mono:resize`: `{ type, height }`: how high the content of a view inside a message, a menu or a settings page is, in
  pixels (44 to 560). Send it when the content changes; without it the view gets a fixed height. A panel fills its place.
- `mono:download`: `{ type, handle, name? }`: the host saves `/api/plugins/{id}/blob/{handle}` from its own authenticated origin (a sandboxed frame has no session, so it must not fetch blobs itself).

Because the plugin iframe is sandboxed without `allow-same-origin` and uses
`referrerPolicy="no-referrer"`, the plugin cannot derive the host origin from `document.referrer`
or `ancestorOrigins`. The plugin pins the origin of the first message where
`event.source === window.parent` and `type` is `mono:theme` or `mono:context`, then enforces
`event.source === window.parent && event.origin === pinnedOrigin` for all subsequent messages.

## Generic HTTP Routes

- `GET /api/plugins/contributions`: aggregated UI contributions across all enabled plugins.
- `GET /api/plugins/{id}/ui/{entry}`: serves static assets confined to the plugin's `ui/` root
  under strict CSP (`default-src 'self'`; external `.js`/`.css` files only, no inline script/style).
- `POST /api/plugins/{id}/ui/invoke`: invokes a declared capability through Guardrails and RBAC.
  Returns `503` (`plugin_unavailable`) when the plugin is installed but not running, and `404`
  (`plugin_not_found`) only when the plugin is not installed.
- `GET /api/plugins/{id}/context` and `PUT /api/plugins/{id}/context`: read or update the context a
  plugin attached to a conversation; `GET /api/sessions/{place}/contexts` lists contexts for a chat.
- `GET /api/tasks/{id}/changes`, `POST /api/tasks/{id}/restore`, and `POST /api/tasks/{id}/reapply`:
  routed generically through a plugin's `[contributes.changes]` (`preflight`, `list`, `restore`,
  `reapply`) for reversible per-task file changes.
- `GET /api/plugins/{id}/blob/{handle}`: accepts a single percent-encoded path segment (may
  contain `/` after decoding), rejects empty, `> 512` bytes, control chars/NUL, `\`, or any `..`
  segment (`400 invalid_blob_handle`), calls the plugin's Waist-2 `blob/get` with
  `BlobGetParams { blob_ref }`, and streams the bytes with `Content-Type`, `Accept-Ranges: bytes`,
  and HTTP `Range` (`206 Partial Content`, `416 Range Not Satisfiable`). Returns `404`
  (`blob_not_found`) for unknown handles, `503` (`plugin_unavailable`) when not running, and
  `404` (`plugin_not_found`) when not installed.

## Message Parts (`ui_parts`)

A plugin's terminal receipt detail JSON may include:

```json
{ "ui_parts": [{ "kind": "<part id>", "data": { ... } }] }
```

MonoHarness copies each entry into the turn as a `plugin_part` with `part_type` set to
`plugin:<plugin_id>/<kind>`. The WebUI renders it with the plugin's matching
`[[contributes.ui.message_parts]]` entry (passing `data` as `part` in `mono:context`), or shows a
host fallback card with `data.title`/`data.name`, `data.mime`, and an Open/Download link when
`data.blob_handle` is present.

## Typed results (`display`)

A capability can return `display` beside its result: a list of items the host draws in the turn.

```json
{ "ok": true, "display": [
  { "type": "diff", "path": "src/a.ts", "change": "modified", "patch": "@@ -1 +1 @@\n-one\n+two\n" },
  { "type": "terminal", "command": "npm test", "exit_code": 1, "output": "…" },
  { "type": "file", "name": "report.pdf", "mime": "application/pdf", "handle": "…" }
] }
```

- `diff`: `change` is `created`, `modified` or `deleted`; `patch` is a unified diff without file
  headers. The turn ends with a card of all changed files.
- `terminal`: `exit_code` is left out while unknown. Colour codes are removed when it is drawn.
- `file`: `handle` is a blob of the plugin.
- `truncated: true` on a diff or terminal says that the plugin left something out.
- One result holds at most 64 items and 2 MiB of text. The host drops items that break the shape and
  writes a warning to the log. Text of more than 256 KiB is stored and loaded when the person asks.
- The text is data: it is never drawn as markup. `display` is removed from what the model reads, so
  the result itself must still say what happened.

## Context of a conversation

A plugin can keep one thing with a conversation, for example the folder it works in.

- Its view sends `mono:set_context`. The host accepts it only shortly after the person clicked or
  pressed a key; the model cannot set it. `id` and `label` name it, `value` is any JSON of at most
  4 KiB for the plugin itself.
- The composer shows `label` as a chip that can be removed, and an approval says "In `label`". Without
  a context the approval uses `[contributes.context].default_label`, if the manifest has one.
- Every call from that conversation carries it in `_meta.context` as `{ id, value, set_by }`. `set_by`
  is the person who chose it. **Check it against the audience before you rely on it**: other people can
  be in the conversation.
- It is part of what a person approves. When it changes, waiting approvals of the plugin end.
- Calls that a view makes with `mono:invoke` have `_meta.from = "view"`, so a capability can refuse to
  work for the model.
- It stays through a reload, is copied when the conversation is forked, and goes with the conversation.

A call the model makes also has `_meta.task_id`, the id of the turn it belongs to. The chat asks for the
changes of a turn under the same id.

```toml
[contributes.context]
default_label.en = "the shared folder"
default_label.id = "folder bersama"
```

## Lifecycle Events & Hooks

- Plugins subscribe to `session.deleted`, `soul.deleted`, and `turn.completed` via
  `[contributes.events].observe`.
- MonoHarness delivers `event/notify` with params `{ event, payload }` asynchronously to each
  enabled, running subscriber without blocking the HTTP response (delivery failures are logged).
  `session.deleted` sends `{ place, soul_id, delete_files }`.
- A hook on `guardrails.before_action` (the only hook event) asks the plugin before an action with
  that `capability_id` is sent, whichever plugin owns the capability. See below.
- Internal kernel spillover reader tool is named `receipt.read`.

### Before-action hooks

MonoHarness sends `hook/decide` with `{ headers, event, capability_id, action_id, payload }` after
Guardrails allowed the action, also when the owner approved it on a card. The plugin answers:

```json
{ "decision": "deny", "reason": "Outside working hours" }
```

- A hook can stop an action, never allow one that Guardrails refused. The assistant gets the
  `reason` and the receipt code `plugin_hook_denied`.
- Hooks on the same action are asked at once. Each has its own `timeout_ms` (at most 5000).
- When the plugin is down, too slow or answers something else, `on_failure` decides: `allow` lets the
  action continue, so a broken plugin never stops the assistant; `deny` refuses it, for a plugin whose
  purpose is protection. Every missing answer is logged.
- A plugin with a hook starts with the gateway, whatever its activation events say. Stopping the
  plugin removes its hooks.
- An unknown hook event or an invalid manifest keeps the plugin from starting; the plugin list shows
  the reason.

## Keys

Keys stand under `[env]` in `secrets.toml`. A plugin starts with the ones that it names, and with no
others:

- a secret setting: `{ "key": "SHOP_KEY", "type": "secret" }` in the `config_schema` of its
  `plugin-metadata.json` or its `body/discover`,
- an argument: `--token-env SHOP_KEY` (any argument that ends in `-env`),
- its `status --json`: `"needs": ["secret:SHOP_KEY"]`, or a setup step with `secret_env`. A key that
  another plugin names as its own is not handed over this way.

## Plugins that an assistant writes

The owner asks in the chat for something that no tool can do yet, and the assistant writes one file,
`plugin.js`. The built-in skill `plugin-creator` describes the file; `crates/script` runs it.

- `system.plugin_write` keeps the file as a draft and checks it. A draft runs nowhere. Only a message
  of the owner starts it, not a schedule, a guest or another assistant.
- `plugin.publish` in `harness.change` shows a card: what the plugin may do, in words that the program
  writes from the file, and a field for its key. The key never passes the model. The card puts to work
  only the draft that it showed.
- Each published version stays in `<data>/plugins/<id>/versions`. `plugin.restore` goes back to one.
  A plugin that somebody else wrote cannot be rewritten.
- The file has no access to files, programs or other plugins. It reaches only the hosts that it names,
  over https (http only on this computer), without following redirects. A call has 25 seconds and
  64 MB. What it keeps with `mono.set` is at most 1 MB.
- A service with a sign-in by code (OAuth 2.0 device flow) shows the code on a card. The token is kept
  in the folder of the plugin, readable only by the user of this computer, and is renewed by itself.

## Capability Risk

Guardrails judge a capability only by what it declares, never by its name:

- `kind` (in the manifest or in the `body/discover` flags): declare `read` for tools that only read.
  Without a `kind` the capability counts as changing state and needs the owner's approval in a turn
  that contains outside text. When both places declare a kind, the stricter one counts.
- `kind: network` is for tools that reach the internet. In a turn that contains outside text they run
  without approval as long as every address in their arguments was named by a person or by an
  earlier network result. Mark each argument that decides where the tool goes with
  `"format": "uri"` in its JSON Schema, also a bare host name. A network tool without a schema needs
  approval.
- `undoable = true` (in the `body/discover` flags): the tool changes only your own storage or the
  chosen folder, keeps what stood there before, and refuses a change that it cannot undo. The owner is
  then not asked for it, even after the assistant read outside text.
- `irreversible`, `identity_changing` and `handles_credentials_or_money` (in the `body/discover`
  flags): the owner approves every use.

## Capability Listing

The model is offered the same tools for every message: the list follows the enabled plugins, the
actor's permissions and the place, never the message text.

- A capability is listed as a tool with its description and `parameters`: the JSON Schema of its
  arguments, an object (in `body/discover`, next to `description`). Name the required ones. Without
  `parameters` the model writes the arguments as a JSON string and has only your description to go by.
- Set `on_demand = true` (in the `body/discover` flags) for a tool that is rarely used. The model
  then sees only one line, `id: short description`, taken from the first sentence of your
  description, so make that sentence say what the tool does.
- At most 24 capabilities are listed as tools. When there are more, those with `pin_static_core` stay
  and the other places are shared between the families (`mail` in `mail.send`); the rest are listed on
  demand.
- The model reads the full description with `tool.describe` and runs the tool with `tool.call`.
  Guardrails, hooks, approval cards and receipts see your capability id and payload, as for a
  direct call. A body never receives `tool.call`.

## Neutrality Gate

`scripts/check-architecture.py` rejects forbidden plugin ids (`telegram`, `whatsapp`, `web-search`,
`mono-workspace`), plugin capability prefixes (`workspace.*`, `web_search.*`), plugin artifact
capabilities, and hardcoded channel place prefixes (`telegram:`, `wa:`, `whatsapp:`) in runtime
production sources. Allowlisted exceptions: `ShareChatModal.tsx` and test files.
