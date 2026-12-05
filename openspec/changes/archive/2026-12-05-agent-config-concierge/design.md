# Design

## Context

See `proposal.md` for motivation and scope. Assumes Change 2 (`schema-driven-config-and-tui`) is archived first, providing:
- `crates/gateway/src/config_schema.rs` (`ConfigSchema`, `SettingDescriptor`, `SettingKind`, `SettingTier`, `ApplyMode`),
- `crates/gateway/src/plugin_presets.rs`,
- live hot-reload for `soul.*` and all 8 `[valve]` rule toggles plus schema-derived `ReloadReport::restart_required` (from Changes 1 & 2),
- existing out-of-band HITL approval infrastructure (`PendingApproval`, canonical `H_act`, `state_epoch`, TTL, `approval.prompt` -> `approval/resolve`, `monoagens approvals`),
- existing cache-safe dynamic `[RUNTIME]` prompt rendering (`crates/reason/src/render.rs`, `RuntimeRenderSnapshot`).

Architectural invariants (`ARCHITECTURE.md`) preserved strictly:
- Zero changes to `ARCHITECTURE.md`, `crates/protocol`, or `crates/core`. Core sees only opaque capability IDs, `CapabilityFlags`, and Waist-2 `Receipt`s.
- Valve runs first and last in every door, deciding deterministically from structured facts (never from model prose).
- Absolute Line 1 (`cvc5`-verified): `flags.identity_changing = true` is owner-only (`R3` hard refuse for non-owners).
- Absolute Line 2 (`VisibleScope`, `Δ_NI = 0`): Owner runtime topology and config never leak into non-owner wakes.
- Zero plaintext secret values ever enter prompts, tool outputs, logs, or receipts.

## Goals / Non-Goals

**Goals:**
- Give the reasoning model concise, up-to-date, owner-scoped self-awareness in `[RUNTIME]` so it can immediately explain active settings, plugin readiness failures, Valve holds/refusals, and guest access rules in plain language.
- Register a built-in in-process Waist-2 capability body in `crates/gateway` providing 6 schema-driven concierge capabilities (`system.config_inspect`, `system.status_diagnose`, `system.config_set`, `system.plugin_manage`, `system.rbac_manage`, `system.people_manage`).
- Enforce deterministic, tamper-proof Valve gating: Line 1 owner-only + 3-door taint quarantine on all mutating concierge capabilities, mandatory out-of-band `PendingApproval` on security-sensitive mutations, and prompt-free smooth execution on safe owner preference updates.
- Enforce zero-secret guarantees across inspection, diagnostics, and mutations with helpful next-step instructions for `/login`, `/settings`, `monoagens secret set`, and `monoagens pair`.

**Non-Goals:**
- Accepting, storing, reading, or echoing raw secrets via LLM tool calls.
- Running interactive terminal QR pairing inside an LLM tool call.
- Replacing `/settings`, `/rbac`, `/people`, or CLI commands (concierge capabilities complement them through the exact same `GatewayOwner` / `config.apply` / `PluginSupervisor` / `IdentityResolver` paths).

## Decisions

### 1. Enriched Owner-Scoped `[RUNTIME]` Card (`RuntimeRenderSnapshot` + `crates/reason/src/render.rs`)
- **Choice:** Extend `RuntimeRenderSnapshot` (populated in `GatewayModelExecutor::prepare_request` strictly when `caller_is_owner == true`) with compact, zero-secret fields:
  - `soul_timezone: Option<String>` (already available from `RenderRuntimeConfig`)
  - `plugins: Vec<RuntimePluginSummary>` (`id`, `kind`, `state`: `"running" | "stopped" | "needs_setup" | "failed"`, `needs: Vec<String>` e.g. `["pairing"]` or `["secret:TELEGRAM_BOT_TOKEN"]`, `error_summary: Option<String>`)
  - `valve_mode: Option<String>` (`"enforcing" | "partial" | "off"`), `guest_access: Option<bool>`, `valve_toggles: Option<BTreeMap<String, bool>>` (compact disabled/enabled diff or 8-flag summary)
  - `rbac_guest_can_converse: Option<bool>`, `rbac_fallback_role: Option<String>`
- Render these compactly inside the dynamic `[RUNTIME]` block (never inside `static_prefix`), keeping `static_prefix_digest` byte-identical across turns and keeping non-owner (`caller_is_owner == false`) `[RUNTIME]` completely free of owner topology, plugins, Valve internals, or RBAC details.
- **Rationale:** Gives the model immediate situational awareness for 90% of "why did X happen?" questions with ~100–200 dynamic tokens and zero extra tool calls, while preserving prompt-cache hit rates and `Δ_NI = 0`.
- **Alternative considered:** Injecting the full `monoagens.toml` into `[SELF_GUIDE]`. Rejected because it wastes tokens, busts KV-cache prefix caching on config changes, and risks leaking owner config to non-owners.

### 2. In-Process Built-In Waist-2 Concierge Body (`crates/gateway/src/concierge.rs`)
- **Choice:** Implement `ConciergeBody` as an in-process Waist-2 capability body in `crates/gateway/src/concierge.rs`, registered automatically on `BodyRouter` (`body_id = "body:gateway-concierge"`, `places = []`) during Gateway boot (for `monoagens serve`, `monoagens chat`, and TUI-hosted gateway), holding a `Weak`/shared handle to `GatewayOwner` (or a small `ConciergeRuntimePort` trait over `GatewayOwner` / `PluginSupervisor` / `IdentityResolver`).
- Declared capabilities & flags:
  | Capability ID | `read_only` | `identity_changing` | Default Access | Approval Policy (Trusted Owner) |
  |---|---|---|---|---|
  | `system.config_inspect` | `true` | `false` | Owner-only (`permission_bases` default `None`, overrideable by owner RBAC) | No prompt (`R0`) |
  | `system.status_diagnose` | `true` | `false` | Owner-only (`permission_bases` default `None`, overrideable by owner RBAC) | No prompt (`R0`) |
  | `system.config_set` | `false` | `true` | Owner-only (Line 1 `R3` for non-owners) | Safe keys: smooth allow; any security-sensitive key: mandatory `PendingApproval` |
  | `system.plugin_manage` | `false` | `true` | Owner-only (Line 1 `R3` for non-owners) | `status`/`stop`/`restart`/`disable`: smooth allow; `enable`: mandatory `PendingApproval` |
  | `system.rbac_manage` | `false` | `true` | Owner-only (Line 1 `R3` for non-owners) | Always mandatory `PendingApproval` |
  | `system.people_manage` | `false` | `true` | Owner-only (Line 1 `R3` for non-owners) | Always mandatory `PendingApproval` |
- Add curated friendly labels for all 6 `system.*` capabilities in `crates/gateway/src/capabilities.rs` so they render cleanly in `/settings` -> RBAC (with `[🔒]` lock on the 4 `identity_changing` ones) and in approval prompts.
- **Rationale:** Routing through Waist-2 guarantees Core remains 100% blind to configuration semantics, Tool RAG discovers `system.*` capabilities naturally on owner turns (while RBAC/Line 1 hides mutating ones from non-owners), and every execution flows through Valve's Action Door and emits standard event-logged `Receipt`s.
- **Alternative considered:** Intercepting special JSON commands in `crates/core` or `GatewayModelExecutor`. Rejected because it would violate `ARCHITECTURE.md` ("Core knows only opaque ids... Speaking is a capability like any other, never hard-coded") and bypass Valve's single Action Door + `H_act` approval pipeline.

### 3. Deterministic Security-Sensitivity Classification & Mandatory `PendingApproval` in Valve
- **Choice:**
  - Add `pub security_sensitive: bool` to `SettingDescriptor` in `crates/gateway/src/config_schema.rs` (and expose a pure deterministic predicate `is_security_sensitive_config_key(key: &str) -> bool` in `crates/valve` — shared or mirrored and verified by an exhaustiveness test against `config_schema` so `crates/valve` stays independent of `crates/gateway`!).
  - Which keys/actions are **security-sensitive** (mandatory out-of-band `PendingApproval` even for a `Trusted` owner with RBAC `Allow`)?
    1. `system.rbac_manage` (any action)
    2. `system.people_manage` (any action)
    3. `system.plugin_manage` when `action == "enable"` (persisting an enabled plugin that adds new tools/surfaces)
    4. `system.config_set` when ANY target key matches:
       - `valve.mode` (especially downgrading/disabling), `valve.guest_access`, or any security Valve rule toggle (`valve.cedar_abac`, `valve.line2_scope`, `valve.taint_blocking`, `valve.pending_approval`, `valve.budget_guard`, `valve.chain_brake`, `valve.proactive_cap`)
       - `rbac.*`, `roles.*`, `permission_bases.*`, `places.*`, `actor_roles.*`
       - `person.*`, `identity.*`
       - `plugins.*`
       - Any unrecognized/non-whitelisted key prefix (fail closed: unknown prefix is treated as security-sensitive, and `system.config_set` also rejects unknown keys against `config.schema`!).
  - Which keys are **safe preferences** (smooth execution for a `Trusted` owner when `tau_turn == Trusted`, still Line-1-refused for non-owners and taint-blocked when `tau_turn < Trusted`)?
    - `soul.name`, `soul.language`, `soul.timezone`, `model.provider`, `model.model`, `model.reasoning_effort`, `model.daily_token_budget`, `model.temperature`, `model.max_tokens`, `valve.quiet_hours`, `embed.*`, `runtime.*`.
  - In `crates/valve/src/valve.rs` / `crates/valve/src/approvals.rs`:
    - Before RBAC-first fast-allow returns `Allow`, check `requires_mandatory_owner_approval(action)`:
      1. If `action.capability.flags.identity_changing` and `tau_turn < Trusted` -> enforce taint quarantine (require explicit `ApprovalGrant(H_act)` or refuse per `taint_blocking` toggle) — closing any gap where RBAC-first allow could let a tainted owner turn invoke an `identity_changing` tool!
      2. If `requires_mandatory_owner_approval(action)` -> require a valid, unexpired, matching `ApprovalGrant(H_act, state_epoch)`; otherwise hold as `PendingApproval` (`ValveReasonTag::PendingApproval`) with a structured plain-language summary generated deterministically from the canonical payload (e.g., `"Change valve.guest_access -> true (enables unregistered senders as guests)"` or `"Grant guest role [agent.converse]"`).
- **Rationale:**
  - Keeps the crate dependency DAG strictly acyclic (`crates/valve` does NOT depend on `crates/gateway`), while a Gateway integration test asserts parity between `config_schema::SettingDescriptor.security_sensitive` and Valve's `is_security_sensitive_config_key`.
  - Eliminates tool-alias bypass: even if the model tries to edit `rbac.roles.guest.allow` via `system.config_set` instead of `system.rbac_manage`, Valve still inspects the structured patch keys and holds it for out-of-band `PendingApproval` bound to canonical `H_act`!
  - Preserves existing `RBAC-First` prompt-free UX for workspace/web/pdf tools and safe owner preference updates.

### 4. Secret Isolation & Guided Remediation
- **Choice:**
  - `system.config_inspect` queries `secrets::secret_presence_map(&secrets_path)` which returns only `BTreeMap<String, SecretPresence>` (`{ configured: bool, source: "secrets_file" | "env" | "none" }`) — never `SecretString` values.
  - `system.config_set` rejects any key whose `SettingDescriptor.kind` is `SettingKind::Secret` (or any key starting with `secrets.` / `providers.*.api_key` / `env.*`) with error code `SECRET_WRITE_FORBIDDEN` and a structured `remediation` payload naming `/login`, `/settings`, and `monoagens secret set`, scrubbing the rejected input so raw tokens are never echoed back into receipts or logs.
  - `system.plugin_manage` invokes Gateway's `readiness::check_plugin_readiness` before `start`/`enable`; when `NeedsSetup { needs }`, it refuses to start/enable and returns structured guidance (`"Run /settings -> Plugins -> <id>, or: monoagens secret set --env <ENV>"` / `"Run monoagens pair <id>"`).

### 5. Validation & Invariant Enforcement in `system.rbac_manage` and `system.people_manage`
- **Choice:**
  - Reuse the exact same validation logic as `/settings` -> RBAC and `/people`:
    - `system.rbac_manage`: refuses deleting any role referenced by `fallback_role` or `actor_roles`; validates tier names (`guest|member|trusted|admin|owner`) and approval modes (`yolo|default|strict|inherit`); applies via `config.apply` (`.bak` + live reload).
    - `system.people_manage`: enforces the single-owner invariant (exactly one `owner = true` person); validates `(body_id, account_id)` non-empty; routes account additions/removals via `config.apply` and bilateral link initiate/unlink via the live `IdentityResolver` seam (fixed in Change 1).

## Risks / Trade-offs

- **[Risk] Crate-boundary drift between `SettingDescriptor.security_sensitive` in `crates/gateway` and `is_security_sensitive_config_key` in `crates/valve`** → Mitigation: Add an automated test in `crates/gateway` that iterates every `SettingDescriptor` in `config_schema()` and asserts `descriptor.security_sensitive == monoagens_valve::is_security_sensitive_config_key(&descriptor.key)`.
- **[Risk] Model calling `system.config_set` with nested JSON object vs. dotted key paths** → Mitigation: Accept both flat dotted-key maps (`{"soul.language": "id"}`) and nested JSON tables (`{"soul": {"language": "id"}}`), flattening both deterministically into canonical dotted keys BEFORE Valve's `H_act` / security-sensitivity inspection (and documenting canonical dotted keys in the capability's JSON input schema so both Valve and Gateway parse identically).
- **[Risk] Non-owner turns seeing `system.*` tools in Tool RAG context and trying to call them** → Mitigation: Filter `identity_changing: true` and owner-only `system.*` capabilities out of non-owner Tool RAG disclosure (alongside Valve's hard `R3`/RBAC refusal as defense in depth).
- **[Risk] Prompt injection inside a webpage or guest message attempting to coax the owner's assistant into changing `soul.language` or `valve.mode`** → Mitigation: Valve enforces 3-door taint quarantine on ALL `identity_changing: true` capabilities whenever `tau_turn < Trusted`, even for safe preference keys.
