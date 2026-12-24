## ADDED Requirements

### Requirement: Linking an account does not open earlier private history
When an account reaches its person through a link with `retroactive_merge = false`, context assembly and recall
for that account SHALL exclude private items recorded before the link time, except items from the same place.

#### Scenario: Newly linked account asks about an earlier private chat
- **WHEN** a person's second account is linked and then asks about something said privately in the first account before the link
- **THEN** the prompt built for that turn contains no item from before the link that came from another place

#### Scenario: Owner allows the merge
- **WHEN** the link was made with `retroactive_merge = true`
- **THEN** the earlier private items are available to the linked account
