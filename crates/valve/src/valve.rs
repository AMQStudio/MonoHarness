//! Deterministic policy-table `Valve` implementing `monoharness_core::Doors` plus memory-write
//! enforcement, `PendingApproval` + `H_act`, 3-door taint quarantine, and quiet-hours digests.

use std::collections::{BTreeSet, HashSet};

use crate::policy::{Decision, MemoryWritePolicyAttrs, PolicyBundle};
use monoharness_core::{
    ContextPlan, ContextSlotKind, DoorDecision, Doors, DroppedContextItem, EventRecord,
    core_tool_flags,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, Audience, CapabilityFlags, CapabilityKind,
    DeclassToken, EventId, HAct, OwnerSigned, Percept, PlaceId, Taint, Time, VisibleScope,
};

use crate::approvals::{
    ApprovalGrant, ApprovalManager, ApprovalResolveError, ApprovalResolveOutcome,
    HoldRequestContext, RiskTier, classify_action_risk, compute_h_act,
    is_concierge_mutating_capability, is_concierge_readonly_capability, message_elsewhere_summary,
    only_reads, requires_mandatory_owner_approval, sign_approval_resolution,
};
use crate::config::{ValveConfig, ValveMode, ValveRuleToggle};
use crate::quiet_hours::{
    HeldDigestSchedule, ProactiveCapTracker, ProactiveEvaluation, evaluate_proactive_notification,
};
use crate::rbac::{CAP_OWNER_TELL, RbacConfig, RbacDecision, agent_converse_permitted};
use crate::reason_tags::{ValveReasonTag, build_valve_self_snapshot};
use crate::roles::compile_attested_roles;
use crate::snapshot::{MemoryWriteRequest, SpeaksElsewhere, ValveSnapshot};
use crate::taint::{
    TaintActionCheck, check_action_under_taint, combine_taint, evaluate_context_turn_taint,
    is_cross_audience_action, is_memory_write_taint_blocked,
};
use crate::verdict::{ValveAuditLog, ValveDoorKind};

/// Inbound refusal reason of a sender whom the owner wants to answer alone.
pub const NEVER_ANSWERED: &str = "never_answered";

/// Inbound refusal reason of what is only written down: messages from before a plugin was
/// connected, and what the owner wrote in that app.
pub const ONLY_RECORDED: &str = "only_recorded";

/// Inbound refusal reason while the owner talks in a chat of a connected app.
pub const OWNER_IS_TALKING: &str = "owner_is_talking";

/// Door verdict rule name recording explicit takeover and return transitions.
pub const TAKEOVER_RULE: &str = "valve.takeover";

/// Who activated an owner takeover window on a connected-app chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverSource {
    Explicit,
    OwnerReply,
}

/// Active per-conversation owner takeover window tracked inside [`Valve`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlaceTakeover {
    pub started_at: Time,
    pub expires_at: Time,
    pub duration_minutes: u32,
    pub source: TakeoverSource,
}

/// What the plugin of a connected app says about a message besides its words.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppMarks {
    /// It was written before the plugin was connected.
    pub history: bool,
    /// The owner wrote it in that app.
    pub from_me: bool,
}

impl AppMarks {
    #[must_use]
    pub fn of(percept: &Percept) -> Self {
        Self::of_place_payload(percept.place.as_str(), percept.payload.as_bytes())
    }

    #[must_use]
    pub fn of_place_payload(place: &str, payload: &[u8]) -> Self {
        if place.starts_with("web:") {
            return Self::default();
        }
        let message: serde_json::Value = serde_json::from_slice(payload).unwrap_or_default();
        let is = |mark: &str| message[mark].as_bool() == Some(true);
        Self {
            history: is("history"),
            from_me: is("from_me"),
        }
    }

    /// The owner writes in that chat right now.
    #[must_use]
    pub const fn is_owner_talking(self) -> bool {
        self.from_me && !self.history
    }
}

/// Whether `entry` is one of `ids` or the phone number in one of them, however it is written.
fn is_id_or_number(entry: &str, ids: &[&str]) -> bool {
    let entry = entry.trim();
    let digits = entry.chars().filter(char::is_ascii_digit).count();
    !entry.is_empty()
        && (ids.contains(&entry)
            || digits >= 7
                && !entry.chars().any(char::is_alphabetic)
                && ids.iter().any(|id| crate::phone::is_number_of(entry, id)))
}

fn lower_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The id in an entry such as "Board (wa:group:1)". It alone counts then, for anybody can give a
/// group of their own the same name.
#[must_use]
pub fn chat_id_in(entry: &str) -> Option<&str> {
    let (_, id) = entry.trim().strip_suffix(')')?.rsplit_once('(')?;
    id.contains(':').then_some(id)
}

/// Whether one of `list` is the chat itself, by its id or its full name, not only somebody in it.
#[must_use]
pub fn names_chat(list: &[String], percept: &Percept) -> bool {
    let message: serde_json::Value =
        serde_json::from_slice(percept.payload.as_bytes()).unwrap_or_default();
    let title = lower_words(message["chat_title"].as_str().unwrap_or_default());
    list.iter().any(|entry| match chat_id_in(entry) {
        Some(id) => id == percept.place.as_str(),
        None => {
            entry.trim() == percept.place.as_str()
                || !title.is_empty() && lower_words(entry) == title
        }
    })
}

/// Whether `entry` of `never_answer` or `always_answer` means this sender: the number in the id of the chat, however
/// it is written, the whole id, or a name: "Hasan" also means who writes as "Hasan Freon", and the
/// full name of a group means everybody in it.
fn is_meant(entry: &str, percept: &Percept) -> bool {
    let entry = entry.trim();
    if entry.is_empty() {
        return false;
    }
    if let Some(id) = chat_id_in(entry) {
        return id == percept.place.as_str();
    }
    if is_id_or_number(entry, &[percept.place.as_str(), percept.actor.as_str()]) {
        return true;
    }
    serde_json::from_slice::<serde_json::Value>(percept.payload.as_bytes())
        .ok()
        .is_some_and(|message| {
            if message
                .get("sender_phone")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|phone| is_id_or_number(entry, &[phone]))
            {
                return true;
            }
            let meant = lower_words(entry);
            let named = |key: &str| message.get(key).and_then(|n| n.as_str()).map(lower_words);
            let by =
                named("sender_name").is_some_and(|name| meant.iter().all(|w| name.contains(w)));
            !meant.is_empty() && (by || named("chat_title").is_some_and(|title| title == meant))
        })
}

/// A schedule made after reading words of others runs as untrusted later (the gateway keeps that with
/// it), so it asks when it wants to do something risky, not when it is made. Only for a schedule that
/// reports in the app itself, which the owner alone reads.
fn carries_its_own_taint(action: &Action) -> bool {
    action.capability_id.as_str() == "system.schedule_manage"
        && serde_json::from_slice::<serde_json::Value>(action.payload.as_bytes()).is_ok_and(
            |args| {
                let text = |key: &str| args.get(key).and_then(serde_json::Value::as_str);
                matches!(
                    text("action"),
                    Some("create" | "update" | "pause" | "resume")
                ) && text("place").is_none_or(|place| place.starts_with("web:"))
            },
        )
}

/// Whether one of `list` means the sender or the chat.
#[must_use]
pub fn is_named(list: &[String], percept: &Percept) -> bool {
    list.iter().any(|entry| is_meant(entry, percept))
}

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
    pending_digest_holds: Vec<HeldDigestSchedule>,
    context_turn_taint: Option<Taint>,
    /// When the owner last wrote in a chat of a connected app.
    /// Active owner takeover windows on connected-app chats.
    takeovers: std::collections::BTreeMap<PlaceId, PlaceTakeover>,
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
            pending_digest_holds: Vec::new(),
            context_turn_taint: None,
            takeovers: std::collections::BTreeMap::new(),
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
        self.sync_event_audiences(events);
        self.snapshot
            .replay_guests_from_events(events, &ActorId::new("soul"));
        self.takeovers.clear();
        let default_minutes = self.takeover_duration_minutes();
        for ev in events {
            match (&ev.kind, &ev.detail) {
                (
                    monoharness_core::EventKind::DoorVerdict,
                    Some(monoharness_core::EventDetail::DoorVerdict { rule, .. }),
                ) if rule == TAKEOVER_RULE => {
                    let Ok(body) =
                        serde_json::from_slice::<serde_json::Value>(ev.payload.as_bytes())
                    else {
                        continue;
                    };
                    match body.get("action").and_then(serde_json::Value::as_str) {
                        Some("return") | Some("expired") => {
                            self.takeovers.remove(&ev.place);
                        }
                        Some("takeover") => {
                            let duration_minutes = body
                                .get("duration_minutes")
                                .and_then(serde_json::Value::as_u64)
                                .and_then(|v| u32::try_from(v).ok())
                                .unwrap_or(default_minutes)
                                .clamp(1, 1440);
                            let started_at_ms = body
                                .get("started_at_ms")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_else(|| ev.timestamp_ms.as_millis());
                            let expires_at_ms = body
                                .get("expires_at_ms")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_else(|| {
                                    ev.timestamp_ms
                                        .as_millis()
                                        .saturating_add(u64::from(duration_minutes) * 60_000)
                                });
                            let source =
                                match body.get("source").and_then(serde_json::Value::as_str) {
                                    Some("explicit") => TakeoverSource::Explicit,
                                    _ => TakeoverSource::OwnerReply,
                                };
                            self.takeovers.insert(
                                ev.place.clone(),
                                PlaceTakeover {
                                    started_at: Time::from_millis(started_at_ms),
                                    expires_at: Time::from_millis(expires_at_ms),
                                    duration_minutes,
                                    source,
                                },
                            );
                        }
                        _ => {}
                    }
                }
                (monoharness_core::EventKind::Percept, _)
                    if AppMarks::of_place_payload(ev.place.as_str(), ev.payload.as_bytes())
                        .is_owner_talking() =>
                {
                    self.set_takeover(
                        ev.place.clone(),
                        ev.timestamp_ms,
                        None,
                        TakeoverSource::OwnerReply,
                    );
                }
                _ => {}
            }
        }
        self.snapshot.state_epoch
    }

    /// Configured owner takeover duration in minutes (`1..=1440`).
    #[must_use]
    pub fn takeover_duration_minutes(&self) -> u32 {
        self.config.owner_takeover_minutes.clamp(1, 1440)
    }

    /// Activates or extends owner takeover on `place` starting at `now`.
    pub fn set_takeover(
        &mut self,
        place: PlaceId,
        now: Time,
        duration_minutes: Option<u32>,
        source: TakeoverSource,
    ) -> PlaceTakeover {
        let dur = duration_minutes
            .unwrap_or_else(|| self.takeover_duration_minutes())
            .clamp(1, 1440);
        let existing_active = self
            .takeovers
            .get(&place)
            .filter(|t| now.as_millis() < t.expires_at.as_millis())
            .cloned();
        let (started_at, merged_source, merged_dur) = match existing_active {
            Some(prev) => {
                let merged_source = if prev.source == TakeoverSource::Explicit
                    || source == TakeoverSource::Explicit
                {
                    TakeoverSource::Explicit
                } else {
                    TakeoverSource::OwnerReply
                };
                let merged_dur = if duration_minutes.is_some() {
                    dur
                } else {
                    prev.duration_minutes.max(dur)
                };
                (prev.started_at, merged_source, merged_dur)
            }
            None => (now, source, dur),
        };
        let entry = PlaceTakeover {
            started_at,
            expires_at: now.saturating_add_ms(u64::from(merged_dur) * 60_000),
            duration_minutes: merged_dur,
            source: merged_source,
        };
        self.takeovers.insert(place, entry.clone());
        entry
    }

    /// Clears takeover immediately on `place`, returning the prior active entry if any.
    pub fn clear_takeover(&mut self, place: &PlaceId) -> Option<PlaceTakeover> {
        self.takeovers.remove(place)
    }

    /// Returns the active takeover entry for `place` at `now`, if unexpired.
    #[must_use]
    pub fn takeover_for(&self, place: &PlaceId, now: Time) -> Option<PlaceTakeover> {
        self.takeovers
            .get(place)
            .filter(|t| now.as_millis() < t.expires_at.as_millis())
            .cloned()
    }

    /// Earliest expiry timestamp across all tracked takeovers.
    #[must_use]
    pub fn next_takeover_expiry(&self) -> Option<Time> {
        self.takeovers.values().map(|t| t.expires_at).min()
    }

    /// Removes and returns all takeovers whose expiry timestamp is `<= now`.
    pub fn drain_expired_takeovers(&mut self, now: Time) -> Vec<(PlaceId, PlaceTakeover)> {
        let now_ms = now.as_millis();
        let expired_places: Vec<PlaceId> = self
            .takeovers
            .iter()
            .filter(|(_, t)| now_ms >= t.expires_at.as_millis())
            .map(|(p, _)| p.clone())
            .collect();
        expired_places
            .into_iter()
            .filter_map(|p| self.takeovers.remove(&p).map(|t| (p, t)))
            .collect()
    }

    /// Drops takeovers that already expired before `now` (used after startup replay).
    pub fn prune_expired_takeovers(&mut self, now: Time) {
        let now_ms = now.as_millis();
        self.takeovers
            .retain(|_, t| now_ms < t.expires_at.as_millis());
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

    /// Drains proactive notifications held during this step so the host persists them in
    /// Core's commitment book for delivery at their next digest time.
    pub fn take_pending_digest_holds(&mut self) -> Vec<HeldDigestSchedule> {
        std::mem::take(&mut self.pending_digest_holds)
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

    /// Returns the deterministic [`ValveAuditLog`].
    #[must_use]
    pub fn audit_log(&self) -> &ValveAuditLog {
        &self.audit_log
    }

    /// Evaluates the 4th door (`memory-write`).
    pub fn memory_write(&mut self, req: &mut MemoryWriteRequest) -> DoorDecision {
        let (final_decision, final_tag, rule) = self.judge_memory_write(req);

        let rule_name = decision_rule_name(&final_decision, &rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::MemoryWrite,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_event_id = req.target_event_id;
        rec.detail = "memory_write evaluated".to_owned();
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
            self.config.answer_everyone || is_named(&self.config.always_answer, percept),
        )
    }

    /// What the owner allowed, when `action` is a look into one of the owner's things for somebody
    /// they show it to.
    #[must_use]
    pub fn owner_shows(&self, action: &Action) -> Option<&crate::Share> {
        let actor = action.origin_actor.actor_id();
        if self.snapshot.is_owner(actor) {
            return None;
        }
        (self.snapshot.shown_to(actor))
            .find(|share| share.covers(action.capability_id.as_str(), action.payload.as_bytes()))
    }

    /// The role table that counts for `actor`. Somebody the owner limited gets what is for everyone
    /// (`strangers` is an empty table), whatever roles say. Without a table, other people the owner
    /// added are not limited, and strangers get what is for everyone.
    fn rules_for<'a>(
        &'a self,
        actor: Option<&ActorId>,
        strangers: &'a RbacConfig,
    ) -> Option<&'a RbacConfig> {
        if !self.config.is_rule_active(ValveRuleToggle::Rbac) {
            return None;
        }
        if actor.is_some_and(|actor| self.snapshot.limited.contains_key(actor)) {
            return Some(strangers);
        }
        self.config.rbac.as_ref().or_else(|| {
            let known = actor.is_none_or(|actor| {
                matches!(actor.as_str(), "soul" | "core")
                    || self.snapshot.is_owner(actor)
                    || self.snapshot.known_actors.contains(actor)
            });
            (!known).then_some(strangers)
        })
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
        let strangers = RbacConfig::default();
        let rbac = self.rules_for(caller.as_ref(), &strangers);
        let place = plan.place.as_ref();
        let owner = self.snapshot.owner_actor_id.as_ref();

        let is_cap_permitted = |cap: &monoharness_protocol::CapabilityDescriptor| -> bool {
            if cap.flags.gateway_internal || cap.id.as_str() == "approval.prompt" {
                return false;
            }
            if is_owner_or_internal || cap.id.as_str() == "task.report" {
                return cap.id.as_str() != CAP_OWNER_TELL;
            }
            if cap.flags.identity_changing {
                return false;
            }
            let shown = |actor: &ActorId| {
                (self.snapshot.shown_to(actor)).any(|share| share.tool == cap.id.as_str())
            };
            if caller.as_ref().is_some_and(shown) {
                return true;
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

    /// Why nobody answers this message of a connected app, without mutating takeover state.
    fn left_to_the_owner_reason(&self, percept: &Percept, now: Time) -> Option<&'static str> {
        let marks = AppMarks::of(percept);
        if marks.from_me || marks.history {
            return Some(ONLY_RECORDED);
        }
        let active = self.takeover_for(&percept.place, now)?;
        (active.source == TakeoverSource::Explicit || percept.named.is_empty())
            .then_some(OWNER_IS_TALKING)
    }

    /// Read-only inbound door decision shared by [`Self::judge_inbound`] and
    /// [`Self::would_answer_inbound`]. Keeps the exact check order and audit rule names.
    fn inbound_verdict(
        &self,
        percept: &Percept,
        now: Time,
        include_brakes: bool,
    ) -> (DoorDecision, Option<ValveReasonTag>, String) {
        if let Some(reason) = self.left_to_the_owner_reason(percept, now) {
            return (
                DoorDecision::Refuse {
                    rule: "valve.inbound.manners".to_owned(),
                    reason: reason.to_owned(),
                },
                None,
                "valve.inbound.manners".to_owned(),
            );
        }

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

        if include_brakes && self.config.is_rule_active(ValveRuleToggle::ChainBrake) {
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

        if include_brakes
            && self.config.is_rule_active(ValveRuleToggle::PeerLoopBrake)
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

        if !self.snapshot.is_owner(&percept.actor) && is_named(&self.config.never_answer, percept) {
            return (
                DoorDecision::Refuse {
                    rule: "valve.inbound.never_answer".to_owned(),
                    reason: NEVER_ANSWERED.to_owned(),
                },
                Some(ValveReasonTag::CedarDenied),
                "valve.inbound.never_answer".to_owned(),
            );
        }

        // Waking the agent is the permission `agent.converse`: registered people have it, others
        // when everyone is answered, unless a role or place rule denies it.
        if !self.agent_converse_permitted(percept) {
            return (
                DoorDecision::Refuse {
                    rule: "valve.inbound.rbac".to_owned(),
                    reason: AGENT_NOT_PERMITTED.to_owned(),
                },
                Some(ValveReasonTag::CedarDenied),
                "valve.inbound.rbac".to_owned(),
            );
        }

        (DoorDecision::Allow, None, "valve.inbound.allow".to_owned())
    }

    /// Read-only preview of whether the inbound door would answer `percept` at `now`.
    /// Calls [`Self::inbound_verdict`] without mutating takeover windows, running wake-loop
    /// brakes, propagating taint, or recording audit entries.
    #[must_use]
    pub fn would_answer_inbound(&self, percept: &Percept, now: Time) -> bool {
        matches!(
            self.inbound_verdict(percept, now, false).0,
            DoorDecision::Allow
        )
    }

    fn judge_inbound(
        &mut self,
        percept: &Percept,
    ) -> (DoorDecision, Option<ValveReasonTag>, String) {
        let marks = AppMarks::of(percept);
        if marks.is_owner_talking() {
            self.set_takeover(
                percept.place.clone(),
                self.snapshot.t_now,
                None,
                TakeoverSource::OwnerReply,
            );
        }

        let (decision, tag, rule) = self.inbound_verdict(percept, self.snapshot.t_now, true);
        if matches!(decision, DoorDecision::Allow) && rule != "valve.off" {
            // Propagate per-turn taint from admitted inbound percept across the 3-door boundary
            // without leaking stale taint permanently from earlier turns.
            self.context_turn_taint = Some(combine_taint(self.snapshot.turn_taint, percept.taint));
        }
        (decision, tag, rule)
    }

    fn judge_context(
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
            && self
                .config
                .daily_token_budget
                .is_some_and(|limit| self.snapshot.daily_tokens_used >= limit)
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

    fn judge_action(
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
            let is_automated = self
                .snapshot
                .automated_actors
                .contains(action.origin_actor.actor_id());
            if is_automated
                && action.places.iter().any(|p| {
                    self.snapshot
                        .consecutive_automated_turns_by_place
                        .get(p)
                        .copied()
                        .unwrap_or(0)
                        >= self.config.max_consecutive_automated_turns
                })
            {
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
            && self
                .config
                .daily_token_budget
                .is_some_and(|limit| self.snapshot.daily_tokens_used >= limit)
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
                || undeclared_capability_flags(action.capability_id.as_str()),
                |desc| desc.flags,
            );
        let actor = action.origin_actor.actor_id().clone();
        let roles =
            compile_attested_roles(&actor, action.places.first(), &self.snapshot, &self.config);
        // An answer that was being written when the owner said not to answer this person.
        if self.config.mode != ValveMode::Off
            && !roles.is_owner
            && action.capability_id.as_str().starts_with("chat.")
            && (self.config.never_answer.iter()).any(|entry| {
                (action.places.iter()).any(|place| is_id_or_number(entry, &[place.as_str()]))
            })
        {
            return (
                DoorDecision::Refuse {
                    rule: "valve.action.never_answer".to_owned(),
                    reason: NEVER_ANSWERED.to_owned(),
                },
                Some(ValveReasonTag::CedarDenied),
                "valve.action.never_answer".to_owned(),
            );
        }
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
        let is_embodied = self
            .snapshot
            .capabilities
            .get(&action.capability_id)
            .is_some_and(|desc| desc.sensed_effect.is_some());
        let effective_taint = combine_taint(action.taint, self.effective_turn_taint());
        let elsewhere = self
            .snapshot
            .speaks_elsewhere
            .as_ref()
            .filter(|e| e.action_id == action.action_id);
        let cross_audience = is_cross_audience_action(
            action,
            self.snapshot.active_context_audience.as_ref(),
            elsewhere,
        );
        let has_valid_declass = cross_audience && self.has_action_declass_token(action, elsewhere);
        let unauthorized_cross_audience = cross_audience && !has_valid_declass;
        // The owner can be asked in every mode. Without "require approval" only for what always
        // needs a decision: steps that must be approved, and steps after words from outside.
        let asks_every_time = self.config.is_rule_active(ValveRuleToggle::PendingApproval);
        let is_owners_work =
            roles.is_owner || self.snapshot.trusted_start.as_ref() == Some(&action.action_id);
        let can_ask = asks_every_time || (self.config.mode != ValveMode::Off && is_owners_work);
        // The owner may send something said here to another conversation, after seeing where it
        // goes and what it says. Nobody else can.
        let owner_decides_cross_audience =
            unauthorized_cross_audience && elsewhere.is_some() && is_owners_work && can_ask;

        // Going where a person or a result pointed is reading. Nothing leaves with the address.
        let reads = flags.kind == Some(CapabilityKind::Network)
            && self.snapshot.to_known_address.as_ref() == Some(&action.action_id);
        let capability = action.capability_id.as_str();
        // The core's own tools touch nothing but the notes and tasks of this turn.
        let notes = core_tool_flags(capability).is_some();
        let looks_only = roles.is_owner && only_reads(capability, action.payload.as_bytes());
        let flags = CapabilityFlags {
            kind: if reads || notes || looks_only {
                Some(CapabilityKind::Read)
            } else {
                flags.kind
            },
            identity_changing: flags.identity_changing && !looks_only,
            ..flags
        };
        // Work that the owner's assistant passed on is still the owner's: the one that does it may
        // save it after a look at its own files. Only what can be undone goes by this.
        let passed_on = flags.undoable && !flags.identity_changing && is_owners_work;
        let tier = classify_action_risk(
            flags,
            roles.is_owner || passed_on,
            unauthorized_cross_audience,
            effective_taint,
        );
        let computed_h_act = compute_h_act(action, self.snapshot.state_epoch);

        let has_valid_grant = if can_ask {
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
        // `tool.describe` answers only about capabilities this turn was already shown, and
        // `task.report` ends a task the core already let start; neither needs a role grant of its
        // own.
        let strangers = RbacConfig::default();
        let shown = self.owner_shows(action).is_some();
        let rbac_decision = if self.config.is_rule_active(ValveRuleToggle::Rbac)
            && !shown
            && !matches!(
                action.capability_id.as_str(),
                "tool.describe" | "task.report"
            ) {
            self.rules_for(Some(&actor), &strangers).map(|rbac| {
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
                flags.identity_changing,
                cross_audience && !owner_decides_cross_audience,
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

        if taint_check.is_none() && unauthorized_cross_audience && !owner_decides_cross_audience {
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

        let summary = mandatory_summary
            .clone()
            .or_else(|| owner_decides_cross_audience.then(|| message_elsewhere_summary(action)));

        // RBAC-first allow MUST NOT bypass 3-door taint quarantine for `identity_changing`
        // capabilities (prompt injection from untrusted content cannot silently reconfigure the soul).
        let carries_taint = roles.is_owner && carries_its_own_taint(action);
        if carries_taint {
            action.taint = effective_taint;
        }
        let bypass_taint_via_rbac =
            (rbac_explicitly_allowed && !flags.identity_changing) || carries_taint;
        if !bypass_taint_via_rbac && matches!(taint_check, Some(TaintActionCheck::RequireApproval))
        {
            if can_ask {
                if let Some(refused) = self.before_unread_words(action) {
                    return refused;
                }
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
                        asked_by_owner: roles.is_owner,
                        summary,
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
                && (is_trusted_owner_chain || carries_taint)
                && !requires_mandatory_hold;
        let requires_tier_hold =
            !rbac_explicitly_allowed && !is_safe_concierge_owner_mutation && tier >= RiskTier::R2;
        if can_ask
            && ((asks_every_time && requires_tier_hold)
                || requires_rbac_hold
                || requires_mandatory_hold
                || owner_decides_cross_audience)
        {
            if has_valid_grant {
                self.approvals.consume_grant(&computed_h_act);
            } else if let Some(refused) = self.before_unread_words(action) {
                return refused;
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
                        asked_by_owner: roles.is_owner,
                        summary,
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

        // 6.3 — Assistant-timezone quiet hours, proactive daily cap C_daily, and 3x/day digests
        // handed off to Core's commitment book.
        if hint.is_proactive_notification
            && (self.config.is_rule_active(ValveRuleToggle::QuietHours)
                || self.config.is_rule_active(ValveRuleToggle::ProactiveCap))
        {
            // The people it goes to; assistants who are there as well need no protection.
            let mut recipients: Vec<ActorId> = (action.audience.members.iter())
                .filter(|a| **a != self.snapshot.assistant)
                .filter(|a| !self.snapshot.automated_actors.contains(*a))
                .cloned()
                .collect();
            if recipients.is_empty() {
                recipients.push(actor.clone());
            }
            let tz_name = {
                let tz = self.snapshot.assistant_timezone.trim();
                if tz.is_empty() { "UTC" } else { tz }
            };

            match evaluate_proactive_notification(
                &recipients,
                tz_name,
                self.snapshot.t_now,
                &self.proactive_tracker,
                self.snapshot.proactive_sent_today,
                &self.config,
            ) {
                ProactiveEvaluation::AllowImmediate { local_date } => {
                    for recipient in &recipients {
                        self.proactive_tracker.record_sent(recipient, local_date);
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
                    self.pending_digest_holds.push(HeldDigestSchedule {
                        action_id: action.action_id.clone(),
                        place,
                        audience: action.audience.clone(),
                        capability_id: action.capability_id.clone(),
                        payload: action.payload.clone(),
                        scheduled_at_ms,
                        reason,
                        caused_by: Vec::new(),
                    });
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

    /// The refusal of a step that was chosen before the last words in its turn were read. To ask
    /// about it helps nobody: these words may call it off, and would wait behind the question.
    fn before_unread_words(
        &self,
        action: &Action,
    ) -> Option<(DoorDecision, Option<ValveReasonTag>, String)> {
        let rule = monoharness_core::UNREAD_MESSAGE.to_owned();
        (self.snapshot.unread_message.as_ref() == Some(&action.action_id)).then(|| {
            let decision = DoorDecision::Refuse {
                rule: rule.clone(),
                reason: "unread_message".to_owned(),
            };
            (decision, Some(ValveReasonTag::PendingApproval), rule)
        })
    }

    fn judge_memory_write(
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

    fn has_action_declass_token(
        &self,
        action: &Action,
        elsewhere: Option<&SpeaksElsewhere>,
    ) -> bool {
        let Some(owner) = self.snapshot.owner_actor_id.as_ref() else {
            return false;
        };
        let target_place = action.places.first();
        // Unknown readers cannot be covered by a token.
        let Some(reached) = elsewhere.map_or(Some(&action.audience), |e| e.readers.as_ref()) else {
            return false;
        };
        self.snapshot.logged_declass_tokens.iter().any(|signed| {
            is_valid_logged_owner_token(signed, owner, self.snapshot.t_now)
                && signed.payload.target_place.as_ref().is_none_or(|p| {
                    Some(p) == target_place && action.places.iter().all(|place| place == p)
                })
                && !reached.is_empty()
                && reached.is_subset_of(&signed.payload.target_audience)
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
        for seg in &plan.sections.transcript {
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
}

impl Doors for Valve {
    fn observe_destination(&mut self, action_id: &ActionId, readers: Option<Audience>) {
        self.snapshot.speaks_elsewhere = Some(SpeaksElsewhere {
            action_id: action_id.clone(),
            readers,
        });
    }

    fn observe_known_address(&mut self, action_id: &ActionId) {
        self.snapshot.to_known_address = Some(action_id.clone());
    }

    fn observe_trusted_start(&mut self, action_id: &ActionId) {
        self.snapshot.trusted_start = Some(action_id.clone());
    }

    fn observe_unread_message(&mut self, action_id: &ActionId) {
        self.snapshot.unread_message = Some(action_id.clone());
    }

    fn observe_item_audiences(&mut self, items: &[(EventId, Audience)]) {
        for (id, audience) in items {
            if id.as_u64() != 0 && !audience.is_empty() {
                self.snapshot.item_audiences.insert(*id, audience.clone());
            }
        }
    }

    fn inbound(&mut self, percept: &mut Percept) -> DoorDecision {
        let (final_decision, final_tag, rule) = self.judge_inbound(percept);

        let rule_name = decision_rule_name(&final_decision, &rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::Inbound,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_event_id = percept.reply_to;
        rec.detail = "inbound evaluated".to_owned();
        if final_decision == DoorDecision::Allow
            && percept.taint == Taint::Trusted
            && self.snapshot.is_owner(&percept.actor)
        {
            self.approvals.owner_spoke();
        }
        final_decision
    }

    fn context(&mut self, plan: &mut ContextPlan) -> DoorDecision {
        let (final_decision, final_tag, rule) = self.judge_context(plan);

        if let DoorDecision::Strip { removed_ids, .. } = &final_decision {
            apply_context_strip(
                plan,
                removed_ids,
                final_tag.map_or("context_stripped", ValveReasonTag::as_str),
            );
        }

        let rule_name = decision_rule_name(&final_decision, &rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::Context,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_event_id = plan.trigger_event_id;
        rec.detail = "context evaluated".to_owned();
        final_decision
    }

    fn action(&mut self, action: &mut Action) -> DoorDecision {
        let (final_decision, final_tag, rule) = self.judge_action(action);

        let rule_name = decision_rule_name(&final_decision, &rule);
        let rec = self.audit_log.record_door_decision(
            self.snapshot.log_seq,
            self.snapshot.t_now,
            ValveDoorKind::Action,
            rule_name,
            final_tag,
            &final_decision,
        );
        rec.target_action_id = Some(action.action_id.clone());
        rec.detail = "action evaluated".to_owned();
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
    plan.sections.transcript.retain(|seg| {
        let keep = seg.event_id.is_none_or(|id| !removed_set.contains(&id));
        if !keep && existing_dropped.insert((ContextSlotKind::Transcript, seg.event_id)) {
            plan.dropped_items.push(DroppedContextItem {
                slot: ContextSlotKind::Transcript,
                event_id: seg.event_id,
                estimated_bytes: seg.estimated_bytes,
                reason: reason.to_owned(),
            });
        }
        keep
    });
}

/// Flags of a capability no connected body has declared: the core's own tools and the gateway's
/// `system.*` tools are known by id, anything else counts as changing state.
fn undeclared_capability_flags(cap_id: &str) -> CapabilityFlags {
    if let Some(flags) = core_tool_flags(cap_id) {
        return flags;
    }
    CapabilityFlags {
        identity_changing: is_concierge_mutating_capability(cap_id),
        kind: is_concierge_readonly_capability(cap_id).then_some(CapabilityKind::Read),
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
