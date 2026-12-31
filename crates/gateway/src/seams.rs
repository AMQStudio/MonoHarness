//! Extension seams for Gateway capabilities (`4.3`, `4.4`, `4.5`, and `6.x` Valve/HITL).
//!
//! Where a seam is `None` (not wired), the corresponding capability is absent from the
//! Gateway registry with zero fake or stubbed behavior.

use core::fmt;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use monoharness_core::{
    ContextPlan, DoorDecision, DoorKind, Doors, EventDetail, EventKind, EventRecord, LogSeq,
    NoopDoors, NumericFeatures,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, ApprovalResolveResult, Audience,
    CapabilityDescriptor, EventId, OpaquePayload, OriginActor, Percept, PlaceId, Receipt,
    ReceiptOutcome, Taint, TerminationReason, Time, Waist2Error,
};
use monoharness_valve::{ApprovalLogRecord, Valve, ValveReasonTag};

/// Typed error surfaced by an attached Gateway seam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeamError {
    pub seam: &'static str,
    pub detail: String,
}

impl SeamError {
    /// Creates a new [`SeamError`].
    #[must_use]
    pub fn new(seam: &'static str, detail: impl Into<String>) -> Self {
        Self {
            seam,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SeamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "seam '{}' error: {}", self.seam, self.detail)
    }
}

impl std::error::Error for SeamError {}

/// Seam for task `6.x` (`crates/valve`): [`Doors`] plus snapshot synchronization and
/// decoupled out-of-band `approval/resolve` handling.
pub trait DoorController: Doors + Send {
    /// Synchronizes `(log_seq, now, daily_tokens_used, capabilities)` before or after turns.
    fn sync_runtime_state(
        &mut self,
        _log_seq: LogSeq,
        _now: Time,
        _daily_tokens_used: u64,
        _capabilities: &[CapabilityDescriptor],
    ) {
    }

    /// Synchronizes Core's `state_epoch` (`HardForget` counter) into the door controller.
    fn sync_state_epoch(&mut self, _state_epoch: u64) {}

    /// Lets in assistants of the same owner.
    fn admit_assistants(&mut self, _assistants: std::collections::BTreeSet<ActorId>) {}

    /// Lets in the assistant that `message` comes from when the gateway itself delivers it: such a
    /// message is the owner's or trusted, and has another origin than its sender.
    fn admit_assistant(&mut self, _message: &Percept) {}

    /// The person that this assistant works for.
    fn owner(&self) -> Option<ActorId> {
        None
    }

    /// The owner, when `action` looks at one of their things for somebody they show it to, and
    /// the assistant that has it.
    fn shown_by(&self, _action: &Action) -> Option<crate::waist2::OnBehalf> {
        None
    }

    /// Synchronizes automated peer loop state from Core into the door controller.
    fn sync_peer_loop_state(
        &mut self,
        _assistant: ActorId,
        _automated_actors: std::collections::BTreeSet<ActorId>,
        _consecutive_by_place: std::collections::BTreeMap<PlaceId, u32>,
    ) {
    }

    /// Sets the proactive/promise wake hints derived from the current turn's root cause.
    fn set_wake_hint(&mut self, _hint: monoharness_valve::WakeDispatchHint) {}

    /// Drains proactive notifications held for quiet hours or the daily cap so the host
    /// persists them in Core's commitment book.
    fn take_pending_digest_holds(&mut self) -> Vec<monoharness_valve::HeldDigestSchedule> {
        Vec::new()
    }

    /// Reconstructs persisted approval and digest state from append-only events on startup.
    fn replay_from_store_events(&mut self, _events: &[EventRecord]) {}

    /// Synchronizes newly appended event audiences into the door snapshot for `Line2Scope`.
    fn sync_item_audiences(&mut self, _events: &[EventRecord]) {}

    /// Handles Waist-2 `approval/resolve` when Valve 6.x is wired.
    ///
    /// Returning `None` indicates the approval capability is absent.
    fn resolve_approval(
        &mut self,
        _params: &ApprovalResolveParams,
    ) -> Option<Result<ApprovalResolveResult, Waist2Error>> {
        None
    }

    /// Records a fail-closed audit trace when an untrusted/in-band chat body attempts `approval/resolve`.
    fn record_in_band_rejection_audit(&mut self, _params: &ApprovalResolveParams, _detail: &str) {}

    /// Drains append-only governance events (held actions, resolutions, grant consumption, audits)
    /// to be persisted into Core's store BEFORE action re-dispatch.
    fn take_pending_approval_events(&mut self) -> Vec<EventRecord> {
        Vec::new()
    }

    /// Hot-reloads door settings (Valve mode, chain-wake cap, budget, RBAC) from a freshly
    /// validated `config`; takes effect for the next door evaluation. Returns `true` when a
    /// Valve was reloaded.
    fn reload_valve(&mut self, _config: crate::config::PolicySections<'_>) -> bool {
        false
    }

    /// Takes an approved [`Action`] ready for re-evaluation and dispatch after event persistence.
    fn take_approved_action(&mut self, _action_id: &ActionId) -> Option<Action> {
        None
    }

    /// Takes a terminal `Refused` receipt generated by an owner denial.
    fn take_pending_denial_receipt(&mut self, _action_id: &ActionId) -> Option<Receipt> {
        None
    }

    /// Actions that wait for the owner, each with the time its question runs out.
    fn approval_deadlines(&self) -> Vec<(ActionId, Time)> {
        Vec::new()
    }

    /// Withdraws the question about `action_id` and returns the refusal that ends the wait.
    fn give_up_waiting(&mut self, _action_id: &ActionId, _now: Time) -> Option<Receipt> {
        None
    }

    /// Drops the held request for an action that was cancelled, so it can no longer be approved.
    fn withdraw_approval(&mut self, _action_id: &ActionId) {}

    /// Gives the door the router, which knows what plugins attached to a conversation.
    fn attach_router(&mut self, _router: crate::waist2::BodyRouter) {}

    /// Snapshot of currently held approvals as `(action_id, h_act)` pairs, for
    /// rebuilding the dispatcher's cross-soul ownership index after replay.
    /// Default: empty (controllers without an approval manager).
    fn pending_approvals(&self) -> Vec<(ActionId, String)> {
        Vec::new()
    }

    /// Actions the owner already approved in the log (so restart recovery skips full-log replay).
    fn approved_action_ids(&self) -> Vec<ActionId> {
        Vec::new()
    }

    /// Whether this controller is backed by a live `ApprovalManager` (true for
    /// [`ValveDoorController`], false for [`NoopDoors`]).
    fn has_live_approval_manager(&self) -> bool {
        false
    }

    /// Configured owner takeover duration in minutes.
    fn takeover_duration_minutes(&self) -> u32 {
        monoharness_valve::DEFAULT_OWNER_TAKEOVER_MINUTES
    }

    /// Activates or extends owner takeover on `place`.
    fn set_takeover(
        &mut self,
        _place: PlaceId,
        _now: Time,
        _duration_minutes: Option<u32>,
        _source: monoharness_valve::TakeoverSource,
    ) -> Option<monoharness_valve::PlaceTakeover> {
        None
    }

    /// Clears owner takeover on `place`, returning the prior active entry if any.
    fn clear_takeover(&mut self, _place: &PlaceId) -> Option<monoharness_valve::PlaceTakeover> {
        None
    }

    /// Returns the active takeover entry for `place` at `now`, if unexpired.
    fn takeover_for(
        &self,
        _place: &PlaceId,
        _now: Time,
    ) -> Option<monoharness_valve::PlaceTakeover> {
        None
    }

    /// Read-only preview of whether the inbound door would answer `percept` right now.
    fn would_answer_inbound(&self, _percept: &Percept, _now: Time) -> bool {
        true
    }

    /// Earliest expiry timestamp across active takeovers.
    fn next_takeover_expiry(&self) -> Option<Time> {
        None
    }

    /// Removes and returns all takeovers whose expiry timestamp is `<= now`.
    fn drain_expired_takeovers(
        &mut self,
        _now: Time,
    ) -> Vec<(PlaceId, monoharness_valve::PlaceTakeover)> {
        Vec::new()
    }
}

impl DoorController for NoopDoors {}

/// Wraps any [`Doors`] implementation (`NoopDoors`, test guards) as a [`DoorController`].
#[derive(Debug)]
pub struct DoorsAdapter<D>(pub D);

impl<D: Doors + Send> Doors for DoorsAdapter<D> {
    fn inbound(&mut self, percept: &mut Percept) -> DoorDecision {
        self.0.inbound(percept)
    }

    fn context(&mut self, plan: &mut ContextPlan) -> DoorDecision {
        self.0.context(plan)
    }

    fn action(&mut self, action: &mut Action) -> DoorDecision {
        self.0.action(action)
    }

    fn observe_item_audiences(&mut self, items: &[(EventId, Audience)]) {
        self.0.observe_item_audiences(items);
    }

    fn observe_destination(&mut self, action_id: &ActionId, readers: Option<Audience>) {
        self.0.observe_destination(action_id, readers);
    }

    fn observe_known_address(&mut self, action_id: &ActionId) {
        self.0.observe_known_address(action_id);
    }

    fn observe_trusted_start(&mut self, action_id: &ActionId) {
        self.0.observe_trusted_start(action_id);
    }

    fn observe_unread_message(&mut self, action_id: &ActionId) {
        self.0.observe_unread_message(action_id);
    }
}

impl<D: Doors + Send> DoorController for DoorsAdapter<D> {}

/// Concrete [`DoorController`] wrapping [`Valve`] with event-sourced `ApprovalManager` /
/// `DigestQueue` replay and decoupled out-of-band `I-HITL` `approval/resolve` execution.
pub struct ValveDoorController {
    valve: Valve,
    pending_events: Vec<EventRecord>,
    approved_actions: BTreeMap<ActionId, Action>,
    approved_action_ids: Vec<ActionId>,
    held_actions: BTreeMap<ActionId, Action>,
    denial_receipts: BTreeMap<ActionId, Receipt>,
    router: Option<crate::waist2::BodyRouter>,
    /// Conversation of the action that is judged next.
    conversation: Option<(ActionId, Option<PlaceId>)>,
    /// `[[person]]` actors last applied to the snapshot, so a removed person stops being known.
    config_persons: std::collections::BTreeSet<ActorId>,
    /// Group/channel places seen during store replay (survives restart).
    replayed_group_places: std::collections::BTreeSet<String>,
    written_numbers: crate::numbers::WrittenNumbers,
}

impl fmt::Debug for ValveDoorController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValveDoorController")
            .field(
                "pending_approvals",
                &self.valve.snapshot().pending_approvals.len(),
            )
            .field("state_epoch", &self.valve.snapshot().state_epoch)
            .finish()
    }
}

impl ValveDoorController {
    /// Creates a [`ValveDoorController`] around `valve`.
    #[must_use]
    pub fn new(valve: Valve) -> Self {
        let config_persons = valve
            .snapshot()
            .known_actors
            .iter()
            .filter(|a| !valve.snapshot().is_owner(a))
            .cloned()
            .collect();
        Self {
            valve,
            pending_events: Vec::new(),
            approved_actions: BTreeMap::new(),
            approved_action_ids: Vec::new(),
            held_actions: BTreeMap::new(),
            router: None,
            conversation: None,
            denial_receipts: BTreeMap::new(),
            config_persons,
            replayed_group_places: std::collections::BTreeSet::new(),
            written_numbers: crate::numbers::WrittenNumbers::default(),
        }
    }

    /// Currently held approvals as `(action_id, h_act)` pairs (index seeding).
    pub fn pending_approval_pairs(&self) -> Vec<(ActionId, String)> {
        self.valve
            .snapshot()
            .pending_approvals
            .iter()
            .map(|(action_id, p)| (action_id.clone(), p.h_act.as_str().to_owned()))
            .collect()
    }

    /// Returns a shared reference to the underlying [`Valve`].
    #[must_use]
    pub fn valve(&self) -> &Valve {
        &self.valve
    }

    /// Returns a mutable reference to the underlying [`Valve`].
    pub fn valve_mut(&mut self) -> &mut Valve {
        &mut self.valve
    }

    #[allow(clippy::too_many_arguments)]
    fn build_door_verdict_event(
        &self,
        now: Time,
        actor: ActorId,
        place: PlaceId,
        audience: Audience,
        taint: Taint,
        rule: impl Into<String>,
        verdict: impl Into<String>,
        payload: OpaquePayload,
    ) -> EventRecord {
        EventRecord::new_root(
            EventKind::DoorVerdict,
            now,
            actor.clone(),
            place,
            audience,
            OriginActor::new(actor),
            taint,
            NumericFeatures::default(),
            payload,
            Vec::new(),
            Some(EventDetail::DoorVerdict {
                door: DoorKind::Action,
                target_event_id: None,
                rule: rule.into(),
                verdict: verdict.into(),
                removed_ids: Vec::new(),
            }),
        )
    }
}

impl Doors for ValveDoorController {
    fn inbound(&mut self, percept: &mut Percept) -> DoorDecision {
        let said = crate::runtime::extract_plain_message_text(percept.payload.as_bytes());
        self.written_numbers.note(&said);
        self.valve.inbound(percept)
    }

    fn observe_item_audiences(&mut self, items: &[(EventId, Audience)]) {
        self.valve.observe_item_audiences(items);
    }

    fn observe_destination(&mut self, action_id: &ActionId, readers: Option<Audience>) {
        self.valve.observe_destination(action_id, readers);
    }

    fn observe_known_address(&mut self, action_id: &ActionId) {
        self.valve.observe_known_address(action_id);
    }

    fn observe_trusted_start(&mut self, action_id: &ActionId) {
        self.valve.observe_trusted_start(action_id);
    }

    fn observe_unread_message(&mut self, action_id: &ActionId) {
        self.valve.observe_unread_message(action_id);
    }

    fn context(&mut self, plan: &mut ContextPlan) -> DoorDecision {
        self.valve.context(plan)
    }

    fn observe_conversation(&mut self, action_id: &ActionId, place: Option<&PlaceId>) {
        self.conversation = Some((action_id.clone(), place.cloned()));
    }

    fn action(&mut self, action: &mut Action) -> DoorDecision {
        let mut is_recheck = true;
        let mut conversation_place = None;
        if let Some(router) = &self.router {
            match self.conversation.take() {
                Some((id, place)) if id == action.action_id => {
                    is_recheck = false;
                    conversation_place = place.clone();
                    if let Some(place) = &place {
                        crate::concierge::fill_place(action, place);
                    }
                    if let Err(reason) = router.fit_arguments(action) {
                        return DoorDecision::Refuse {
                            rule: monoharness_core::CALL_ARGUMENTS.to_owned(),
                            reason,
                        };
                    }
                    router.attach_context(action, place.as_ref());
                }
                // An approved action is judged again without its conversation.
                _ if !router.has_current_context(action) => {
                    return DoorDecision::Refuse {
                        rule: "plugin.context_changed".to_owned(),
                        reason: "the context of the conversation changed after this was asked"
                            .to_owned(),
                    };
                }
                _ => {}
            }
        }
        // Nobody should be asked about words that cannot be sent.
        let assistant = self.valve.snapshot().assistant.as_str().to_owned();
        if (self.router.as_ref()).is_some_and(|r| !r.can_be_said(action, &assistant)) {
            return DoorDecision::Refuse {
                rule: "app.not_connected".to_owned(),
                reason: crate::waist2::APP_AWAY.to_owned(),
            };
        }
        if action.capability_id.as_str() == crate::concierge::CAP_PEOPLE_MANAGE
            && self
                .valve
                .snapshot()
                .is_owner(action.origin_actor.actor_id())
            && let Some(router) = &self.router
        {
            let env = crate::concierge::PeopleResolveEnv::from_router(
                router,
                self.valve.snapshot().owner_actor_id.clone(),
                &self.replayed_group_places,
            );
            if let Err(reason) = crate::concierge::prepare_people_manage_action(
                action,
                &assistant,
                conversation_place.as_ref(),
                &env,
                is_recheck,
            ) {
                let rule = if is_recheck {
                    "people.target_changed"
                } else {
                    monoharness_core::CALL_ARGUMENTS
                };
                return DoorDecision::Refuse {
                    rule: rule.to_owned(),
                    reason,
                };
            }
        }
        if let Some(reason) = crate::concierge::unknown_setting(action) {
            let rule = if reason.contains("system.people_manage") {
                monoharness_core::CALL_ARGUMENTS
            } else {
                "config.unknown_key"
            };
            return DoorDecision::Refuse {
                rule: rule.to_owned(),
                reason,
            };
        }
        if crate::concierge::names_people(action)
            && let Some((given, written)) = self
                .written_numbers
                .mistyped(&String::from_utf8_lossy(action.payload.as_bytes()))
        {
            return DoorDecision::Refuse {
                rule: "number.mistyped".to_owned(),
                reason: format!(
                    "{given} is one digit off the number that was written, {written}: copy it digit by digit and call again"
                ),
            };
        }
        let grants_before = self.valve.approval_manager().grants().len();
        let decision = self.valve.action(action);
        let grants_after = self.valve.approval_manager().grants().len();
        let now = self.valve.snapshot().t_now;
        let place = action
            .places
            .first()
            .cloned()
            .unwrap_or_else(|| PlaceId::new("valve:action"));

        match &decision {
            DoorDecision::Hold { rule, reason }
                if reason == ValveReasonTag::PendingApproval.as_str()
                    || reason == ValveReasonTag::TaintBlocked.as_str() =>
            {
                if let Some(pending) = self
                    .valve
                    .snapshot()
                    .pending_approvals
                    .get(&action.action_id)
                    .cloned()
                {
                    let is_embodied =
                        monoharness_valve::held_as_embodied(&pending, self.valve.config());
                    self.held_actions
                        .insert(action.action_id.clone(), action.clone());
                    let log_rec = ApprovalLogRecord::Held {
                        pending,
                        taint: action.taint,
                        is_embodied,
                        action: Some(action.clone()),
                    };
                    if let Ok(bytes) = serde_json::to_vec(&log_rec) {
                        let ev = self.build_door_verdict_event(
                            now,
                            ActorId::new("valve"),
                            place,
                            action.audience.clone(),
                            action.taint,
                            rule.clone(),
                            format!("hold: {reason}"),
                            OpaquePayload::from_bytes(bytes),
                        );
                        self.pending_events.push(ev);
                    }
                }
            }
            DoorDecision::Allow | DoorDecision::Strip { .. } if grants_after < grants_before => {
                if let Some(h_act) = &action.h_act {
                    let log_rec = ApprovalLogRecord::GrantConsumed {
                        h_act: h_act.clone(),
                    };
                    if let Ok(bytes) = serde_json::to_vec(&log_rec) {
                        let ev = self.build_door_verdict_event(
                            now,
                            ActorId::new("valve"),
                            place,
                            action.audience.clone(),
                            Taint::Trusted,
                            "valve.approval.grant_consumed",
                            "consumed",
                            OpaquePayload::from_bytes(bytes),
                        );
                        self.pending_events.push(ev);
                    }
                }
            }
            _ => {}
        }

        decision
    }
}

pub(crate) fn refusal(
    action_id: &ActionId,
    capability_id: &monoharness_protocol::CapabilityId,
    reason: &str,
    detail: String,
    h_act: Option<monoharness_protocol::HAct>,
    now: Time,
) -> Receipt {
    Receipt {
        action_id: action_id.clone(),
        capability_id: capability_id.clone(),
        outcome: ReceiptOutcome::Refused,
        reason_code: Some(reason.to_owned()),
        detail: Some(detail),
        termination_reason: Some(TerminationReason::Normal),
        progress: Some(0.0),
        delivered_units: Some(0),
        h_act,
        timestamp_ms: now,
    }
}

/// Puts the people of the configuration into what the valve knows: who they are, what the owner lets
/// each of them do, and the time they live by.
pub(crate) fn put_people(
    snap: &mut monoharness_valve::ValveSnapshot,
    persons: &[crate::config::PersonMappingConfig],
    timezone: &str,
) {
    let tz = timezone.trim();
    snap.assistant_timezone = if tz.is_empty() { "UTC" } else { tz }.to_owned();
    if snap.owner_actor_id.is_none()
        && let Some(owner) = persons.iter().rfind(|person| person.is_owner)
    {
        snap.owner_actor_id = Some(owner.actor_id.clone());
    }
    snap.limited = persons
        .iter()
        .filter_map(|p| Some((p.actor_id.clone(), p.limits.as_ref()?.sees.clone())))
        .collect();
    let among_others: Vec<ActorId> = (snap.limited.keys())
        .map(|actor| ActorId::new(format!("{actor}{}", crate::config::AMONG_OTHERS)))
        .collect();
    for actor in &among_others {
        snap.limited.insert(actor.clone(), Vec::new());
    }
    let people = persons.iter().map(|person| &person.actor_id);
    for actor in people
        .chain(&among_others)
        .cloned()
        .chain(snap.owner_actor_id.clone())
    {
        snap.known_actors.insert(actor.clone());
        if !tz.is_empty() {
            snap.recipient_timezones.insert(actor, tz.to_owned());
        }
    }
}

impl DoorController for ValveDoorController {
    fn withdraw_approval(&mut self, action_id: &ActionId) {
        self.valve.withdraw_approval(action_id);
        self.held_actions.remove(action_id);
    }
    fn approval_deadlines(&self) -> Vec<(ActionId, Time)> {
        let pending = &self.valve.snapshot().pending_approvals;
        self.held_actions
            .keys()
            // The guardrails already forgot a question that ran out.
            .map(|id| {
                let until = pending.get(id).map_or(Time::from_millis(0), |p| p.expires_at_ms);
                (id.clone(), until)
            })
            .collect()
    }
    fn give_up_waiting(&mut self, action_id: &ActionId, now: Time) -> Option<Receipt> {
        let action = self.held_actions.remove(action_id)?;
        self.valve.withdraw_approval(action_id);
        Some(refusal(
            action_id,
            &action.capability_id,
            "approval_expired",
            "the owner did not answer the question in time; say what is still open".to_owned(),
            None,
            now,
        ))
    }
    fn attach_router(&mut self, router: crate::waist2::BodyRouter) {
        self.router = Some(router);
    }
    fn pending_approvals(&self) -> Vec<(ActionId, String)> {
        self.pending_approval_pairs()
    }
    fn approved_action_ids(&self) -> Vec<ActionId> {
        self.approved_action_ids.clone()
    }
    fn has_live_approval_manager(&self) -> bool {
        true
    }
    fn takeover_duration_minutes(&self) -> u32 {
        self.valve.takeover_duration_minutes()
    }
    fn set_takeover(
        &mut self,
        place: PlaceId,
        now: Time,
        duration_minutes: Option<u32>,
        source: monoharness_valve::TakeoverSource,
    ) -> Option<monoharness_valve::PlaceTakeover> {
        Some(
            self.valve
                .set_takeover(place, now, duration_minutes, source),
        )
    }
    fn clear_takeover(&mut self, place: &PlaceId) -> Option<monoharness_valve::PlaceTakeover> {
        self.valve.clear_takeover(place)
    }
    fn takeover_for(&self, place: &PlaceId, now: Time) -> Option<monoharness_valve::PlaceTakeover> {
        self.valve.takeover_for(place, now)
    }
    fn would_answer_inbound(&self, percept: &Percept, now: Time) -> bool {
        self.valve.would_answer_inbound(percept, now)
    }
    fn next_takeover_expiry(&self) -> Option<Time> {
        self.valve.next_takeover_expiry()
    }
    fn drain_expired_takeovers(
        &mut self,
        now: Time,
    ) -> Vec<(PlaceId, monoharness_valve::PlaceTakeover)> {
        self.valve.drain_expired_takeovers(now)
    }
    fn reload_valve(&mut self, config: crate::config::PolicySections<'_>) -> bool {
        use monoharness_valve::ValveMode;
        let mut next = self.valve.config().clone();
        next.mode = match config.valve.mode.as_str() {
            "partial" => ValveMode::Partial,
            "off" => ValveMode::Off,
            _ => ValveMode::Enforcing,
        };
        next.cedar_enabled = config.valve.cedar_abac;
        next.line2_enabled = config.valve.line2_scope;
        next.taint_blocking_enabled = config.valve.taint_blocking;
        next.pending_approval_enabled = config.valve.pending_approval;
        next.budget_guard_enabled = config.valve.budget_guard;
        next.chain_brake_enabled = config.valve.chain_brake;
        next.quiet_hours_enabled = config.valve.quiet_hours;
        next.quiet_window = config.valve.quiet_window();
        next.proactive_cap_enabled = config.valve.proactive_cap;
        next.max_chain_wakes = config.valve.max_chain_wakes;
        next.daily_token_budget = config.daily_token_budget;
        next.rbac = config.rbac.clone();
        next.answer_everyone = config.valve.answer_everyone;
        next.never_answer.clone_from(&config.valve.never_answer);
        next.always_answer = config.valve.answered();
        next.owner_takeover_minutes = config.valve.owner_takeover_minutes;
        self.valve.set_config(next);
        // `[[person]]` edits take effect on the next message: registered people and the owner
        // come from the configuration, so guests are everyone else.
        let snap = self.valve.snapshot_mut();
        for gone in std::mem::take(&mut self.config_persons) {
            snap.known_actors.remove(&gone);
            snap.recipient_timezones.remove(&gone);
        }
        put_people(snap, config.persons, &config.soul.timezone);
        self.config_persons
            .extend(config.persons.iter().map(|person| person.actor_id.clone()));
        true
    }

    fn sync_runtime_state(
        &mut self,
        log_seq: LogSeq,
        now: Time,
        daily_tokens_used: u64,
        capabilities: &[CapabilityDescriptor],
    ) {
        let mut snap = self.valve.snapshot().clone();
        snap.log_seq = log_seq;
        snap.t_now = now;
        snap.daily_tokens_used = daily_tokens_used;
        for cap in capabilities {
            snap.register_capability(cap.clone());
        }
        self.valve.update_snapshot(snap);
    }

    fn sync_state_epoch(&mut self, state_epoch: u64) {
        self.valve.snapshot_mut().state_epoch = state_epoch;
    }

    fn admit_assistants(&mut self, assistants: std::collections::BTreeSet<ActorId>) {
        self.valve.snapshot_mut().known_actors.extend(assistants);
    }

    fn admit_assistant(&mut self, message: &Percept) {
        let snapshot = self.valve.snapshot_mut();
        let delivered = message.taint == Taint::Trusted || snapshot.is_owner(&message.actor);
        if delivered && let Some(origin) = &message.origin_actor {
            snapshot.known_actors.insert(origin.actor_id().clone());
        }
    }

    fn owner(&self) -> Option<ActorId> {
        self.valve.snapshot().owner_actor_id.clone()
    }

    fn shown_by(&self, action: &Action) -> Option<crate::waist2::OnBehalf> {
        let share = self.valve.owner_shows(action)?;
        Some(crate::waist2::OnBehalf {
            person: self.owner()?,
            holder: share.of.clone(),
        })
    }

    fn sync_peer_loop_state(
        &mut self,
        assistant: ActorId,
        automated_actors: std::collections::BTreeSet<ActorId>,
        consecutive_by_place: std::collections::BTreeMap<PlaceId, u32>,
    ) {
        self.valve.snapshot_mut().sync_peer_loop_state(
            assistant,
            automated_actors,
            consecutive_by_place,
        );
    }

    fn set_wake_hint(&mut self, hint: monoharness_valve::WakeDispatchHint) {
        self.valve.snapshot_mut().current_wake_hint = hint;
    }

    fn take_pending_digest_holds(&mut self) -> Vec<monoharness_valve::HeldDigestSchedule> {
        self.valve.take_pending_digest_holds()
    }

    fn replay_from_store_events(&mut self, events: &[EventRecord]) {
        // Soul switch isolation: transient per-soul door state must not carry over.
        self.approved_actions.clear();
        self.approved_action_ids = monoharness_valve::approved_action_ids(events);
        self.held_actions.clear();
        self.denial_receipts.clear();
        self.pending_events.clear();
        self.valve.replay_from_events(events);
        let replay_now = self.valve.snapshot().t_now;
        if replay_now.as_millis() > 0 {
            self.valve.prune_expired_takeovers(replay_now);
        }
        self.replayed_group_places.clear();
        for said in events.iter().filter(|e| e.kind == EventKind::Percept) {
            if serde_json::from_slice::<serde_json::Value>(said.payload.as_bytes())
                .is_ok_and(|v| matches!(v["chat_kind"].as_str(), Some("group" | "channel")))
            {
                self.replayed_group_places
                    .insert(said.place.as_str().to_owned());
                if let Some(router) = &self.router {
                    router.note_group_place(said.place.as_str());
                }
            }
            let said = crate::runtime::extract_plain_message_text(said.payload.as_bytes());
            self.written_numbers.note(&said);
        }
        let (_, projected) = monoharness_valve::project_pending_approvals_from_events(
            events,
            self.valve.snapshot().owner_actor_id.as_ref(),
            self.valve.config(),
            self.valve.approval_manager().attestation_key(),
        );
        for (aid, proj) in projected {
            if let Some(act) = proj.action {
                self.held_actions.insert(aid, act);
            }
        }
    }

    fn sync_item_audiences(&mut self, events: &[EventRecord]) {
        self.valve.sync_event_audiences(events);
    }

    fn resolve_approval(
        &mut self,
        params: &ApprovalResolveParams,
    ) -> Option<Result<ApprovalResolveResult, Waist2Error>> {
        let now = self.valve.snapshot().t_now;
        let owner_aud = self
            .valve
            .snapshot()
            .owner_actor_id
            .clone()
            .map(|o| Audience::new([o]))
            .unwrap_or_else(|| Audience::new([params.resolver.clone()]));
        match self.valve.resolve_approval(params) {
            Ok(outcome) => {
                let place = outcome
                    .pending
                    .places
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PlaceId::new("valve:approval"));
                let payload = serde_json::to_vec(&outcome.log_record)
                    .map(OpaquePayload::from_bytes)
                    .unwrap_or_default();
                let verdict = if params.approved {
                    "approval_granted"
                } else {
                    "approval_denied"
                };
                let ev = self.build_door_verdict_event(
                    params.resolved_at_ms,
                    params.resolver.clone(),
                    place,
                    owner_aud,
                    Taint::Trusted,
                    "valve.approval.resolve",
                    verdict,
                    payload,
                );
                self.pending_events.push(ev);

                if params.approved {
                    if !self.approved_action_ids.contains(&params.action_id) {
                        self.approved_action_ids.push(params.action_id.clone());
                    }
                    let held = self.held_actions.remove(&params.action_id);
                    if let Some(act) = outcome.action.or(held) {
                        self.approved_actions.insert(params.action_id.clone(), act);
                    }
                } else {
                    self.held_actions.remove(&params.action_id);
                    self.denial_receipts.insert(
                        params.action_id.clone(),
                        refusal(
                            &params.action_id,
                            &outcome.pending.capability_id,
                            "approval_denied",
                            params.reason.as_deref().map_or_else(
                                || "denied by owner via out-of-band approval/resolve".to_owned(),
                                |reason| format!("denied by the owner, who said: {reason}"),
                            ),
                            Some(params.h_act.clone()),
                            params.resolved_at_ms,
                        ),
                    );
                }

                Some(Ok(ApprovalResolveResult { applied: true }))
            }
            Err(err) => {
                let ev = self.build_door_verdict_event(
                    now,
                    params.resolver.clone(),
                    PlaceId::new("valve:approval"),
                    owner_aud,
                    Taint::Untrusted,
                    "valve.approval.resolve_rejected",
                    err.reason_str(),
                    OpaquePayload::default(),
                );
                self.pending_events.push(ev);
                Some(Err(Waist2Error::invalid_receipt_transition(
                    err.reason_str(),
                )))
            }
        }
    }

    fn record_in_band_rejection_audit(&mut self, params: &ApprovalResolveParams, detail: &str) {
        self.valve.approval_manager_mut().record_spoof_rejection();
        let now = self.valve.snapshot().t_now;
        let aud = self
            .valve
            .snapshot()
            .owner_actor_id
            .clone()
            .map(|o| Audience::new([o]))
            .unwrap_or_else(|| Audience::new([params.resolver.clone()]));
        let ev = self.build_door_verdict_event(
            now,
            params.resolver.clone(),
            PlaceId::new("valve:approval"),
            aud,
            Taint::Untrusted,
            "valve.approval.resolve_rejected",
            detail,
            OpaquePayload::default(),
        );
        self.pending_events.push(ev);
    }

    fn take_pending_approval_events(&mut self) -> Vec<EventRecord> {
        std::mem::take(&mut self.pending_events)
    }

    fn take_approved_action(&mut self, action_id: &ActionId) -> Option<Action> {
        self.approved_actions.remove(action_id)
    }

    fn take_pending_denial_receipt(&mut self, action_id: &ActionId) -> Option<Receipt> {
        self.denial_receipts.remove(action_id)
    }
}

/// Bounded async plugin hook run under `hook_timeout_ms` (`4.1`).
pub trait AsyncGatewayHook: Send + Sync {
    /// Stable hook name for diagnostic error reporting.
    fn name(&self) -> &str;

    /// Runs hook inspection on an admitted percept.
    fn on_percept<'a>(
        &'a self,
        percept: &'a Percept,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

/// Container of optional Gateway extension seams (`None` when not wired).
#[derive(Default, Clone)]
pub struct GatewaySeams {
    pub identity: Option<Arc<crate::identity::IdentityResolver>>,
    pub attachments: Option<Arc<Mutex<crate::attachments::GatewayAttachmentBridge>>>,
    pub pre_queue_service: Option<Arc<crate::prequeue::PreQueueService>>,
    pub hooks: Vec<Arc<dyn AsyncGatewayHook>>,
}

impl fmt::Debug for GatewaySeams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewaySeams")
            .field("identity_wired", &self.identity.is_some())
            .field("attachments_wired", &self.attachments.is_some())
            .field("pre_queue_index_wired", &self.pre_queue_service.is_some())
            .field("hook_count", &self.hooks.len())
            .finish()
    }
}
