# Spec Delta

## ADDED Requirements

### Requirement: Unmapped WhatsApp Guests Are Pseudonymized and `wa:system` Rejects Live Speech
In live mode, `body-whatsapp` SHALL refuse non-probe `chat.speak` actions addressed to `wa:system` with `ReceiptOutcome::Refused`, and unmapped WhatsApp guest phone numbers SHALL be deterministically pseudonymized to `guest_<hex>` in `events.actor` while gateway local state retains a reverse-lookup map for `people.recent` promotion and `/whoami`.

#### Scenario: Live `body-whatsapp` refuses `chat.speak` to `wa:system`
- **WHEN** a non-probe `chat.speak` action targets `places: ["wa:system"]` while `body-whatsapp --live` is running
- **THEN** `body-whatsapp` returns `ReceiptOutcome::Refused` (`ERR_INVALID_PLACE`) instead of `ReceiptOutcome::Done`

#### Scenario: Unmapped WhatsApp guest is pseudonymized in `events.actor` without breaking `/people`
- **WHEN** an unregistered WhatsApp number messages the bot
- **THEN** the recorded `events.actor` holds a deterministic `guest_<hex>` identifier rather than the raw phone number, and `people.recent` resolves that guest back to `(body-whatsapp, wa:user:...)` for `/people` promotion
