//! Receipt and action-cancellation turn execution and expectation reconciliation.

use monoharness_protocol::{
    ActionId, ActorId, Audience, ExpectKind, OpaquePayload, OriginActor, PlaceId, ReceiptOutcome,
    Taint, TerminationReason, Time,
};

use crate::event::{
    EventDetail, EventKind, EventRecord, ExpectationLifecycleState, NumericFeatures,
};
use crate::ports::{Doors, Store};
use crate::working_memory::extract_working_memory_update_from_receipt;
use crate::{Core, CoreError, Effect};

use super::context_emit::{append_and_apply, join_min_taint, wake_reasoning_for_expectation};
use super::sleep_and_beliefs::flush_recalibration_if_pending;

const DEFAULT_PROMISE_RETRY_MAX: u32 = 3;
const DEFAULT_PROMISE_RETRY_BASE_MS: u64 = 1_000;

use super::wake::flush_deferred_dependents;

pub(super) fn find_action_or_held_event_by_id<S: Store>(
    core: &Core<S>,
    action_id: &ActionId,
) -> Result<Option<EventRecord>, CoreError> {
    if let Some(inflight) = core.state().in_flight_actions.get(action_id)
        && let Some(ev) = core.store().get(inflight.event_id)?
    {
        return Ok(Some(ev));
    }
    if let Some(pending) = core.state().pending_approvals.get(action_id)
        && let Some(ev) = core.store().get(pending.event_id)?
    {
        return Ok(Some(ev));
    }
    Ok(None)
}

/// Whether `detail` reports a background job that is still running (polling is progress).
pub(super) fn is_running_job_receipt(detail: Option<&str>) -> bool {
    fn entry_running(data: &crate::mini_json::Value) -> bool {
        data["job_id"].as_str().is_some_and(|id| !id.is_empty())
            && (data["running"].as_bool() == Some(true)
                || data["status"].as_str() == Some("running"))
    }
    detail
        .and_then(crate::mini_json::parse)
        .is_some_and(|data| {
            entry_running(&data)
                || data["jobs"]
                    .as_array()
                    .is_some_and(|jobs| jobs.iter().any(entry_running))
        })
}

/// Adds to a result how often the same call has given it, from the third time in a row.
fn with_repeat_notice<S: Store>(
    core: &Core<S>,
    action_id: monoharness_protocol::EventId,
    receipt: &monoharness_protocol::Receipt,
    payload: OpaquePayload,
) -> Result<OpaquePayload, CoreError> {
    if is_running_job_receipt(receipt.detail.as_deref()) {
        return Ok(payload);
    }
    let times = match core.store().get(action_id)? {
        Some(action) => super::logical::times_repeated(core, &action, receipt)?,
        None => 1,
    };
    if times < 3 {
        return Ok(payload);
    }
    let notice = format!("\nsame result as before ({times} times)");
    Ok(OpaquePayload::from_bytes(
        [payload.as_bytes(), notice.as_bytes()].concat(),
    ))
}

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
    let was_pending_approval = core
        .state()
        .pending_approvals
        .contains_key(&receipt.action_id);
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
            None if was_pending_approval => {
                match find_action_or_held_event_by_id(core, &receipt.action_id)? {
                    Some(p) => (
                        p.place.clone(),
                        p.audience.clone(),
                        p.origin_actor.clone(),
                        p.taint,
                        Some(p.id),
                    ),
                    None => (
                        PlaceId::new("unknown"),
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
                Taint::Untrusted,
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
    // A tool's output is content from outside (a web page, a file, a plugin) whatever the
    // trust of the turn that asked for it, so a receipt that carries it never inherits the
    // owner's Trusted taint: actions it leads to go through the taint quarantine.
    // The gateway's own tools about itself report only its own state (settings, souls,
    // plan, status), so their receipts are not outside content and do not taint.
    let carries_tool_output = receipt.detail.as_deref().is_some_and(|d| !d.is_empty())
        && !is_gateway_state_capability(receipt.capability_id.as_str())
        && receipt.capability_id.as_str() != super::workers::TASK_START
        && !core
            .state()
            .capability_descriptors
            .get(&receipt.capability_id)
            .is_some_and(|d| d.flags.communicative);
    let taint = if carries_tool_output {
        join_min_taint(taint, Taint::Untrusted)
    } else if receipt.capability_id.as_str() == super::workers::TASK_START {
        super::workers::taint_of_report(core, taint, &receipt.action_id)
    } else {
        taint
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

    let receipt_payload_text = crate::state::format_receipt_text(
        receipt.reason_code.as_deref(),
        receipt.detail.as_deref(),
    );
    let receipt_payload = match receipt_payload_text.as_deref() {
        Some(txt) if txt.len() > crate::state::RECEIPT_SPILLOVER_THRESHOLD_BYTES => {
            let spill = crate::state::build_receipt_spillover(txt);
            OpaquePayload::from_bytes(spill.summary.as_bytes())
        }
        Some(txt) => OpaquePayload::from_bytes(txt.as_bytes()),
        None => OpaquePayload::default(),
    };
    let speaks = core
        .state()
        .capability_descriptors
        .get(&receipt.capability_id)
        .is_some_and(|d| d.flags.communicative);
    let receipt_payload = match cause_id {
        _ if speaks && was_pending_approval && receipt.outcome == ReceiptOutcome::Done => {
            let sent = "The owner allowed this message and it was sent. Do not send it again. ";
            OpaquePayload::from_bytes([sent.as_bytes(), receipt_payload.as_bytes()].concat())
        }
        Some(id) if receipt.outcome == ReceiptOutcome::Done && !receipt_payload.is_empty() => {
            with_repeat_notice(core, id, &receipt, receipt_payload)?
        }
        _ => receipt_payload,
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
    maybe_record_working_memory_from_receipt(core, &stored, &receipt, cause_id, now)?;
    if core.state().recalibration_pending {
        flush_recalibration_if_pending(core, &stored, "capability_receipt_change", now, doors)?;
    }
    // Tool receipt outcome bookkeeping (error doom-loop streak + bg_status fingerprint
    // reset) applies to every turn, including logical turns that park and resume.
    let is_non_comm_tool = core
        .state()
        .capability_descriptors
        .get(&receipt.capability_id)
        .is_some_and(|d| !d.flags.communicative);
    let non_fault = matches!(
        receipt.termination_reason,
        Some(TerminationReason::PreemptedExternal | TerminationReason::CanceledByCore)
    );
    if is_non_comm_tool && !non_fault {
        let conv_place = if let Some(action_eid) = cause_id
            && let Ok(Some(action_ev)) = core.store().get(action_eid)
        {
            action_ev
                .caused_by
                .first()
                .and_then(|tid| core.store().get(*tid).ok().flatten())
                .map_or(action_ev.place, |thought_ev| thought_ev.place)
        } else {
            stored.place.clone()
        };
        let target = cause_id
            .and_then(|eid| core.store().get(eid).ok().flatten())
            .map(|ev| crate::turn::actions::extract_tool_target_key(ev.payload.as_bytes()))
            .unwrap_or_default();
        match receipt.outcome {
            ReceiptOutcome::Done => {
                core.state_mut().record_tool_receipt_outcome(
                    &conv_place,
                    &receipt.capability_id,
                    &target,
                    None,
                );
                if is_running_job_receipt(receipt.detail.as_deref()) {
                    core.state_mut()
                        .clear_tool_fingerprints_for_cap(&conv_place, &receipt.capability_id);
                }
            }
            ReceiptOutcome::Failed | ReceiptOutcome::Refused => {
                let code = receipt
                    .reason_code
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("failed");
                core.state_mut().record_tool_receipt_outcome(
                    &conv_place,
                    &receipt.capability_id,
                    &target,
                    Some(code),
                );
            }
            ReceiptOutcome::Held => {
                // Held attempts count toward the doom-loop streak: a model that
                // re-emits the same held tool every step (preamble spam) must
                // trip the >=5 brake like repeated failures do. A later Done
                // receipt for the same target clears the streak.
                core.state_mut().record_tool_receipt_outcome(
                    &conv_place,
                    &receipt.capability_id,
                    &target,
                    Some("awaiting_approval"),
                );
            }
            ReceiptOutcome::Unknown => {}
        }
    }

    let logical_turn = super::logical::for_event(core, &stored)?;
    if receipt.outcome == ReceiptOutcome::Done
        && core
            .state()
            .capability_catalog
            .get(&receipt.capability_id)
            .is_some_and(|c| c.descriptor.flags.communicative)
        && let Some(turn) = &logical_turn
        && let Some(entry) = core.state().turns.get(&turn.id)
        && entry.cause == crate::state::TurnCause::Digest
    {
        let digest_ids = entry.digest_ids.clone();
        for exp_id in digest_ids {
            if let Some(exp) = core
                .state()
                .expectation_book
                .expectations
                .get(&exp_id)
                .filter(|e| e.is_active())
                .cloned()
            {
                let place = exp
                    .places
                    .first()
                    .cloned()
                    .unwrap_or_else(|| stored.place.clone());
                let kept_rec = EventRecord::derived_from(
                    &stored,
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
                        action_id: Some(receipt.action_id.clone()),
                        h_act: receipt.h_act.clone(),
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Kept,
                    }),
                );
                append_and_apply(core, kept_rec)?;
            }
        }
    }
    let mut effects =
        handle_receipt_expectations(core, &stored, &receipt, now, doors, logical_turn.is_none())?;
    if let Some(turn) = &logical_turn {
        effects.extend(super::logical::settle(
            turn, core, &stored, &receipt, now, doors,
        )?);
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
            let pa_cap = pa.capability_id.clone();
            match find_action_or_held_event_by_id(core, &action_id)? {
                Some(p) => (
                    pa_cap,
                    p.place.clone(),
                    p.audience.clone(),
                    p.origin_actor.clone(),
                    p.taint,
                    Some(p.id),
                ),
                None => (
                    pa.capability_id.clone(),
                    PlaceId::new("unknown"),
                    Audience::new([ActorId::new("core")]),
                    OriginActor::new(ActorId::new("core")),
                    Taint::Trusted,
                    None,
                ),
            }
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
    let logical_turn = super::logical::for_event(core, &stored)?;
    let mut effects = Vec::new();
    // No plugin runs a task; its own turn is stopped at the end of this step.
    if synth_receipt.capability_id.as_str() != super::workers::TASK_START {
        effects.push(Effect::Cancel {
            action_id: synth_receipt.action_id.clone(),
        });
    }
    effects.extend(handle_receipt_expectations(
        core,
        &stored,
        &synth_receipt,
        now,
        doors,
        logical_turn.is_none(),
    )?);
    if let Some(turn) = logical_turn
        && !turn.read(core)?.terminal
    {
        turn.record(
            core,
            &stored,
            super::logical::CANCELLED,
            crate::mini_json::obj(vec![(
                "reason".into(),
                crate::mini_json::s("action_cancelled"),
            )]),
            now,
        )?;
    }
    Ok(effects)
}

fn handle_receipt_expectations<S: Store>(
    core: &mut Core<S>,
    stored_receipt: &EventRecord,
    receipt: &monoharness_protocol::Receipt,
    now: Time,
    doors: &mut dyn Doors,
    allow_reasoning_wake: bool,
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
                let delay_ms =
                    DEFAULT_PROMISE_RETRY_BASE_MS.saturating_mul(1u64 << (next_count - 1).min(20));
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
                if allow_reasoning_wake {
                    effects.extend(wake_reasoning_for_expectation(core, &exp, now, doors)?);
                }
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
            if allow_reasoning_wake {
                effects.extend(wake_reasoning_for_expectation(core, &exp, now, doors)?);
            }
        }
    }

    Ok(effects)
}

fn maybe_record_working_memory_from_receipt<S: Store>(
    core: &mut Core<S>,
    stored_receipt: &EventRecord,
    receipt: &monoharness_protocol::Receipt,
    cause_id: Option<monoharness_protocol::EventId>,
    now: Time,
) -> Result<(), CoreError> {
    let Some(action_eid) = cause_id else {
        return Ok(());
    };
    let Some(action_ev) = core.store().get(action_eid)? else {
        return Ok(());
    };

    let active_goal_if_unset = if core
        .state()
        .working_memory
        .get(&stored_receipt.place)
        .is_none_or(|wm| wm.active_goal.is_none())
    {
        let soul_id = core.state().soul_actor_id.clone();
        action_ev
            .caused_by
            .iter()
            .filter_map(|&cid| core.store().get(cid).ok().flatten())
            .find(|rec| {
                rec.kind == EventKind::Percept && rec.actor != soul_id && !rec.payload.is_empty()
            })
            .and_then(|rec| {
                let s = String::from_utf8_lossy(rec.payload.as_bytes())
                    .trim()
                    .to_owned();
                (!s.is_empty()).then_some(s)
            })
    } else {
        None
    };

    let Some(update) = extract_working_memory_update_from_receipt(
        &receipt.capability_id,
        action_ev.payload.as_bytes(),
        receipt.outcome,
        receipt.reason_code.as_deref(),
        receipt.detail.as_deref(),
        active_goal_if_unset.as_deref(),
        now,
    ) else {
        return Ok(());
    };

    let mut preview = core
        .state()
        .working_memory
        .get(&stored_receipt.place)
        .cloned()
        .unwrap_or_default();
    preview.apply_update(
        &update,
        stored_receipt.id,
        &stored_receipt.audience,
        stored_receipt.taint,
        now,
    );
    let summary = preview.summary_text();
    let wm_ev = EventRecord::derived_from(
        stored_receipt,
        EventKind::LearningChange,
        now,
        ActorId::new("core"),
        stored_receipt.place.clone(),
        stored_receipt.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(summary.as_bytes()),
        Vec::new(),
        Some(EventDetail::WorkingMemoryUpdated {
            update,
            trigger_event_id: Some(stored_receipt.id),
        }),
    );
    append_and_apply(core, wm_ev)?;
    Ok(())
}

/// Capabilities of the built-in gateway concierge that report only the gateway's own
/// state. Their receipts never carry content from other people, the web or files, and of a plugin
/// only what it says about its own setup.
/// Schedules (text others may have asked for) are left out on purpose: they can carry outside
/// content. Of the plugin catalog an assistant gets only the ids, never its text.
const GATEWAY_STATE_CAPABILITIES: &[&str] = &[
    "system.config_inspect",
    "system.status_diagnose",
    "system.subscription_info",
    "system.plugin_config",
    "system.plugin_manage",
    "system.plugin_write",
    "system.soul_manage",
    "harness.state",
    "harness.change",
];

fn is_gateway_state_capability(capability_id: &str) -> bool {
    GATEWAY_STATE_CAPABILITIES.contains(&capability_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_receipt_detail_checks_running_job_linearly() {
        let body = "Laporan penjualan kue nastar selesai, status pembayaran lunas. ".repeat(20_000);
        let detail = format!(r#"{{"status":200,"len":{},"body":"{body}"}}"#, body.len());
        let t0 = std::time::Instant::now();
        assert!(!is_running_job_receipt(Some(&detail)));
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "is_running_job_receipt on {} bytes took {:?}",
            detail.len(),
            t0.elapsed()
        );

        let u_body = "\\\\u0041".repeat(200_000);
        let u_detail = format!(r#"{{"status":200,"len":1200000,"body":"{u_body}"}}"#);
        let t1 = std::time::Instant::now();
        assert!(!is_running_job_receipt(Some(&u_detail)));
        assert!(
            t1.elapsed() < std::time::Duration::from_secs(5),
            "is_running_job_receipt on u0041 ({} bytes) took {:?}",
            u_detail.len(),
            t1.elapsed()
        );
    }
}
