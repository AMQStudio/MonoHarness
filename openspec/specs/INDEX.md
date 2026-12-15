# OpenSpec Domain Index

This index organizes all **73** active specifications under `openspec/specs/` into **8 canonical domains**.

**Total specs indexed:** `5 + 5 + 13 + 6 + 7 + 28 + 6 + 3 = 73`

---

## 1. `core-loop-and-memory` (5)
Core event loop, replay/state transitions, chronological context assembly, Memory v4 hybrid recall, event-sourced working memory, SIM-style skill improvement, receipt artifact spillover & tool-loop braking, capability-triggered discipline, and active-inference memory consolidation.

- [`slim-core-harness`](slim-core-harness/spec.md)
- [`context-chronological-recall-and-hygiene`](context-chronological-recall-and-hygiene/spec.md)
- [`core-sim-and-tool-reliability`](core-sim-and-tool-reliability/spec.md)
- [`proactive-group-embed-s1`](proactive-group-embed-s1/spec.md)
- [`v3-synaptic-active-inference`](v3-synaptic-active-inference/spec.md)

## 2. `valve-rbac-and-approvals` (5)
Four-door Valve enforcement, Cedar/RBAC default-deny authorization, HITL approval governance, and guest access policies.

- [`valve`](valve/spec.md)
- [`hitl-governance`](hitl-governance/spec.md)
- [`rbac-default-deny-and-discovery`](rbac-default-deny-and-discovery/spec.md)
- [`guest-access`](guest-access/spec.md)
- [`guest-dm-converse`](guest-dm-converse/spec.md)

## 3. `gateway-runtime-and-config` (13)
Single-owner Gateway runtime, multi-soul isolation & privacy erasure, multi-body daemon orchestration, TOML configuration & live reload, declarative `config.schema` registry, agent config concierge capabilities (including catalog/soul/IANA-timezone schedule management & read-only subscription info), people/identity stability, release integrity, and runtime hardening.

- [`gateway`](gateway/spec.md)
- [`gateway-admin`](gateway-admin/spec.md)
- [`gateway-multi-body-daemon`](gateway-multi-body-daemon/spec.md)
- [`multi-soul-complete-and-privacy`](multi-soul-complete-and-privacy/spec.md)
- [`config-reload`](config-reload/spec.md)
- [`config-schema-registry`](config-schema-registry/spec.md)
- [`agent-config-concierge`](agent-config-concierge/spec.md)
- [`runtime-hotfixes`](runtime-hotfixes/spec.md)
- [`people-editor`](people-editor/spec.md)
- [`adapter-identity-stability`](adapter-identity-stability/spec.md)
- [`adapter-readiness`](adapter-readiness/spec.md)
- [`cargo-low-resource-dev-mode`](cargo-low-resource-dev-mode/spec.md)
- [`release-integrity`](release-integrity/spec.md)

## 4. `providers-and-embedders` (6)
Model provider catalog, multi-dialect wire adapters, per-provider secrets, managed/enabled providers, `off..max` (`XHigh`/`Max`) effort discovery & per-model selector preferences, model picker/login, purpose-based routing & usage tracking, and multi-provider fallback circuit breakers + Lab SIM/Pareto telemetry.

- [`model-picker-login`](model-picker-login/spec.md)
- [`model-provider-catalog`](model-provider-catalog/spec.md)
- [`model-purposes-and-usage`](model-purposes-and-usage/spec.md)
- [`provider-config-cleanup`](provider-config-cleanup/spec.md)
- [`provider-fallback-and-lab-sim`](provider-fallback-and-lab-sim/spec.md)
- [`provider-key-scope`](provider-key-scope/spec.md)

## 5. `plugins-and-messaging` (7)
Capability plugin ports, standalone plugin repositories, official & online plugin marketplace, Telegram & WhatsApp messaging bodies, unified plugin RBAC/approval routing, and multi-agent coordination.

- [`capability-plugins-port`](capability-plugins-port/spec.md)
- [`messaging-bodies-telegram-whatsapp`](messaging-bodies-telegram-whatsapp/spec.md)
- [`unified-plugins-rbac-approvals`](unified-plugins-rbac-approvals/spec.md)
- [`multi-agent-coordination`](multi-agent-coordination/spec.md)
- [`official-plugin-marketplace`](official-plugin-marketplace/spec.md)
- [`online-plugin-marketplace`](online-plugin-marketplace/spec.md)
- [`standalone-plugin-repositories`](standalone-plugin-repositories/spec.md)

## 6. `cli-and-tui` (28)
App Mono / WebUI-first localhost server & embedded SPA (`webui-first`, including persistent web sessions, `web_turn_traces.json` reload restore, `ActiveTurnRegistry`, Mono Continuum Thinking UI, Unified Workspace with ephemeral preview fallback, and `TimezonePicker`), interactive CLI, plugin lifecycle UX, split Backend/WebUI OS background service management (`mono service`), and historical TUI specifications.

- [`webui-first`](webui-first/spec.md)
- [`cli`](cli/spec.md)
- [`cli-plugin-lifecycle-and-ux`](cli-plugin-lifecycle-and-ux/spec.md)
- [`cli-service-manager`](cli-service-manager/spec.md)
- [`interactive-tui`](interactive-tui/spec.md)
- [`tui-activity-feed`](tui-activity-feed/spec.md)
- [`tui-approvals-panel`](tui-approvals-panel/spec.md)
- [`tui-chat-management`](tui-chat-management/spec.md)
- [`tui-config-without-files`](tui-config-without-files/spec.md)
- [`tui-contract-test-harness`](tui-contract-test-harness/spec.md)
- [`tui-conversation-ux`](tui-conversation-ux/spec.md)
- [`tui-draft-preview`](tui-draft-preview/spec.md)
- [`tui-friendly-labels-and-settings`](tui-friendly-labels-and-settings/spec.md)
- [`tui-gateway-ownership`](tui-gateway-ownership/spec.md)
- [`tui-mouse-and-scrolling`](tui-mouse-and-scrolling/spec.md)
- [`tui-multibot-ux`](tui-multibot-ux/spec.md)
- [`tui-observability-views`](tui-observability-views/spec.md)
- [`tui-overlay-and-input-core`](tui-overlay-and-input-core/spec.md)
- [`tui-people-and-links`](tui-people-and-links/spec.md)
- [`tui-plugin-management`](tui-plugin-management/spec.md)
- [`tui-policy-inspector`](tui-policy-inspector/spec.md)
- [`tui-rbac-editor`](tui-rbac-editor/spec.md)
- [`tui-rbac-toggle-matrix`](tui-rbac-toggle-matrix/spec.md)
- [`tui-runtime-fixes`](tui-runtime-fixes/spec.md)
- [`tui-runtime-reliability`](tui-runtime-reliability/spec.md)
- [`tui-settings-interaction`](tui-settings-interaction/spec.md)
- [`tui-turn-control`](tui-turn-control/spec.md)
- [`tui-verification-harness`](tui-verification-harness/spec.md)

## 7. `lab-evaluation` (6)
Offline & live evaluation harnesses, benchmark datasets & memory comparisons, conversation samples, and multi-day lab benchmarks.

- [`benchmark-datasets`](benchmark-datasets/spec.md)
- [`benchmark-evaluation`](benchmark-evaluation/spec.md)
- [`lab-e2e-conversation-samples`](lab-e2e-conversation-samples/spec.md)
- [`lab-live-eval-hygiene`](lab-live-eval-hygiene/spec.md)
- [`memory-comparison`](memory-comparison/spec.md)
- [`multiday-chat-lab`](multiday-chat-lab/spec.md)

## 8. `protocol-and-waist2` (3)
Canonical Waist-2 JSON-RPC protocol, edge bodies contract, and standalone black-box conformance TCK.

- [`waist2-protocol`](waist2-protocol/spec.md)
- [`bodies`](bodies/spec.md)
- [`conformance-tck`](conformance-tck/spec.md)
