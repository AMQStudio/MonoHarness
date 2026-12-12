//! Receipt and action-cancellation turn execution and expectation reconciliation.


use monoharness_protocol::{
    ActionId, ActorId, Audience, ExpectKind, OpaquePayload, OriginActor,
    PlaceId, ReceiptOutcome, Taint, TerminationReason, Time,
};

use crate::event::{
    EventDetail, EventKind, EventRecord, ExpectationLifecycleState,
    NumericFeatures,
};
use crate::neural::GateArm;
use crate::ports::{Doors, Store};
use crate::{Core, CoreError, Effect};

use super::context_emit::{
    append_and_apply, wake_reasoning_for_event_with_extra,
    wake_reasoning_for_expectation,
};
use super::sleep_and_beliefs::{
    flush_recalibration_if_pending, record_place_adapt_feedback,
};

const DEFAULT_PROMISE_RETRY_MAX: u32 = 3;
const DEFAULT_PROMISE_RETRY_BASE_MS: u64 = 1_000;



use super::wake::flush_deferred_dependents;

pub(super) fn handle_receipt_input<S: Store>(
    core: &mut Core<S>,
    receipt: monoharness_protocol::Receipt,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    receipt.validate()?;
    if core
        .state()
        .terminal_receipts
        .contains_key(&receipt.action_id)
    {
        return Err(CoreError::DuplicateReceipt(receipt.action_id));
    }
    let (place, audience, origin, taint, cause_id) =
        match core.state().in_flight_actions.get(&receipt.action_id) {
            Some(in_flight) => {
                let parent = core.store().get(in_flight.event_id)?;
                match parent {
                    Some(p) => (
                        p.place.clone(),
                        p.audience.clone(),
                        p.origin_actor.clone(),
                        p.taint,
                        Some(p.id),
                    ),
                    None => (
                        in_flight
                            .places
                            .first()
                            .cloned()
                            .unwrap_or_else(|| PlaceId::new("unknown")),
                        Audience::new([ActorId::new("core")]),
                        OriginActor::new(ActorId::new("core")),
                        Taint::Trusted,
                        None,
                    ),
                }
            }
            None => (
                PlaceId::new("unknown"),
                Audience::new([ActorId::new("core")]),
                OriginActor::new(ActorId::new("core")),
                Taint::Provisional,
                None,
            ),
        };
    // A non-communicative tool's receipt belongs to the conversation whose thought
    // issued the action (same audience), not to the tool's capability place, so the
    // follow-up wake and VisibleScope treat the result as part of that conversation.
    let place = match cause_id {
        Some(action_eid)
            if core
                .state()
                .capability_descriptors
                .get(&receipt.capability_id)
                .is_some_and(|d| !d.flags.communicative) =>
        {
            let thought_id = core
                .store()
                .get(action_eid)?
                .and_then(|a| a.caused_by.first().copied());
            match thought_id {
                Some(tid) => core.store().get(tid)?.map_or(place, |t| t.place),
                None => place,
            }
        }
        _ => place,
    };
    // Body-reported receipt times are advisory: a missing (0) or future timestamp
    // falls back to the deterministic Core input time.
    let receipt_ts = if receipt.timestamp_ms.as_millis() == 0
        || receipt.timestamp_ms.as_millis() > now.as_millis()
    {
        now
    } else {
        receipt.timestamp_ms
    };

    let receipt_payload_text = match (
        receipt.reason_code.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        receipt.detail.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(code), Some(det)) => Some(format!("{code}: {det}")),
        (Some(code), None) => Some(code.to_owned()),
        (None, Some(det)) => Some(det.to_owned()),
        (None, None) => None,
    };
    let receipt_payload = match receipt_payload_text.as_deref() {
        Some(txt) => {
            let capped = if txt.len() > 4_096 {
                let mut end = 4_096;
                while end > 0 && !txt.is_char_boundary(end) {
                    end -= 1;
                }
                &txt[..end]
            } else {
                txt
            };
            OpaquePayload::from_bytes(capped.as_bytes())
        }
        None => OpaquePayload::default(),
    };

    let mut rec = EventRecord::new_root(
        EventKind::Receipt,
        receipt_ts,
        ActorId::new("body"),
        place.clone(),
        audience.clone(),
        origin,
        taint,
        NumericFeatures::default(),
        receipt_payload,
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id: receipt.action_id.clone(),
            capability_id: receipt.capability_id.clone(),
            outcome: receipt.outcome,
            reason_code: receipt.reason_code.clone(),
            detail: receipt.detail.clone(),
            termination_reason: receipt.termination_reason,
            progress: receipt.progress,
            delivered_units: receipt.delivered_units,
            h_act: receipt.h_act.clone(),
        }),
    );
    if let Some(cid) = cause_id {
        rec.caused_by.push(cid);
    }
    let stored = append_and_apply(core, rec)?;

    let verdict = EventRecord::derived_from(
        &stored,
        EventKind::Verdict,
        now,
        ActorId::new("core"),
        place,
        audience,
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Verdict {
            target_event_id: stored.id,
            label: "receipt_processed".to_owned(),
        }),
    );
    append_and_apply(core, verdict)?;
    if core.state().recalibration_pending {
        flush_recalibration_if_pending(
            core,
            &stored,
            "capability_receipt_change",
            now,
            doors,
        )?;
    }
    match receipt.outcome {
        ReceiptOutcome::Done | ReceiptOutcome::Held | ReceiptOutcome::Unknown => {}
        ReceiptOutcome::Failed | ReceiptOutcome::Refused => {
            let non_fault = matches!(
                receipt.termination_reason,
                Some(
                    TerminationReason::PreemptedExternal
                        | TerminationReason::CanceledByCore
                )
            );
            if !non_fault {
                let place_c = stored.place.clone();
                record_place_adapt_feedback(
                    core,
                    Some(&stored),
                    &place_c,
                    GateArm::Go,
                    -0.5,
                    false,
                    Taint::Trusted,
                    now,
                )?;
            }
        }
    }
    let mut effects = handle_receipt_expectations(core, &stored, &receipt, now, doors)?;

    // Wake follow-up reasoning for non-communicative tool receipts carrying output or
    // refusal/failure diagnostics so the model can synthesize a reply or self-correct.
    let is_non_comm_tool = core
        .state()
        .capability_descriptors
        .get(&receipt.capability_id)
        .is_some_and(|d| !d.flags.communicative);
    let non_fault = matches!(
        receipt.termination_reason,
        Some(TerminationReason::PreemptedExternal | TerminationReason::CanceledByCore)
    );
    let has_actionable_feedback = match receipt.outcome {
        ReceiptOutcome::Done => receipt_payload_text.is_some(),
        ReceiptOutcome::Refused => true,
        ReceiptOutcome::Failed => !non_fault && receipt_payload_text.is_some(),
        ReceiptOutcome::Held | ReceiptOutcome::Unknown => false,
    };
    if effects.is_empty() && cause_id.is_some() && is_non_comm_tool && has_actionable_feedback
    {
        let mut wake_trigger = stored.clone();
        if let Some(action_eid) = cause_id
            && let Ok(Some(action_ev)) = core.store().get(action_eid)
        {
            let conv_place = action_ev
                .caused_by
                .first()
                .and_then(|tid| core.store().get(*tid).ok().flatten())
                .map(|thought_ev| thought_ev.place)
                .unwrap_or(action_ev.place);
            wake_trigger.place = conv_place;
        }
        let mut extra_ids = vec![stored.id];
        if let Some(cid) = cause_id {
            extra_ids.push(cid);
        }
        let mut follow_up = wake_reasoning_for_event_with_extra(
            core,
            &wake_trigger,
            &extra_ids,
            now,
            doors,
        )?;
        effects.append(&mut follow_up);
    }

    Ok(effects)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_cancel_action_input<S: Store>(
    core: &mut Core<S>,
    action_id: ActionId,
    termination_reason: TerminationReason,
    reason_code: Option<String>,
    detail: Option<String>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    // Single-receipt invariant (R-36): if a terminal receipt already exists, emit nothing more.
    if core.state().terminal_receipts.contains_key(&action_id) {
        return Ok(Vec::new());
    }
    let norm_reason = match termination_reason {
        TerminationReason::CanceledByCore | TerminationReason::PreemptedExternal => {
            termination_reason
        }
        _ => TerminationReason::CanceledByCore,
    };
    let (capability_id, place, audience, origin, taint, cause_id) =
        if let Some(in_flight) = core.state().in_flight_actions.get(&action_id) {
            let parent = core.store().get(in_flight.event_id)?;
            match parent {
                Some(p) => (
                    in_flight.capability_id.clone(),
                    p.place.clone(),
                    p.audience.clone(),
                    p.origin_actor.clone(),
                    p.taint,
                    Some(p.id),
                ),
                None => (
                    in_flight.capability_id.clone(),
                    in_flight
                        .places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PlaceId::new("unknown")),
                    Audience::new([ActorId::new("core")]),
                    OriginActor::new(ActorId::new("core")),
                    Taint::Trusted,
                    None,
                ),
            }
        } else if let Some(pa) = core.state().pending_approvals.get(&action_id) {
            (
                pa.capability_id.clone(),
                PlaceId::new("unknown"),
                Audience::new([ActorId::new("core")]),
                OriginActor::new(ActorId::new("core")),
                Taint::Trusted,
                None,
            )
        } else {
            // Action is not in-flight or held; emit at most zero/no-op receipts.
            return Ok(Vec::new());
        };

    let mut rec = EventRecord::new_root(
        EventKind::Receipt,
        now,
        ActorId::new("core"),
        place.clone(),
        audience.clone(),
        origin,
        taint,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(
            detail
                .as_deref()
                .or(reason_code.as_deref())
                .unwrap_or("cancelled")
                .as_bytes(),
        ),
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id: action_id.clone(),
            capability_id: capability_id.clone(),
            outcome: ReceiptOutcome::Failed,
            reason_code: None,
            detail: None,
            termination_reason: Some(norm_reason),
            progress: None,
            delivered_units: None,
            h_act: None,
        }),
    );
    if let Some(cid) = cause_id {
        rec.caused_by.push(cid);
    }
    let stored = append_and_apply(core, rec)?;

    let verdict = EventRecord::derived_from(
        &stored,
        EventKind::Verdict,
        now,
        ActorId::new("core"),
        place,
        audience,
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Verdict {
            target_event_id: stored.id,
            label: "preempted_receipt_processed".to_owned(),
        }),
    );
    append_and_apply(core, verdict)?;
    let synth_receipt = monoharness_protocol::Receipt {
        action_id,
        capability_id,
        outcome: ReceiptOutcome::Failed,
        reason_code,
        detail,
        termination_reason: Some(norm_reason),
        progress: None,
        delivered_units: None,
        h_act: None,
        timestamp_ms: now,
    };
    handle_receipt_expectations(core, &stored, &synth_receipt, now, doors)
}

fn handle_receipt_expectations<S: Store>(
    core: &mut Core<S>,
    stored_receipt: &EventRecord,
    receipt: &monoharness_protocol::Receipt,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut effects = Vec::new();

    // 1. Update open Response / Effect predictions tied to this action_id.
    let pred_ids = core
        .state()
        .expectation_book
        .find_predictions_for_action(&receipt.action_id);
    for pid in pred_ids {
        let Some(pred) = core
            .state()
            .expectation_book
            .expectations
            .get(&pid)
            .cloned()
        else {
            continue;
        };
        if pred.kind == ExpectKind::Response {
            let next_state = match receipt.outcome {
                ReceiptOutcome::Done
                    if pred
                        .response_spec
                        .as_ref()
                        .is_some_and(|s| s.accept_done_receipt) =>
                {
                    Some(ExpectationLifecycleState::Answered)
                }
                ReceiptOutcome::Failed | ReceiptOutcome::Refused => {
                    Some(ExpectationLifecycleState::Cancelled)
                }
                _ => None,
            };
            if let Some(to_state) = next_state {
                let tr = EventRecord::derived_from(
                    stored_receipt,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    stored_receipt.place.clone(),
                    stored_receipt.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: pid,
                        action_id: Some(receipt.action_id.clone()),
                        h_act: receipt.h_act.clone(),
                        from_state: Some(pred.state),
                        to_state,
                    }),
                );
                append_and_apply(core, tr)?;
            }
        } else if pred.kind == ExpectKind::Effect
            && matches!(
                receipt.outcome,
                ReceiptOutcome::Failed | ReceiptOutcome::Refused
            )
        {
            let tr = EventRecord::derived_from(
                stored_receipt,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored_receipt.place.clone(),
                stored_receipt.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: pid,
                    action_id: Some(receipt.action_id.clone()),
                    h_act: receipt.h_act.clone(),
                    from_state: Some(pred.state),
                    to_state: ExpectationLifecycleState::Cancelled,
                }),
            );
            append_and_apply(core, tr)?;
        }
    }

    // 2. Update linked Promise / Goal / PendingApproval expectation.
    let Some(exp_id) = core
        .state()
        .expectation_book
        .find_by_action(&receipt.action_id)
    else {
        return Ok(effects);
    };
    let Some(exp) = core
        .state()
        .expectation_book
        .expectations
        .get(&exp_id)
        .cloned()
    else {
        return Ok(effects);
    };
    if !matches!(
        exp.kind,
        ExpectKind::Promise | ExpectKind::Goal | ExpectKind::PendingApproval
    ) {
        return Ok(effects);
    }

    // Record delivered_units & termination_reason on the expectation record.
    if let Some(mut_exp) = core
        .state_mut()
        .expectation_book
        .expectations
        .get_mut(&exp_id)
    {
        if receipt.delivered_units.is_some() {
            mut_exp.delivered_units = receipt.delivered_units;
        }
        if receipt.termination_reason.is_some() {
            mut_exp.termination_reason = receipt.termination_reason;
        }
    }

    let is_preempted = matches!(
        receipt.termination_reason,
        Some(TerminationReason::PreemptedExternal | TerminationReason::CanceledByCore)
    );

    match receipt.outcome {
        ReceiptOutcome::Held => {
            // Park in non-retrying PendingApproval pinned to H_act; never schedule retry.
            let pa_rec = EventRecord::derived_from(
                stored_receipt,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored_receipt.place.clone(),
                stored_receipt.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: exp_id,
                    action_id: Some(receipt.action_id.clone()),
                    h_act: receipt.h_act.clone(),
                    from_state: Some(exp.state),
                    to_state: ExpectationLifecycleState::PendingApproval,
                }),
            );
            append_and_apply(core, pa_rec)?;
        }
        ReceiptOutcome::Done => {
            if exp.state == ExpectationLifecycleState::PendingApproval
                && let Some(pinned) = &exp.last_h_act
                && receipt.h_act.as_ref().is_some_and(|h| h != pinned)
            {
                // Anti-TOCTOU H_act mismatch rejects completion.
                let rej_rec = EventRecord::derived_from(
                    stored_receipt,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    stored_receipt.place.clone(),
                    stored_receipt.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: exp_id,
                        action_id: Some(receipt.action_id.clone()),
                        h_act: receipt.h_act.clone(),
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Rejected,
                    }),
                );
                append_and_apply(core, rej_rec)?;
                return Ok(effects);
            }

            let to_state = if exp.kind == ExpectKind::Goal {
                ExpectationLifecycleState::Reached
            } else if now > exp.due_ms {
                ExpectationLifecycleState::KeptLate
            } else {
                ExpectationLifecycleState::Kept
            };
            let done_rec = EventRecord::derived_from(
                stored_receipt,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored_receipt.place.clone(),
                stored_receipt.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: exp_id,
                    action_id: Some(receipt.action_id.clone()),
                    h_act: receipt.h_act.clone(),
                    from_state: Some(exp.state),
                    to_state,
                }),
            );
            append_and_apply(core, done_rec)?;
            let mut unblocked = flush_deferred_dependents(core, exp_id, now, doors)?;
            effects.append(&mut unblocked);
        }
        ReceiptOutcome::Failed | ReceiptOutcome::Unknown if is_preempted => {
            // Preempted or core-cancelled: clean stop, zero retries, zero reliability/learning penalty.
            let cancel_rec = EventRecord::derived_from(
                stored_receipt,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored_receipt.place.clone(),
                stored_receipt.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: exp_id,
                    action_id: Some(receipt.action_id.clone()),
                    h_act: receipt.h_act.clone(),
                    from_state: Some(exp.state),
                    to_state: ExpectationLifecycleState::Cancelled,
                }),
            );
            append_and_apply(core, cancel_rec)?;
        }
        ReceiptOutcome::Failed | ReceiptOutcome::Unknown => {
            if exp.state != ExpectationLifecycleState::PendingApproval
                && exp.retry_count < DEFAULT_PROMISE_RETRY_MAX
            {
                let next_count = exp.retry_count + 1;
                let delay_ms = DEFAULT_PROMISE_RETRY_BASE_MS
                    .saturating_mul(1u64 << (next_count - 1).min(20));
                let next_retry_at_ms = now.saturating_add_ms(delay_ms);
                let retry_rec = EventRecord::derived_from(
                    stored_receipt,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    stored_receipt.place.clone(),
                    stored_receipt.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationRetryScheduled {
                        expectation_id: exp_id,
                        action_id: receipt.action_id.clone(),
                        retry_count: next_count,
                        next_retry_at_ms,
                    }),
                );
                append_and_apply(core, retry_rec)?;
            } else {
                let fail_rec = EventRecord::derived_from(
                    stored_receipt,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    stored_receipt.place.clone(),
                    stored_receipt.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: exp_id,
                        action_id: Some(receipt.action_id.clone()),
                        h_act: receipt.h_act.clone(),
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Failed,
                    }),
                );
                append_and_apply(core, fail_rec)?;
                let mut wake_effects = wake_reasoning_for_expectation(core, &exp, now, doors)?;
                effects.append(&mut wake_effects);
            }
        }
        ReceiptOutcome::Refused => {
            let fail_rec = EventRecord::derived_from(
                stored_receipt,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored_receipt.place.clone(),
                stored_receipt.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: exp_id,
                    action_id: Some(receipt.action_id.clone()),
                    h_act: receipt.h_act.clone(),
                    from_state: Some(exp.state),
                    to_state: ExpectationLifecycleState::Failed,
                }),
            );
            append_and_apply(core, fail_rec)?;
            let mut wake_effects = wake_reasoning_for_expectation(core, &exp, now, doors)?;
            effects.append(&mut wake_effects);
        }
    }

    Ok(effects)
}


