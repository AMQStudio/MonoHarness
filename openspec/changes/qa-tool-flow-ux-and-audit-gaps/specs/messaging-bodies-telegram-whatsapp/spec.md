# Spec Delta

## ADDED Requirements

### Requirement: Unmapped WhatsApp Guests Are Pseudonymized and `wa:system` Rejects Live Speech
In live mode, `body-whatsapp` SHALL refuse `chat.speak` actions addressed to non-conversation place `wa:system` with `ReceiptOutcome::Refused`, and unmapped guest WhatsApp phone numbers SHALL be pseudonymized deterministically before recording in `events.actor`.

#### Scenario: Live `body-whatsapp` refuses `chat.speak` to `wa:system`
- **WHEN** an action `chat.speak` targets `places: ["wa:system"]` while `body-whatsapp --live` is running
- **THEN** `body-whatsapp` returns `ReceiptOutcome::Refused` (`ERR_INVALID_PLACE`) instead of `ReceiptOutcome::Done`

#### Scenario: Unmapped WhatsApp guest does not persist raw phone number in `events.actor`
- **WHEN** an unregistered WhatsApp number messages the bot
- **THEN** the recorded `events.actor` holds a deterministic `guest_<hex>` identifier rather than the raw phone number
