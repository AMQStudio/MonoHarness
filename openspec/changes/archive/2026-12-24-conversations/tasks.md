# Tasks: Conversations

- [x] Stage 1: `ChannelStore`, `GET /api/conversations`, channel CRUD, pairs, `last_message`, merged message list, volatile channel prompt context, `GET /api/search`, `POST /api/channels/from-message`, `channels_changed` SSE.
- [x] Stage 2: Deterministic routing, stateless director `Classify` call, `MessageEnvelope`, autonomous exchange limits with main summary, `POST /api/messages/{id}/route` with retraction, contact `about`, place-wide Stop.
- [x] Stage 3: `assistant.ask` and `assistant.hand_over` capabilities, `peers_off`, durable/valid_until pair reuse, `asked` item, `crates/lab/src/peer_ask_bench.rs`.
- [x] Stage 4: `action_registry`, proposal lifecycle (`POST /api/proposals/{id}`), secret-store routing, `kept` (`DELETE /api/messages/{id}/kept`), `GET/PATCH /api/souls` (`look`, `trouble`, `usage`, `peers`).
- [x] Stage 5: Level-aware speak gating (`should_speak_at_level`), `GET /api/places/{place}/quiet`, `crates/lab/src/channel_timing_bench.rs`.
- [x] Stage 6: `title` and `place` on `GET /api/delegations` `view_list` rows; verify per-assistant `/api/rbac`, `/api/promises`, `/api/jobs`.
- [x] Real-app fixes: skip auto-title on contacts/channels/pairs, default assistant name `"Mono"`, `WEB_APP_NAME = "MonoHarness"`.
