# Proposal

## Why

Live QA (2026-12-04) linked the owner's WhatsApp and Telegram accounts to one `[[person]]` (`per_owner`). The owner told the bot their name on WhatsApp, then asked "namaku siapa?" on Telegram, and the bot did not know. Recall returned nothing (`[RECALLED] none`).

Root cause: both messaging adapters put the bot's own platform account into every audience. Telegram DMs used `{sender, tg:bot:<id>, soul}`, WhatsApp DMs used `{sender, soul, wa:user:<own jid>}`, and groups also included the bot account. `VisibleScope` admits an item only when `audience(context) ⊆ audience(item)`. A Telegram context therefore contains `tg:bot:<id>`, which never appears in a WhatsApp memory, so the same person's memories never cross adapters. The bot's platform accounts are not separate people: the agent is already represented as `soul` in every DM audience (guest-dm-converse). Counting the bot account as an extra participant also inflates the room size in groups.

The identity linking contract (`docs/messaging-bodies.md` §2, `[[person]]` accounts) promises that the owner is recognized consistently across platforms. Memory must follow the linked person across adapters while staying private from everyone else.

## What Changes

- `body-telegram` and `body-whatsapp` SHALL represent the agent in every percept audience as `soul` and SHALL NOT include the bot's own platform account (`tg:bot:<id>`, the bot's own WhatsApp JID).
  - DM audience = `{sender, soul}`.
  - Group audience = the group members without the bot's account, plus `soul`.
- `docs/messaging-bodies.md` §3 is updated to match: a DM audience is `[sender_account_id, "soul"]`.
- No Core, Valve or `VisibleScope` change: `audience(context) ⊆ audience(item)` is unchanged. Memories of a linked person become visible on any adapter where only that person and the agent are present. Third parties are still excluded.

## Impact

- Affected code: `plugins/telegram/src/lib.rs` (`build_audience`, callback DM audience), `plugins/whatsapp/src/inbound.rs` (DM and group audience).
- Events stored before the change keep their old audiences (including the bot account), so they remain visible only on their original adapter. New events are shared across adapters for the same person.
