//! MGEV binary codecs for action, receipt, expectation, verdict, and body-capability details.

use super::codec_percept::{decode_tagged_embeddings_bin, encode_tagged_embeddings_bin};
/// Historical domain transition kind preserved strictly for wire tag `31` log decoding.
use super::*;
use monoharness_protocol::{
    ActionId, ActorId, BodyId, BodyStatus, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, CatchupPolicy, ChannelId, CorrelationId, DomainId, EventId, ExpectKind,
    HAct, PlaceId, PromiseMeta, ReceiptOutcome, RecurrenceSchedule, RecurrenceSpec, SensedEffect,
    TerminationReason, Time,
};

pub(super) fn encode_detail_turn(w: &mut BinWriter, detail: &EventDetail) -> bool {
    match detail {
        EventDetail::Withheld {
            target_event_id,
            raw_confidence_0_20,
            calibrated_confidence,
            report_threshold,
            reason,
        } => {
            w.u8(2);
            w.u64(target_event_id.as_u64());
            w.u8(*raw_confidence_0_20);
            w.f64(*calibrated_confidence);
            w.f64(*report_threshold);
            w.str(reason);
        }
        EventDetail::Action {
            action_id,
            capability_id,
            h_act,
            correlation_id,
        } => {
            w.u8(3);
            w.str(action_id.as_str());
            w.str(capability_id.as_str());
            w.opt_str(h_act.as_ref().map(HAct::as_str));
            w.opt_str(correlation_id.as_ref().map(CorrelationId::as_str));
        }
        EventDetail::ActionFeedback {
            action_id,
            correlation_id,
            progress,
            delivered_units,
            note,
        } => {
            w.u8(4);
            w.str(action_id.as_str());
            w.opt_str(correlation_id.as_ref().map(CorrelationId::as_str));
            w.opt_f32(*progress);
            w.opt_u64(*delivered_units);
            w.opt_str(note.as_deref());
        }
        EventDetail::Receipt {
            action_id,
            capability_id,
            outcome,
            reason_code,
            detail,
            termination_reason,
            progress,
            delivered_units,
            h_act,
        } => {
            w.u8(5);
            w.str(action_id.as_str());
            w.str(capability_id.as_str());
            w.u8(encode_outcome(*outcome));
            match termination_reason {
                Some(tr) => {
                    w.u8(1);
                    w.u8(encode_term_reason(*tr));
                }
                None => w.u8(0),
            }
            w.opt_f32(*progress);
            w.opt_u64(*delivered_units);
            w.opt_str(h_act.as_ref().map(HAct::as_str));
            w.opt_str(reason_code.as_deref());
            w.opt_str(detail.as_deref());
        }
        EventDetail::ExpectationTransition {
            expectation_id,
            action_id,
            h_act,
            from_state,
            to_state,
        } => {
            w.u8(6);
            w.u64(expectation_id.as_u64());
            w.opt_str(action_id.as_ref().map(ActionId::as_str));
            w.opt_str(h_act.as_ref().map(HAct::as_str));
            match from_state {
                Some(s) => {
                    w.u8(1);
                    w.u8(s.code());
                }
                None => w.u8(0),
            }
            w.u8(to_state.code());
        }
        EventDetail::Verdict {
            target_event_id,
            label,
        } => {
            w.u8(7);
            w.u64(target_event_id.as_u64());
            w.str(label);
        }
        EventDetail::ExpectationOpened {
            expectation_id,
            target_event_id,
            kind,
            place,
            sender,
            medium,
            due_ms,
            expiry_ms,
        } => {
            w.u8(14);
            w.u64(expectation_id.as_u64());
            w.u64(target_event_id.as_u64());
            w.u8(encode_expect_kind(*kind));
            w.str(place.as_str());
            w.str(sender.as_str());
            w.str(medium.as_str());
            w.u64(due_ms.as_millis());
            w.u64(expiry_ms.as_millis());
        }
        EventDetail::ExpectationRecordOpened {
            expectation_id,
            origin_event_id,
            target_event_id,
            kind,
            places,
            people,
            domain,
            condition,
            condition_embeddings,
            due_ms,
            expiry_ms,
            recurrence,
            promise_meta,
            urgency_weight,
            action_id,
            capability_id,
            channel,
            lat_min_ms,
            lat_max_ms,
            delta_pred,
            sigma_channel,
            correlation_id,
            declared_sensor,
            act_embeddings,
            expected_reply_embeddings,
            is_judged_silence,
            silence_propensity,
            silence_sender,
            stakes,
            medium,
            about_ids,
            accept_done_receipt,
            expected_latency_ms,
        } => {
            w.u8(17);
            w.u64(expectation_id.as_u64());
            w.u64(origin_event_id.as_u64());
            w.u64(target_event_id.as_u64());
            w.u8(encode_expect_kind(*kind));
            w.u32(places.len() as u32);
            for p in places {
                w.str(p.as_str());
            }
            w.u32(people.len() as u32);
            for a in people {
                w.str(a.as_str());
            }
            w.opt_str(domain.as_ref().map(DomainId::as_str));
            w.str(condition);
            encode_tagged_embeddings_bin(w, condition_embeddings);
            w.u64(due_ms.as_millis());
            w.u64(expiry_ms.as_millis());
            encode_opt_recurrence_spec(w, recurrence.as_ref());
            encode_opt_promise_meta(w, promise_meta.as_ref());
            w.f64(*urgency_weight);
            w.opt_str(action_id.as_ref().map(ActionId::as_str));
            w.opt_str(capability_id.as_ref().map(CapabilityId::as_str));
            w.opt_str(channel.as_ref().map(ChannelId::as_str));
            w.u64(*lat_min_ms);
            w.u64(*lat_max_ms);
            w.opt_f64(*delta_pred);
            w.opt_f64(*sigma_channel);
            w.opt_str(correlation_id.as_ref().map(CorrelationId::as_str));
            w.u8(u8::from(*declared_sensor));
            encode_tagged_embeddings_bin(w, act_embeddings);
            encode_tagged_embeddings_bin(w, expected_reply_embeddings);
            w.u8(u8::from(*is_judged_silence));
            w.opt_f64(*silence_propensity);
            w.opt_str(silence_sender.as_ref().map(ActorId::as_str));
            w.f64(*stakes);
            w.opt_str(medium.as_ref().map(ChannelId::as_str));
            w.u32(about_ids.len() as u32);
            for id in about_ids {
                w.u64(id.as_u64());
            }
            w.u8(u8::from(*accept_done_receipt));
            w.u64(*expected_latency_ms);
        }
        EventDetail::ExpectationRevised {
            expectation_id,
            wake_event_id,
            new_version,
            condition,
            due_ms,
            expiry_ms,
            places,
            people,
            domain,
        } => {
            w.u8(18);
            w.u64(expectation_id.as_u64());
            w.u64(wake_event_id.as_u64());
            w.u32(*new_version);
            w.opt_str(condition.as_deref());
            w.opt_u64(due_ms.map(Time::as_millis));
            w.opt_u64(expiry_ms.map(Time::as_millis));
            w.u32(places.len() as u32);
            for p in places {
                w.str(p.as_str());
            }
            w.u32(people.len() as u32);
            for a in people {
                w.str(a.as_str());
            }
            w.opt_str(domain.as_ref().map(DomainId::as_str));
        }
        EventDetail::BodyCapabilities {
            body_id,
            status,
            capabilities,
        } => {
            w.u8(19);
            w.str(body_id.as_str());
            w.u8(encode_body_status_ev(*status));
            w.u32(capabilities.len() as u32);
            for cap in capabilities {
                w.str(cap.id.as_str());
                w.str(&cap.description);
                w.u32(cap.places.len() as u32);
                for p in &cap.places {
                    w.str(p.as_str());
                }
                let flags_b0 = u8::from(cap.flags.communicative)
                    | (u8::from(cap.flags.pin_static_core) << 1)
                    | (u8::from(cap.flags.gateway_internal) << 2);
                w.u8(flags_b0);
                w.u8(u8::from(cap.flags.identity_changing));
                w.u8(u8::from(cap.flags.irreversible));
                w.u64(cap.typical_latency_ms);
                w.str(cap.capability_schema_hash.as_str());
                encode_opt_sensed_effect(w, cap.sensed_effect.as_ref());
            }
        }
        EventDetail::ConditionVerdict {
            expectation_id,
            target_event_id,
            similarity,
            met,
            label,
        } => {
            w.u8(20);
            w.u64(expectation_id.as_u64());
            w.u64(target_event_id.as_u64());
            w.f64(*similarity);
            w.u8(u8::from(*met));
            w.str(label);
        }
        EventDetail::ContentMiss {
            expectation_id,
            reply_event_id,
            who,
            timing_delta_ms,
            distance,
            usual_distance,
            z_score,
        } => {
            w.u8(21);
            w.u64(expectation_id.as_u64());
            w.u64(reply_event_id.as_u64());
            w.str(who.as_str());
            w.i64(*timing_delta_ms);
            w.f64(*distance);
            w.f64(*usual_distance);
            w.f64(*z_score);
        }
        EventDetail::SilenceJudged {
            expectation_id,
            target_event_id,
            missed,
            reason,
            propensity,
        } => {
            w.u8(22);
            w.u64(expectation_id.as_u64());
            w.u64(target_event_id.as_u64());
            w.u8(u8::from(*missed));
            w.str(reason);
            w.f64(*propensity);
        }
        EventDetail::ConflictFlagged {
            proposed_expectation_id,
            conflicting_expectation_id,
            conflict_key,
            overlapping_places,
        } => {
            w.u8(23);
            w.opt_u64(proposed_expectation_id.map(EventId::as_u64));
            w.u64(conflicting_expectation_id.as_u64());
            w.opt_str(conflict_key.as_deref());
            w.u32(overlapping_places.len() as u32);
            for p in overlapping_places {
                w.str(p.as_str());
            }
        }
        EventDetail::ExpectationRetryScheduled {
            expectation_id,
            action_id,
            retry_count,
            next_retry_at_ms,
        } => {
            w.u8(24);
            w.u64(expectation_id.as_u64());
            w.str(action_id.as_str());
            w.u32(*retry_count);
            w.u64(next_retry_at_ms.as_millis());
        }
        EventDetail::MonitorFired {
            expectation_id,
            fired_at_ms,
            next_due_ms,
            coalesced,
            skipped_slots,
        } => {
            w.u8(25);
            w.u64(expectation_id.as_u64());
            w.u64(fired_at_ms.as_millis());
            w.u64(next_due_ms.as_millis());
            w.u8(u8::from(*coalesced));
            w.u64(*skipped_slots);
        }
        EventDetail::ExpectationLinked {
            expectation_id,
            linked_event_id,
            action_id,
        } => {
            w.u8(26);
            w.u64(expectation_id.as_u64());
            w.u64(linked_event_id.as_u64());
            w.opt_str(action_id.as_ref().map(ActionId::as_str));
        }
        _ => return false,
    }
    true
}

pub(super) fn decode_detail_turn(
    tag: u8,
    r: &mut BinReader<'_>,
) -> Result<Option<EventDetail>, EventFormatError> {
    match tag {
        2 => Ok(Some(EventDetail::Withheld {
            target_event_id: EventId::new(r.u64()?),
            raw_confidence_0_20: r.u8()?,
            calibrated_confidence: r.f64()?,
            report_threshold: r.f64()?,
            reason: r.string()?,
        })),
        3 => Ok(Some(EventDetail::Action {
            action_id: ActionId::new(r.string()?),
            capability_id: CapabilityId::new(r.string()?),
            h_act: r.opt_string()?.map(HAct::new),
            correlation_id: r.opt_string()?.map(CorrelationId::new),
        })),
        4 => Ok(Some(EventDetail::ActionFeedback {
            action_id: ActionId::new(r.string()?),
            correlation_id: r.opt_string()?.map(CorrelationId::new),
            progress: r.opt_f32()?,
            delivered_units: r.opt_u64()?,
            note: r.opt_string()?,
        })),
        5 => {
            let action_id = ActionId::new(r.string()?);
            let capability_id = CapabilityId::new(r.string()?);
            let outcome = decode_outcome(r.u8()?)?;
            let termination_reason = match r.u8()? {
                0 => None,
                1 => Some(decode_term_reason(r.u8()?)?),
                other => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt termination_reason tag {other}"
                    )));
                }
            };
            let progress = r.opt_f32()?;
            let delivered_units = r.opt_u64()?;
            let h_act = r.opt_string()?.map(HAct::new);
            let reason_code = if r.remaining() > 0 {
                r.opt_string()?
            } else {
                None
            };
            let detail = if r.remaining() > 0 {
                r.opt_string()?
            } else {
                None
            };
            Ok(Some(EventDetail::Receipt {
                action_id,
                capability_id,
                outcome,
                reason_code,
                detail,
                termination_reason,
                progress,
                delivered_units,
                h_act,
            }))
        }
        6 => {
            let expectation_id = EventId::new(r.u64()?);
            let action_id = r.opt_string()?.map(ActionId::new);
            let h_act = r.opt_string()?.map(HAct::new);
            let from_state = match r.u8()? {
                0 => None,
                1 => {
                    let c = r.u8()?;
                    Some(ExpectationLifecycleState::from_code(c).ok_or_else(|| {
                        EventFormatError::MalformedRecord(format!(
                            "invalid expectation state code {c}"
                        ))
                    })?)
                }
                other => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt from_state tag {other}"
                    )));
                }
            };
            let to_code = r.u8()?;
            let to_state = ExpectationLifecycleState::from_code(to_code).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!(
                    "invalid expectation state code {to_code}"
                ))
            })?;
            Ok(Some(EventDetail::ExpectationTransition {
                expectation_id,
                action_id,
                h_act,
                from_state,
                to_state,
            }))
        }
        7 => Ok(Some(EventDetail::Verdict {
            target_event_id: EventId::new(r.u64()?),
            label: r.string()?,
        })),
        14 => {
            let expectation_id = EventId::new(r.u64()?);
            let target_event_id = EventId::new(r.u64()?);
            let kind = decode_expect_kind(r.u8()?)?;
            let place = PlaceId::new(r.string()?);
            let sender = ActorId::new(r.string()?);
            let medium = ChannelId::new(r.string()?);
            let due_ms = Time::from_millis(r.u64()?);
            let expiry_ms = Time::from_millis(r.u64()?);
            Ok(Some(EventDetail::ExpectationOpened {
                expectation_id,
                target_event_id,
                kind,
                place,
                sender,
                medium,
                due_ms,
                expiry_ms,
            }))
        }
        17 => {
            let expectation_id = EventId::new(r.u64()?);
            let origin_event_id = EventId::new(r.u64()?);
            let target_event_id = EventId::new(r.u64()?);
            let kind = decode_expect_kind(r.u8()?)?;
            let places_len = r.u32()? as usize;
            let mut places = Vec::with_capacity(places_len.min(128));
            for _ in 0..places_len {
                places.push(PlaceId::new(r.string()?));
            }
            let people_len = r.u32()? as usize;
            let mut people = Vec::with_capacity(people_len.min(128));
            for _ in 0..people_len {
                people.push(ActorId::new(r.string()?));
            }
            let domain = r.opt_string()?.map(DomainId::new);
            let condition = r.string()?;
            let condition_embeddings = decode_tagged_embeddings_bin(r)?;
            let due_ms = Time::from_millis(r.u64()?);
            let expiry_ms = Time::from_millis(r.u64()?);
            let recurrence = decode_opt_recurrence_spec(r)?;
            let promise_meta = decode_opt_promise_meta(r)?;
            let urgency_weight = r.f64()?;
            let action_id = r.opt_string()?.map(ActionId::new);
            let capability_id = r.opt_string()?.map(CapabilityId::new);
            let channel = r.opt_string()?.map(ChannelId::new);
            let lat_min_ms = r.u64()?;
            let lat_max_ms = r.u64()?;
            let delta_pred = r.opt_f64()?;
            let sigma_channel = r.opt_f64()?;
            let correlation_id = r.opt_string()?.map(CorrelationId::new);
            let declared_sensor = r.u8()? != 0;
            let act_embeddings = decode_tagged_embeddings_bin(r)?;
            let expected_reply_embeddings = decode_tagged_embeddings_bin(r)?;
            let is_judged_silence = r.u8()? != 0;
            let silence_propensity = r.opt_f64()?;
            let silence_sender = r.opt_string()?.map(ActorId::new);
            let stakes = r.f64()?;
            let medium = r.opt_string()?.map(ChannelId::new);
            let about_len = r.u32()? as usize;
            let mut about_ids = Vec::with_capacity(about_len.min(256));
            for _ in 0..about_len {
                about_ids.push(EventId::new(r.u64()?));
            }
            let accept_done_receipt = r.u8()? != 0;
            let expected_latency_ms = r.u64()?;
            Ok(Some(EventDetail::ExpectationRecordOpened {
                expectation_id,
                origin_event_id,
                target_event_id,
                kind,
                places,
                people,
                domain,
                condition,
                condition_embeddings,
                due_ms,
                expiry_ms,
                recurrence,
                promise_meta,
                urgency_weight,
                action_id,
                capability_id,
                channel,
                lat_min_ms,
                lat_max_ms,
                delta_pred,
                sigma_channel,
                correlation_id,
                declared_sensor,
                act_embeddings,
                expected_reply_embeddings,
                is_judged_silence,
                silence_propensity,
                silence_sender,
                stakes,
                medium,
                about_ids,
                accept_done_receipt,
                expected_latency_ms,
            }))
        }
        18 => {
            let expectation_id = EventId::new(r.u64()?);
            let wake_event_id = EventId::new(r.u64()?);
            let new_version = r.u32()?;
            let condition = r.opt_string()?;
            let due_ms = r.opt_u64()?.map(Time::from_millis);
            let expiry_ms = r.opt_u64()?.map(Time::from_millis);
            let places_len = r.u32()? as usize;
            let mut places = Vec::with_capacity(places_len.min(128));
            for _ in 0..places_len {
                places.push(PlaceId::new(r.string()?));
            }
            let people_len = r.u32()? as usize;
            let mut people = Vec::with_capacity(people_len.min(128));
            for _ in 0..people_len {
                people.push(ActorId::new(r.string()?));
            }
            let domain = r.opt_string()?.map(DomainId::new);
            Ok(Some(EventDetail::ExpectationRevised {
                expectation_id,
                wake_event_id,
                new_version,
                condition,
                due_ms,
                expiry_ms,
                places,
                people,
                domain,
            }))
        }
        19 => {
            let body_id = BodyId::new(r.string()?);
            let status = decode_body_status_ev(r.u8()?)?;
            let cap_len = r.u32()? as usize;
            let mut capabilities = Vec::with_capacity(cap_len.min(128));
            for _ in 0..cap_len {
                let id = CapabilityId::new(r.string()?);
                let description = r.string()?;
                let p_len = r.u32()? as usize;
                let mut places = Vec::with_capacity(p_len.min(128));
                for _ in 0..p_len {
                    places.push(PlaceId::new(r.string()?));
                }
                let flags_b0 = r.u8()?;
                let communicative = (flags_b0 & 0x01) != 0;
                let pin_static_core = (flags_b0 & 0x02) != 0;
                let gateway_internal = (flags_b0 & 0x04) != 0;
                let identity_changing = r.u8()? != 0;
                let irreversible = r.u8()? != 0;
                let typical_latency_ms = r.u64()?;
                let capability_schema_hash = CapabilitySchemaHash::new(r.string()?);
                let sensed_effect = decode_opt_sensed_effect(r)?;
                capabilities.push(CapabilityDescriptor {
                    id,
                    description,
                    places,
                    flags: CapabilityFlags {
                        communicative,
                        identity_changing,
                        irreversible,
                        pin_static_core,
                        gateway_internal,
                        ..CapabilityFlags::default()
                    },
                    typical_latency_ms,
                    capability_schema_hash,
                    sensed_effect,
                });
            }
            Ok(Some(EventDetail::BodyCapabilities {
                body_id,
                status,
                capabilities,
            }))
        }
        20 => Ok(Some(EventDetail::ConditionVerdict {
            expectation_id: EventId::new(r.u64()?),
            target_event_id: EventId::new(r.u64()?),
            similarity: r.f64()?,
            met: r.u8()? != 0,
            label: r.string()?,
        })),
        21 => Ok(Some(EventDetail::ContentMiss {
            expectation_id: EventId::new(r.u64()?),
            reply_event_id: EventId::new(r.u64()?),
            who: ActorId::new(r.string()?),
            timing_delta_ms: r.i64()?,
            distance: r.f64()?,
            usual_distance: r.f64()?,
            z_score: r.f64()?,
        })),
        22 => Ok(Some(EventDetail::SilenceJudged {
            expectation_id: EventId::new(r.u64()?),
            target_event_id: EventId::new(r.u64()?),
            missed: r.u8()? != 0,
            reason: r.string()?,
            propensity: r.f64()?,
        })),
        23 => {
            let proposed_expectation_id = r.opt_u64()?.map(EventId::new);
            let conflicting_expectation_id = EventId::new(r.u64()?);
            let conflict_key = r.opt_string()?;
            let len = r.u32()? as usize;
            let mut overlapping_places = Vec::with_capacity(len.min(128));
            for _ in 0..len {
                overlapping_places.push(PlaceId::new(r.string()?));
            }
            Ok(Some(EventDetail::ConflictFlagged {
                proposed_expectation_id,
                conflicting_expectation_id,
                conflict_key,
                overlapping_places,
            }))
        }
        24 => Ok(Some(EventDetail::ExpectationRetryScheduled {
            expectation_id: EventId::new(r.u64()?),
            action_id: ActionId::new(r.string()?),
            retry_count: r.u32()?,
            next_retry_at_ms: Time::from_millis(r.u64()?),
        })),
        25 => Ok(Some(EventDetail::MonitorFired {
            expectation_id: EventId::new(r.u64()?),
            fired_at_ms: Time::from_millis(r.u64()?),
            next_due_ms: Time::from_millis(r.u64()?),
            coalesced: r.u8()? != 0,
            skipped_slots: r.u64()?,
        })),
        26 => Ok(Some(EventDetail::ExpectationLinked {
            expectation_id: EventId::new(r.u64()?),
            linked_event_id: EventId::new(r.u64()?),
            action_id: r.opt_string()?.map(ActionId::new),
        })),
        _ => Ok(None),
    }
}

pub(crate) fn encode_outcome(o: ReceiptOutcome) -> u8 {
    match o {
        ReceiptOutcome::Done => 1,
        ReceiptOutcome::Refused => 2,
        ReceiptOutcome::Held => 3,
        ReceiptOutcome::Failed => 4,
        ReceiptOutcome::Unknown => 5,
    }
}

pub(crate) fn decode_outcome(code: u8) -> Result<ReceiptOutcome, EventFormatError> {
    match code {
        1 => Ok(ReceiptOutcome::Done),
        2 => Ok(ReceiptOutcome::Refused),
        3 => Ok(ReceiptOutcome::Held),
        4 => Ok(ReceiptOutcome::Failed),
        5 => Ok(ReceiptOutcome::Unknown),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid receipt outcome tag {other}"
        ))),
    }
}

pub(crate) fn encode_term_reason(r: TerminationReason) -> u8 {
    match r {
        TerminationReason::Normal => 1,
        TerminationReason::CanceledByCore => 2,
        TerminationReason::PreemptedExternal => 3,
        TerminationReason::TimedOut => 4,
    }
}

pub(crate) fn decode_term_reason(code: u8) -> Result<TerminationReason, EventFormatError> {
    match code {
        1 => Ok(TerminationReason::Normal),
        2 => Ok(TerminationReason::CanceledByCore),
        3 => Ok(TerminationReason::PreemptedExternal),
        4 => Ok(TerminationReason::TimedOut),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid termination reason tag {other}"
        ))),
    }
}

pub(crate) fn encode_expect_kind(kind: ExpectKind) -> u8 {
    match kind {
        ExpectKind::Effect => 1,
        ExpectKind::Response => 2,
        ExpectKind::Wait => 3,
        ExpectKind::Promise => 4,
        ExpectKind::Goal => 5,
        ExpectKind::Monitor => 6,
        ExpectKind::PendingApproval => 7,
    }
}

pub(crate) fn decode_expect_kind(code: u8) -> Result<ExpectKind, EventFormatError> {
    match code {
        1 => Ok(ExpectKind::Effect),
        2 => Ok(ExpectKind::Response),
        3 => Ok(ExpectKind::Wait),
        4 => Ok(ExpectKind::Promise),
        5 => Ok(ExpectKind::Goal),
        6 => Ok(ExpectKind::Monitor),
        7 => Ok(ExpectKind::PendingApproval),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid expect kind code {other}"
        ))),
    }
}

pub(crate) fn encode_opt_recurrence_spec(w: &mut BinWriter, spec: Option<&RecurrenceSpec>) {
    match spec {
        None => w.u8(0),
        Some(s) => {
            w.u8(1);
            match &s.schedule {
                RecurrenceSchedule::IntervalMs(ms) => {
                    w.u8(1);
                    w.u64(*ms);
                }
                RecurrenceSchedule::Cron(expr) => {
                    w.u8(2);
                    w.str(expr);
                }
            }
            match s.catchup {
                CatchupPolicy::CoalesceOne => w.u8(1),
                CatchupPolicy::SkipToNext => w.u8(2),
            }
        }
    }
}

pub(crate) fn decode_opt_recurrence_spec(
    r: &mut BinReader<'_>,
) -> Result<Option<RecurrenceSpec>, EventFormatError> {
    match r.u8()? {
        0 => Ok(None),
        1 => {
            let schedule = match r.u8()? {
                1 => RecurrenceSchedule::IntervalMs(r.u64()?),
                2 => RecurrenceSchedule::Cron(r.string()?),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid recurrence schedule tag {tag}"
                    )));
                }
            };
            let catchup = match r.u8()? {
                1 => CatchupPolicy::CoalesceOne,
                2 => CatchupPolicy::SkipToNext,
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid catchup policy tag {tag}"
                    )));
                }
            };
            Ok(Some(RecurrenceSpec { schedule, catchup }))
        }
        tag => Err(EventFormatError::MalformedRecord(format!(
            "invalid opt recurrence tag {tag}"
        ))),
    }
}

pub(crate) fn encode_opt_promise_meta(w: &mut BinWriter, meta: Option<&PromiseMeta>) {
    match meta {
        None => w.u8(0),
        Some(m) => {
            w.u8(1);
            w.u32(m.promisee_ids.len() as u32);
            for id in &m.promisee_ids {
                w.str(id.as_str());
            }
            w.opt_u64(m.hard_deadline_ms.map(Time::as_millis));
            w.opt_str(m.conflict_key.as_deref());
            w.opt_u64(m.depends_on.map(EventId::as_u64));
        }
    }
}

pub(crate) fn decode_opt_promise_meta(
    r: &mut BinReader<'_>,
) -> Result<Option<PromiseMeta>, EventFormatError> {
    match r.u8()? {
        0 => Ok(None),
        1 => {
            let len = r.u32()? as usize;
            let mut promisee_ids = Vec::with_capacity(len.min(128));
            for _ in 0..len {
                promisee_ids.push(ActorId::new(r.string()?));
            }
            let hard_deadline_ms = r.opt_u64()?.map(Time::from_millis);
            let conflict_key = r.opt_string()?;
            let depends_on = r.opt_u64()?.map(EventId::new);
            Ok(Some(PromiseMeta {
                promisee_ids,
                hard_deadline_ms,
                conflict_key,
                depends_on,
            }))
        }
        tag => Err(EventFormatError::MalformedRecord(format!(
            "invalid opt promise_meta tag {tag}"
        ))),
    }
}

pub(crate) fn encode_opt_sensed_effect(w: &mut BinWriter, eff: Option<&SensedEffect>) {
    match eff {
        None => w.u8(0),
        Some(e) => {
            w.u8(1);
            w.str(e.channel.as_str());
            w.u64(e.window_ms);
            w.f64(e.noise);
            w.f64(e.delta_pred);
        }
    }
}

pub(crate) fn decode_opt_sensed_effect(
    r: &mut BinReader<'_>,
) -> Result<Option<SensedEffect>, EventFormatError> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(SensedEffect {
            channel: ChannelId::new(r.string()?),
            window_ms: r.u64()?,
            noise: r.f64()?,
            delta_pred: r.f64()?,
        })),
        tag => Err(EventFormatError::MalformedRecord(format!(
            "invalid opt sensed_effect tag {tag}"
        ))),
    }
}

fn encode_body_status_ev(status: BodyStatus) -> u8 {
    match status {
        BodyStatus::Ready => 1,
        BodyStatus::Busy => 2,
        BodyStatus::Degraded => 3,
        BodyStatus::Stopped => 4,
    }
}

fn decode_body_status_ev(code: u8) -> Result<BodyStatus, EventFormatError> {
    match code {
        1 => Ok(BodyStatus::Ready),
        2 => Ok(BodyStatus::Busy),
        3 => Ok(BodyStatus::Degraded),
        4 => Ok(BodyStatus::Stopped),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid body status code {other}"
        ))),
    }
}
