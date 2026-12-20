# Spec Delta

## ADDED Requirements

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
