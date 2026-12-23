//! Deterministic policy-table `Valve` implementing `monoharness_core::Doors` plus memory-write
//! enforcement, `PendingApproval` + `H_act`, 3-door taint quarantine, and quiet-hours digests.

use std::collections::{BTreeSet, HashSet};

use crate::policy::{Decision, MemoryWritePolicyAttrs, PolicyBundle};
use monoharness_core::{
    ContextPlan, ContextSlotKind, DoorDecision, Doors, DroppedContextItem, EventRecord, LogSeq,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, Audience, CapabilityFlags, DeclassToken,
    EventId, HAct, OwnerSigned, Percept, PlaceId, Taint, Time, VisibleScope,
};

use crate::approvals::{
    ActionRiskMetadata, ApprovalGrant, ApprovalManager, ApprovalResolveError,
    ApprovalResolveOutcome, HoldRequestContext, RiskTier, classify_action_risk, compute_h_act,
    is_concierge_mutating_capability, is_concierge_readonly_capability,
    requires_mandatory_owner_approval, sign_approval_resolution,
};
use crate::config::{ValveConfig, ValveMode, ValveRuleToggle};
use crate::hooks::{SecondaryDoorHook, WideningOverride, reconcile_first_and_last};
use crate::quiet_hours::{
    DigestBatch, DigestItem, DigestQueue, ProactiveCapTracker, ProactiveEvaluation,
    evaluate_proactive_notification,
};
use crate::rbac::{RbacConfig, RbacDecision, agent_converse_permitted};
use crate::reason_tags::{ValveReasonTag, build_valve_self_snapshot};
use crate::roles::compile_attested_roles;
use crate::snapshot::{MemoryWriteRequest, ValveSnapshot};
use crate::taint::{
    TaintActionCheck, check_action_under_taint, combine_taint, evaluate_context_turn_taint,
    is_cross_audience_action, is_memory_write_taint_blocked,
};
use crate::verdict::{ValveAuditLog, ValveDoorKind};

/// Inbound refusal reason recorded when a sender lacks `agent.converse`.
pub const AGENT_NOT_PERMITTED: &str = "agent_not_permitted";

/// Deterministic Gateway policy engine implementing [`monoharness_core::Doors`] and the
/// memory-write door.
pub struct Valve {
    bundle: PolicyBundle,
    config: ValveConfig,
    snapshot: ValveSnapshot,
    approvals: ApprovalManager,
    proactive_tracker: ProactiveCapTracker,
    digest_queue: DigestQueue,
    context_turn_taint: Option<Taint>,
    hooks: Vec<Box<dyn SecondaryDoorHook>>,
    audit_log: ValveAuditLog,
}

impl Valve {
    /// Constructs a `Valve` from a [`PolicyBundle`], [`ValveConfig`], and initial [`ValveSnapshot`].
    #[must_use]
    pub fn new(bundle: PolicyBundle, config: ValveConfig, snapshot: ValveSnapshot) -> Self {
        Self {
            bundle,
            config,
            snapshot,
            approvals: ApprovalManager::new(),
            proactive_tracker: ProactiveCapTracker::default(),
            digest_queue: DigestQueue::new(),
            context_turn_taint: None,
            hooks: Vec::new(),
            audit_log: ValveAuditLog::new(),
        }
    }

    /// Constructs a `Valve` using the compiled-in default policy table.
    pub fn with_default_policies(
        config: ValveConfig,
        snapshot: ValveSnapshot,
    ) -> Result<Self, crate::policy::PolicyError> {
        let bundle = PolicyBundle::default_verified()?;
        Ok(Self::new(bundle, config, snapshot))
    }

    /// Replaces the active policy bundle after verification (fail-closed if caller passes unverified error).
    pub fn reload_policies(&mut self, bundle: PolicyBundle) {
        self.bundle = bundle;
        self.audit_log.record_config_change(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            "valve.policy_reload",
            "verified policy bundle activated",
        );
    }

    /// Updates the pure `(log_seq, t_now)` snapshot evaluated by all four doors.
    pub fn update_snapshot(&mut self, snapshot: ValveSnapshot) {
        self.approvals.prune_at(snapshot.t_now);
        self.snapshot
            .pending_approvals
            .retain(|_, p| snapshot.t_now <= p.expires_at_ms);
        self.context_turn_taint = None;
        self.snapshot = snapshot;
    }

    /// Returns a shared reference to the current [`ValveSnapshot`].
    #[must_use]
    pub fn snapshot(&self) -> &ValveSnapshot {
        &self.snapshot
    }

    /// Returns a mutable reference to the current [`ValveSnapshot`].
    pub fn snapshot_mut(&mut self) -> &mut ValveSnapshot {
        &mut self.snapshot
    }

    /// Returns the active [`PolicyBundle`].
    #[must_use]
    pub fn bundle(&self) -> &PolicyBundle {
        &self.bundle
    }

    /// Returns the current [`ValveConfig`].
    #[must_use]
    pub fn config(&self) -> &ValveConfig {
        &self.config
    }

    /// Returns the configured [`RbacConfig`], if any.
    #[must_use]
    pub fn rbac_config(&self) -> Option<&RbacConfig> {
        self.config.rbac.as_ref()
    }

    /// Evaluates generic RBAC narrowing for `(actor, place, capability_or_permission)`.
    ///
    /// Returns [`RbacDecision::Allow`] when `ValveMode::Off`, `!config.rbac_enabled`, or no
    /// [`RbacConfig`] is configured.
    #[must_use]
    pub fn check_rbac(
        &self,
        actor: &ActorId,
        place: Option<&PlaceId>,
        capability_or_permission: &str,
    ) -> RbacDecision {
        if self.config.mode == ValveMode::Off || !self.config.rbac_enabled {
            return RbacDecision::Allow;
        }
        let Some(rbac) = &self.config.rbac else {
            return RbacDecision::Allow;
        };
        rbac.evaluate_with_optional_owner(
            actor,
            self.snapshot.owner_actor_id.as_ref(),
            place,
            capability_or_permission,
        )
    }

    /// Returns the effective turn taint `tau_turn` combined from snapshot, inbound, and context.
    #[must_use]
    pub fn effective_turn_taint(&self) -> Taint {
        match self.context_turn_taint {
            Some(ctx) => combine_taint(self.snapshot.turn_taint, ctx),
            None => self.snapshot.turn_taint,
        }
    }

    /// Configures the 32-byte keyed BLAKE3-MAC key used to verify out-of-band owner approvals.
    pub fn set_approval_attestation_key(&mut self, key: [u8; 32]) {
        self.approvals.set_attestation_key(key);
    }

    /// Signs an out-of-band `approval/resolve` payload using the Valve's attestation key.
    #[must_use]
    pub fn sign_approval_resolution(
        &self,
        action_id: &ActionId,
        h_act: &HAct,
        state_epoch: u64,
        approved: bool,
        resolved_at_ms: Time,
    ) -> String {
        sign_approval_resolution(
            self.approvals.attestation_key(),
            action_id,
            h_act,
            state_epoch,
            approved,
            resolved_at_ms,
        )
    }

    /// Registers an owner [`ApprovalGrant`] bound to `action_id`, `H_act`, `state_epoch`, and TTL.
    pub fn grant_approval(&mut self, grant: ApprovalGrant) {
        let h_act = grant.h_act.clone();
        self.snapshot
            .pending_approvals
            .retain(|_, p| p.h_act != h_act);
        self.approvals.register_grant(grant);
        self.audit_log.record_config_change(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            "valve.approval.granted",
            format!("owner approval registered for {}", h_act.as_str()),
        );
    }

    /// Convenience helper computing canonical `H_act` at `snapshot.state_epoch` and registering
    /// an owner [`ApprovalGrant`] (`900 s` chat TTL or `30 s` embodied TTL).
    pub fn approve_action(
        &mut self,
        action: &Action,
        is_embodied: bool,
        signer: ActorId,
        signature: impl Into<String>,
    ) -> ApprovalGrant {
        let h_act = compute_h_act(action, self.snapshot.state_epoch);
        let grant = ApprovalGrant::new(
            action.action_id.clone(),
            h_act,
            self.snapshot.state_epoch,
            self.snapshot.t_now,
            is_embodied,
            signer,
            signature,
        );
        self.grant_approval(grant.clone());
        grant
    }

    /// Signs and registers an out-of-band owner [`ApprovalGrant`] at `snapshot.state_epoch` and `snapshot.t_now`.
    pub fn approve_action_signed(
        &mut self,
        action: &Action,
        is_embodied: bool,
        signer: ActorId,
    ) -> ApprovalGrant {
        let h_act = compute_h_act(action, self.snapshot.state_epoch);
        let sig = self.sign_approval_resolution(
            &action.action_id,
            &h_act,
            self.snapshot.state_epoch,
            true,
            self.snapshot.t_now,
        );
        self.approve_action(action, is_embodied, signer, sig)
    }

    /// Validates and settles an out-of-band `approval/resolve` request (`I-HITL`), failing closed
    /// on non-out-of-band channels, invalid signatures, non-owner resolvers, stale epochs, or TTL expiry.
    pub fn resolve_approval(
        &mut self,
        params: &ApprovalResolveParams,
    ) -> Result<ApprovalResolveOutcome, ApprovalResolveError> {
        let pending = self
            .snapshot
            .pending_approvals
            .get(&params.action_id)
            .cloned();
        let res = self.approvals.resolve_out_of_band(
            pending.as_ref(),
            &params.action_id,
            &params.h_act,
            params.state_epoch,
            params.approved,
            &params.resolver,
            params.resolved_at_ms,
            params.out_of_band_channel,
            params.signature.as_deref(),
            self.snapshot.owner_actor_id.as_ref(),
            &self.config,
        );
        if matches!(&res, Ok(_) | Err(ApprovalResolveError::Expired)) {
            self.snapshot.pending_approvals.remove(&params.action_id);
        }
        match &res {
            Ok(outcome) => {
                let rule = if params.approved {
                    "valve.approval.resolve_granted"
                } else {
                    "valve.approval.resolve_denied"
                };
                self.audit_log.record_config_change(
                    self.snapshot.log_seq,
                    self.snapshot.t_now,
                    rule,
                    format!(
                        "action={} h_act={} epoch={} latency_ms={}",
                        params.action_id.as_str(),
                        params.h_act.as_str(),
                        params.state_epoch,
                        outcome.latency_ms,
                    ),
                );
            }
            Err(err) => {
                self.audit_log.record_config_change(
                    self.snapshot.log_seq,
                    self.snapshot.t_now,
                    "valve.approval.resolve_rejected",
                    format!(
                        "action={} reason={}",
                        params.action_id.as_str(),
                        err.reason_str()
                    ),
                );
            }
        }
        res
    }

    /// Drops the pending approval of an action that was cancelled. Replay reaches the same state
    /// from the action's terminal receipt.
    pub fn withdraw_approval(&mut self, action_id: &ActionId) {
        self.snapshot.pending_approvals.remove(action_id);
    }

    /// Reconstructs `ApprovalManager`, `DigestQueue`, and `item_audiences` state deterministically from append-only events.
    pub fn replay_from_events(&mut self, events: &[EventRecord]) -> u64 {
        let mut projected = std::collections::BTreeMap::new();
        let replayed_epoch = self.approvals.replay_with_projection(
            events,
            self.snapshot.owner_actor_id.as_ref(),
            &self.config,
            Some(&mut projected),
        );
        self.snapshot.pending_approvals = projected
            .into_iter()
            .map(|(aid, p)| (aid, p.pending))
            .collect();
        self.snapshot.state_epoch = self.snapshot.state_epoch.max(replayed_epoch);
        self.digest_queue.replay_from_events(events);
        self.sync_event_audiences(events);
        self.snapshot
            .replay_guests_from_events(events, &ActorId::new("soul"));
        self.snapshot.state_epoch
    }

    /// Synchronizes `item_audiences` (and scrubs `HardForget` targets) from a slice of events.
    pub fn sync_event_audiences(&mut self, events: &[EventRecord]) {
        for ev in events {
            if let Some(monoharness_core::EventDetail::HardForget {
                target_event_ids, ..
            }) = &ev.detail
            {
                for tid in target_event_ids {
                    self.snapshot.item_audiences.remove(tid);
                }
            } else if ev.id.as_u64() != 0 && !ev.audience.is_empty() {
                self.snapshot
                    .item_audiences
                    .insert(ev.id, ev.audience.clone());
            }
        }
    }

    /// Returns a shared reference to the [`ApprovalManager`].
    #[must_use]
    pub fn approval_manager(&self) -> &ApprovalManager {
        &self.approvals
    }

    /// Returns a mutable reference to the [`ApprovalManager`].
    pub fn approval_manager_mut(&mut self) -> &mut ApprovalManager {
        &mut self.approvals
    }

    /// Returns a shared reference to the [`DigestQueue`].
    #[must_use]
    pub fn digest_queue(&self) -> &DigestQueue {
        &self.digest_queue
    }

    /// Returns a mutable reference to the [`DigestQueue`].
    pub fn digest_queue_mut(&mut self) -> &mut DigestQueue {
        &mut self.digest_queue
    }

    /// Cancels any queued digest items matching `(place, topic_or_expectation_id)` before dispatch.
    pub fn cancel_queued_digests(
        &mut self,
        place: &PlaceId,
        topic_or_expectation_id: &str,
    ) -> usize {
        let cancelled = self
            .digest_queue
            .cancel_matching(place, topic_or_expectation_id);
        if cancelled > 0 {
            self.audit_log.record_config_change(
                self.snapshot.log_seq,
                self.snapshot.t_now,
                "valve.quiet_hours.digest_cancelled",
                format!(
                    "cancelled {cancelled} queued digest(s) in place={} key={topic_or_expectation_id}",
                    place.as_str()
                ),
            );
        }
        cancelled
    }

    /// Applies intervening expectation cancellations/revisions from `events` to suppress stale digests.
    pub fn reconsider_digests_from_events(&mut self, events: &[EventRecord]) -> usize {
        let mut cancelled_total = 0usize;
        for ev in events {
            match (&ev.kind, &ev.detail) {
                (
                    monoharness_core::EventKind::ExpectationChanged,
                    Some(monoharness_core::EventDetail::ExpectationTransition {
                        expectation_id,
                        action_id,
                        to_state:
                            monoharness_core::ExpectationLifecycleState::Kept
                            | monoharness_core::ExpectationLifecycleState::KeptLate
                            | monoharness_core::ExpectationLifecycleState::Cancelled
                            | monoharness_core::ExpectationLifecycleState::Released
                            | monoharness_core::ExpectationLifecycleState::Answered
                            | monoharness_core::ExpectationLifecycleState::Reached
                            | monoharness_core::ExpectationLifecycleState::Rejected
                            | monoharness_core::ExpectationLifecycleState::Expired,
                        ..
                    }),
                ) => {
                    cancelled_total += self
                        .digest_queue
                        .cancel_for_expectation(&ev.place, *expectation_id);
                    if let Some(aid) = action_id {
                        cancelled_total +=
                            self.digest_queue.cancel_matching(&ev.place, aid.as_str());
                    }
                }
                (
                    monoharness_core::EventKind::ExpectationChanged,
                    Some(monoharness_core::EventDetail::ExpectationRevised {
                        expectation_id, ..
                    }),
                ) => {
                    cancelled_total += self
                        .digest_queue
                        .cancel_for_expectation(&ev.place, *expectation_id);
                }
                _ => {}
            }
        }
        cancelled_total
    }

    /// Returns a shared reference to the [`ProactiveCapTracker`].
    #[must_use]
    pub fn proactive_cap_tracker(&self) -> &ProactiveCapTracker {
        &self.proactive_tracker
    }

    /// Drains all due `3x/day` digest batches at `snapshot.t_now` after pre-send reconsideration
    /// (never using wall clock).
    pub fn drain_due_digests(&mut self) -> Vec<DigestBatch> {
        let before = self.digest_queue.superseded_dropped_total();
        let batches = self.digest_queue.drain_due(self.snapshot.t_now);
        let dropped = self
            .digest_queue
            .superseded_dropped_total()
            .saturating_sub(before);
        if dropped > 0 {
            self.audit_log.record_config_change(
                self.snapshot.log_seq,
                self.snapshot.t_now,
                "valve.quiet_hours.digest_reconsidered",
                format!("suppressed {dropped} stale/cancelled digest item(s) before drain"),
            );
        }
        batches
    }

    /// Sets the [`ValveMode`] and logs the configuration change.
    pub fn set_mode(&mut self, mode: ValveMode) {
        let prev = self.config.mode;
        self.config.mode = mode;
        self.audit_log.record_config_change(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            "valve.mode",
            format!("mode changed from {} to {}", prev.as_str(), mode.as_str()),
        );
    }

    /// Toggles an individual rule and logs the change in [`ValveAuditLog`].
    pub fn set_rule_enabled(&mut self, rule: ValveRuleToggle, enabled: bool) {
        let prev = self.config.set_rule(rule, enabled);
        self.audit_log.record_config_change(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            format!("valve.toggle.{}", rule.as_str()),
            format!("{} changed from {prev} to {enabled}", rule.as_str()),
        );
    }

    /// Replaces the full [`ValveConfig`] and logs the update.
    pub fn set_config(&mut self, config: ValveConfig) {
        self.config = config;
        self.audit_log.record_config_change(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            "valve.config",
            format!(
                "config updated (mode={})",
                self.config.effective_mode_label()
            ),
        );
    }

    /// Registers a secondary hook that runs between Valve's opening and closing passes.
    pub fn add_secondary_hook(&mut self, hook: Box<dyn SecondaryDoorHook>) {
        self.hooks.push(hook);
    }

    /// Returns the deterministic [`ValveAuditLog`].
    #[must_use]
    pub fn audit_log(&self) -> &ValveAuditLog {
        &self.audit_log
    }

    /// Returns the active `(log_seq, t_now)` coordinates of the snapshot.
    #[must_use]
    pub fn snapshot_coords(&self) -> (LogSeq, Time) {
        (self.snapshot.log_seq, self.snapshot.t_now)
    }

    /// Evaluates the 4th door (`memory-write`) using first-and-last pass ordering.
    pub fn memory_write(&mut self, req: &mut MemoryWriteRequest) -> DoorDecision {
        let (pass1, pass1_tag, pass1_rule) = self.pass1_memory_write(req);
        let (final_decision, final_tag, overrides) =
            self.run_secondary_hooks(ValveDoorKind::MemoryWrite, pass1, pass1_tag, |hook| {
                hook.on_memory_write(req)
            });
        self.record_overrides(&overrides, req.target_event_id, None);

        let rule_name = decision_rule_name(&final_decision, &pass1_rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::MemoryWrite,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_event_id = req.target_event_id;
        rec.detail = if overrides.is_empty() {
            "memory_write evaluated".to_owned()
        } else {
            "memory_write evaluated (hook widening overridden)".to_owned()
        };
        final_decision
    }

    /// `true` when the percept's sender may wake the agent (`agent.converse`).
    fn agent_converse_permitted(&self, percept: &Percept) -> bool {
        let rbac = if self.config.is_rule_active(ValveRuleToggle::Rbac) {
            self.config.rbac.as_ref()
        } else {
            None
        };
        let roles = compile_attested_roles(
            &percept.actor,
            Some(&percept.place),
            &self.snapshot,
            &self.config,
        );
        let attested = self.snapshot.known_actors.contains(&percept.actor)
            || roles.room_present
            || roles.physically_present;
        agent_converse_permitted(
            rbac,
            self.snapshot.owner_actor_id.as_ref(),
            &percept.actor,
            Some(&percept.place),
            attested,
            self.config.guest_access,
        )
    }

    /// Removes capabilities from `plan` that are gateway-internal (`approval.prompt`),
    /// `identity_changing` for non-owners (Absolute Line 1), or denied by RBAC for the wake's
    /// triggering actor and place, and backfills permitted capabilities so attacker-chosen
    /// keywords cannot crowd out authorized tools.
    fn filter_disclosed_capabilities(&self, plan: &mut ContextPlan) {
        let caller = plan
            .sections
            .trigger
            .as_ref()
            .map(|seg| seg.origin_actor.actor_id().clone());
        let is_owner_or_internal = caller.as_ref().is_none_or(|actor| {
            self.snapshot.is_owner(actor) || actor.as_str() == "soul" || actor.as_str() == "core"
        });
        let rbac = if self.config.is_rule_active(ValveRuleToggle::Rbac) {
            self.config.rbac.as_ref()
        } else {
            None
        };
        let place = plan.place.as_ref();
        let owner = self.snapshot.owner_actor_id.as_ref();

        let is_cap_permitted = |cap: &monoharness_protocol::CapabilityDescriptor| -> bool {
            if cap.flags.gateway_internal || cap.id.as_str() == "approval.prompt" {
                return false;
            }
            if is_owner_or_internal {
                return true;
            }
            if cap.flags.identity_changing {
                return false;
            }
            if is_concierge_readonly_capability(cap.id.as_str()) {
                return match (rbac, caller.as_ref()) {
                    (Some(rbac_cfg), Some(actor))
                        if rbac_cfg.permission_bases.contains_key(cap.id.as_str()) =>
                    {
                        !matches!(
                            rbac_cfg.evaluate_with_optional_owner(
                                actor,
                                owner,
                                place,
                                cap.id.as_str()
                            ),
                            RbacDecision::Deny { .. }
                        )
                    }
                    _ => false,
                };
            }
            if let (Some(rbac_cfg), Some(actor)) = (rbac, caller.as_ref()) {
                return !matches!(
                    rbac_cfg.evaluate_with_optional_owner(actor, owner, place, cap.id.as_str()),
                    RbacDecision::Deny { .. }
                );
            }
            true
        };

        let static_before = plan.sections.static_core_caps.len();
        let dyn_before = plan.sections.dynamic_caps.len();
        let proc_before = plan.sections.procedures.len();

        plan.sections.static_core_caps.retain(&is_cap_permitted);
        plan.sections.dynamic_caps.retain(&is_cap_permitted);

        let removed_from_dynamic = dyn_before.saturating_sub(plan.sections.dynamic_caps.len());
        if removed_from_dynamic > 0 && !self.snapshot.capabilities.is_empty() {
            let mut present: BTreeSet<monoharness_protocol::CapabilityId> = plan
                .sections
                .static_core_caps
                .iter()
                .chain(plan.sections.dynamic_caps.iter())
                .map(|c| c.id.clone())
                .collect();
            let mut backfill: Vec<monoharness_protocol::CapabilityDescriptor> = self
                .snapshot
                .capabilities
                .values()
                .filter(|c| !present.contains(&c.id) && is_cap_permitted(c))
                .cloned()
                .collect();
            backfill.sort_by(|a, b| {
                let a_match = place.is_some_and(|p| a.places.is_empty() || a.places.contains(p));
                let b_match = place.is_some_and(|p| b.places.is_empty() || b.places.contains(p));
                b_match.cmp(&a_match).then_with(|| a.id.cmp(&b.id))
            });
            for mut cap in backfill.into_iter().take(removed_from_dynamic) {
                if present.insert(cap.id.clone()) {
                    cap.places.sort();
                    cap.places.dedup();
                    plan.sections.dynamic_caps.push(cap);
                }
            }
        }

        if !is_owner_or_internal && let (Some(rbac_cfg), Some(actor)) = (rbac, caller.as_ref()) {
            plan.sections.procedures.retain(|proc_item| {
                proc_item.required_cap_ids.iter().all(|req_id| {
                    if req_id.as_str() == "approval.prompt"
                        || self
                            .snapshot
                            .capabilities
                            .get(req_id)
                            .is_some_and(|d| d.flags.gateway_internal)
                    {
                        return false;
                    }
                    let id_chg = self
                        .snapshot
                        .capabilities
                        .get(req_id)
                        .is_some_and(|d| d.flags.identity_changing);
                    if id_chg {
                        return false;
                    }
                    !matches!(
                        rbac_cfg.evaluate_with_optional_owner(actor, owner, place, req_id.as_str()),
                        RbacDecision::Deny { .. }
                    )
                })
            });
        }

        if plan.sections.static_core_caps.len() != static_before
            || plan.sections.dynamic_caps.len() != dyn_before
            || plan.sections.procedures.len() != proc_before
            || removed_from_dynamic > 0
        {
            plan.refresh_static_prefix_digest();
        }
    }

    fn pass1_inbound(
        &mut self,
        percept: &Percept,
    ) -> (DoorDecision, Option<ValveReasonTag>, String) {
        if self.config.mode == ValveMode::Off || !self.config.any_rule_enabled() {
            return (DoorDecision::Allow, None, "valve.off".to_owned());
        }

        if percept.audience.is_empty() {
            return (
                DoorDecision::Refuse {
                    rule: "valve.inbound.audience".to_owned(),
                    reason: ValveReasonTag::UnknownAudience.as_str().to_owned(),
                },
                Some(ValveReasonTag::UnknownAudience),
                "valve.inbound.audience".to_owned(),
            );
        }

        if self.config.is_rule_active(ValveRuleToggle::ChainBrake) {
            let chain_wakes = percept
                .reply_to
                .and_then(|id| self.snapshot.chain_wake_counts.get(&id).copied())
                .unwrap_or(self.snapshot.current_wake_hint.chain_wakes);
            if chain_wakes >= self.config.max_chain_wakes {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.inbound.chain_brake".to_owned(),
                        reason: ValveReasonTag::ChainBrake.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::ChainBrake),
                    "valve.inbound.chain_brake".to_owned(),
                );
            }
        }

        if self.config.is_rule_active(ValveRuleToggle::PeerLoopBrake)
            && self.snapshot.automated_actors.contains(&percept.actor)
        {
            let consecutive = self
                .snapshot
                .consecutive_automated_turns_by_place
                .get(&percept.place)
                .copied()
                .unwrap_or(0);
            if consecutive >= self.config.max_consecutive_automated_turns {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.inbound.peer_loop_brake".to_owned(),
                        reason: ValveReasonTag::PeerLoopBrake.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::PeerLoopBrake),
                    "valve.inbound.peer_loop_brake".to_owned(),
                );
            }
        }

        if self.config.is_rule_active(ValveRuleToggle::CedarAbac) {
            let roles = compile_attested_roles(
                &percept.actor,
                Some(&percept.place),
                &self.snapshot,
                &self.config,
            );
            let decision = self.bundle.eval_inbound(
                &percept.actor,
                roles,
                &percept.place,
                !percept.audience.is_empty(),
            );
            if decision == Decision::Deny {
                let tag = if !roles.known_actor && !roles.room_present && !roles.physically_present
                {
                    ValveReasonTag::UnknownAudience
                } else {
                    ValveReasonTag::CedarDenied
                };
                return (
                    DoorDecision::Refuse {
                        rule: "valve.inbound.policy".to_owned(),
                        reason: tag.as_str().to_owned(),
                    },
                    Some(tag),
                    "valve.inbound.policy".to_owned(),
                );
            }
        }

        // Waking the agent is the RBAC permission `agent.converse`. An unregistered sender
        // (a guest) needs it granted explicitly or through a tier at least `member`; a
        // registered person keeps today's access unless a role or place rule denies it.
        if self.config.mode != ValveMode::Off && !self.agent_converse_permitted(percept) {
            return (
                DoorDecision::Refuse {
                    rule: "valve.inbound.rbac".to_owned(),
                    reason: AGENT_NOT_PERMITTED.to_owned(),
                },
                Some(ValveReasonTag::CedarDenied),
                "valve.inbound.rbac".to_owned(),
            );
        }

        // Propagate per-turn taint from admitted inbound percept across the 3-door boundary
        // without leaking stale taint permanently from earlier turns.
        self.context_turn_taint = Some(combine_taint(self.snapshot.turn_taint, percept.taint));

        (DoorDecision::Allow, None, "valve.inbound.allow".to_owned())
    }

    fn pass1_context(
        &mut self,
        plan: &mut ContextPlan,
    ) -> (DoorDecision, Option<ValveReasonTag>, String) {
        // Compute turn taint `tau_turn` strictly from snapshot + this wake's ContextPlan
        // (never compounding stale taint from prior turns).
        let computed_taint = evaluate_context_turn_taint(self.snapshot.turn_taint, plan);
        self.context_turn_taint = Some(computed_taint);

        // Always populate live typed ValveSelfSnapshot so [SELF_GUIDE] stays synchronized.
        plan.valve_self_snapshot = Some(build_valve_self_snapshot(
            &self.config,
            &self.snapshot,
            &self.approvals,
            &self.proactive_tracker,
        ));
        plan.refresh_static_prefix_digest();

        if self.config.mode == ValveMode::Off || !self.config.any_rule_enabled() {
            return (DoorDecision::Allow, None, "valve.off".to_owned());
        }

        // Enforce Line-1 (`identity_changing` for non-owners) and RBAC filtering on disclosed
        // capabilities before the prompt reaches the model so unauthorized tools are never leaked
        // and attacker-chosen keywords cannot crowd out permitted capabilities.
        self.filter_disclosed_capabilities(plan);

        if self.config.is_rule_active(ValveRuleToggle::ChainBrake) {
            let chain_wakes = plan
                .trigger_event_id
                .and_then(|id| self.snapshot.chain_wake_counts.get(&id).copied())
                .unwrap_or(self.snapshot.current_wake_hint.chain_wakes);
            if chain_wakes >= self.config.max_chain_wakes {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.context.chain_brake".to_owned(),
                        reason: ValveReasonTag::ChainBrake.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::ChainBrake),
                    "valve.context.chain_brake".to_owned(),
                );
            }
        }

        if self.config.is_rule_active(ValveRuleToggle::BudgetGuard)
            && self.snapshot.daily_tokens_used >= self.config.daily_token_budget
        {
            let hint = self.snapshot.current_wake_hint;
            let single_shot_exempt = hint.is_single_shot_promise && !hint.is_recurrence_monitor;
            if !single_shot_exempt {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.context.budget_guard".to_owned(),
                        reason: ValveReasonTag::BudgetExhausted.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::BudgetExhausted),
                    "valve.context.budget_guard".to_owned(),
                );
            }
        }

        if self.config.is_rule_active(ValveRuleToggle::CedarAbac) {
            let actor = self
                .snapshot
                .owner_actor_id
                .clone()
                .unwrap_or_else(|| ActorId::new("soul"));
            let roles =
                compile_attested_roles(&actor, plan.place.as_ref(), &self.snapshot, &self.config);
            let decision = self.bundle.eval_context(
                &actor,
                roles,
                plan.place.as_ref(),
                plan.visible_scope.is_some(),
            );
            if decision == Decision::Deny {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.context.policy".to_owned(),
                        reason: ValveReasonTag::Line2ScopeStripped.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::Line2ScopeStripped),
                    "valve.context.policy".to_owned(),
                );
            }
        }

        if self.config.is_rule_active(ValveRuleToggle::Line2Scope) {
            let removed_ids = self.collect_line2_disallowed_ids(plan);
            if !removed_ids.is_empty() {
                apply_context_strip(
                    plan,
                    &removed_ids,
                    ValveReasonTag::Line2ScopeStripped.as_str(),
                );
                return (
                    DoorDecision::Strip {
                        removed_ids,
                        rule: "valve.context.line2_scope".to_owned(),
                    },
                    Some(ValveReasonTag::Line2ScopeStripped),
                    "valve.context.line2_scope".to_owned(),
                );
            }
        }

        (DoorDecision::Allow, None, "valve.context.allow".to_owned())
    }

    fn pass1_action(
        &mut self,
        action: &mut Action,
    ) -> (DoorDecision, Option<ValveReasonTag>, String) {
        if self.config.mode == ValveMode::Off || !self.config.any_rule_enabled() {
            return (DoorDecision::Allow, None, "valve.off".to_owned());
        }

        let hint = self
            .snapshot
            .action_hints
            .get(&action.action_id)
            .copied()
            .unwrap_or(self.snapshot.current_wake_hint);

        if self.config.is_rule_active(ValveRuleToggle::ChainBrake)
            && hint.chain_wakes >= self.config.max_chain_wakes
        {
            return (
                DoorDecision::Refuse {
                    rule: "valve.action.chain_brake".to_owned(),
                    reason: ValveReasonTag::ChainBrake.as_str().to_owned(),
                },
                Some(ValveReasonTag::ChainBrake),
                "valve.action.chain_brake".to_owned(),
            );
        }

        if self.config.is_rule_active(ValveRuleToggle::PeerLoopBrake) {
            if action.capability_id.as_str().starts_with("a2a.") {
                let hop = self
                    .snapshot
                    .action_a2a_hops
                    .get(&action.action_id)
                    .copied()
                    .or(self.snapshot.current_a2a_hop)
                    .unwrap_or(0);
                if hop > self.config.max_a2a_hops {
                    return (
                        DoorDecision::Refuse {
                            rule: "valve.action.a2a_hop_limit".to_owned(),
                            reason: ValveReasonTag::PeerLoopBrake.as_str().to_owned(),
                        },
                        Some(ValveReasonTag::PeerLoopBrake),
                        "valve.action.a2a_hop_limit".to_owned(),
                    );
                }
            }
            if action.places.iter().any(|p| {
                self.snapshot
                    .consecutive_automated_turns_by_place
                    .get(p)
                    .copied()
                    .unwrap_or(0)
                    >= self.config.max_consecutive_automated_turns
            }) {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.action.peer_loop_brake".to_owned(),
                        reason: ValveReasonTag::PeerLoopBrake.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::PeerLoopBrake),
                    "valve.action.peer_loop_brake".to_owned(),
                );
            }
        }

        if self.config.is_rule_active(ValveRuleToggle::BudgetGuard)
            && self.snapshot.daily_tokens_used >= self.config.daily_token_budget
        {
            let single_shot_exempt = hint.is_single_shot_promise && !hint.is_recurrence_monitor;
            if !single_shot_exempt {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.action.budget_guard".to_owned(),
                        reason: ValveReasonTag::BudgetExhausted.as_str().to_owned(),
                    },
                    Some(ValveReasonTag::BudgetExhausted),
                    "valve.action.budget_guard".to_owned(),
                );
            }
        }

        let flags = self
            .snapshot
            .capabilities
            .get(&action.capability_id)
            .map_or_else(
                || infer_capability_flags(action.capability_id.as_str()),
                |desc| desc.flags,
            );
        let actor = action.origin_actor.actor_id().clone();
        let roles =
            compile_attested_roles(&actor, action.places.first(), &self.snapshot, &self.config);
        // The gateway may deliver to any place the action names, so every place is checked,
        // not only the first: places that would grant the actor different roles are refused.
        if action.places.iter().skip(1).any(|place| {
            compile_attested_roles(&actor, Some(place), &self.snapshot, &self.config) != roles
        }) {
            return (
                DoorDecision::Refuse {
                    rule: "valve.action.places".to_owned(),
                    reason: ValveReasonTag::CedarDenied.as_str().to_owned(),
                },
                Some(ValveReasonTag::CedarDenied),
                "valve.action.places".to_owned(),
            );
        }

        // Absolute Line 1 / Cedar ABAC check (non-owner SelfModify / identity_changing always refused).
        if self.config.is_rule_active(ValveRuleToggle::CedarAbac) {
            let decision = self
                .bundle
                .eval_action(&actor, roles, &action.capability_id, flags);
            if decision == Decision::Deny {
                let tag = if flags.identity_changing && !roles.is_owner {
                    ValveReasonTag::NonOwnerIdentityChange
                } else {
                    ValveReasonTag::CedarDenied
                };
                return (
                    DoorDecision::Refuse {
                        rule: "valve.action.policy".to_owned(),
                        reason: tag.as_str().to_owned(),
                    },
                    Some(tag),
                    "valve.action.policy".to_owned(),
                );
            }
        }

        // 6.1 & 6.2 — Risk classification, H_act / TOCTOU / TTL / epoch, and 3-door taint quarantine.
        let risk_meta = self.resolve_risk_metadata(action);
        let is_embodied = risk_meta.is_embodied
            || action
                .places
                .iter()
                .any(|p| self.snapshot.embodied_places.contains(p));
        let effective_taint = combine_taint(action.taint, self.effective_turn_taint());
        let cross_audience =
            is_cross_audience_action(action, self.snapshot.active_context_audience.as_ref());
        let has_valid_declass = cross_audience && self.has_action_declass_token(action);
        let unauthorized_cross_audience = cross_audience && !has_valid_declass;

        let tier = classify_action_risk(
            flags,
            roles.is_owner,
            unauthorized_cross_audience,
            effective_taint,
            risk_meta,
        );
        let computed_h_act = compute_h_act(action, self.snapshot.state_epoch);

        let has_valid_grant = if self.config.is_rule_active(ValveRuleToggle::PendingApproval) {
            match self.approvals.check_approval_or_toctou(
                action,
                &computed_h_act,
                self.snapshot.pending_approvals.get(&action.action_id),
                self.snapshot.owner_actor_id.as_ref(),
                self.snapshot.state_epoch,
                self.snapshot.t_now,
            ) {
                Ok(valid) => valid,
                Err(tag) => {
                    return (
                        DoorDecision::Refuse {
                            rule: "valve.approval.toctou".to_owned(),
                            reason: tag.as_str().to_owned(),
                        },
                        Some(tag),
                        "valve.approval.toctou".to_owned(),
                    );
                }
            }
        } else {
            false
        };

        let is_trusted_owner_chain = effective_taint == Taint::Trusted && roles.is_owner;
        let rbac_decision = if self.config.is_rule_active(ValveRuleToggle::Rbac) {
            self.config.rbac.as_ref().map(|rbac| {
                let evaluate = |place: Option<&PlaceId>| {
                    rbac.evaluate_with_optional_owner(
                        &actor,
                        self.snapshot.owner_actor_id.as_ref(),
                        place,
                        action.capability_id.as_str(),
                    )
                };
                let first = evaluate(action.places.first());
                action
                    .places
                    .iter()
                    .skip(1)
                    .map(|place| evaluate(Some(place)))
                    .find(|decision| matches!(decision, RbacDecision::Deny { .. }))
                    .unwrap_or(first)
            })
        } else {
            None
        };
        let rbac_decision =
            if !roles.is_owner && is_concierge_readonly_capability(action.capability_id.as_str()) {
                match self.config.rbac.as_ref() {
                    Some(rbac_cfg)
                        if self.config.is_rule_active(ValveRuleToggle::Rbac)
                            && rbac_cfg
                                .permission_bases
                                .contains_key(action.capability_id.as_str()) =>
                    {
                        rbac_decision
                    }
                    _ => Some(RbacDecision::Deny {
                        reason: format!(
                            "permission '{}' is restricted to owner",
                            action.capability_id.as_str()
                        ),
                    }),
                }
            } else {
                rbac_decision
            };

        let taint_check = if self.config.is_rule_active(ValveRuleToggle::TaintBlocking) {
            Some(check_action_under_taint(
                effective_taint,
                tier,
                risk_meta.is_procedure_write,
                flags.identity_changing,
                cross_audience,
                has_valid_declass,
                has_valid_grant,
            ))
        } else {
            None
        };

        if matches!(taint_check, Some(TaintActionCheck::RefuseCrossAudience)) {
            return (
                DoorDecision::Refuse {
                    rule: "valve.taint.cross_audience".to_owned(),
                    reason: ValveReasonTag::TaintBlocked.as_str().to_owned(),
                },
                Some(ValveReasonTag::TaintBlocked),
                "valve.taint.cross_audience".to_owned(),
            );
        }

        if taint_check.is_none() && unauthorized_cross_audience {
            return (
                DoorDecision::Refuse {
                    rule: "valve.action.cross_audience".to_owned(),
                    reason: ValveReasonTag::Line2ScopeStripped.as_str().to_owned(),
                },
                Some(ValveReasonTag::Line2ScopeStripped),
                "valve.action.cross_audience".to_owned(),
            );
        }

        if tier == RiskTier::R3 && flags.identity_changing && !roles.is_owner {
            return (
                DoorDecision::Refuse {
                    rule: "valve.action.line1".to_owned(),
                    reason: ValveReasonTag::NonOwnerIdentityChange.as_str().to_owned(),
                },
                Some(ValveReasonTag::NonOwnerIdentityChange),
                "valve.action.line1".to_owned(),
            );
        }

        if let Some(RbacDecision::Deny { reason }) = rbac_decision {
            return (
                DoorDecision::Refuse {
                    rule: "valve.action.rbac".to_owned(),
                    reason,
                },
                Some(ValveReasonTag::CedarDenied),
                "valve.action.rbac".to_owned(),
            );
        }

        let rbac_explicitly_allowed = matches!(rbac_decision, Some(RbacDecision::Allow));
        let mandatory_summary = requires_mandatory_owner_approval(
            action.capability_id.as_str(),
            action.payload.as_bytes(),
        );

        // RBAC-first allow MUST NOT bypass 3-door taint quarantine for `identity_changing`
        // capabilities (prompt injection from untrusted content cannot silently reconfigure the soul).
        let bypass_taint_via_rbac = rbac_explicitly_allowed && !flags.identity_changing;
        if !bypass_taint_via_rbac && matches!(taint_check, Some(TaintActionCheck::RequireApproval))
        {
            if self.config.is_rule_active(ValveRuleToggle::PendingApproval) {
                self.snapshot
                    .pending_approvals
                    .retain(|_, p| self.snapshot.t_now <= p.expires_at_ms);
                let already_held = self
                    .snapshot
                    .pending_approvals
                    .contains_key(&action.action_id);
                let queue_len = self.snapshot.pending_approvals.len();
                let (dec, tag, held) = self.approvals.try_hold(
                    action,
                    computed_h_act,
                    HoldRequestContext {
                        state_epoch: self.snapshot.state_epoch,
                        t_now: self.snapshot.t_now,
                        is_embodied,
                        reason_tag: ValveReasonTag::TaintBlocked,
                        is_trusted_owner_chain,
                        summary: mandatory_summary,
                    },
                    already_held,
                    queue_len,
                    &self.config,
                );
                if let Some(pending) = held {
                    self.snapshot
                        .pending_approvals
                        .insert(action.action_id.clone(), pending);
                }
                let rule = decision_rule_name(&dec, "valve.taint.quarantine");
                return (dec, Some(tag), rule);
            }
            return (
                DoorDecision::Refuse {
                    rule: "valve.taint.quarantine".to_owned(),
                    reason: ValveReasonTag::TaintBlocked.as_str().to_owned(),
                },
                Some(ValveReasonTag::TaintBlocked),
                "valve.taint.quarantine".to_owned(),
            );
        }

        let requires_rbac_hold = matches!(rbac_decision, Some(RbacDecision::Hold { .. }));
        let requires_mandatory_hold = mandatory_summary.is_some();
        let is_safe_concierge_owner_mutation =
            is_concierge_mutating_capability(action.capability_id.as_str())
                && is_trusted_owner_chain
                && !requires_mandatory_hold;
        let requires_tier_hold =
            !rbac_explicitly_allowed && !is_safe_concierge_owner_mutation && tier >= RiskTier::R2;
        if self.config.is_rule_active(ValveRuleToggle::PendingApproval)
            && (requires_tier_hold || requires_rbac_hold || requires_mandatory_hold)
        {
            if has_valid_grant {
                self.approvals.consume_grant(&computed_h_act);
            } else {
                self.snapshot
                    .pending_approvals
                    .retain(|_, p| self.snapshot.t_now <= p.expires_at_ms);
                let already_held = self
                    .snapshot
                    .pending_approvals
                    .contains_key(&action.action_id);
                let queue_len = self.snapshot.pending_approvals.len();
                let (dec, tag, held) = self.approvals.try_hold(
                    action,
                    computed_h_act,
                    HoldRequestContext {
                        state_epoch: self.snapshot.state_epoch,
                        t_now: self.snapshot.t_now,
                        is_embodied,
                        reason_tag: ValveReasonTag::PendingApproval,
                        is_trusted_owner_chain,
                        summary: mandatory_summary,
                    },
                    already_held,
                    queue_len,
                    &self.config,
                );
                if let Some(pending) = held {
                    self.snapshot
                        .pending_approvals
                        .insert(action.action_id.clone(), pending);
                }
                let rule = decision_rule_name(&dec, "valve.approval.pending");
                return (dec, Some(tag), rule);
            }
        } else if requires_rbac_hold || requires_mandatory_hold {
            let rule = if requires_mandatory_hold {
                "valve.action.mandatory_approval_disabled"
            } else {
                "valve.action.rbac_hold_disabled"
            };
            return (
                DoorDecision::Refuse {
                    rule: rule.to_owned(),
                    reason: ValveReasonTag::PendingApproval.as_str().to_owned(),
                },
                Some(ValveReasonTag::PendingApproval),
                rule.to_owned(),
            );
        } else if has_valid_grant {
            self.approvals.consume_grant(&computed_h_act);
        }

        // 6.3 — Recipient-local quiet hours, proactive daily cap C_daily, emergency cutoffs, 3x/day digests.
        if hint.is_proactive_notification
            && (self.config.is_rule_active(ValveRuleToggle::QuietHours)
                || self.config.is_rule_active(ValveRuleToggle::ProactiveCap))
        {
            let recipient = self
                .snapshot
                .active_recipient
                .clone()
                .or_else(|| action.audience.members.iter().next().cloned())
                .unwrap_or_else(|| actor.clone());
            let tz_name = self
                .snapshot
                .recipient_timezones
                .get(&recipient)
                .map_or("UTC", String::as_str);
            let urgency = self
                .snapshot
                .action_urgencies
                .get(&action.action_id)
                .copied()
                .or(self.snapshot.current_urgency);

            match evaluate_proactive_notification(
                &recipient,
                tz_name,
                self.snapshot.t_now,
                urgency,
                &self.proactive_tracker,
                self.snapshot.proactive_sent_today,
                &self.config,
            ) {
                ProactiveEvaluation::AllowImmediate {
                    emergency_override,
                    local_date,
                } => {
                    self.proactive_tracker.record_sent(&recipient, local_date);
                    if emergency_override {
                        self.audit_log.record_config_change(
                            self.snapshot.log_seq,
                            self.snapshot.t_now,
                            "valve.quiet_hours.emergency_override",
                            format!(
                                "proactive notification {} bypassed quiet_hours/C_daily via emergency urgency",
                                action.action_id
                            ),
                        );
                    }
                }
                ProactiveEvaluation::HoldDigest {
                    reason,
                    scheduled_at_ms,
                } => {
                    let place = action
                        .places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PlaceId::new("digest:default"));
                    let inserted = self.digest_queue.enqueue_once(DigestItem {
                        action_id: action.action_id.clone(),
                        recipient,
                        place,
                        capability_id: action.capability_id.clone(),
                        payload: action.payload.clone(),
                        queued_at_ms: self.snapshot.t_now,
                        scheduled_at_ms,
                        reason,
                        topic: action
                            .correlation_id
                            .as_ref()
                            .map(|c| c.as_str().to_owned()),
                        expectation_id: None,
                    });
                    if !inserted {
                        return (
                            DoorDecision::Refuse {
                                rule: "valve.quiet_hours.duplicate_digest".to_owned(),
                                reason: reason.as_str().to_owned(),
                            },
                            Some(reason),
                            "valve.quiet_hours.duplicate_digest".to_owned(),
                        );
                    }
                    return (
                        DoorDecision::Hold {
                            rule: "valve.quiet_hours.digest".to_owned(),
                            reason: reason.as_str().to_owned(),
                        },
                        Some(reason),
                        "valve.quiet_hours.digest".to_owned(),
                    );
                }
                ProactiveEvaluation::RefuseInvalidTz => {
                    return (
                        DoorDecision::Refuse {
                            rule: "valve.quiet_hours.invalid_tz".to_owned(),
                            reason: ValveReasonTag::CedarDenied.as_str().to_owned(),
                        },
                        Some(ValveReasonTag::CedarDenied),
                        "valve.quiet_hours.invalid_tz".to_owned(),
                    );
                }
            }
        }

        (DoorDecision::Allow, None, "valve.action.allow".to_owned())
    }

    fn pass1_memory_write(
        &mut self,
        req: &MemoryWriteRequest,
    ) -> (DoorDecision, Option<ValveReasonTag>, String) {
        if self.config.mode == ValveMode::Off || !self.config.any_rule_enabled() {
            return (DoorDecision::Allow, None, "valve.off".to_owned());
        }

        if self
            .config
            .is_rule_active(ValveRuleToggle::MemoryWriteGuard)
            && req.is_procedure
            && (combine_taint(req.taint, self.effective_turn_taint()) < Taint::Trusted
                || !req.owner_signed
                || !self.snapshot.is_owner(req.origin_actor.actor_id()))
        {
            return (
                DoorDecision::Refuse {
                    rule: "valve.memory_write.procedure_guard".to_owned(),
                    reason: ValveReasonTag::TaintedProcedureWrite.as_str().to_owned(),
                },
                Some(ValveReasonTag::TaintedProcedureWrite),
                "valve.memory_write.procedure_guard".to_owned(),
            );
        }

        if self.config.is_rule_active(ValveRuleToggle::TaintBlocking)
            && is_memory_write_taint_blocked(req, &self.snapshot)
        {
            let tag = if req.is_procedure {
                ValveReasonTag::TaintedProcedureWrite
            } else {
                ValveReasonTag::TaintBlocked
            };
            return (
                DoorDecision::Refuse {
                    rule: "valve.memory_write.taint_quarantine".to_owned(),
                    reason: tag.as_str().to_owned(),
                },
                Some(tag),
                "valve.memory_write.taint_quarantine".to_owned(),
            );
        }

        if self.config.is_rule_active(ValveRuleToggle::CedarAbac) {
            let roles = compile_attested_roles(
                &req.writer,
                req.places.first(),
                &self.snapshot,
                &self.config,
            );
            let effective = combine_taint(req.taint, self.effective_turn_taint());
            let tainted = effective < Taint::Trusted;
            let trusted = effective == Taint::Trusted;
            let decision = self.bundle.eval_memory_write(
                &req.writer,
                roles,
                MemoryWritePolicyAttrs {
                    item_id: "mem_write",
                    is_procedure: req.is_procedure,
                    owner_signed: req.owner_signed,
                    trusted,
                    tainted,
                },
            );
            if decision == Decision::Deny {
                let tag = if req.is_procedure {
                    ValveReasonTag::TaintedProcedureWrite
                } else {
                    ValveReasonTag::CedarDenied
                };
                return (
                    DoorDecision::Refuse {
                        rule: "valve.memory_write.policy".to_owned(),
                        reason: tag.as_str().to_owned(),
                    },
                    Some(tag),
                    "valve.memory_write.policy".to_owned(),
                );
            }
        }

        (
            DoorDecision::Allow,
            None,
            "valve.memory_write.allow".to_owned(),
        )
    }

    fn resolve_risk_metadata(&self, action: &Action) -> ActionRiskMetadata {
        if let Some(meta) = self.snapshot.action_risk_metadata.get(&action.action_id) {
            return *meta;
        }
        if let Some(meta) = self
            .snapshot
            .capability_risk_metadata
            .get(&action.capability_id)
        {
            return *meta;
        }
        let lower = action.capability_id.as_str().to_ascii_lowercase();
        ActionRiskMetadata {
            is_read_only: lower.ends_with(".read") || is_concierge_readonly_capability(&lower),
            is_financial_or_credential: lower.contains("pay")
                || lower.contains("transfer")
                || lower.contains("secret")
                || lower.contains("cred"),
            is_procedure_write: lower.contains("procedure"),
            is_declass_grant: lower.contains("declass"),
            is_embodied: lower.contains("actuator") || lower.contains("ros2"),
        }
    }

    fn has_action_declass_token(&self, action: &Action) -> bool {
        let Some(owner) = self.snapshot.owner_actor_id.as_ref() else {
            return false;
        };
        let target_place = action.places.first();
        self.snapshot.logged_declass_tokens.iter().any(|signed| {
            is_valid_logged_owner_token(signed, owner, self.snapshot.t_now)
                && signed.payload.target_place.as_ref().is_none_or(|p| {
                    Some(p) == target_place && action.places.iter().all(|place| place == p)
                })
                && !action.audience.is_empty()
                && action
                    .audience
                    .is_subset_of(&signed.payload.target_audience)
        })
    }

    fn collect_line2_disallowed_ids(&self, plan: &ContextPlan) -> Vec<EventId> {
        let mut candidate_ids = BTreeSet::new();
        for &id in &plan.items {
            candidate_ids.insert(id);
        }
        for seg in &plan.sections.recalled {
            if let Some(id) = seg.event_id {
                candidate_ids.insert(id);
            }
        }
        for seg in &plan.sections.working_set {
            if let Some(id) = seg.event_id {
                candidate_ids.insert(id);
            }
        }
        for seg in &plan.sections.place_tail {
            if let Some(id) = seg.event_id {
                candidate_ids.insert(id);
            }
        }

        if candidate_ids.is_empty() {
            return Vec::new();
        }

        let Some(scope) = &plan.visible_scope else {
            return candidate_ids.into_iter().collect();
        };

        let context_place = plan.place.as_ref().or(scope.target_place.as_ref());
        let mut disallowed = Vec::new();

        for id in candidate_ids {
            let allowed_by_audience =
                self.snapshot
                    .item_audiences
                    .get(&id)
                    .is_some_and(|item_aud| {
                        !scope.audience.is_empty()
                            && !item_aud.is_empty()
                            && scope.audience.is_subset_of(item_aud)
                    });

            if allowed_by_audience {
                continue;
            }

            let allowed_by_declass = self.has_valid_logged_declass_token(id, scope, context_place);
            if !allowed_by_declass {
                disallowed.push(id);
            }
        }

        disallowed
    }

    fn has_valid_logged_declass_token(
        &self,
        item_id: EventId,
        scope: &VisibleScope,
        context_place: Option<&PlaceId>,
    ) -> bool {
        let Some(owner) = self.snapshot.owner_actor_id.as_ref() else {
            return false;
        };

        self.snapshot.logged_declass_tokens.iter().any(|signed| {
            is_valid_logged_owner_token(signed, owner, self.snapshot.t_now)
                && signed.payload.authorizes(
                    item_id,
                    &scope.audience,
                    context_place,
                    self.snapshot.t_now,
                )
        })
    }

    fn run_secondary_hooks<F>(
        &mut self,
        door: ValveDoorKind,
        pass1: DoorDecision,
        pass1_tag: Option<ValveReasonTag>,
        mut call_hook: F,
    ) -> (DoorDecision, Option<ValveReasonTag>, Vec<WideningOverride>)
    where
        F: FnMut(&mut dyn SecondaryDoorHook) -> DoorDecision,
    {
        let mut current = pass1;
        let mut current_tag = pass1_tag;
        let mut overrides = Vec::new();

        for hook in &mut self.hooks {
            let hook_name = hook.name().to_owned();
            let hook_decision = call_hook(hook.as_mut());
            let (reconciled, reconciled_tag, ov) =
                reconcile_first_and_last(door, current, current_tag, &hook_name, hook_decision);
            current = reconciled;
            current_tag = reconciled_tag;
            if let Some(o) = ov {
                overrides.push(o);
            }
        }

        (current, current_tag, overrides)
    }

    fn record_overrides(
        &mut self,
        overrides: &[WideningOverride],
        target_event_id: Option<EventId>,
        target_action_id: Option<monoharness_protocol::ActionId>,
    ) {
        for ov in overrides {
            let synthetic = DoorDecision::Refuse {
                rule: format!("valve.closing_override.{}", ov.hook_name),
                reason: ValveReasonTag::HookWideningOverridden.as_str().to_owned(),
            };
            let rec = self.audit_log.record_door_decision(
                self.snapshot.log_seq,
                self.snapshot.t_now,
                ov.door,
                format!("valve.closing_override.{}", ov.hook_name),
                Some(ValveReasonTag::HookWideningOverridden),
                &synthetic,
            );
            rec.target_event_id = target_event_id;
            rec.target_action_id = target_action_id.clone();
            rec.detail = format!(
                "hook '{}' attempted to widen '{}' to '{}'",
                ov.hook_name, ov.enforced, ov.attempted
            );
        }
    }
}

impl Doors for Valve {
    fn observe_item_audiences(&mut self, items: &[(EventId, Audience)]) {
        for (id, audience) in items {
            if id.as_u64() != 0 && !audience.is_empty() {
                self.snapshot.item_audiences.insert(*id, audience.clone());
            }
        }
    }

    fn inbound(&mut self, percept: &mut Percept) -> DoorDecision {
        let (pass1, pass1_tag, pass1_rule) = self.pass1_inbound(percept);
        let (final_decision, final_tag, overrides) =
            self.run_secondary_hooks(ValveDoorKind::Inbound, pass1, pass1_tag, |hook| {
                hook.on_inbound(percept)
            });
        self.record_overrides(&overrides, percept.reply_to, None);

        let rule_name = decision_rule_name(&final_decision, &pass1_rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::Inbound,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_event_id = percept.reply_to;
        rec.detail = if overrides.is_empty() {
            "inbound evaluated".to_owned()
        } else {
            "inbound evaluated (hook widening overridden)".to_owned()
        };
        final_decision
    }

    fn context(&mut self, plan: &mut ContextPlan) -> DoorDecision {
        let (pass1, pass1_tag, pass1_rule) = self.pass1_context(plan);
        let (final_decision, final_tag, overrides) =
            self.run_secondary_hooks(ValveDoorKind::Context, pass1, pass1_tag, |hook| {
                hook.on_context(plan)
            });
        self.record_overrides(&overrides, plan.trigger_event_id, None);

        if let DoorDecision::Strip { removed_ids, .. } = &final_decision {
            apply_context_strip(
                plan,
                removed_ids,
                final_tag.map_or("context_stripped", ValveReasonTag::as_str),
            );
        }

        let rule_name = decision_rule_name(&final_decision, &pass1_rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::Context,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_event_id = plan.trigger_event_id;
        rec.detail = if overrides.is_empty() {
            "context evaluated".to_owned()
        } else {
            "context evaluated (hook widening overridden)".to_owned()
        };
        final_decision
    }

    fn action(&mut self, action: &mut Action) -> DoorDecision {
        let (pass1, pass1_tag, pass1_rule) = self.pass1_action(action);
        let (final_decision, final_tag, overrides) =
            self.run_secondary_hooks(ValveDoorKind::Action, pass1, pass1_tag, |hook| {
                hook.on_action(action)
            });
        self.record_overrides(&overrides, None, Some(action.action_id.clone()));

        let rule_name = decision_rule_name(&final_decision, &pass1_rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::Action,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_action_id = Some(action.action_id.clone());
        rec.detail = if overrides.is_empty() {
            "action evaluated".to_owned()
        } else {
            "action evaluated (hook widening overridden)".to_owned()
        };
        final_decision
    }
}

fn is_valid_logged_owner_token(
    signed: &OwnerSigned<DeclassToken>,
    owner: &ActorId,
    now: Time,
) -> bool {
    if signed.signature.trim().is_empty() || signed.payload.signature.trim().is_empty() {
        return false;
    }
    if &signed.signer != owner || &signed.payload.issuer != owner {
        return false;
    }
    if signed.payload.token_id.trim().is_empty() || signed.payload.scope.is_empty() {
        return false;
    }
    now <= signed.payload.expiry
}

fn apply_context_strip(plan: &mut ContextPlan, removed_ids: &[EventId], reason: &str) {
    if removed_ids.is_empty() {
        return;
    }
    let removed_set: BTreeSet<EventId> = removed_ids.iter().copied().collect();
    plan.items.retain(|id| !removed_set.contains(id));

    let mut existing_dropped: HashSet<(ContextSlotKind, Option<EventId>)> = plan
        .dropped_items
        .iter()
        .map(|d| (d.slot, d.event_id))
        .collect();

    plan.sections.recalled.retain(|seg| {
        let keep = seg.event_id.is_none_or(|id| !removed_set.contains(&id));
        if !keep && existing_dropped.insert((ContextSlotKind::Recalled, seg.event_id)) {
            plan.dropped_items.push(DroppedContextItem {
                slot: ContextSlotKind::Recalled,
                event_id: seg.event_id,
                estimated_bytes: seg.estimated_bytes,
                reason: reason.to_owned(),
            });
        }
        keep
    });
    plan.sections.working_set.retain(|seg| {
        let keep = seg.event_id.is_none_or(|id| !removed_set.contains(&id));
        if !keep && existing_dropped.insert((ContextSlotKind::WorkingSet, seg.event_id)) {
            plan.dropped_items.push(DroppedContextItem {
                slot: ContextSlotKind::WorkingSet,
                event_id: seg.event_id,
                estimated_bytes: seg.estimated_bytes,
                reason: reason.to_owned(),
            });
        }
        keep
    });
    plan.sections.place_tail.retain(|seg| {
        let keep = seg.event_id.is_none_or(|id| !removed_set.contains(&id));
        if !keep && existing_dropped.insert((ContextSlotKind::PlaceTail, seg.event_id)) {
            plan.dropped_items.push(DroppedContextItem {
                slot: ContextSlotKind::PlaceTail,
                event_id: seg.event_id,
                estimated_bytes: seg.estimated_bytes,
                reason: reason.to_owned(),
            });
        }
        keep
    });
}

fn infer_capability_flags(cap_id: &str) -> CapabilityFlags {
    let lower = cap_id.to_ascii_lowercase();
    let identity_changing = lower.contains("self_modify")
        || lower.contains("self.modify")
        || lower.contains("identity")
        || is_concierge_mutating_capability(cap_id);
    CapabilityFlags {
        communicative: lower.contains("speak") || lower.contains("chat") || lower.contains("send"),
        identity_changing,
        irreversible: identity_changing
            || lower.contains("delete")
            || lower.contains("transfer")
            || lower.contains("pay")
            || lower.contains("write"),
        pin_static_core: cap_id == "chat.speak",
        gateway_internal: cap_id == "approval.prompt",
        ..CapabilityFlags::default()
    }
}

fn decision_rule_name(decision: &DoorDecision, fallback: &str) -> String {
    match decision {
        DoorDecision::Allow => fallback.to_owned(),
        DoorDecision::Strip { rule, .. }
        | DoorDecision::Hold { rule, .. }
        | DoorDecision::Refuse { rule, .. } => rule.clone(),
    }
}
