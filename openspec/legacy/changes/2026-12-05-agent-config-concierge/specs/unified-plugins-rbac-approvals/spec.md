# Spec Delta: `unified-plugins-rbac-approvals`

## MODIFIED Requirements

### Requirement: RBAC-First Action Gating and Per-Turn Taint Evaluation
When RBAC evaluates an action to `RbacDecision::Allow`, Valve SHALL execute it without spurious taint or `RiskTier::R2` holds, while still enforcing non-owner `identity_changing` (Line 1), cross-audience isolation (Line 2), `RbacDecision::Deny`/`Hold`, taint quarantine on `identity_changing` actions, and mandatory out-of-band `PendingApproval` on security-sensitive concierge mutations. Turn taint SHALL be computed strictly per `ContextPlan`.

#### Scenario: Owner and RBAC-allowed registered roles execute workspace tools from external adapters without spurious holds
- **WHEN** an `owner` (or a registered role with `allow = ["workspace.*"]` and `approval = "yolo"`) triggers `workspace.write` or `workspace.run` from an external chat adapter
- **THEN** Valve allows the action directly under `RbacDecision::Allow` instead of holding it under `taint_blocked` or `pending_approval`

#### Scenario: Untrusted turn taint does not poison subsequent clean turns
- **WHEN** an `Untrusted` percept is followed by a subsequent `Trusted` turn whose `ContextPlan` contains only `Trusted` segments
- **THEN** Valve evaluates the second turn as `Trusted` rather than retaining stale `Untrusted` taint from the earlier turn

#### Scenario: Security-sensitive owner config mutation still requires out-of-band PendingApproval
- **WHEN** a `Trusted` owner with default RBAC `Allow` triggers a security-sensitive mutation (`valve.mode = "off"`, `valve.guest_access = true`, `system.rbac_manage`, or `system.people_manage`)
- **THEN** Valve holds the action as `PendingApproval` bound to canonical `H_act` until attested out-of-band `approval/resolve` is received, while safe preference updates (such as `soul.language`) proceed without a hold
