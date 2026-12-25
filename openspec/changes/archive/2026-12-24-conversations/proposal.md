# Proposal: Conversations (Contacts, Channels, Pairs, Routing, Proposals)

## Why
Every assistant previously showed disconnected per-chat rows, multi-assistant rooms could not share one conversation cleanly without duplicating messages or waking every bot, and users had no unified API for message routing, peer contact reuse, action proposals, or full-text message search.

## What Changes
- Gateway-owned `channels.json` store (`ChannelStore`) for multi-assistant channels (`web:ch-<id>`) and read-only pairs (`web:pair-<a>+<b>`).
- `GET /api/conversations` returning `{contacts, channels, pairs, other}` with single-pass `last_message` (plain text, max 120 Unicode chars), `unread_count`, `pinned`, `active_schedule_count`, and `running`.
- `POST/PATCH/DELETE /api/channels`, `POST /api/channels/from-message`, `DELETE /api/sessions/{place}` protection (`409 main_conversation` for contacts, `409 read_only` for pairs), and `GET /api/search?q=&limit=` over hot + archived FTS5 shards.
- Deterministic routing (`to`, `@Name`, `@all`, start/comma names, single member, reply, last asking) plus stateless `ModelPurpose::Classify` director fallback, structured assistant `MessageEnvelope`, autonomous exchange limits with main summary (no `chain_stopped` or `/continue`), `POST /api/messages/{id}/route` with event retraction, contact `about`, and place-wide Stop.
- Built-in `assistant.ask` and `assistant.hand_over` capabilities over the delegation queue with `peers` toggle (`peers_off` refusal) and durable/valid_until pair reuse.
- Single `action_registry` covering every `config_schema` key and domain action, proposal items (`POST /api/proposals/{id}` with secret-store routing and non-Light always waiting), `kept` items (`DELETE /api/messages/{id}/kept`), `GET /api/souls` (`look`, `trouble`, `usage`, `peers`), and `GET /api/places/{place}/quiet` (no raising of hands or `/hand` route).
- `GET /api/delegations` rows include `title` (first line, max 80 chars) and `place`.
- Default assistant name is `"Mono"`; web app display name in prompts and receipts is `"MonoHarness"` via `WEB_APP_NAME`.
- Offline `crates/lab` harnesses for `peer_ask_bench` and `channel_timing_bench`.
