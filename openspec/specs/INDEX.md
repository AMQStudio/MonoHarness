# OpenSpec Domain Index

This index organizes all **47** active specifications under `openspec/specs/` into **7 canonical domains**.

Completed archives, superseded proposals, and retired TUI/Lab-only specifications live in [`openspec/legacy/README.md`](../legacy/README.md).

**Total specs indexed:** `5 + 5 + 15 + 6 + 8 + 4 + 4 = 47`

---

## 1. `core-loop-and-memory` (5)
Core event loop, replay/state transitions, chronological context assembly, hybrid recall, event-sourced working memory, skill improvement, receipt artifact spillover & tool-loop braking, capability-triggered discipline, and active-inference memory consolidation.

- [`slim-core-harness`](slim-core-harness/spec.md)
- [`context-chronological-recall-and-hygiene`](context-chronological-recall-and-hygiene/spec.md)
- [`core-sim-and-tool-reliability`](core-sim-and-tool-reliability/spec.md)
- [`proactive-group-embed-s1`](proactive-group-embed-s1/spec.md)
- [`v3-synaptic-active-inference`](v3-synaptic-active-inference/spec.md)

## 2. `valve-rbac-and-approvals` (5)
Four-door Valve enforcement, `PolicyBundle` / RBAC default-deny authorization, HITL approval governance (three approval modes: `strict`, `default`, `yolo`), and guest access policies.

- [`valve`](valve/spec.md)
- [`hitl-governance`](hitl-governance/spec.md)
- [`rbac-default-deny-and-discovery`](rbac-default-deny-and-discovery/spec.md)
- [`guest-access`](guest-access/spec.md)
- [`guest-dm-converse`](guest-dm-converse/spec.md)

## 3. `gateway-runtime-and-config` (15)
Single-owner Gateway runtime, lean kernel boundaries, workspace pruning, multi-soul isolation & privacy erasure, multi-body daemon orchestration, TOML configuration & live reload, declarative `config.schema` registry, agent config concierge capabilities (including IANA-timezone schedule management & read-only subscription info), people/identity stability, release integrity, and runtime hardening.

- [`gateway`](gateway/spec.md)
- [`gateway-admin`](gateway-admin/spec.md)
- [`gateway-multi-body-daemon`](gateway-multi-body-daemon/spec.md)
- [`harness-architecture`](harness-architecture/spec.md)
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
- [`workspace-pruning`](workspace-pruning/spec.md)

## 4. `providers-and-embedders` (6)
Model provider registry (`models.toml`, 27 presets), multi-dialect wire adapters, per-provider secrets, enabled providers, model and reasoning-effort discovery, model picker/login, purpose-based routing & usage tracking, and multi-route fallback circuit breakers.

- [`model-picker-login`](model-picker-login/spec.md)
- [`model-provider-catalog`](model-provider-catalog/spec.md)
- [`model-purposes-and-usage`](model-purposes-and-usage/spec.md)
- [`provider-config-cleanup`](provider-config-cleanup/spec.md)
- [`provider-fallback-and-lab-sim`](provider-fallback-and-lab-sim/spec.md)
- [`provider-key-scope`](provider-key-scope/spec.md)

## 5. `plugins-and-messaging` (8)
Extension API contract, capability plugin ports, built-in workspace plugin, standalone plugin repositories, external URL plugin catalog, Telegram & WhatsApp messaging bodies, unified plugin RBAC/approval routing, and multi-agent coordination.

- [`extension-api`](extension-api/spec.md)
- [`capability-plugins-port`](capability-plugins-port/spec.md)
- [`messaging-bodies-telegram-whatsapp`](messaging-bodies-telegram-whatsapp/spec.md)
- [`unified-plugins-rbac-approvals`](unified-plugins-rbac-approvals/spec.md)
- [`multi-agent-coordination`](multi-agent-coordination/spec.md)
- [`official-plugin-marketplace`](official-plugin-marketplace/spec.md)
- [`online-plugin-marketplace`](online-plugin-marketplace/spec.md)
- [`standalone-plugin-repositories`](standalone-plugin-repositories/spec.md)

## 6. `cli-and-webui` (4)
MonoHarness WebUI-first localhost server & embedded SPA (`webui-first`, including contacts/channels messenger layout, persistent web sessions, reload restore, `ActiveTurnRegistry`, thinking UI, and `TimezonePicker`), interactive CLI, plugin lifecycle UX, and split Backend/WebUI OS background service management (`mono service`).

- [`webui-first`](webui-first/spec.md)
- [`cli`](cli/spec.md)
- [`cli-plugin-lifecycle-and-ux`](cli-plugin-lifecycle-and-ux/spec.md)
- [`cli-service-manager`](cli-service-manager/spec.md)

## 7. `protocol-and-waist2` (4)
Canonical Waist-2 JSON-RPC protocol, edge bodies contract, standalone black-box conformance TCK, and offline evaluation gates.

- [`waist2-protocol`](waist2-protocol/spec.md)
- [`bodies`](bodies/spec.md)
- [`conformance-tck`](conformance-tck/spec.md)
- [`eval-gates`](eval-gates/spec.md)
