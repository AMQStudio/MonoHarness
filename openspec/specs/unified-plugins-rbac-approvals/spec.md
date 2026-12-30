# unified-plugins-rbac-approvals Specification

## Purpose

Defines unified `[plugins.<id>]` configuration, RBAC narrowing in Valve, command registry filtering, adapter-rendered approval prompts, Plugin Metadata v2 (`icon_svg`, `config_schema`), and managed/per-assistant plugin locks.

## Requirements

### Requirement: Generic Config-Driven RBAC Narrowing in Valve
`monoharness-valve` SHALL provide a deterministic `RbacConfig` (`Guest < Member < Trusted < Admin < Owner`, named roles with `allow`/`deny` patterns, three-mode `ApprovalMode` (`yolo` / `default` / `strict`), per-place `allow`/`deny`, and permission base tiers) that strictly narrows capability and command authorization without weakening Rust-enforced Absolute Lines 1 & 2.

#### Scenario: Tiered role and place rules narrow non-owner capability access
- **WHEN** `RbacConfig` assigns an actor to a `guest` role and a capability requires `member` or is explicitly denied on the target place
- **THEN** `Valve` deterministically refuses the action while continuing to allow `owner` and permitted capabilities, and `ApprovalMode::Strict` holds permitted non-R3 actions as `PendingApproval`.

### Requirement: Unified `[plugins.<id>]` Configuration, Dependencies, and Self-Managed Plugin Configs
Gateway SHALL parse `[plugins.<id>]` (`kind = "adapter" | "capability"`, preserving `[[bodies]]` as an adapter alias), topologically resolve `dependencies` and `optional_dependencies` (including built-in `"rbac"`), skip only plugins with missing required dependencies without stopping sibling plugins, and inject `MONOHARNESS_PLUGIN_CONFIG` and `MONOHARNESS_PLUGIN_STATE_DIR` into spawned plugin processes.

#### Scenario: Missing dependency isolates only the broken plugin and injects plugin config paths
- **WHEN** Gateway boots plugins where plugin A has a missing required dependency and plugin B has `optional_dependencies = ["rbac"]`
- **THEN** plugin A is skipped with a diagnostic warning, plugin B connects cleanly with `MONOHARNESS_PLUGIN_CONFIG` pointing to `<config_dir>/plugins/<id>.toml` and `MONOHARNESS_PLUGIN_STATE_DIR` pointing to `<data_dir>/plugins/<id>`, and plugin B owns creating and reading its own config file.

### Requirement: Gateway Command Registry and RBAC-Filtered `/help`
Gateway SHALL index built-in commands (`Guest`: `/help`, `/whoami`, `/link`, `/status`, `/promises`; `Admin`: `/roles`, `/doctor`, `/usage`, `/plugins`, `/model`; owner-only: `/context`) and plugin commands from `discover._meta.commands`, answering without an LLM call and filtering by tier. Without RBAC configured, non-owners MAY run only `Guest` commands and see only `is_for_everyone` capabilities; roles MAY allow `Admin` commands by name. Plugin commands follow the same rules.

#### Scenario: `/help` indexes built-in and plugin commands filtered by caller role
- **WHEN** a `guest` actor and an `owner` actor each invoke `/help`
- **THEN** Gateway answers both without an LLM call, showing the `guest` only commands permitted for `guest` (and `is_for_everyone` capabilities when RBAC is unconfigured) while showing the `owner` all registered built-in and plugin commands.

### Requirement: Generic Adapter-Rendered Approval Prompts (`approval.prompt` -> `approval/resolve`)
Gateway SHALL support dispatching the generic `approval.prompt` capability to any adapter that declares it so the adapter renders any `PendingApproval` using its platform's native UX and returns a generic `approval/resolve` request verified by Gateway/Valve (`owner` identity, `h_act`, `state_epoch`, TTL, single settlement), with zero hardcoded scenarios in Core, Valve, Gateway, or adapters.

#### Scenario: Telegram renders native inline buttons and WhatsApp renders native emoji-reaction prompts
- **WHEN** Gateway dispatches `approval.prompt` for any held action to `body-telegram` or `body-whatsapp`
- **THEN** `body-telegram` sends native `inline_keyboard` Approve/Deny buttons and translates button `callback_query` events into `approval/resolve`, while `body-whatsapp` sends a prompt message and translates matching inbound emoji reactions into `approval/resolve`, and both bodies still pass `monoharness-conformance body --level should`.

### Requirement: RBAC-First Action Gating and Per-Turn Taint Evaluation
When RBAC evaluates an action to `RbacDecision::Allow`, Valve SHALL execute it without spurious taint or `RiskTier::R2` holds, while still enforcing non-owner `identity_changing` (Line 1), cross-audience isolation (Line 2), `RbacDecision::Deny`/`Hold`, taint quarantine on `identity_changing` actions, and mandatory out-of-band `PendingApproval` on security-sensitive concierge mutations. Turn taint SHALL be computed strictly per `ContextPlan`.

#### Scenario: Owner and RBAC-allowed registered roles execute workspace tools from external adapters without spurious holds
- **WHEN** an `owner` (or a registered role with `allow = ["workspace.*"]` and `approval = "yolo"`) triggers `workspace.write` or `workspace.run` from an external chat adapter
- **THEN** Valve allows the action directly under `RbacDecision::Allow` instead of holding it under `taint_blocked` or `pending_approval`

#### Scenario: Untrusted turn taint does not poison subsequent clean turns
- **WHEN** an `Untrusted` percept is followed by a subsequent `Trusted` turn whose `ContextPlan` contains only `Trusted` segments
- **THEN** Valve evaluates the second turn as `Trusted` rather than retaining stale `Untrusted` taint from the earlier turn

#### Scenario: Security-sensitive owner config mutation still requires out-of-band PendingApproval
- **WHEN** a `Trusted` owner with default RBAC `Allow` triggers a security-sensitive mutation (`valve.mode = "off"`, `valve.answer_everyone = true`, `system.rbac_manage`, or `system.people_manage`)
- **THEN** Valve holds the action as `PendingApproval` bound to canonical `H_act` until attested out-of-band `approval/resolve` is received, while safe preference updates (such as `soul.language`) proceed without a hold

### Requirement: Held Actions Dispatch Approval Prompts and Never Cause Silent Batch Hangs
When Valve holds an action (`ApprovalLogRecord::Held`), Gateway SHALL automatically dispatch `approval.prompt` to the active place if its adapter declares `approval.prompt`. Core SHALL only withhold same-batch communicative acts (`premature_speak_with_pending_tool`) when at least one non-communicative tool act was actually dispatched.

#### Scenario: Held tool action in a mixed batch does not leave the user in silence
- **WHEN** a `Thought` emits `[workspace.write(...), chat.speak(...)]` and Valve returns `Hold` for `workspace.write`
- **THEN** Core does not silently suppress `chat.speak` as `premature_speak_with_pending_tool`, and Gateway dispatches `approval.prompt` when the adapter supports it

### Requirement: Plugin Metadata v2 (`schema: 2`) visual descriptors and XSS validation
Plugin manifests (`plugin-metadata.json` `schema: 2`, backward-compatible with `schema: 1`) and `body/discover._meta` SHALL support `icon_svg` (sanitized self-contained `<svg ...>...</svg>` rejecting `<script>`, `<foreignObject>`, `javascript:`, and `on*`; max `16 KiB` in Gateway / `4096 B` in `mono-sdk`), `assistant_scope` (`"all_assistants"` | `"per_assistant"`), and typed `config_schema` fields (`string`, `boolean`, `number`, `select`, `secret`, `string_list`).

#### Scenario: Manifest v2 metadata is sanitized and served
- **WHEN** a plugin declares `icon_svg`, `assistant_scope`, and `config_schema`
- **THEN** Gateway validates `icon_svg` against XSS vectors and exposes all visual fields on `GET /api/plugins`

### Requirement: Managed plugin locks on `GET /api/plugins` and lifecycle endpoints
`[plugins.<id>]` SHALL expose `managed`, `runtime_managed_lifecycle`, `kind` (`"tool" | "link"`), `assistants`, `assistants_scope`, and `per_assistant` (with `inherited` per field, plus `account` and `answering_assistant` for links) on `GET /api/plugins`; `managed = true` SHALL block `stop`, `restart`, `disable`, `remove`, and `uninstall` with `403 { code: "plugin_managed" }` while allowing config updates.

#### Scenario: Managed plugin blocks removal while allowing config updates
- **WHEN** a client requests `DELETE /api/plugins/workspace` on a `managed = true` plugin
- **THEN** Gateway refuses with `403 plugin_managed`, while allowing `GET/PUT /api/plugins/workspace/config`.

### Requirement: Per-assistant plugin scoping (`?soul_id=`)
`GET /api/plugins`, `POST /api/plugins/{id}/{enable,disable}`, and `GET/PUT /api/plugins/{id}/config` SHALL support `?soul_id=`, rejecting global enable of `per_assistant` plugins with `400 { code: "plugin_scope_per_assistant_only" }`.

#### Scenario: Managed plugin blocks removal while per-assistant plugin enforces soul scoping
- **WHEN** a client requests `DELETE /api/plugins/workspace` on a `managed = true` plugin, or `POST /api/plugins/telegram/enable` without `?soul_id=`
- **THEN** Gateway refuses the first with `403 plugin_managed` and the second with `400 plugin_scope_per_assistant_only`, while allowing `POST /api/plugins/telegram/enable?soul_id=bot-2` and `GET/PUT /api/plugins/workspace/config`
