# messaging-bodies-telegram-whatsapp Specification

## Purpose

Defines the Telegram and WhatsApp Waist-2 bodies (`body-telegram`, `body-whatsapp`), guest pseudonymization, typing cues, read receipts, and text envelope alignment.

## Requirements

### Requirement: Telegram Waist-2 Body (`body-telegram`)
The system SHALL provide a pure-Rust Waist-2 (`monoharness.body.v1`) body binary `body-telegram` in `bodies/body-telegram` that translates between the Telegram Bot API and Waist-2 facts while passing `monoharness-conformance body --level must` (`B-MUST-01..07`).

#### Scenario: Native Telegram capability discovery and dispatch
- **WHEN** Gateway invokes `body/discover` on `body-telegram`
- **THEN** `body-telegram` returns deterministically sorted `CapabilityDescriptor`s with `capability_schema_hash` covering `chat.speak`, `chat.send_buttons`, `chat.react`, `chat.typing`, `chat.send_media`, `chat.send_sticker`, `chat.send_poll`, `chat.edit`, and `chat.delete`
- **AND** dispatching `chat.send_media` with 2 or more attachments uses Telegram's native `sendMediaGroup` album API while dispatching `chat.send_buttons` sends an `inline_keyboard` and `chat.speak` emits a native `typing` chat action before sending.

#### Scenario: Inbound Telegram updates translate native primitives cleanly
- **WHEN** `body-telegram` receives a Telegram update containing text, multiple media attachments, a sticker, a `callback_query` button press, or a `message_reaction`
- **THEN** it translates the update into a Waist-2 `percept/emit` targeting `tg:dm:<chat_id>`, `tg:group:<chat_id>`, or `tg:group:<chat_id>:topic:<thread_id>` with a non-empty `audience`, suppresses self-echoes, automatically calls `answerCallbackQuery` for button taps, and stages attachments exceeding `256 KiB` via `blob/put`.

#### Scenario: Conformance and offline startup without live credentials
- **WHEN** `body-telegram` is started without `TELEGRAM_BOT_TOKEN` (or with `--offline`)
- **THEN** it runs cleanly in Waist-2 NDJSON `stdio` mode without printing non-JSON output to `stdout` and passes `monoharness-conformance body --level must`.

### Requirement: WhatsApp Waist-2 Body (`body-whatsapp`)
The system SHALL provide a pure-Rust Waist-2 (`monoharness.body.v1`) body binary `body-whatsapp` in `bodies/body-whatsapp` powered by `oxidezap/whatsapp-rust` (`whatsapp-rust 0.7`) that translates between WhatsApp Web E2EE sessions and Waist-2 facts while passing `monoharness-conformance body --level must` (`B-MUST-01..07`).

#### Scenario: Native WhatsApp capability discovery and dispatch
- **WHEN** Gateway invokes `body/discover` on `body-whatsapp`
- **THEN** `body-whatsapp` returns deterministically sorted `CapabilityDescriptor`s with `capability_schema_hash` covering `chat.speak`, `chat.react`, `chat.typing`, `chat.send_media`, `chat.send_sticker`, `chat.send_poll`, `chat.mark_read`, `chat.edit`, and `chat.delete`
- **AND** dispatching `chat.speak` emits `composing` before sending and `paused` afterward, `chat.send_media` supports both single and multiple attachments with `delivered_units` accounting, and `chat.send_sticker` uploads native WebP stickers.

#### Scenario: Inbound WhatsApp event filtering, audience accuracy, and pairing hygiene
- **WHEN** `body-whatsapp` connects to a paired SQLite session
- **THEN** it ignores `HistorySync` and pre-boot historical messages, suppresses self-echoes (`is_from_me` and `EchoRegistry`), normalizes DM (`wa:dm:<jid>`) and group (`wa:group:<jid>`) places with non-empty participant `audience`, translates text/media/stickers/reactions/poll votes into `percept/emit`, and writes all QR/pairing/diagnostic output strictly to `stderr` (or via the dedicated `body-whatsapp pair` subcommand) so `stdout` remains pure NDJSON.

#### Scenario: Conformance and offline startup without paired session
- **WHEN** `body-whatsapp` is started without `--live` / paired SQLite session (or with `--offline`)
- **THEN** it runs cleanly in Waist-2 NDJSON `stdio` mode without printing non-JSON output to `stdout` and passes `monoharness-conformance body --level must`.

### Requirement: Unmapped WhatsApp Guests Are Pseudonymized and `wa:system` Rejects Live Speech
In live mode, `body-whatsapp` SHALL refuse non-probe `chat.speak` actions addressed to `wa:system` with `ReceiptOutcome::Refused`, and unmapped WhatsApp guest phone numbers SHALL be deterministically pseudonymized to `guest_<hex>` in `events.actor` while gateway local state retains a reverse-lookup map for `people.recent` promotion and `/whoami`.

#### Scenario: Live `body-whatsapp` refuses `chat.speak` to `wa:system`
- **WHEN** a non-probe `chat.speak` action targets `places: ["wa:system"]` while `body-whatsapp --live` is running
- **THEN** `body-whatsapp` returns `ReceiptOutcome::Refused` (`ERR_INVALID_PLACE`) instead of `ReceiptOutcome::Done`

#### Scenario: Unmapped WhatsApp guest is pseudonymized in `events.actor` without breaking `/people`
- **WHEN** an unregistered WhatsApp number messages the bot
- **THEN** the recorded `events.actor` holds a deterministic `guest_<hex>` identifier rather than the raw phone number, and `people.recent` resolves that guest back to `(body-whatsapp, wa:user:...)` for `/people` promotion

### Requirement: Gateway Forwards `working_cue` to Messaging Adapters as `chat.typing`
When an in-flight wait crosses `working_cue_ms` or `progress_note_ms` for a place owned by a connected body declaring `chat.typing`, the Gateway SHALL dispatch a generic `chat.typing` action (`{"state":"composing","action":"typing"}`) to that body so messaging users see a native typing indicator while the model is thinking.

#### Scenario: Long model call triggers native typing indicator on WhatsApp or Telegram
- **WHEN** a model call for place `wa:dm:123@s.whatsapp.net` takes longer than `working_cue_ms` and the owning body declares `chat.typing`
- **THEN** the Gateway dispatches `action/execute` for `chat.typing` targeting `wa:dm:123@s.whatsapp.net` before the reply arrives.

### Requirement: WhatsApp Read Receipts Default Enabled
`WhatsAppPluginConfig::default()` and generated `plugins/whatsapp.toml` SHALL default `auto_mark_read = true` so processed WhatsApp messages display read receipts unless explicitly disabled by the owner.

#### Scenario: Fresh WhatsApp plugin config enables auto_mark_read
- **WHEN** `WhatsAppPluginConfig::load_or_init_at` creates a default `whatsapp.toml`
- **THEN** `auto_mark_read` is `true`.

### Requirement: Text Envelope Unwrapping, Timestamp Normalization, and Identity Doc Alignment
Prompt rendering SHALL unwrap plain messaging-adapter JSON text envelopes (`{"type":"text",...,"text":"..."}`) into clean human message text for the model. Live adapter `percept/emit` timestamps skewed beyond tolerance relative to the Gateway clock SHALL be normalized to Gateway time. `docs/messaging-bodies.md` §2 SHALL accurately document guest account ID persistence alongside `monoharness link resolve` `per_<hex>` derivation.

#### Scenario: WhatsApp JSON text envelope renders as plain text to the model
- **WHEN** a percept payload is `{"type":"text","message_id":"M1","text":"Halo Mono"}`
- **THEN** the rendered prompt segment shows `Halo Mono` rather than raw JSON keys.

### Requirement: Adapters Represent the Agent as `soul` in Audiences
`body-telegram` and `body-whatsapp` SHALL represent the agent in every percept `audience` as `ActorId("soul")` and SHALL NOT include the bot's own platform account (`tg:bot:<id>` or the bot's own WhatsApp JID). A 1:1 DM audience SHALL be exactly `{sender, soul}`. A group audience SHALL be the other group members plus `soul`.

#### Scenario: Telegram DM audience excludes the bot account
- **WHEN** `body-telegram` translates a private-chat message from `tg:user:42`
- **THEN** the percept audience is exactly `{tg:user:42, soul}` and contains no `tg:bot:*` member

#### Scenario: WhatsApp DM audience excludes the bot's own JID
- **WHEN** `body-whatsapp` translates a 1:1 message while its own JID is `6289999999@s.whatsapp.net`
- **THEN** the percept audience contains the sender and `soul` and does not contain `wa:user:6289999999@s.whatsapp.net`

#### Scenario: Telegram group audience uses `soul` instead of the bot
- **WHEN** `body-telegram` translates a group message
- **THEN** the audience contains `soul` and the members, and does not contain `tg:bot:<id>`

### Requirement: Linked Person Memory Is Visible Across Adapters
Memories of a person linked to several adapter accounts through one `[[person]]` SHALL satisfy `VisibleScope` on every adapter where only that person and the agent are present, and SHALL stay invisible wherever anyone else is present.

#### Scenario: Owner memory crosses from WhatsApp to Telegram
- **WHEN** the owner, linked on WhatsApp and Telegram to one `[[person]]`, states a fact in a WhatsApp DM and later asks about it in a Telegram DM
- **THEN** the WhatsApp memory's audience `{owner, soul}` is a superset of the Telegram context audience `{owner, soul}`, so recall may return it

#### Scenario: A guest cannot see the owner's memory
- **WHEN** an unregistered guest DMs the bot on any adapter
- **THEN** the context audience `{guest, soul}` is not a subset of `{owner, soul}`, and the owner's memories stay hidden
