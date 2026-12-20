# Spec Delta

## ADDED Requirements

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
Prompt rendering SHALL unwrap plain messaging-adapter JSON text envelopes (`{"type":"text",...,"text":"..."}`) into clean human message text for the model. Live adapter `percept/emit` timestamps skewed beyond tolerance relative to the Gateway clock SHALL be normalized to Gateway time. `docs/messaging-bodies.md` §2 SHALL accurately document guest account ID persistence alongside `monoagens link resolve` `per_<hex>` derivation.

#### Scenario: WhatsApp JSON text envelope renders as plain text to the model
- **WHEN** a percept payload is `{"type":"text","message_id":"M1","text":"Halo Mono"}`
- **THEN** the rendered prompt segment shows `Halo Mono` rather than raw JSON keys.
