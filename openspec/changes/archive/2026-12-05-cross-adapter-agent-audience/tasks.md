# Tasks

## 1. Adapters represent the agent as `soul`

- [x] 1.1 `body-telegram`: DM and callback-query audiences are `{sender, soul}`. Group audiences remove `tg:bot:<id>` and add `soul` (`plugins/telegram/src/lib.rs`).
- [x] 1.2 `body-whatsapp`: DM audiences are `{sender, soul}` without the bot's own JID. Group audiences filter out the bot's own (non-AD) JID and add `soul` (`plugins/whatsapp/src/inbound.rs`).
- [x] 1.3 Update `docs/messaging-bodies.md` §3 (DM audience = `[sender_account_id, "soul"]`; groups contain `soul`, never the bot's platform account).

## 2. Verification

- [x] 2.1 Tests: Telegram DM audience is exactly `{sender, soul}` with no `tg:bot:*`; Telegram group audience contains `soul` and not `tg:bot:<id>`; WhatsApp DM audience contains `soul` and not the bot's own JID.
- [x] 2.2 `cargo test -p body-telegram`, `plugins/whatsapp` tests, `cargo clippy --workspace -- -D warnings`, `openspec validate cross-adapter-agent-audience --strict`.
- [x] 2.3 Live: tell the bot your name on WhatsApp, then ask on Telegram with the same linked `[[person]]`; the reply recalls it. (Verified live on QA daemon 2026-12-05 + automated E2E test `linked_person_memory_crosses_whatsapp_to_telegram_and_stays_hidden_from_guests`.)
