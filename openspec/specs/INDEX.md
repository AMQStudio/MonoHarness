# OpenSpec Domain Index (Phase A — Non-Breaking)

This index organizes all **56** active specifications under `openspec/specs/` into **7 canonical domains** without renaming or moving existing spec directories while active changes still reference legacy capability paths. Physical folder consolidation (Phase B) will follow once remaining active changes archive.

**Total specs indexed:** `6 + 4 + 8 + 5 + 5 + 25 + 3 = 56`

---

## 1. `core-loop-and-memory` (6)
Core event loop, replay/state transitions, chronological context assembly, neural controller, and active-inference memory consolidation.

- [`slim-core-harness`](slim-core-harness/spec.md)
- [`context-chronological-recall-and-hygiene`](context-chronological-recall-and-hygiene/spec.md)
- [`neural-controller`](neural-controller/spec.md)
- [`neural-training-pipeline`](neural-training-pipeline/spec.md)
- [`proactive-group-embed-s1`](proactive-group-embed-s1/spec.md)
- [`v3-synaptic-active-inference`](v3-synaptic-active-inference/spec.md)

## 2. `valve-rbac-and-approvals` (4)
Four-door Valve enforcement, Cedar/RBAC default-deny authorization, HITL approval governance, and guest access policies.

- [`hitl-governance`](hitl-governance/spec.md)
- [`rbac-default-deny-and-discovery`](rbac-default-deny-and-discovery/spec.md)
- [`guest-access`](guest-access/spec.md)
- [`guest-dm-converse`](guest-dm-converse/spec.md)

## 3. `gateway-runtime-and-config` (8)
Single-owner Gateway runtime, multi-body daemon orchestration, TOML configuration & live reload, declarative `config.schema` registry, agent config concierge capabilities, people/identity stability, and runtime hardening.

- [`gateway-multi-body-daemon`](gateway-multi-body-daemon/spec.md)
- [`config-reload`](config-reload/spec.md)
- [`config-schema-registry`](config-schema-registry/spec.md)
- [`agent-config-concierge`](agent-config-concierge/spec.md)
- [`runtime-hotfixes`](runtime-hotfixes/spec.md)
- [`people-editor`](people-editor/spec.md)
- [`adapter-identity-stability`](adapter-identity-stability/spec.md)
- [`adapter-readiness`](adapter-readiness/spec.md)

## 4. `providers-and-embedders` (5)
Model provider catalog, multi-dialect wire adapters, per-provider secrets, model picker/login, and purpose-based routing & usage tracking.

- [`model-picker-login`](model-picker-login/spec.md)
- [`model-provider-catalog`](model-provider-catalog/spec.md)
- [`model-purposes-and-usage`](model-purposes-and-usage/spec.md)
- [`provider-config-cleanup`](provider-config-cleanup/spec.md)
- [`provider-key-scope`](provider-key-scope/spec.md)

## 5. `plugins-and-messaging` (5)
Capability plugin ports, canonical Waist-2 bodies (`bodies`, slated to move to `protocol-and-waist2` in Phase B), Telegram & WhatsApp messaging bodies, unified plugin RBAC/approval routing, and multi-agent coordination.

- [`bodies`](bodies/spec.md)
- [`capability-plugins-port`](capability-plugins-port/spec.md)
- [`messaging-bodies-telegram-whatsapp`](messaging-bodies-telegram-whatsapp/spec.md)
- [`unified-plugins-rbac-approvals`](unified-plugins-rbac-approvals/spec.md)
- [`multi-agent-coordination`](multi-agent-coordination/spec.md)

## 6. `cli-and-tui` (25)
Interactive CLI chat, plugin lifecycle UX, and the full interactive terminal UI (`interactive-tui` + 22 `tui-*` specifications).

- [`cli-interactive-chat`](cli-interactive-chat/spec.md)
- [`cli-plugin-lifecycle-and-ux`](cli-plugin-lifecycle-and-ux/spec.md)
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

## 7. `lab-evaluation` (3)
Offline & live evaluation harnesses, conversation samples, and multi-day lab benchmarks.

- [`lab-e2e-conversation-samples`](lab-e2e-conversation-samples/spec.md)
- [`lab-live-eval-hygiene`](lab-live-eval-hygiene/spec.md)
- [`multiday-chat-lab`](multiday-chat-lab/spec.md)

---

## Reserved for Phase B (Follow-Up Physical Consolidation)

- **8. `protocol-and-waist2` (reserved):** Will consolidate `waist2-protocol`, `bodies`, `conformance-tck`, `valve`, `gateway`, and `cli` once the active `waist-valve-and-bodies` change finishes and archives, while `lab-datasets` / `lab-memory-comparison` fold into `lab-evaluation`.
