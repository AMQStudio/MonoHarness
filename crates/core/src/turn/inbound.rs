//! Inbound percept, identity, body-state, and actor-facts turn execution.


use monoharness_protocol::{
    ActorId, Audience, CURRENT_PROTOCOL_VERSION,
    ChannelId, EventId, ExpectKind, OpaquePayload, OriginActor,
    PlaceId, Taint, Time,
};

use crate::event::{
    DecisionOutcome, DoorKind, EventDetail, EventKind, EventRecord, ExpectationLifecycleState,
    NumericFeatures,
};
use crate::expectations::{
    ExpectationRecord, PendingClassifyKind, max_matching_cosine,
};
use crate::gate::{DecisionReason, DecisionTrace};
use crate::neural::{DEFAULT_H_DIM, FEATURE_SCHEMA_VERSION, GateArm, GateClass};
use crate::ports::{DoorDecision, Doors, ModelPurpose, Store};
use crate::rng::SeededRng;
use crate::state::{encode_actor_facts_from_msg, encode_body_status, encode_identity_payload};
use crate::{Core, CoreError, Effect};

use super::context_emit::{
    append_and_apply, build_classify_plan, record_classify_refusal, wake_reasoning_for_event_with_extra,
};
use super::sleep_and_beliefs::{
    flush_recalibration_if_pending, record_place_adapt_feedback, record_synaptic_feedback,
};

const DEFAULT_SILENCE_SAMPLE_RATE: f64 = 0.20;
const DEFAULT_PATIENCE_MS: u64 = 2_000;
const DEFAULT_RESPONSE_EXPIRY_QUANTILE: f64 = 0.90;




pub(super) fn handle_percept_input<S: Store>(
    core: &mut Core<S>,
    mut percept: Box<monoharness_protocol::Percept>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    percept.validate(CURRENT_PROTOCOL_VERSION)?;
    let origin = percept
        .origin_actor
        .clone()
        .unwrap_or_else(|| OriginActor::new(percept.actor.clone()));
    let nf = NumericFeatures {
        f_modal: percept.f_modal,
        orient: percept.orient.clone(),
        deg_soul: None,
        dialogue_act_gap: percept.dialogue_act_gap,
        delta_obs: percept.delta_obs,
        length: percept.length,
        negative_flag: percept.negative_flag,
        repair: percept.repair,
        continued_attention: percept.continued_attention,
        slots: Vec::new(),
    };
    let mut root = EventRecord::new_root(
        EventKind::Percept,
        percept.timestamp_ms,
        percept.actor.clone(),
        percept.place.clone(),
        percept.audience.clone(),
        origin,
        percept.taint,
        nf,
        percept.payload.clone(),
        percept.attachments.clone(),
        Some(EventDetail::PerceptMeta {
            addressees: percept.addressees.clone(),
            named: percept.named.clone(),
            reply_to: percept.reply_to,
            correlation_id: percept.correlation_id.clone(),
            embeddings: percept.embeddings.clone(),
            is_dyadic_chat: false,
            answered: 0.0,
            channel: percept.channel.clone(),
            peer_expertise_margin: percept.peer_expertise_margin,
        }),
    );
    if let Some(reply_to) = percept.reply_to {
        root.caused_by.push(reply_to);
    }

    // Record-first guarantee: append BEFORE touching state or calling doors.
    let stored = append_and_apply(core, root)?;

    // Step 3: inbound door (only reached after append succeeded).
    let decision = doors.inbound(&mut percept);
    let blocked = match decision {
        DoorDecision::Allow => false,
        DoorDecision::Strip {
            removed_ids: _,
            rule,
        } => {
            let verdict_rec = EventRecord::derived_from(
                &stored,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Inbound,
                    target_event_id: Some(stored.id),
                    rule,
                    verdict: "strip".to_owned(),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, verdict_rec)?;
            false
        }
        DoorDecision::Hold { rule, reason } => {
            let verdict_rec = EventRecord::derived_from(
                &stored,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Inbound,
                    target_event_id: Some(stored.id),
                    rule,
                    verdict: format!("hold: {reason}"),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, verdict_rec)?;
            true
        }
        DoorDecision::Refuse { rule, reason } => {
            let verdict_rec = EventRecord::derived_from(
                &stored,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Inbound,
                    target_event_id: Some(stored.id),
                    rule,
                    verdict: format!("refuse: {reason}"),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, verdict_rec)?;
            true
        }
    };

    // Cancel any matching open patience `wait`s if a third party answered first (A-08),
    // and check agency (`self_caused`), response predictions, judged silence, and free-text conditions.
    let mut extra_classify_effects: Vec<Effect> = Vec::new();
    let mut matched_resp_id: Option<EventId> = None;
    let mut content_miss_event_id: Option<EventId> = None;
    if !blocked {
        // Agency check (R-09, R-36): self-caused match suppresses appraisal and reasoning.
        if let Some(eff_id) = core
            .state()
            .expectation_book
            .match_self_caused_effect(&stored, &core.state().soul_actor_id)
        {
            let eff_kept = EventRecord::derived_from(
                &stored,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: eff_id,
                    action_id: None,
                    h_act: None,
                    from_state: Some(ExpectationLifecycleState::Open),
                    to_state: ExpectationLifecycleState::Kept,
                }),
            );
            append_and_apply(core, eff_kept)?;
            let self_trace = core
                .state()
                .step_self_caused_neural(&stored, core.neural_model());
            let self_dec = EventRecord::derived_from(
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
                    reason: Some(DecisionReason::SelfCaused),
                    trace: self_trace.map(Box::new),
                }),
            );
            append_and_apply(core, self_dec)?;
            return Ok(Vec::new());
        }

        let matching_waits: Vec<_> = core
            .state()
            .open_waits
            .values()
            .filter(|w| w.matches_third_party_reply(&stored, &core.state().soul_actor_id))
            .cloned()
            .collect();
        for wait in matching_waits {
            let cancel_exp = EventRecord::derived_from(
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
                    to_state: ExpectationLifecycleState::Cancelled,
                }),
            );
            append_and_apply(core, cancel_exp)?;

            let withheld_rec = EventRecord::derived_from(
                &stored,
                EventKind::Withheld,
                now,
                ActorId::new("core"),
                wait.place.clone(),
                wait.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::Withheld {
                    target_event_id: wait.target_event_id,
                    raw_confidence_0_20: 0,
                    calibrated_confidence: 0.0,
                    report_threshold: 0.0,
                    reason: "yielded".to_owned(),
                }),
            );
            append_and_apply(core, withheld_rec)?;

            let h_dim = core.neural_model().map_or(DEFAULT_H_DIM, |m| m.config.h_dim);
            let zeros = vec![0.0_f32; h_dim];
            let yield_trace = DecisionTrace {
                neural: crate::neural::neutral_outputs(&zeros),
                model_blake3: core.neural_model().map(|m| m.blake3),
                feature_schema_version: FEATURE_SCHEMA_VERSION,
                online_adaptation_applied: false,
                commitment_bypass: false,
                self_caused: false,
                draw: 0.0,
                probability: 0.0,
                outcome: DecisionOutcome::Silent,
                reason: DecisionReason::Yielded,
            };
            let yield_dec = EventRecord::derived_from(
                &stored,
                EventKind::Decision,
                now,
                ActorId::new("core"),
                wait.place.clone(),
                wait.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::Decision {
                    target_event_id: wait.target_event_id,
                    outcome: DecisionOutcome::Silent,
                    salience: 0.0,
                    threshold: 0.0,
                    probability: 0.0,
                    draw: 0.0,
                    reason: Some(DecisionReason::Yielded),
                    trace: Some(Box::new(yield_trace)),
                }),
            );
            append_and_apply(core, yield_dec)?;
            let wait_syn_feats = core
                .state()
                .place_adapt
                .get(&wait.place)
                .and_then(|ad| {
                    ad.pending_traces
                        .iter()
                        .rev()
                        .find(|t| t.event_id == wait.target_event_id)
                        .or_else(|| {
                            ad.pending_traces
                                .iter()
                                .rev()
                                .find(|t| t.arm == GateArm::Wait)
                        })
                        .map(|t| t.features)
                })
                .unwrap_or([1.0, -1.0, -1.0, 0.0, 0.0, 0.0, -1.0, -1.0]);
            record_synaptic_feedback(
                core,
                Some(&stored),
                &wait.place,
                GateArm::Wait,
                0.35,
                false,
                wait_syn_feats,
                stored.taint,
                now,
            )?;
            record_synaptic_feedback(
                core,
                Some(&stored),
                &wait.place,
                GateArm::Go,
                -0.25,
                false,
                wait_syn_feats,
                stored.taint,
                now,
            )?;
        }

        // Link incoming percepts that belong to an active Goal chain (reply_to / caused_by).
        if let Some(goal_id) = core.state().expectation_book.matches_goal_chain(&stored) {
            let link_ev = EventRecord::derived_from(
                &stored,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationLinked {
                    expectation_id: goal_id,
                    linked_event_id: stored.id,
                    action_id: None,
                }),
            );
            append_and_apply(core, link_ev)?;
        }

        // Identify matching open non-silence Response prediction BEFORE appraisal so gate sees commitment.
        matched_resp_id = core
            .state()
            .expectation_book
            .matches_any_response_prediction(
                &stored,
                &core.state().soul_actor_id,
                percept.reply_to,
            );

        // Check existing judged silences (answered by another participant OR re-ask by sender).
        process_judged_silences_on_percept(
            core,
            &stored,
            &percept,
            now,
            &mut extra_classify_effects,
        )?;

        // Check open free-text conditions and unlinked Goal similarity.
        process_free_text_conditions_on_percept(
            core,
            &stored,
            &percept,
            now,
            &mut extra_classify_effects,
        )?;
    }

    let mut gate_outcome = None;
    let mut audit_withheld: Option<(u8, f64, f64, &'static str)> = None;
    let suppress_peer_turn_alloc = !blocked
        && core
            .state()
            .is_peer_turn_allocation_suppressed(&stored.actor, &stored.place);
    let detail = if blocked {
        audit_withheld = Some((0, 0.0, 0.0, "door_blocked"));
        EventDetail::Decision {
            target_event_id: stored.id,
            outcome: DecisionOutcome::DoorBlocked,
            salience: 0.0,
            threshold: 0.0,
            probability: 0.0,
            draw: 0.0,
            reason: Some(DecisionReason::DoorBlocked),
            trace: None,
        }
    } else {
        let gate = core.state().appraise_percept_record(
            &stored,
            core.config(),
            core.neural_model(),
            0,
        );
        if let Some(reason_tag) = gate.trace.silence_audit_reason() {
            let raw_conf = (gate.probability * 20.0).round().clamp(0.0, 20.0) as u8;
            audit_withheld = Some((raw_conf, gate.probability, 0.0, reason_tag));
        }
        let d = EventDetail::Decision {
            target_event_id: stored.id,
            outcome: gate.outcome,
            salience: gate.probability,
            threshold: 0.0,
            probability: gate.probability,
            draw: gate.draw,
            reason: Some(gate.reason),
            trace: Some(Box::new(gate.trace.clone())),
        };
        gate_outcome = Some(gate);
        d
    };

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
        Some(detail),
    );
    append_and_apply(core, dec)?;

    if let Some((raw_conf, cal_conf, thr, reason_tag)) = audit_withheld {
        let withheld_rec = EventRecord::derived_from(
            &stored,
            EventKind::Withheld,
            now,
            ActorId::new("core"),
            stored.place.clone(),
            stored.audience.clone(),
            None,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::Withheld {
                target_event_id: stored.id,
                raw_confidence_0_20: raw_conf,
                calibrated_confidence: cal_conf,
                report_threshold: thr,
                reason: reason_tag.to_owned(),
            }),
        );
        append_and_apply(core, withheld_rec)?;
    }

    // Now finalize any matched Response prediction (evaluating R-18 content miss).
    if let Some(resp_id) = matched_resp_id {
        let miss_opt = core.state_mut().expectation_book.evaluate_response_content(
            resp_id,
            &stored,
            &percept.embeddings,
        );
        if let Some(miss) = miss_opt {
            let miss_rec = EventRecord::derived_from(
                &stored,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ContentMiss {
                    expectation_id: resp_id,
                    reply_event_id: stored.id,
                    who: miss.who,
                    timing_delta_ms: miss.timing_delta_ms,
                    distance: miss.distance,
                    usual_distance: miss.usual_distance,
                    z_score: miss.z_score,
                }),
            );
            let stored_miss = append_and_apply(core, miss_rec)?;
            content_miss_event_id = Some(stored_miss.id);
            let fail_rec = EventRecord::derived_from(
                &stored,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: resp_id,
                    action_id: None,
                    h_act: None,
                    from_state: Some(ExpectationLifecycleState::Open),
                    to_state: ExpectationLifecycleState::Failed,
                }),
            );
            append_and_apply(core, fail_rec)?;
        } else {
            let ans_rec = EventRecord::derived_from(
                &stored,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationTransition {
                    expectation_id: resp_id,
                    action_id: None,
                    h_act: None,
                    from_state: Some(ExpectationLifecycleState::Open),
                    to_state: ExpectationLifecycleState::Answered,
                }),
            );
            append_and_apply(core, ans_rec)?;
        }
    }

    if let Some(gate) = gate_outcome {
        // V2.2 p_user_correction Loop B: emit event-sourced propensity-weighted delayed
        // negative AdaptFeedbackApplied on GateArm::Go when calibrated p_user_correction
        // >= 0.65 follows a recent visible soul act, strictly subject to Taint & online_adaptation guards.
        if let Some(p_corr) = gate.neural.p_user_correction
            && p_corr.is_finite()
            && p_corr >= crate::neural::USER_CORRECTION_REPAIR_THRESHOLD
            && stored.actor != core.state().soul_actor_id
            && core
                .state()
                .decision_v22_hints
                .get(&stored.id)
                .is_some_and(|h| !h.repair_context_ids.is_empty())
        {
            let p_go = gate.neural.gate_probs[3].max(0.15);
            let reward = -0.35 * (p_corr / p_go).clamp(0.0, 1.0);
            let go_feats = core
                .state()
                .place_adapt
                .get(&stored.place)
                .and_then(|ad| {
                    ad.pending_traces
                        .iter()
                        .rev()
                        .find(|t| t.arm == GateArm::Go)
                        .map(|t| t.features)
                })
                .unwrap_or_else(|| {
                    let x_v3 = crate::neural::extract_features_v3_from_state(
                        core.state(),
                        &percept,
                        now,
                        0,
                    );
                    crate::neural::synaptic_features_from_x_num(&x_v3)
                });
            record_place_adapt_feedback(
                core,
                Some(&stored),
                &stored.place,
                GateArm::Go,
                reward,
                true,
                stored.taint,
                now,
            )?;
            record_synaptic_feedback(
                core,
                Some(&stored),
                &stored.place,
                GateArm::Go,
                reward,
                true,
                go_feats,
                stored.taint,
                now,
            )?;
            record_synaptic_feedback(
                core,
                Some(&stored),
                &stored.place,
                GateArm::Wait,
                0.20 * (p_corr / p_go).clamp(0.0, 1.0),
                true,
                go_feats,
                stored.taint,
                now,
            )?;
        } else if let Some(p_corr) = gate.neural.p_user_correction
            && p_corr.is_finite()
            && p_corr < 0.35
            && stored.actor != core.state().soul_actor_id
            && percept.reply_to.is_some()
            && let Some(go_trace) = core.state().place_adapt.get(&stored.place).and_then(|ad| {
                ad.pending_traces
                    .iter()
                    .rev()
                    .find(|t| t.arm == GateArm::Go)
                    .cloned()
            })
            && core
                .state()
                .event_authors
                .get(percept.reply_to.as_ref().expect("is_some"))
                .is_some_and(|a| a == &core.state().soul_actor_id)
        {
            record_synaptic_feedback(
                core,
                Some(&stored),
                &stored.place,
                GateArm::Go,
                0.25,
                true,
                go_trace.features,
                stored.taint,
                now,
            )?;
        }

        if matches!(
            gate.outcome,
            DecisionOutcome::Note | DecisionOutcome::Silent
        ) && gate.reason != DecisionReason::Yielded
            && gate.reason != DecisionReason::DoorBlocked
            && gate.gate_class != GateClass::Wait
            && stored.actor != core.state().soul_actor_id
        {
            let propensity = if gate.outcome == DecisionOutcome::Note {
                Some(1.0)
            } else {
                let rho = DEFAULT_SILENCE_SAMPLE_RATE;
                let draw = SeededRng::draw_unit(
                    core.seed() ^ 0x517C_E001,
                    core.state().draw_key(stored.id),
                );
                if rho > 0.0 && draw < rho {
                    Some(rho)
                } else {
                    None
                }
            };
            if let Some(prop) = propensity {
                let medium = percept
                    .channel
                    .clone()
                    .unwrap_or_else(|| ChannelId::new(percept.actor.as_str()));
                let silence_window_ms = core
                    .state()
                    .expectation_book
                    .response_latency
                    .estimate_window_ms(
                        &stored.place,
                        &medium,
                        DEFAULT_PATIENCE_MS,
                        DEFAULT_RESPONSE_EXPIRY_QUANTILE,
                    );
                let silence_open = EventRecord::derived_from(
                    &stored,
                    EventKind::ExpectationOpened,
                    now,
                    ActorId::new("core"),
                    stored.place.clone(),
                    stored.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationRecordOpened {
                        expectation_id: stored.id,
                        origin_event_id: stored.id,
                        target_event_id: stored.id,
                        kind: ExpectKind::Response,
                        places: vec![stored.place.clone()],
                        people: vec![stored.actor.clone()],
                        domain: None,
                        condition: "judged_silence".to_owned(),
                        condition_embeddings: percept.embeddings.clone(),
                        due_ms: now.saturating_add_ms(silence_window_ms),
                        expiry_ms: now.saturating_add_ms(silence_window_ms),
                        recurrence: None,
                        promise_meta: None,
                        urgency_weight: 0.0,
                        action_id: None,
                        capability_id: None,
                        channel: percept.channel.clone(),
                        lat_min_ms: 0,
                        lat_max_ms: 0,
                        delta_pred: None,
                        sigma_channel: None,
                        correlation_id: None,
                        declared_sensor: false,
                        act_embeddings: Vec::new(),
                        expected_reply_embeddings: Vec::new(),
                        is_judged_silence: true,
                        silence_propensity: Some(prop),
                        silence_sender: Some(stored.actor.clone()),
                        stakes: 0.0,
                        medium: Some(medium),
                        about_ids: vec![stored.id],
                        accept_done_receipt: false,
                        expected_latency_ms: silence_window_ms,
                    }),
                );
                append_and_apply(core, silence_open)?;
            }
        }

        if gate.gate_class == GateClass::Wait && gate.wait_delta_ms > 0 {
            let medium = percept
                .channel
                .clone()
                .unwrap_or_else(|| ChannelId::new(percept.actor.as_str()));
            let soul_id = &core.state().soul_actor_id;
            let non_soul_audience = percept
                .audience
                .members
                .iter()
                .filter(|a| *a != soul_id)
                .count();
            let room_has_automated_peers = percept
                .audience
                .members
                .iter()
                .filter(|a| *a != soul_id)
                .any(|a| {
                    core.state()
                        .actor_facts
                        .get(a)
                        .is_some_and(|f| f.automated_peer)
                })
                || core
                    .state()
                    .place_participants
                    .get(&stored.place)
                    .is_some_and(|set| {
                        set.iter().filter(|a| *a != soul_id).any(|a| {
                            core.state()
                                .actor_facts
                                .get(a)
                                .is_some_and(|f| f.automated_peer)
                        })
                    });
            let jitter_ms = crate::gate::compute_open_wait_jitter_ms(
                core.seed(),
                core.state().draw_key(stored.id),
                non_soul_audience,
                room_has_automated_peers,
                percept.peer_expertise_margin,
            );
            let due_ms = now.saturating_add_ms(gate.wait_delta_ms.saturating_add(jitter_ms));
            let wait_rec = EventRecord::derived_from(
                &stored,
                EventKind::ExpectationOpened,
                now,
                ActorId::new("core"),
                stored.place.clone(),
                stored.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::ExpectationOpened {
                    expectation_id: stored.id,
                    target_event_id: stored.id,
                    kind: ExpectKind::Wait,
                    place: stored.place.clone(),
                    sender: stored.actor.clone(),
                    medium,
                    due_ms,
                    expiry_ms: due_ms,
                }),
            );
            append_and_apply(core, wait_rec)?;
            return Ok(extra_classify_effects);
        }

        if gate.outcome == DecisionOutcome::Go {
            let deg_soul = percept
                .delta_obs
                .map(|_| 0.0_f32)
                .or_else(|| {
                    percept
                        .orient
                        .iter()
                        .find(|o| o.actor == core.state().soul_actor_id)
                        .map(|o| o.score)
                })
                .unwrap_or(0.0);
            let turn_allocated = (percept.addressees.contains(&core.state().soul_actor_id)
                || f64::from(deg_soul) >= crate::state::DEFAULT_DEG_ALLOC_THRESHOLD)
                && !suppress_peer_turn_alloc;
            core.state_mut()
                .turn_allocated_by_trigger
                .insert(stored.id, turn_allocated);

            let mut wake_effects = wake_reasoning_for_event_with_extra(
                core,
                &stored,
                content_miss_event_id.as_slice(),
                now,
                doors,
            )?;
            wake_effects.extend(extra_classify_effects);
            return Ok(wake_effects);
        }
    }

    Ok(extra_classify_effects)
}

pub(super) fn handle_identity_input<S: Store>(
    core: &mut Core<S>,
    signed: monoharness_protocol::OwnerSigned<OpaquePayload>,
    now: Time,
) -> Result<Vec<Effect>, CoreError> {
    let rec = EventRecord::new_root(
        EventKind::IdentityChanged,
        now,
        signed.signer.clone(),
        PlaceId::new("core:identity"),
        Audience::new([signed.signer.clone()]),
        OriginActor::new(signed.signer.clone()),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(encode_identity_payload(&signed)),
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
    Ok(Vec::new())
}

pub(super) fn handle_body_state_input<S: Store>(
    core: &mut Core<S>,
    body_state: monoharness_protocol::BodyState,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let rec = EventRecord::new_root(
        EventKind::BodyState,
        body_state.timestamp_ms,
        ActorId::new(body_state.body_id.as_str()),
        PlaceId::new("core:body_state"),
        Audience::new([ActorId::new(body_state.body_id.as_str())]),
        OriginActor::new(ActorId::new(body_state.body_id.as_str())),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(vec![encode_body_status(body_state.status)]),
        Vec::new(),
        Some(EventDetail::BodyCapabilities {
            body_id: body_state.body_id.clone(),
            status: body_state.status,
            capabilities: body_state.capabilities,
        }),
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
    flush_recalibration_if_pending(
        core,
        &stored,
        "body_state_capability_change",
        now,
        doors,
    )?;
    Ok(Vec::new())
}

pub(super) fn handle_actor_facts_input<S: Store>(
    core: &mut Core<S>,
    actor_facts: monoharness_protocol::ActorFacts,
    now: Time,
) -> Result<Vec<Effect>, CoreError> {
    let rec = EventRecord::new_root(
        EventKind::ActorFacts,
        now,
        actor_facts.actor_id.clone(),
        PlaceId::new("core:actor_facts"),
        Audience::new([actor_facts.actor_id.clone()]),
        OriginActor::new(actor_facts.actor_id.clone()),
        if actor_facts.trusted_origin {
            Taint::Trusted
        } else {
            Taint::Provisional
        },
        NumericFeatures::default(),
        OpaquePayload::from_bytes(encode_actor_facts_from_msg(&actor_facts)),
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
    Ok(Vec::new())
}

fn process_judged_silences_on_percept<S: Store>(
    core: &mut Core<S>,
    stored: &EventRecord,
    percept: &monoharness_protocol::Percept,
    now: Time,
    classify_effects: &mut Vec<Effect>,
) -> Result<(), CoreError> {
    let silence_ids: Vec<EventId> = core
        .state()
        .expectation_book
        .expectations
        .values()
        .filter(|e| {
            e.kind == ExpectKind::Response
                && e.is_active()
                && e.response_spec
                    .as_ref()
                    .is_some_and(|s| s.is_judged_silence)
                && e.places.contains(&stored.place)
                && stored.timestamp_ms <= e.expiry_ms
        })
        .map(|e| e.expectation_id)
        .collect();

    for sid in silence_ids {
        let Some(exp) = core
            .state()
            .expectation_book
            .expectations
            .get(&sid)
            .cloned()
        else {
            continue;
        };
        let Some(spec) = &exp.response_spec else {
            continue;
        };
        let Some(sender) = &spec.silence_sender else {
            continue;
        };
        let propensity = spec.silence_sample_propensity.unwrap_or(1.0);

        if stored.actor != core.state().soul_actor_id && &stored.actor != sender {
            let addressed_sender = percept.reply_to == Some(exp.target_event_id)
                || percept.addressees.contains(sender)
                || percept.named.contains(sender);
            if addressed_sender {
                let sj = EventRecord::derived_from(
                    stored,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    stored.place.clone(),
                    exp.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::SilenceJudged {
                        expectation_id: sid,
                        target_event_id: exp.target_event_id,
                        missed: false,
                        reason: "answered_by_participant".to_owned(),
                        propensity,
                    }),
                );
                let sj_stored = append_and_apply(core, sj)?;
                let place_c = sj_stored.place.clone();
                let source_taint = sj_stored.taint;
                record_place_adapt_feedback(
                    core,
                    Some(&sj_stored),
                    &place_c,
                    GateArm::Silent,
                    0.5,
                    true,
                    source_taint,
                    now,
                )?;
                let tr = EventRecord::derived_from(
                    stored,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    stored.place.clone(),
                    exp.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: sid,
                        action_id: None,
                        h_act: None,
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Answered,
                    }),
                );
                append_and_apply(core, tr)?;
            }
        } else if &stored.actor == sender
            && stored.id != exp.target_event_id
            && !spec.awaiting_reask_classify
        {
            let lo = core.state().expectation_book.wake_gate.wake_gate_lo;
            let similar = max_matching_cosine(&percept.embeddings, &exp.condition_embeddings)
                .is_some_and(|s| s >= lo);
            if similar {
                match build_classify_plan(
                    core,
                    stored,
                    &exp,
                    now,
                    vec![exp.target_event_id, stored.id],
                ) {
                    Ok(plan) => {
                        if let Some(mut_exp) =
                            core.state_mut().expectation_book.expectations.get_mut(&sid)
                            && let Some(rs) = &mut mut_exp.response_spec
                        {
                            rs.awaiting_reask_classify = true;
                            rs.pending_reask_event_id = Some(stored.id);
                        }
                        core.state_mut().expectation_book.pending_classify.insert(
                            stored.id,
                            PendingClassifyKind::SilenceReask {
                                expectation_id: sid,
                            },
                        );
                        classify_effects.push(Effect::Model {
                            purpose: ModelPurpose::Classify,
                            plan,
                        });
                    }
                    Err(reason) => {
                        record_classify_refusal(core, stored, now, &reason)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn process_free_text_conditions_on_percept<S: Store>(
    core: &mut Core<S>,
    stored: &EventRecord,
    percept: &monoharness_protocol::Percept,
    now: Time,
    classify_effects: &mut Vec<Effect>,
) -> Result<(), CoreError> {
    if percept.embeddings.is_empty() || stored.actor == core.state().soul_actor_id {
        return Ok(());
    }
    if core
        .state()
        .expectation_book
        .pending_classify
        .contains_key(&stored.id)
    {
        return Ok(());
    }

    let lo = core.state().expectation_book.wake_gate.wake_gate_lo;
    let hi = core.state().expectation_book.wake_gate.wake_gate_hi;

    let candidates: Vec<ExpectationRecord> = core
        .state()
        .expectation_book
        .expectations
        .values()
        .filter(|e| {
            e.is_active()
                && !matches!(
                    e.kind,
                    ExpectKind::Response | ExpectKind::Effect | ExpectKind::Wait
                )
                && !e.condition_embeddings.is_empty()
                && stored.timestamp_ms <= e.expiry_ms
        })
        .cloned()
        .collect();

    for exp in candidates {
        // Already linked to this goal chain via reply_to/caused_by -> handled by commitment bypass.
        if exp.kind == ExpectKind::Goal && exp.goal_chain_ids.contains(&stored.id) {
            continue;
        }
        let Some(sim) = max_matching_cosine(&percept.embeddings, &exp.condition_embeddings) else {
            continue;
        };
        if sim < lo {
            continue;
        }
        if exp.kind != ExpectKind::Goal && hi.is_some_and(|h| sim >= h) {
            // Adopted upper band skips classification; transition condition expectation to Kept.
            let tr = EventRecord::derived_from(
                stored,
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                stored.place.clone(),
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
                    to_state: ExpectationLifecycleState::Kept,
                }),
            );
            append_and_apply(core, tr)?;
            return Ok(());
        }

        match build_classify_plan(core, stored, &exp, now, vec![exp.expectation_id, stored.id]) {
            Ok(plan) => {
                let pending = if exp.kind == ExpectKind::Goal {
                    PendingClassifyKind::GoalAttribution {
                        expectation_id: exp.expectation_id,
                        similarity: sim,
                    }
                } else {
                    PendingClassifyKind::Condition {
                        expectation_id: exp.expectation_id,
                        similarity: sim,
                    }
                };
                core.state_mut()
                    .expectation_book
                    .pending_classify
                    .insert(stored.id, pending);
                classify_effects.push(Effect::Model {
                    purpose: ModelPurpose::Classify,
                    plan,
                });
            }
            Err(reason) => {
                record_classify_refusal(core, stored, now, &reason)?;
            }
        }
        break;
    }

    Ok(())
}

