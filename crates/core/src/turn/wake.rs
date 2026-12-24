//! ModelFailure, Tick, deferred-act flushing, and due-expectation wake scheduling.

use monoharness_protocol::{
    ActorId, Audience, CatchupPolicy, EventId, ExpectKind, OpaquePayload, OriginActor, PlaceId,
    Taint, Time,
};

use crate::event::{
    DecisionOutcome, EventDetail, EventKind, EventRecord, ExpectationLifecycleState,
    NumericFeatures,
};
use crate::expectations::{ExpectationRecord, advance_recurrence_schedule_with_tz};
use crate::ports::{Doors, Store};
use crate::{Core, CoreError, Effect};

use super::context_emit::{
    append_and_apply, dispatch_action_and_open_predictions, wake_reasoning_for_expectation,
    wake_reasoning_for_expectations,
};
use super::sleep_and_beliefs::maybe_run_sleep_consolidation;

use super::*;

pub(super) fn handle_model_failure_input<S: Store>(
    core: &mut Core<S>,
    request_id: EventId,
    reason: String,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let causing = if request_id.as_u64() != 0 {
        core.store().get(request_id)?
    } else {
        None
    };
    let wake_snapshot = if request_id.as_u64() != 0 {
        core.state().active_wake_snapshots.get(&request_id).cloned()
    } else {
        None
    };
    let payload = OpaquePayload::from_bytes(reason.as_bytes());
    let detail = Some(EventDetail::Failure {
        target_event_id: Some(request_id),
        component: "model".to_owned(),
        detail: reason,
    });
    let rec = match causing {
        Some(cause) => {
            let place = wake_snapshot
                .as_ref()
                .map(|w| w.wake_place.clone())
                .unwrap_or_else(|| cause.place.clone());
            let audience = wake_snapshot
                .as_ref()
                .map(|w| w.visible_scope.audience.clone())
                .unwrap_or_else(|| cause.audience.clone());
            EventRecord::derived_from(
                &cause,
                EventKind::Failure,
                now,
                ActorId::new("core"),
                place,
                audience,
                None,
                NumericFeatures::default(),
                payload,
                Vec::new(),
                detail,
            )
        }
        None => {
            let place = wake_snapshot
                .as_ref()
                .map(|w| w.wake_place.clone())
                .unwrap_or_else(|| PlaceId::new("unknown"));
            let audience = wake_snapshot
                .as_ref()
                .map(|w| w.visible_scope.audience.clone())
                .unwrap_or_else(|| Audience::new([ActorId::new("soul")]));
            let mut r = EventRecord::new_root(
                EventKind::Failure,
                now,
                ActorId::new("core"),
                place,
                audience,
                OriginActor::new(core.state().soul_actor_id.clone()),
                Taint::Untrusted,
                NumericFeatures::default(),
                payload,
                Vec::new(),
                detail,
            );
            if request_id.as_u64() != 0 {
                r.caused_by.push(request_id);
            }
            r
        }
    };
    let rec = append_and_apply(core, rec)?;
    if let Some(turn) = super::logical::for_event(core, &rec)?
        && !turn.read(core)?.terminal
    {
        let cancelled = matches!(&rec.detail, Some(EventDetail::Failure {detail, ..})
            if matches!(detail.as_str(), "cancelled" | "canceled" | "cancelled_by_owner"));
        // The failed call did not show these messages to the model: they get their own attempt.
        if !cancelled && !turn.read(core)?.pending_input.is_empty() {
            return turn.wake(core, &rec, now, doors);
        }
        let phase = if cancelled {
            super::logical::CANCELLED
        } else {
            super::logical::FAILED
        };
        turn.record(
            core,
            &rec,
            phase,
            crate::mini_json::obj(vec![(
                "reason".into(),
                crate::mini_json::s("model_call_failed"),
            )]),
            now,
        )?;
    }
    Ok(Vec::new())
}

pub(super) fn handle_tick_input<S: Store>(
    core: &mut Core<S>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    // Spec: "A tick that changes state SHALL be recorded; a tick that changes nothing SHALL leave no event."
    let needs_recovery = core.state().startup_recovery_pending;
    if !needs_recovery && core.next_due().is_none_or(|due| now < due) {
        return Ok(Vec::new());
    }
    let mut effects = Vec::new();
    if needs_recovery {
        let mut rec_effects = run_startup_recovery(core, now, doors)?;
        effects.append(&mut rec_effects);
        if core.next_due().is_none_or(|due| now < due) {
            return Ok(effects);
        }
    }

    let rec = EventRecord::new_root(
        EventKind::Tick,
        now,
        ActorId::new("core"),
        PlaceId::new("core:tick"),
        Audience::new([ActorId::new("core")]),
        OriginActor::new(ActorId::new("core")),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        None,
    );
    let stored = append_and_apply(core, rec)?;
    let dec = EventRecord::derived_from(
        &stored,
        EventKind::Decision,
        now,
        ActorId::new("core"),
        stored.place.clone(),
        stored.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Decision {
            target_event_id: stored.id,
            outcome: DecisionOutcome::Processed,
            salience: 0.0,
            threshold: 0.0,
            probability: 0.0,
            draw: 0.0,
            reason: None,
            trace: None,
        }),
    );
    append_and_apply(core, dec)?;

    let mut due_waits: Vec<_> = core
        .state()
        .open_waits
        .values()
        .filter(|w| w.due_ms <= now)
        .cloned()
        .collect();
    due_waits.sort_by(|a, b| {
        a.due_ms
            .cmp(&b.due_ms)
            .then_with(|| a.expectation_id.cmp(&b.expectation_id))
    });

    for wait in due_waits {
        let reached_rec = EventRecord::derived_from(
            &stored,
            EventKind::ExpectationChanged,
            now,
            ActorId::new("core"),
            wait.place.clone(),
            wait.audience.clone(),
            None,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::ExpectationTransition {
                expectation_id: wait.expectation_id,
                action_id: None,
                h_act: None,
                from_state: Some(ExpectationLifecycleState::Open),
                to_state: ExpectationLifecycleState::Reached,
            }),
        );
        append_and_apply(core, reached_rec)?;

        if let Some(target_rec) = core.store().get(wait.target_event_id)? {
            let mut wake_effects = super::logical::start(core, &target_rec, now, doors)?;
            effects.append(&mut wake_effects);
        }
    }

    let mut due_exp_effects = handle_due_expectations(core, &stored, now, doors)?;
    effects.append(&mut due_exp_effects);
    let mut sleep_effects = maybe_run_sleep_consolidation(core, &stored, now, doors)?;
    effects.append(&mut sleep_effects);
    Ok(effects)
}

pub(super) fn flush_deferred_dependents<S: Store>(
    core: &mut Core<S>,
    resolved_id: EventId,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut ready = Vec::new();
    let mut remaining = Vec::new();
    for def in core.state_mut().expectation_book.deferred_acts.drain(..) {
        if def.depends_on == resolved_id {
            ready.push(def);
        } else {
            remaining.push(def);
        }
    }
    core.state_mut().expectation_book.deferred_acts = remaining;

    let mut effects = Vec::new();
    for mut def in ready {
        if let Some(thought) = core.store().get(def.thought_event_id)? {
            def.action.action_id = core.state().next_action_id();
            def.action.timestamp_ms = now;
            let mut dispatched = dispatch_action_and_open_predictions(
                core,
                &thought,
                def.action,
                &[],
                &def.people,
                Some(def.expectation_id),
                &def.act_embeddings,
                &def.expected_reply_embeddings,
                &thought,
                now,
                doors,
            )?;
            effects.append(&mut dispatched);
        }
    }
    Ok(effects)
}

fn handle_due_expectations<S: Store>(
    core: &mut Core<S>,
    tick_rec: &EventRecord,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut effects = Vec::new();
    let due_items: Vec<ExpectationRecord> = core
        .state()
        .expectation_book
        .expectations
        .values()
        .filter(|e| {
            e.is_active()
                && e.state != ExpectationLifecycleState::PendingApproval
                && e.next_timer_ms().is_some_and(|t| t <= now)
        })
        .cloned()
        .collect();

    let mut digest_groups: std::collections::BTreeMap<
        (PlaceId, Vec<String>),
        Vec<ExpectationRecord>,
    > = std::collections::BTreeMap::new();
    for exp in due_items {
        if exp
            .condition
            .starts_with(crate::expectations::DIGEST_CONDITION_PREFIX)
            && !exp.due_woken
            && exp.due_ms <= now
        {
            let place = exp
                .places
                .first()
                .cloned()
                .unwrap_or_else(|| tick_rec.place.clone());
            let aud_key: Vec<String> = exp
                .audience
                .members
                .iter()
                .map(|a| a.as_str().to_owned())
                .collect();
            digest_groups.entry((place, aud_key)).or_default().push(exp);
            continue;
        }
        let place = exp
            .places
            .first()
            .cloned()
            .unwrap_or_else(|| tick_rec.place.clone());
        match exp.kind {
            ExpectKind::Promise => {
                if core.state().expectation_book.has_open_dependency(&exp) {
                    continue;
                }
                if exp.next_retry_at_ms.is_some_and(|t| t <= now) {
                    if let Some(mut_exp) = core
                        .state_mut()
                        .expectation_book
                        .expectations
                        .get_mut(&exp.expectation_id)
                    {
                        mut_exp.next_retry_at_ms = None;
                    }
                    if let Some(mut retry_act) = exp.retry_action.clone() {
                        retry_act.action_id = core.state().next_action_id();
                        retry_act.timestamp_ms = now;
                        // The retried message keeps the audience of the thought that promised it.
                        let promised_in = core.store().get(exp.target_event_id)?;
                        let mut dispatched = dispatch_action_and_open_predictions(
                            core,
                            tick_rec,
                            retry_act,
                            &[],
                            &exp.people,
                            Some(exp.expectation_id),
                            &[],
                            &[],
                            promised_in.as_ref().unwrap_or(tick_rec),
                            now,
                            doors,
                        )?;
                        effects.append(&mut dispatched);
                    } else {
                        let mut wake_effects =
                            wake_reasoning_for_expectation(core, &exp, now, doors)?;
                        effects.append(&mut wake_effects);
                    }
                } else if !exp.due_woken && exp.due_ms <= now {
                    if let Some(mut_exp) = core
                        .state_mut()
                        .expectation_book
                        .expectations
                        .get_mut(&exp.expectation_id)
                    {
                        mut_exp.due_woken = true;
                        mut_exp.is_overdue = true;
                    }
                    let mut wake_effects = wake_reasoning_for_expectation(core, &exp, now, doors)?;
                    effects.append(&mut wake_effects);
                } else if exp.expiry_ms <= now {
                    let expire_rec = EventRecord::derived_from(
                        tick_rec,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        place,
                        exp.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ExpectationTransition {
                            expectation_id: exp.expectation_id,
                            action_id: None,
                            h_act: None,
                            from_state: Some(exp.state),
                            to_state: ExpectationLifecycleState::Expired,
                        }),
                    );
                    append_and_apply(core, expire_rec)?;
                }
            }
            ExpectKind::Monitor => {
                if let Some(rec_spec) = &exp.recurrence {
                    let (next_due_ms, slots) = advance_recurrence_schedule_with_tz(
                        &rec_spec.schedule,
                        exp.due_ms,
                        now,
                        &core.state().soul_timezone,
                        core.state().local_cron_mapper,
                    );
                    if slots == 0 {
                        continue;
                    }
                    let should_fire = match rec_spec.catchup {
                        CatchupPolicy::CoalesceOne => true,
                        CatchupPolicy::SkipToNext => slots == 1,
                    };
                    let skipped_slots = if should_fire {
                        slots.saturating_sub(1)
                    } else {
                        slots
                    };
                    let fire_rec = EventRecord::derived_from(
                        tick_rec,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        place,
                        exp.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::MonitorFired {
                            expectation_id: exp.expectation_id,
                            fired_at_ms: now,
                            next_due_ms,
                            coalesced: should_fire && slots > 1,
                            skipped_slots,
                        }),
                    );
                    append_and_apply(core, fire_rec)?;
                    if should_fire {
                        let mut wake_effects =
                            wake_reasoning_for_expectation(core, &exp, now, doors)?;
                        effects.append(&mut wake_effects);
                    }
                }
            }
            ExpectKind::Effect => {
                let declared = exp.effect_spec.as_ref().is_some_and(|s| s.declared_sensor);
                let to_state = if declared {
                    ExpectationLifecycleState::Failed
                } else {
                    ExpectationLifecycleState::Expired
                };
                let tr = EventRecord::derived_from(
                    tick_rec,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    place,
                    exp.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: exp.expectation_id,
                        action_id: exp.last_action_id.clone(),
                        h_act: None,
                        from_state: Some(exp.state),
                        to_state,
                    }),
                );
                append_and_apply(core, tr)?;
                if declared {
                    let mut wake_effects = wake_reasoning_for_expectation(core, &exp, now, doors)?;
                    effects.append(&mut wake_effects);
                }
            }
            ExpectKind::Response => {
                if let Some(rs) = &exp.response_spec
                    && rs.is_judged_silence
                {
                    let sj = EventRecord::derived_from(
                        tick_rec,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        place.clone(),
                        exp.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::SilenceJudged {
                            expectation_id: exp.expectation_id,
                            target_event_id: exp.target_event_id,
                            missed: true,
                            reason: "unanswered_timeout".to_owned(),
                            propensity: rs.silence_sample_propensity.unwrap_or(1.0),
                        }),
                    );
                    append_and_apply(core, sj)?;
                    let tr = EventRecord::derived_from(
                        tick_rec,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        place,
                        exp.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ExpectationTransition {
                            expectation_id: exp.expectation_id,
                            action_id: None,
                            h_act: None,
                            from_state: Some(exp.state),
                            to_state: ExpectationLifecycleState::Failed,
                        }),
                    );
                    append_and_apply(core, tr)?;
                } else {
                    let tr = EventRecord::derived_from(
                        tick_rec,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        place,
                        exp.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ExpectationTransition {
                            expectation_id: exp.expectation_id,
                            action_id: exp.last_action_id.clone(),
                            h_act: None,
                            from_state: Some(exp.state),
                            to_state: ExpectationLifecycleState::Expired,
                        }),
                    );
                    append_and_apply(core, tr)?;
                    if let Some(parent_id) = exp.linked_expectation_id
                        && let Some(parent) = core
                            .state()
                            .expectation_book
                            .expectations
                            .get(&parent_id)
                            .cloned()
                        && parent.is_active()
                    {
                        let mut wake_effects =
                            wake_reasoning_for_expectation(core, &parent, now, doors)?;
                        effects.append(&mut wake_effects);
                    }
                }
            }
            ExpectKind::Goal => {
                let tr = EventRecord::derived_from(
                    tick_rec,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    place,
                    exp.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: exp.expectation_id,
                        action_id: None,
                        h_act: None,
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Expired,
                    }),
                );
                append_and_apply(core, tr)?;
            }
            ExpectKind::Wait | ExpectKind::PendingApproval => {}
        }
    }

    // Deliver each (place, audience) digest group as ONE wake and defer due_ms to the next
    // digest slot. Items stay held until the digest's reply receipt succeeds (receipts.rs);
    // a failed call, door refusal, or crash before the receipt retries at the next slot.
    let next_slot_ms = crate::expectations::next_cron_due_ms_with_tz(
        "0 8,13,19 * * *",
        now,
        &core.state().soul_timezone,
        core.state().local_cron_mapper,
    )
    .unwrap_or_else(|_| Time::from_millis(now.as_millis().saturating_add(5 * 3_600_000)));
    for ((place, _aud_key), group) in digest_groups {
        let Some(first) = group.first().cloned() else {
            continue;
        };
        for item in &group {
            let defer_rec = EventRecord::derived_from(
                tick_rec,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                place.clone(),
                item.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::MonitorFired {
                    expectation_id: item.expectation_id,
                    fired_at_ms: now,
                    next_due_ms: next_slot_ms,
                    coalesced: false,
                    skipped_slots: 0,
                }),
            );
            append_and_apply(core, defer_rec)?;
        }
        let group_ids: Vec<EventId> = group.iter().map(|item| item.expectation_id).collect();
        let mut wake_effects =
            wake_reasoning_for_expectations(core, &first, &group_ids, now, doors)?;
        effects.append(&mut wake_effects);
    }

    Ok(effects)
}
