# Integrating Messaging Bodies (WhatsApp, Telegram & Chat Platforms)

This guide explains how to build and run external chat adapters (such as WhatsApp or Telegram bridges) as **Waist-2 (`monoharness.body.v1`)** bodies connected to MonoHarness Gateway (`crates/gateway/`) via `monoharness serve`.

> Protocol reference: [`waist2.md`](waist2.md). Conformance verification: [`conformance.md`](conformance.md).

---

## 1. Canonical `PlaceId` Conventions

Use deterministic, platform-prefixed `PlaceId` strings so memories, topic segmentation, and `VisibleScope` boundaries stay cleanly partitioned across DMs and groups:

| Platform & Room Type | Canonical `PlaceId` Format | Example |
|---|---|---|
| WhatsApp 1:1 DM | `wa:dm:<jid>` | `wa:dm:628123456789@s.whatsapp.net` |
| WhatsApp Group | `wa:group:<jid>` | `wa:group:120363012345678901@g.us` |
| Telegram 1:1 DM | `tg:dm:<chat_id>` | `tg:dm:123456789` |
| Telegram Group / Supergroup | `tg:group:<chat_id>` | `tg:group:-1001234567890` |

Never collapse a DM and a group into the same `PlaceId`, and never omit the platform prefix (`wa:`, `tg:`).

---

## 2. Canonical `ActorId` & Cross-Platform Identity Linking

Gateway resolves every `(body_id, account_id)` pair in `identity` in `monoharness-gateway` with strict precedence and **heuristic merging permanently disabled** (`HEURISTIC_MERGE_ENABLED = false`):

1. **Static `[[person]]` (`C_person`) in `monoharness.toml`**: Highest precedence. Bind your own WhatsApp, Telegram, and CLI accounts to `actor_id = "owner"` (`owner = true`) so Absolute Line 1 (`SelfModify`) and `PendingApproval` recognize you consistently across platforms.
2. **Active bilateral link (`E_link`)**: Managed at runtime via `monoharness link` (`list`, `resolve`, `initiate`, `verify`, `unlink`).
3. **Unmapped adapter senders (guests) vs deterministic `κ(b, a)`**:
   - On live `percept/emit`, an unmapped sender is admitted as a **guest** under its adapter account id (e.g. `wa:user:<jid>`, `tg:user:<id>`) so the owner can inspect and promote recent guests directly from `/people` or `/link` without extra process memory (per `openspec/specs/guest-access` and `openspec/specs/people-editor`).
   - Standalone resolution (`IdentityResolver::resolve` / `monoharness link resolve`) derives the deterministic fallback `κ(b, a)`:
     ```text
     per_<hex32(BLAKE3("monoharness.actor.v1" || u32_le(|b|) || b || u32_le(|a|) || a))>
     ```

Example commands to inspect or link identities at runtime:

```sh
monoharness link list
monoharness link resolve --body body:whatsapp --account "628123456789@s.whatsapp.net"
```

---

## 3. Audience & Privacy Rules (`VisibleScope`, `Δ_NI = 0`)

- **Never omit `audience` or pass `[]`**: Both `percept/emit` and `action/execute` reject empty or missing audiences with `-32006 ERR_UNDECLARED_AUDIENCE`.
- **The agent is `soul`**: The agent appears in every audience as `"soul"`, never as the bot's own platform account (`tg:bot:<id>`, the bot's WhatsApp JID). The same agent speaks on every adapter, so a person linked across adapters through `[[person]]` shares one audience everywhere.
- **1:1 DMs**: Always populate `audience` with exactly `[sender_account_id, "soul"]`. Because `VisibleScope` enforces `Δ_NI == 0`, private DM memories never leak into group prompts or to other people, yet stay available to the same linked person on any adapter.
- **Groups**: Always populate `audience` with the **current active group members** (without the bot's own account) plus `"soul"`. When a participant leaves a group, exclude them from subsequent `audience` sets so later turns remain isolated from former members.
- **Do not spoof role tags**: Never synthesize `owner`, `room_present`, or `physically_present` from message text; Gateway and Valve resolve canonical roles strictly from `[[person]]`, `E_link`, and attested hardware/place records.

---

## 4. Dynamic Place Routing

Messaging bridges do not know every future DM or group chat at startup:

- In `body/discover`, a dynamic messaging body may return `places: []` (or only pre-pinned rooms).
- When a new DM or group message arrives, emit `percept/emit` with its canonical `PlaceId` (`wa:dm:...`, `wa:group:...`, `tg:dm:...`, `tg:group:...`).
- Gateway dynamically binds `place -> body_id` on the first authenticated percept from that body, prevents other bodies from hijacking an already-owned place, and cleans up dynamic bindings automatically when the body disconnects.

---

### What a message tells about itself

The payload of a message is a JSON object. Besides the words (`text`) and what is attached, the gateway reads:

| Field | Meaning |
|---|---|
| `chat_kind` | `dm`, `group` or `channel` |
| `chat_title` | Name of the group or channel |
| `sender_name` | Name the sender gave themselves |
| `sender_phone` | Phone number of the sender as `+<country><number>`, when the platform knows it. Leave it out instead of guessing from an id |
| `from_me` | `true` when the owner wrote it in the app |
| `history` | `true` for a message from before the app was connected |
| `type` | `chat` when there is no message, only a chat that exists. Send it with `history` for every group once connected, so that the assistant knows them before anybody writes. `person` when the address book of the app has a name for somebody: `sender_name`, `sender_phone` and `accounts` (the account numbers that a mention can have; with `me` for the account of the plugin itself), at the place of their private chat, with `history`; what they wrote before gets that name |

---

## 5. Chat UX Hygiene

- **Self-echo suppression (`R-09`)**: Record outbound platform message IDs (`pid_1..pid_M`) using `EchoRegistry` (`monoharness-body-kit` in [`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk)) or an equivalent bounded map in your bridge, and drop inbound webhook/socket echoes matching your own sent `pid`s so Mono never triggers feedback loops on its own replies.
- **`working_cue` -> native typing indicator**: Gateway (`cues` in `monoharness-gateway`) and `monoharness-body-kit` ([`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk)) enforce `d_art = 0 ms` (zero artificial delay). When a genuine turn/action wait crosses `working_cue_ms` (`1_000 ms` default), forward the `working_cue` signal to WhatsApp `composing` presence or Telegram `sendChatAction("typing")`.
- **Split-bubble delivery**: Platform messages have character/byte limits (`L_cap`). Use `deliver_split_bubbles` / `split_text_chunks` in `monoharness-body-kit` ([`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk)) to split long replies cleanly across whitespace/newline boundaries while tracking `delivered_units`, supporting mid-stream `action/cancel` barge-in, and returning a single combined `Receipt`.
- **Members**: the message of `type: "chat"` that makes a group known may list `members` as `{ "accounts", "name", "phone" }`, so that people who are not in the address book also have a name.
- **Quotes**: with `quoted_text` say who wrote it in `quoted_from` as `{ "name", "me" }`.
- **Mentions**: write names, not account numbers, into `text`, and list them in `mentions` as `{ "name", "me" }`, where `me` is the account of the plugin itself. The page shows them apart from the other words.
- **Files of old messages**: a message sent with `history` needs no bytes, only what the file is. When somebody opens it, the gateway asks with `blob/get` for `message:` followed by JSON: `place`, `id`, `from_me`, `phone` of who wrote it, and `next`, the message after it (`id`, `from_me`, `at_ms`), each when known. Fetch it from the app then, within 75 seconds, or answer with an error that says "not found". A file that only the app itself may show, such as a photo to be seen once, gets the error `only_in_app`; a new message of that kind carries `seen_once: true`.
- **Media & attachment handling (`<= 256 KiB` inline vs `blob/put|get`)**: Inline payloads are bounded by `MAX_INLINE_ATTACHMENT_BYTES` (`262_144` bytes / `256 KiB` in `facts` in `monoharness-protocol`). Any image, voice note, or document exceeding `256 KiB` must be staged out-of-band via `blob/put` / `blob/get` (`10 min` staging TTL, verified by `byte_len` and SHA-256 hex digest; mismatches fail with `-32005 ERR_HASH_MISMATCH`).

---

## 6. External Messaging Plugins (`mono-telegram` & `mono-whatsapp`)

Mono ships two pure-Rust Waist-2 messaging adapter plugins as standalone repositories under the AMQStudio org (on screen they are called **Apps**; install them via `mono plugin install` or Settings → Plugins). In the `Mono/` parent layout they are sibling checkouts of this repo (`../mono-telegram`, `../mono-whatsapp`):

- **`mono-telegram`** (binary `body-telegram`) — Telegram Bot API (`reqwest` + `tokio`), passing `monoharness-conformance body --level should` (`10/10`, `capabilities=10`).
- **`mono-whatsapp`** (binary `body-whatsapp`, powered by `whatsapp-rust 0.7`), passing `monoharness-conformance body --level should` (`10/10`, `capabilities=10`).

### Native Capability Matrix

| Capability | `body-telegram` | `body-whatsapp` |
|---|---|---|
| `chat.speak` | Text, `parse_mode`, `reply_to_message_id`, split-bubble (`4096`), auto `typing`, optional `buttons` | Text, quote-reply (`reply_to_message_id`), `mentions`, split-bubble (`4096`), auto `composing`/`paused` |
| `chat.send_buttons` | Native `inline_keyboard` + inbound `callback_query` auto-ack & percept | — |
| `chat.react` | Native `setMessageReaction` | Native `ReactionMessage` (`""` clears reaction) |
| `chat.typing` | Native `sendChatAction` (`typing`, `upload_photo`, `upload_document`, `record_voice`, `upload_video`, `choose_sticker`) | Native `chatstate` (`composing`, `recording`, `paused`) |
| `chat.send_media` | Single (`sendPhoto`/`sendDocument`/`sendVideo`/`sendAudio`/`sendVoice`) + multi-attachment **`sendMediaGroup`** album | Single & multi-attachment batch (`image`, `video`, `document`, `audio`, `voice`/PTT) |
| `chat.send_sticker` | Native `sendSticker` | Native WebP `StickerMessage` |
| `chat.send_poll` | Native `sendPoll` (regular / quiz) | Native `PollCreationMessage` + encrypted vote decryption |
| `chat.mark_read` | — | Native `mark_as_read` read receipts |
| `chat.edit` | Native `editMessageText` | Native message edit (`edit_message`) |
| `chat.delete` | Native `deleteMessage` | Native revoke/delete (`revoke_message`) |
| `approval.prompt` | Native `inline_keyboard` Approve/Deny buttons (`callback_data` bound to `action_id`) -> `approval/resolve` | Prompt message + configurable emoji reaction watcher (`approve_emojis` / `deny_emojis`) -> `approval/resolve` |

### Building & Pairing

```sh
source "$HOME/.cargo/env"

# Build Telegram plugin (sibling mono-telegram repo, Mono/ parent layout)
cargo build --release --manifest-path ../mono-telegram/Cargo.toml
cargo build --release -p monoharness-cli

# Build WhatsApp plugin (sibling mono-whatsapp repo)
cargo build --release --manifest-path ../mono-whatsapp/Cargo.toml

# Pair WhatsApp once (QR code in terminal, or --phone 6281234567890 for pairing code)
../mono-whatsapp/target/release/body-whatsapp pair \
  --db "$HOME/.local/share/monoharness/plugins/body-whatsapp/session.db"
```

`<plugin> status --json` prints whether the plugin is ready, what it still needs, and its settings (`config_schema`), so
that a number can be set to read only before it is linked. When the platform ends the link, remove the session and
exit with an error: `status` then says `pairing` again, and the gateway tells the owner.

In the WebUI, open Settings → Plugins, choose the plugin and press **Pair**. The page shows the QR code
or the code to type. It runs `<plugin> pair --json`, which prints one JSON object per line:
`{"event":"qr_or_code","qr_data":"…","code":"…"}`, `{"event":"live_status","message":"…"}`, then
`{"event":"completed"}` or `{"event":"failed","error":"…"}`. A plugin of another assistant is paired from
that assistant's page and keeps its session and its keys apart, in `<data_dir>/souls/<assistant>/`.

### Unified `[plugins.<id>]`, RBAC & Self-Managed Plugin Config (`monoharness.toml`)

MonoHarness keeps `monoharness.toml` lean and internationalized:

- **`[plugins.<id>]`** declares external Waist-2 plugins with `kind = "adapter"` (chat channels like Telegram/WhatsApp) or `kind = "capability"` (tool/skill plugins), optional `enabled`, `dependencies`, and `optional_dependencies`. Legacy `[[bodies]]` entries remain supported as `kind = "adapter"` aliases.
- **Self-managed plugin config**: Gateway injects `MONOHARNESS_PLUGIN_CONFIG=<config_dir>/plugins/<id>.toml`, `MONOHARNESS_PLUGIN_STATE_DIR=<data_dir>/plugins/<id>`, `MONOHARNESS_BODY_STATE_DIR=<data_dir>/plugins/<id>`, and `MONOHARNESS_RBAC_ENABLED=1|0` into each spawned stdio plugin. On first run, `body-telegram` and `body-whatsapp` auto-generate commented `plugins/telegram.toml` (e.g. `default_parse_mode`, `poll_timeout_secs`, `approve_button_label`, `deny_button_label`) and `plugins/whatsapp.toml` (e.g. `auto_typing_on_speak`, `auto_mark_read`, `approve_emojis`, `deny_emojis`).
- **Generic RBAC narrowing (`[roles]`, `[places]`, `[[person]].roles`)**: `monoharness serve` and `monoharness web` pass `[roles]` and `[places]` into `ValveConfig::rbac`, strictly narrowing permissions (`Guest < Member < Trusted < Admin < Owner`) and approval modes (`yolo | default | strict`) without ever weakening Absolute Line 1 (enforced directly in Rust) or Line 2 (`VisibleScope`).
- **Gateway Command Registry (`/help`)**: Gateway indexes built-in commands (`/help`, `/whoami`, `/link`, `/roles`, `/status`, `/promises`, `/doctor`, `/usage`, `/plugins`, `/model`, `/context`) alongside plugin-declared `discover._meta.commands`, executing built-ins with zero LLM calls and RBAC-filtered visibility per caller.
- **Generic `approval.prompt` -> `approval/resolve`**: When Valve holds an action (`PendingApproval`), Gateway dispatches `approval.prompt` to the chat of the turn that wants the action, if the owner alone reads it, and deterministically verifies the resulting `approval/resolve` against `owner`, `h_act`, `state_epoch`, and TTL.

Keep `TELEGRAM_BOT_TOKEN` and provider keys (`[providers.<id>] api_key`) strictly in `secrets.toml` or environment variables — never in `monoharness.toml`:

```toml
version = 1

[soul]
name = "Mono"
seed = 1

[roles]
fallback = "guest"

[roles.guest]
base = "guest"
allow = ["command.help", "identity.whoami"]

[roles.member]
base = "member"
allow = ["chat.*"]
approval = "default"

[roles.trusted]
base = "trusted"
allow = ["chat.*", "tool.read"]
approval = "strict"

[roles.owner]
base = "owner"
allow = ["*"]

[places."tg:group:-1001234567890"]
deny = ["tool.*"]

[plugins.telegram]
kind = "adapter"
command = "/path/to/MonoHarness/target/release/body-telegram"
args = ["--token-env", "TELEGRAM_BOT_TOKEN"]

[plugins.whatsapp]
kind = "adapter"
command = "/path/to/Mono/mono-whatsapp/target/release/body-whatsapp"
args = ["--live"]

# Standalone capability plugins (installed via `mono plugin install`), each self-managing plugins/<id>.toml
[plugins.web-search]
kind = "capability"
command = "/path/to/plugin-web-search"

# Workspace (files, commands, artifacts, and PDF search) is built into monoharness;
# do not add [plugins.workspace] or [plugins.pdf-reader].

[[person]]
actor_id = "owner"
owner = true
roles = ["owner"]
accounts = [
  { body_id = "body-whatsapp", account_id = "wa:user:628123456789@s.whatsapp.net" },
  { body_id = "body-telegram", account_id = "tg:user:123456789" },
]
```

Start the multi-plugin Gateway daemon (filter individual plugins with `--plugin <id>` or legacy `--body <id>`):

```sh
source "$HOME/.cargo/env"
./target/release/monoharness serve --config "$HOME/.config/monoharness/monoharness.toml"
```

---

## 7. Pre-Launch Checklist

- [ ] **Conformance TCK**: Bridge passes `monoharness-conformance body --target <bridge-bin> --level must` (`B-MUST-01..07`) and ideally `--level should` (`B-SHOULD-01..03`).
- [ ] **Canonical `PlaceId`s**: DMs and groups use `wa:dm:<jid>`, `wa:group:<jid>`, `tg:dm:<chat_id>`, `tg:group:<chat_id>`.
- [ ] **Non-empty `audience`**: Every `percept/emit` populates `[sender_account_id, "soul"]` for DMs and active members plus `"soul"` for groups (`-32006` never bypassed).
- [ ] **`[[person]]` Owner Binding & RBAC**: Owner accounts across WhatsApp/Telegram map to `actor_id = "owner"` (`owner = true`, `roles = ["owner"]`) and `[roles]` / `[places]` are configured in `monoharness.toml`.
- [ ] **Self-Managed Plugin Configs & Secret Isolation**: Platform tokens and API keys live only in `secrets.toml` / env vars, while plugin UX settings live in `plugins/<id>.toml` via `MONOHARNESS_PLUGIN_CONFIG`.
- [ ] **Self-Echo Suppression**: Outbound `pid`s are recorded and ignored on inbound echo webhooks.
- [ ] **Crash Recovery & Idempotency**: `MONOHARNESS_PLUGIN_STATE_DIR` (and `MONOHARNESS_BODY_STATE_DIR`) persists `idempotency_key` results and `state/query` answers within `5000 ms` after `SIGKILL`. An action is noted there before it is begun: `unknown` means that it never was, and an answer is then given again.
- [ ] **Media > `256 KiB`**: Large attachments transfer via `blob/put` / `blob/get` with SHA-256 verification instead of oversized inline payloads.
