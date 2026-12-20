# Spec Delta

## ADDED Requirements

### Requirement: RBAC-First Action Gating and Per-Turn Taint Evaluation
When RBAC is configured and evaluates an action to `RbacDecision::Allow`, Valve SHALL execute the action without overriding RBAC with taint-escalation or `RiskTier::R2` holds, while still enforcing non-owner `identity_changing` (Line 1), unauthorized cross-audience (Line 2), `RbacDecision::Deny`, and `RbacDecision::Hold`. Turn taint SHALL be computed strictly per `ContextPlan` without leaking permanently across turns.

#### Scenario: Owner and RBAC-allowed registered roles execute workspace tools from external adapters without spurious holds
- **WHEN** an `owner` (or a registered role with `allow = ["workspace.*"]` and `approval = "yolo"`) triggers `workspace.write` or `workspace.run` from an external chat adapter
- **THEN** Valve allows the action directly under `RbacDecision::Allow` instead of holding it under `taint_blocked` or `pending_approval`

#### Scenario: Untrusted turn taint does not poison subsequent clean turns
- **WHEN** an `Untrusted` percept is followed by a subsequent `Trusted` turn whose `ContextPlan` contains only `Trusted` segments
- **THEN** Valve evaluates the second turn as `Trusted` rather than retaining stale `Untrusted` taint from the earlier turn

### Requirement: Held Actions Dispatch Approval Prompts and Never Cause Silent Batch Hangs
When Valve holds an action (`ApprovalLogRecord::Held`), Gateway SHALL automatically dispatch `approval.prompt` to the active place if its adapter declares `approval.prompt`. Core SHALL only withhold same-batch communicative acts (`premature_speak_with_pending_tool`) when at least one non-communicative tool act was actually dispatched.

#### Scenario: Held tool action in a mixed batch does not leave the user in silence
- **WHEN** a `Thought` emits `[workspace.write(...), chat.speak(...)]` and Valve returns `Hold` for `workspace.write`
- **THEN** Core does not silently suppress `chat.speak` as `premature_speak_with_pending_tool`, and Gateway dispatches `approval.prompt` when the adapter supports it
