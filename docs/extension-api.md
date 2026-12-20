# Extension API Contract

MonoHarness is a lean kernel. Privacy, security, event replay, Guardrails, and the plugin host
stay in the kernel; every other feature runs out of process over Waist-2 as a plugin with equal
rights. Kernel, gateway, and web shell code never name a plugin id, a plugin's capability names,
or a plugin's error codes.

## Manifest (`[contributes]`)

Plugins declare contributions in `mono.plugin.toml` (or `[package.metadata.mono.contributes]` in
`Cargo.toml`):

```toml
activation_events = ["on_startup", "on_place:demo:", "on_capability:demo.read", "on_ui:chat_panels"]

[[contributes.ui.sidebar_views]]
id = "explorer"
title = "Explorer"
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
kind = "read"        # "read" | "write" | "exec" | "network"
spill = false
label = "Read"

[contributes.channel]
place_prefixes = ["demo:"]
text_path = "text"

[contributes.events]
observe = ["session.deleted", "soul.deleted", "turn.completed"]

[[contributes.events.hooks]]
event = "guardrails.before_action"
capability_id = "demo.check"
timeout_ms = 250     # clamped to 1..=5000; hooks can only narrow decisions
```

A manifest without `[contributes]` remains valid and runs with no UI contributions.

## UI Bridge (`postMessage`)

Plugin UI panels run inside a sandboxed iframe (`sandbox="allow-scripts"`, without
`allow-same-origin`). The host verifies both `event.source` and `event.origin === "null"` on every
incoming message.

Host to plugin:
- `mono:theme`: `{ type, mode, tokens }`
- `mono:context`: `{ type, soulId, place, locale, theme }`
- `mono:event`: `{ type, event, payload }`
- `mono:invoke_result`: `{ type, reqId, ok, result?, error? }`

Plugin to host:
- `mono:invoke`: `{ type, reqId, capability, payload }`
- `mono:open_panel`: `{ type, panelId }`
- `mono:insert_ref`: `{ type, ref: { id?, title?, kind?, text? } }`
- `mono:preview`: `{ type, preview: { name?, mime?, streamUrl?, text? } }` (rendered by host `UniversalFilePreview`)

## Generic HTTP Routes

- `GET /api/plugins/contributions`: aggregated UI contributions across all enabled plugins.
- `GET /api/plugins/{id}/ui/{entry}`: serves static assets confined to the plugin's `ui/` root.
- `POST /api/plugins/{id}/ui/invoke`: invokes a declared capability through Guardrails and RBAC.
- `GET /api/plugins/{id}/blob/{handle}`: streams a plugin-scoped blob with HTTP `Range`
  (`206 Partial Content`, `416 Range Not Satisfiable`) and fails closed with `503`
  (`plugin_unavailable`) when the plugin is not running.

## Lifecycle Events & Hooks

- Plugins subscribe to `session.deleted`, `soul.deleted`, and `turn.completed` via
  `[contributes.events].observe`.
- Time-bounded hooks (`[contributes.events].hooks`, max 5000 ms) can only narrow Guardrails
  decisions. A hook returning `allow` when Guardrails denied is ignored.
- Internal kernel spillover reader tool is named `receipt.read`.

## Neutrality Gate

`scripts/check-architecture.py` rejects official plugin ids (loaded from `official-catalog.json`),
plugin capability prefixes (`workspace.*`, `web_search.*`), plugin artifact capabilities, and
hardcoded channel place prefixes (`telegram:`, `wa:`, `whatsapp:`) in runtime production sources.
Allowlisted exceptions: `official-catalog.json`, `ShareChatModal.tsx`, and tests.
