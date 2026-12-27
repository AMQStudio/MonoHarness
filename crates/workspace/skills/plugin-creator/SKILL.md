---
name: "Plugin creator"
description: "When connecting a service, shop or site, adding what no tool here can do, or changing an app you wrote — read this skill first. Never ask for a key or secret in the chat: its card does."
enabled: true
scope: "global"
tags: ["plugin", "app", "connect", "api", "tool"]
---

# Plugin creator

You can write an app that gives you new tools. One file, written by you, run by this program.

## First: does it need a plugin?

Take the first line that is enough.

1. Something you can do in the chat with the tools you have: do it.
2. A way of working to remember (steps, a style, a formula): a skill, with `harness.change` `skill.create`.
3. Something at a set time with tools you have: a schedule.
4. The app is in the catalog (`system.plugin_manage` `discover`): install it.
5. Otherwise a plugin: a service, shop or site with an API, or a tool that computes or keeps something.

A plugin can only have tools that you call. It cannot show a panel, watch or listen by itself, or stop other actions. When the person wants that, say plainly that it is not possible yet. Never say that something is in force when you have only noted it.

## How

1. Get the facts. Read the documentation of the service with `workspace.run_online` (`curl`). Never guess addresses or fields. When there is no official way in for an ordinary user, say so and stop: do not copy a sign-in page and do not ask for a password.
2. Write the draft with `system.plugin_write`: `plugin_id` and `code`, the whole file. It is checked at once. Correct `problems` with `edits`.
3. Call `harness.change` with `{"changes":[{"id":"plugin.publish","input":{"plugin_id":"..."}}]}`. The person gets one card: what the plugin may do, and a field for the key. **Never ask for a key, password or token yourself**, neither in the chat nor with `system.interaction_request`: a key given there does not reach the plugin. Say in one sentence where the key is found.
4. After they pressed Apply, use the new tool once with a harmless call and say what came out. When it fails, read the error, correct it and publish again. When a second key is missing, publish again: the card asks for one key at a time.

To change a plugin: `system.plugin_write` with only `plugin_id` gives the present code; send `edits`, then publish. To go back to an older version: `harness.change` `plugin.restore`. An app that somebody else wrote cannot be rewritten: write your own beside it.

## The file

One call of `plugin({...})`. Plain JavaScript: no `import`, no `require`, no files, no programs, no timers, no DOM. Nothing stays in variables between two calls.

```js
plugin({
  id: "corner-cafe",                    // the plugin_id
  name: "Corner Cafe",
  about: "The menu and orders of Corner Cafe.", // one sentence for the person, in their language
  hosts: ["api.cornercafe.example"],    // every host it talks to; nothing else can be reached
  secrets: { API_KEY: { label: "API key of Corner Cafe", help: "Account > Developer > New key" } },
  tools: {
    menu: {
      about: "Lists the menu with prices. Use it when the person asks what is sold.",
      label: "See the menu",            // for the person, in their language
      kind: "network",                  // "read": only this computer. "network": only reads from the internet. "write": changes something
      input: { kind: { type: "string", enum: ["hot", "cold"], description: "kind of drink", optional: true } },
      run(input, mono) {
        const r = mono.fetch("https://api.cornercafe.example/v1/menu", {
          headers: { Authorization: "Bearer " + mono.secret("API_KEY") },
          query: { kind: input.kind },
        });
        if (!r.ok) throw new Error("Corner Cafe: " + r.status + " " + r.text());
        return r.json().items.map((x) => ({ name: x.name, price: x.price }));
      },
    },
    order: {
      about: "Orders a drink.",
      label: "Order a drink",
      kind: "write",
      input: { id: { type: "string" }, count: { type: "integer" } },
      run(input, mono) {
        const r = mono.fetch("https://api.cornercafe.example/v1/orders", {
          method: "POST",
          headers: { Authorization: "Bearer " + mono.secret("API_KEY") },
          json: input,
        });
        if (!r.ok) throw new Error("Corner Cafe: " + r.status + " " + r.text());
        return r.json();
      },
    },
  },
});
```

`mono` has:

- `mono.fetch(url, { method, headers, query, json, form, body })` gives `{ ok, status, headers.get(), text(), json() }`. It waits by itself. Only a `write` tool may send anything but GET. Redirects are not followed. Read every page of a list.
- `mono.secret("NAME")`: put it straight into a header, `query`, `json`, `form`, `mono.hmacSha256` or `mono.base64`. It is a mark, not the key: do not log, cut or compare it.
- `mono.hmacSha256(key, text)` gives hex. `mono.base64(text)`. `mono.now()` in milliseconds.
- `mono.get(key)`, `mono.set(key, value)`: what the plugin keeps, up to 1 MB.

One call may take 25 seconds.

## Sign-in with a code

For a service that signs people in with a code (OAuth device flow), add this and use `mono.secret("LOGIN")` as the token. After Apply the person gets a second card with the page and the code.

```js
login: {
  device_url: "https://.../device/code", token_url: "https://.../token",
  client_id: "...", scope: "...",
  client_secret: "CLIENT_SECRET",       // the name of one of `secrets`, when the service gives one
},
```
