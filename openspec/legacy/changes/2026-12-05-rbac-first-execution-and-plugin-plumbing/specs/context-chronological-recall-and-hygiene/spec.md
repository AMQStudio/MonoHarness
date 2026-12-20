# Spec Delta

## ADDED Requirements

### Requirement: Dynamic `[RUNTIME]` Reports Only Live Degraded Capabilities
The dynamic `[RUNTIME]` block SHALL emit `degraded_capabilities` strictly from live runtime status (`RuntimeRenderSnapshot.degraded_capabilities`) rather than historical `CoreSelfCard.degraded_capabilities`, preventing one-off past tool errors from causing permanent model self-censorship.

#### Scenario: Historical tool failure in `CoreSelfCard` does not label a live plugin offline in `[RUNTIME]`
- **WHEN** `CoreSelfCard.degraded_capabilities` contains `web.search` from an earlier error while `RuntimeRenderSnapshot.degraded_capabilities` is empty
- **THEN** the rendered `[RUNTIME]` block omits `degraded_capabilities: [web.search]` so the model remains free to invoke `web.search`
