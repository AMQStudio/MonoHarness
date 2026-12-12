## ADDED Requirements

### Requirement: TUI soul management with transport parity
The TUI SHALL expose soul list, switch, create, configure, and delete (Mono default shown protected and undeletable) through the existing GatewayClient trait with identical behavior on InProcessClient and SocketClient. No unrelated UI refactor SHALL be included.

#### Scenario: Switch soul without bleed
- **WHEN** the operator switches the selected soul in the TUI
- **THEN** chat, promises, activity, and approvals panels show only the selected soul data, with no cross-soul bleed

#### Scenario: Attach mode parity
- **WHEN** the same soul operations run via in-process hosting and via attached socket client
- **THEN** results, errors, and audit visibility match across both transports

### Requirement: Selected-soul routing in TUI sessions
TUI chat sessions SHALL bind to the selected soul (default Mono) and route turns, commands, and streams with that soul_id. Delegation/task status and owner approvals for the selected soul SHALL surface in existing panels scoped by soul. Offline or owner-lost states SHALL show the soul as unavailable without falling back to another soul.

#### Scenario: Offline selected soul fails closed
- **WHEN** the gateway or selected soul is unavailable (offline or quarantined)
- **THEN** the TUI shows an explicit unavailable state for that soul and sends nothing to any other soul

#### Scenario: Restart recovers selection
- **WHEN** the TUI or gateway restarts
- **THEN** the prior selected soul is restored when it still exists, otherwise selection falls back to Mono default with a visible notice
