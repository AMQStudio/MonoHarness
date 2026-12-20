## ADDED Requirements

### Requirement: Inline Interactive Cards for All 5 Generic Interaction Primitives
When Gateway reports an active `InteractionSession`, the TUI SHALL render an inline interactive card above the composer supporting all 5 generic primitives (`SecretInput` masked input with `Ctrl+R` reveal, `QrOrCode` compact Unicode QR and pairing code, `OAuthLink` URL and code, `Form` field/option submission, and `LiveStatus` progress/confirm) and submit or cancel directly via Gateway's `interactions.*` RPC without echoing secrets into the chat timeline.

#### Scenario: TUI renders SecretInput and QrOrCode inline cards and submits without leaking secrets
- **WHEN** an active `SecretInput` or `QrOrCode` interaction arrives from Gateway in the TUI
- **THEN** the TUI renders a masked inline input box (or Unicode QR + pairing code box) above the composer, allows `Enter` submission or `Esc` cancellation via `interactions.submit`/`interactions.cancel`, and never prints secret characters into the chat history.
