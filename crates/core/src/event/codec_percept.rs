//! MGEV binary codecs for percept, decision, memory, belief, episode, sleep, and learning details.

#[allow(unused_imports)]
use core::fmt;
use monoharness_protocol::{
    ActorId, CapabilityId, CapabilitySchemaHash, ChannelId, CorrelationId, DomainId, EmbeddingTag, EventId, FModal, ModalitySlot, OrientScore, PlaceId, TaggedEmbedding, Taint,
    Time,
};
use crate::gate::{DecisionReason, DecisionTrace};
use crate::neural::{GateArm, GateClass, NeuralOutputs};
use crate::recall::MemoryBasis;
/// Historical domain transition kind preserved strictly for wire tag `31` log decoding.
use super::*;

pub(super) fn encode_detail_percept(w: &mut BinWriter, detail: &EventDetail) -> bool {
    match detail {
        EventDetail::Decision {
            target_event_id,
            outcome,
            salience,
            threshold,
            probability,
            draw,
            reason,
            trace,
        } => {
            if reason.is_none() && trace.is_none() {
                w.u8(1);
                w.u64(target_event_id.as_u64());
                w.u8(outcome.code());
                w.f64(*salience);
                w.f64(*threshold);
                w.f64(*probability);
                w.f64(*draw);
            } else {
                w.u8(11);
                w.u64(target_event_id.as_u64());
                w.u8(outcome.code());
                w.f64(*salience);
                w.f64(*threshold);
                w.f64(*probability);
                w.f64(*draw);
                match reason {
                    Some(rsn) => {
                        w.u8(1);
                        w.u8(rsn.code());
                    }
                    None => w.u8(0),
                }
                match trace {
                    Some(tr) => {
                        let has_v3 = tr.neural.world_pred.is_some();
                        let has_v22 = !tr.neural.h_actor_next.is_empty()
                            || tr.neural.compute_tier_probs.is_some()
                            || tr.neural.compute_tier.is_some()
                            || tr.neural.p_user_correction.is_some();
                        if has_v3 {
                            w.u8(3);
                            encode_decision_trace(w, tr, true, true);
                        } else if has_v22 {
                            w.u8(2);
                            encode_decision_trace(w, tr, true, false);
                        } else {
                            w.u8(1);
                            encode_decision_trace(w, tr, false, false);
                        }
                    }
                    None => w.u8(0),
                }
            }
        }
        EventDetail::PerceptMeta {
            addressees,
            named,
            reply_to,
            correlation_id,
            embeddings,
            is_dyadic_chat,
            answered,
            channel,
            peer_expertise_margin,
        } => {
            w.u8(if peer_expertise_margin.is_some() { 42 } else { 13 });
            w.u32(addressees.len() as u32);
            for a in addressees {
                w.str(a.as_str());
            }
            w.u32(named.len() as u32);
            for n in named {
                w.str(n.as_str());
            }
            w.opt_u64(reply_to.map(EventId::as_u64));
            w.opt_str(correlation_id.as_ref().map(CorrelationId::as_str));
            w.u32(embeddings.len() as u32);
            for emb in embeddings {
                w.str(&emb.tag.embed_model_ver);
                w.u32(emb.tag.dim_d);
                w.str(&emb.tag.prompt_regime_id);
                w.u32(emb.values.len() as u32);
                for &v in &emb.values {
                    w.f32(v);
                }
            }
            w.u8(u8::from(*is_dyadic_chat));
            w.f64(*answered);
            w.opt_str(channel.as_ref().map(ChannelId::as_str));
            if let Some(margin) = peer_expertise_margin {
                w.f32(*margin);
            }
        }
        EventDetail::MemoryUsed { used_ids } => {
            w.u8(15);
            w.u32(used_ids.len() as u32);
            for id in used_ids {
                w.u64(id.as_u64());
            }
        }
        EventDetail::BeliefChanged {
            belief_id,
            claim_key,
            requested_basis,
            basis,
            basis_downgraded,
            source_actor,
            domain,
            source_event_ids,
            taint,
            valid_from_ms,
            valid_to_ms,
            replaced_by,
            alpha_0,
            beta_0,
            is_mind_inference,
        } => {
            w.u8(27);
            w.u64(belief_id.as_u64());
            w.str(claim_key);
            w.u8(requested_basis.code());
            w.u8(basis.code());
            w.u8(u8::from(*basis_downgraded));
            w.opt_str(source_actor.as_ref().map(ActorId::as_str));
            w.str(domain.as_str());
            w.u32(source_event_ids.len() as u32);
            for id in source_event_ids {
                w.u64(id.as_u64());
            }
            w.u8(encode_taint(*taint));
            w.u64(valid_from_ms.as_millis());
            w.opt_u64(valid_to_ms.map(Time::as_millis));
            w.opt_u64(replaced_by.map(EventId::as_u64));
            w.f64(*alpha_0);
            w.f64(*beta_0);
            w.u8(u8::from(*is_mind_inference));
        }
        EventDetail::Evidence {
            target_id,
            source_actor,
            domain,
            positive,
            negative,
            is_convention,
            place,
            pattern_id,
            cited_ids,
        } => {
            w.u8(28);
            w.u64(target_id.as_u64());
            w.opt_str(source_actor.as_ref().map(ActorId::as_str));
            w.str(domain.as_str());
            w.f64(*positive);
            w.f64(*negative);
            w.u8(u8::from(*is_convention));
            w.opt_str(place.as_ref().map(PlaceId::as_str));
            w.opt_str(pattern_id.as_deref());
            w.u32(cited_ids.len() as u32);
            for id in cited_ids {
                w.u64(id.as_u64());
            }
        }
        EventDetail::EpisodeClosed {
            episode_id,
            place,
            state_label,
            event_ids,
            gist_id,
            superseded_gist_id,
            merged_from,
        } => {
            w.u8(29);
            w.u64(episode_id.as_u64());
            w.str(place.as_str());
            w.str(state_label);
            w.u32(event_ids.len() as u32);
            for id in event_ids {
                w.u64(id.as_u64());
            }
            w.opt_u64(gist_id.map(EventId::as_u64));
            w.opt_u64(superseded_gist_id.map(EventId::as_u64));
            w.u32(merged_from.len() as u32);
            for id in merged_from {
                w.u64(id.as_u64());
            }
        }
        EventDetail::SleepRun {
            snapshot_ms,
            snapshot_seq,
            covered_event_ids,
            produced_ids,
            tokens_used,
            completed,
        } => {
            w.u8(30);
            w.u64(snapshot_ms.as_millis());
            w.u64(snapshot_seq.as_u64());
            w.u32(covered_event_ids.len() as u32);
            for id in covered_event_ids {
                w.u64(id.as_u64());
            }
            w.u32(produced_ids.len() as u32);
            for id in produced_ids {
                w.u64(id.as_u64());
            }
            w.u64(*tokens_used);
            w.u8(u8::from(*completed));
        }
        EventDetail::DomainsUpdated {
            centroids,
            transitions,
            credence_rebased,
        } => {
            w.u8(31);
            w.u32(centroids.len() as u32);
            for (did, emb) in centroids {
                w.str(did.as_str());
                encode_tagged_embedding(w, emb);
            }
            w.u32(transitions.len() as u32);
            for tr in transitions {
                w.u8(tr.kind.code());
                w.opt_str(tr.old_domain.as_ref().map(DomainId::as_str));
                w.opt_str(tr.new_domain.as_ref().map(DomainId::as_str));
                w.f64(tr.similarity);
            }
            w.u32(credence_rebased.len() as u32);
            for rb in credence_rebased {
                w.str(rb.actor.as_str());
                w.str(rb.from_domain.as_str());
                w.str(rb.to_domain.as_str());
                w.f64(rb.new_alpha);
                w.f64(rb.new_beta);
                w.f64(rb.alpha_0);
                w.f64(rb.beta_0);
            }
        }
        EventDetail::VectorReleased {
            event_id,
            base_level_b,
            fade_threshold,
        } => {
            w.u8(32);
            w.u64(event_id.as_u64());
            w.f64(*base_level_b);
            w.f64(*fade_threshold);
        }
        EventDetail::LessonRecorded {
            lesson_id,
            pattern,
            failure_signature,
            failure_ids,
            contrastive_success_ids,
            domain,
        } => {
            w.u8(33);
            w.u64(lesson_id.as_u64());
            w.str(pattern);
            w.str(failure_signature);
            w.u32(failure_ids.len() as u32);
            for fid in failure_ids {
                w.u64(fid.as_u64());
            }
            w.u32(contrastive_success_ids.len() as u32);
            for cid in contrastive_success_ids {
                w.u64(cid.as_u64());
            }
            w.opt_str(domain.as_ref().map(DomainId::as_str));
        }
        EventDetail::ProcedureUpdated {
            procedure_id,
            name,
            steps,
            required_cap_ids,
            capability_schema_hash,
            domain,
            state_code,
            reason,
        } => {
            w.u8(34);
            w.u64(procedure_id.as_u64());
            w.str(name);
            w.u32(steps.len() as u32);
            for s in steps {
                w.str(s);
            }
            w.u32(required_cap_ids.len() as u32);
            for c in required_cap_ids {
                w.str(c.as_str());
            }
            w.str(capability_schema_hash.as_str());
            w.opt_str(domain.as_ref().map(DomainId::as_str));
            w.u8(*state_code);
            w.opt_str(reason.as_deref());
        }
        EventDetail::LearningUpdate {
            epoch_id,
            source_event_id,
            outcome_code,
            delta_w,
            delta_theta_0,
            ips_weight,
            signed_error,
        } => {
            w.u8(35);
            w.u64(*epoch_id);
            w.u64(source_event_id.as_u64());
            w.u8(*outcome_code);
            for d in delta_w {
                w.f64(*d);
            }
            w.f64(*delta_theta_0);
            w.f64(*ips_weight);
            w.f64(*signed_error);
        }
        EventDetail::WeightRollback {
            restored_epoch_id,
            reason,
        } => {
            w.u8(36);
            w.u64(*restored_epoch_id);
            w.str(reason);
        }
        EventDetail::CalibrationRecorded { conf_0_20, correct } => {
            w.u8(38);
            w.u8(*conf_0_20);
            w.u8(u8::from(*correct));
        }
        EventDetail::AdaptFeedbackApplied {
            place,
            arm,
            reward,
            is_delayed_one_sided,
            context_hint,
            source_taint,
        } => {
            w.u8(41);
            w.str(place.as_str());
            w.u8(*arm as u8);
            w.f32(*reward);
            w.u8(u8::from(*is_delayed_one_sided));
            w.f32(context_hint[0]);
            w.f32(context_hint[1]);
            w.u8(encode_taint(*source_taint));
        }
        EventDetail::SynapticFeedbackApplied {
            place,
            arm,
            reward,
            is_delayed_one_sided,
            context_features,
            context_hint,
            source_taint,
        } => {
            w.u8(43);
            w.str(place.as_str());
            w.u8(*arm as u8);
            w.f32(*reward);
            w.u8(u8::from(*is_delayed_one_sided));
            for &f in context_features {
                w.f32(f);
            }
            w.f32(context_hint[0]);
            w.f32(context_hint[1]);
            w.u8(encode_taint(*source_taint));
        }
        _ => return false,
    }
    true
}

pub(super) fn decode_detail_percept(
    tag: u8,
    r: &mut BinReader<'_>,
) -> Result<Option<EventDetail>, EventFormatError> {
    match tag {
        1 => {
            let target_event_id = EventId::new(r.u64()?);
            let outcome_code = r.u8()?;
            let outcome = DecisionOutcome::from_code(outcome_code).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!(
                    "invalid decision outcome code {outcome_code}"
                ))
            })?;
            Ok(Some(EventDetail::Decision {
                target_event_id,
                outcome,
                salience: r.f64()?,
                threshold: r.f64()?,
                probability: r.f64()?,
                draw: r.f64()?,
                reason: None,
                trace: None,
            }))
        }
        11 => {
            let target_event_id = EventId::new(r.u64()?);
            let outcome_code = r.u8()?;
            let outcome = DecisionOutcome::from_code(outcome_code).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!(
                    "invalid decision outcome code {outcome_code}"
                ))
            })?;
            let salience = r.f64()?;
            let threshold = r.f64()?;
            let probability = r.f64()?;
            let draw = r.f64()?;
            let reason = match r.u8()? {
                0 => None,
                1 => {
                    let c = r.u8()?;
                    Some(DecisionReason::from_code(c).ok_or_else(|| {
                        EventFormatError::MalformedRecord(format!(
                            "invalid decision reason code {c}"
                        ))
                    })?)
                }
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt decision reason tag {tag}"
                    )));
                }
            };
            let trace = match r.u8()? {
                0 => None,
                1 => Some(Box::new(decode_decision_trace(r, false, false)?)),
                2 => Some(Box::new(decode_decision_trace(r, true, false)?)),
                3 => Some(Box::new(decode_decision_trace(r, true, true)?)),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt decision trace tag {tag}"
                    )));
                }
            };
            Ok(Some(EventDetail::Decision {
                target_event_id,
                outcome,
                salience,
                threshold,
                probability,
                draw,
                reason,
                trace,
            }))
        }
        12 | 13 | 42 => {
            let addr_len = r.u32()? as usize;
            let mut addressees = Vec::with_capacity(addr_len.min(256));
            for _ in 0..addr_len {
                addressees.push(ActorId::new(r.string()?));
            }
            let named_len = r.u32()? as usize;
            let mut named = Vec::with_capacity(named_len.min(256));
            for _ in 0..named_len {
                named.push(ActorId::new(r.string()?));
            }
            let reply_to = r.opt_u64()?.map(EventId::new);
            let correlation_id = r.opt_string()?.map(CorrelationId::new);
            let emb_len = r.u32()? as usize;
            let mut embeddings = Vec::with_capacity(emb_len.min(64));
            for _ in 0..emb_len {
                let embed_model_ver = r.string()?;
                let dim_d = r.u32()?;
                let prompt_regime_id = r.string()?;
                let val_len = r.u32()? as usize;
                let mut values = Vec::with_capacity(val_len.min(4096));
                for _ in 0..val_len {
                    values.push(r.f32()?);
                }
                embeddings.push(TaggedEmbedding {
                    tag: EmbeddingTag {
                        embed_model_ver,
                        dim_d,
                        prompt_regime_id,
                    },
                    values,
                });
            }
            let is_dyadic_chat = r.u8()? != 0;
            let answered = r.f64()?;
            let channel = if tag == 13 || tag == 42 {
                r.opt_string()?.map(ChannelId::new)
            } else {
                None
            };
            let peer_expertise_margin = if tag == 42 { Some(r.f32()?) } else { None };
            Ok(Some(EventDetail::PerceptMeta {
                addressees,
                named,
                reply_to,
                correlation_id,
                embeddings,
                is_dyadic_chat,
                answered,
                channel,
                peer_expertise_margin,
            }))
        }
        15 => {
            let len = r.u32()? as usize;
            let mut used_ids = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                used_ids.push(EventId::new(r.u64()?));
            }
            Ok(Some(EventDetail::MemoryUsed { used_ids }))
        }
        27 => {
            let belief_id = EventId::new(r.u64()?);
            let claim_key = r.string()?;
            let req_code = r.u8()?;
            let requested_basis = MemoryBasis::from_code(req_code).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!("invalid requested_basis {req_code}"))
            })?;
            let bas_code = r.u8()?;
            let basis = MemoryBasis::from_code(bas_code).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!("invalid basis {bas_code}"))
            })?;
            let basis_downgraded = r.u8()? != 0;
            let source_actor = r.opt_string()?.map(ActorId::new);
            let domain = DomainId::new(r.string()?);
            let src_len = r.u32()? as usize;
            let mut source_event_ids = Vec::with_capacity(src_len.min(1024));
            for _ in 0..src_len {
                source_event_ids.push(EventId::new(r.u64()?));
            }
            let taint = decode_taint(r.u8()?)?;
            let valid_from_ms = Time::from_millis(r.u64()?);
            let valid_to_ms = r.opt_u64()?.map(Time::from_millis);
            let replaced_by = r.opt_u64()?.map(EventId::new);
            let alpha_0 = r.f64()?;
            let beta_0 = r.f64()?;
            let is_mind_inference = r.u8()? != 0;
            Ok(Some(EventDetail::BeliefChanged {
                belief_id,
                claim_key,
                requested_basis,
                basis,
                basis_downgraded,
                source_actor,
                domain,
                source_event_ids,
                taint,
                valid_from_ms,
                valid_to_ms,
                replaced_by,
                alpha_0,
                beta_0,
                is_mind_inference,
            }))
        }
        28 => {
            let target_id = EventId::new(r.u64()?);
            let source_actor = r.opt_string()?.map(ActorId::new);
            let domain = DomainId::new(r.string()?);
            let positive = r.f64()?;
            let negative = r.f64()?;
            let is_convention = r.u8()? != 0;
            let place = r.opt_string()?.map(PlaceId::new);
            let pattern_id = r.opt_string()?;
            let c_len = r.u32()? as usize;
            let mut cited_ids = Vec::with_capacity(c_len.min(1024));
            for _ in 0..c_len {
                cited_ids.push(EventId::new(r.u64()?));
            }
            Ok(Some(EventDetail::Evidence {
                target_id,
                source_actor,
                domain,
                positive,
                negative,
                is_convention,
                place,
                pattern_id,
                cited_ids,
            }))
        }
        29 => {
            let episode_id = EventId::new(r.u64()?);
            let place = PlaceId::new(r.string()?);
            let state_label = r.string()?;
            let ev_len = r.u32()? as usize;
            let mut event_ids = Vec::with_capacity(ev_len.min(2048));
            for _ in 0..ev_len {
                event_ids.push(EventId::new(r.u64()?));
            }
            let gist_id = r.opt_u64()?.map(EventId::new);
            let superseded_gist_id = r.opt_u64()?.map(EventId::new);
            let m_len = r.u32()? as usize;
            let mut merged_from = Vec::with_capacity(m_len.min(256));
            for _ in 0..m_len {
                merged_from.push(EventId::new(r.u64()?));
            }
            Ok(Some(EventDetail::EpisodeClosed {
                episode_id,
                place,
                state_label,
                event_ids,
                gist_id,
                superseded_gist_id,
                merged_from,
            }))
        }
        30 => {
            let snapshot_ms = Time::from_millis(r.u64()?);
            let snapshot_seq = LogSeq::new(r.u64()?);
            let c_len = r.u32()? as usize;
            let mut covered_event_ids = Vec::with_capacity(c_len.min(4096));
            for _ in 0..c_len {
                covered_event_ids.push(EventId::new(r.u64()?));
            }
            let p_len = r.u32()? as usize;
            let mut produced_ids = Vec::with_capacity(p_len.min(1024));
            for _ in 0..p_len {
                produced_ids.push(EventId::new(r.u64()?));
            }
            let tokens_used = r.u64()?;
            let completed = r.u8()? != 0;
            Ok(Some(EventDetail::SleepRun {
                snapshot_ms,
                snapshot_seq,
                covered_event_ids,
                produced_ids,
                tokens_used,
                completed,
            }))
        }
        31 => {
            let cent_len = r.u32()? as usize;
            let mut centroids = Vec::with_capacity(cent_len.min(128));
            for _ in 0..cent_len {
                let did = DomainId::new(r.string()?);
                let emb = decode_tagged_embedding(r)?;
                centroids.push((did, emb));
            }
            let tr_len = r.u32()? as usize;
            let mut transitions = Vec::with_capacity(tr_len.min(256));
            for _ in 0..tr_len {
                let kcode = r.u8()?;
                let kind = DomainTransitionKind::from_code(kcode).ok_or_else(|| {
                    EventFormatError::MalformedRecord(format!("invalid domain transition {kcode}"))
                })?;
                let old_domain = r.opt_string()?.map(DomainId::new);
                let new_domain = r.opt_string()?.map(DomainId::new);
                let similarity = r.f64()?;
                transitions.push(DomainTransitionRecord {
                    kind,
                    old_domain,
                    new_domain,
                    similarity,
                });
            }
            let rb_len = r.u32()? as usize;
            let mut credence_rebased = Vec::with_capacity(rb_len.min(1024));
            for _ in 0..rb_len {
                let actor = ActorId::new(r.string()?);
                let from_domain = DomainId::new(r.string()?);
                let to_domain = DomainId::new(r.string()?);
                let new_alpha = r.f64()?;
                let new_beta = r.f64()?;
                let alpha_0 = r.f64()?;
                let beta_0 = r.f64()?;
                credence_rebased.push(CredenceRebaseRecord {
                    actor,
                    from_domain,
                    to_domain,
                    new_alpha,
                    new_beta,
                    alpha_0,
                    beta_0,
                });
            }
            Ok(Some(EventDetail::DomainsUpdated {
                centroids,
                transitions,
                credence_rebased,
            }))
        }
        32 => Ok(Some(EventDetail::VectorReleased {
            event_id: EventId::new(r.u64()?),
            base_level_b: r.f64()?,
            fade_threshold: r.f64()?,
        })),
        33 => {
            let lesson_id = EventId::new(r.u64()?);
            let pattern = r.string()?;
            let failure_signature = r.string()?;
            let f_len = r.u32()? as usize;
            let mut failure_ids = Vec::with_capacity(f_len.min(1024));
            for _ in 0..f_len {
                failure_ids.push(EventId::new(r.u64()?));
            }
            let c_len = r.u32()? as usize;
            let mut contrastive_success_ids = Vec::with_capacity(c_len.min(1024));
            for _ in 0..c_len {
                contrastive_success_ids.push(EventId::new(r.u64()?));
            }
            let domain = r.opt_string()?.map(DomainId::new);
            Ok(Some(EventDetail::LessonRecorded {
                lesson_id,
                pattern,
                failure_signature,
                failure_ids,
                contrastive_success_ids,
                domain,
            }))
        }
        34 => {
            let procedure_id = EventId::new(r.u64()?);
            let name = r.string()?;
            let steps_len = r.u32()? as usize;
            let mut steps = Vec::with_capacity(steps_len);
            for _ in 0..steps_len {
                steps.push(r.string()?);
            }
            let cap_len = r.u32()? as usize;
            let mut required_cap_ids = Vec::with_capacity(cap_len);
            for _ in 0..cap_len {
                required_cap_ids.push(CapabilityId::new(r.string()?));
            }
            let capability_schema_hash = CapabilitySchemaHash::new(r.string()?);
            let domain = r.opt_string()?.map(DomainId::new);
            let state_code = r.u8()?;
            let reason = r.opt_string()?;
            Ok(Some(EventDetail::ProcedureUpdated {
                procedure_id,
                name,
                steps,
                required_cap_ids,
                capability_schema_hash,
                domain,
                state_code,
                reason,
            }))
        }
        35 => {
            let epoch_id = r.u64()?;
            let source_event_id = EventId::new(r.u64()?);
            let outcome_code = r.u8()?;
            let mut delta_w = [0.0; 6];
            for slot in &mut delta_w {
                *slot = r.f64()?;
            }
            let delta_theta_0 = r.f64()?;
            let ips_weight = r.f64()?;
            let signed_error = r.f64()?;
            Ok(Some(EventDetail::LearningUpdate {
                epoch_id,
                source_event_id,
                outcome_code,
                delta_w,
                delta_theta_0,
                ips_weight,
                signed_error,
            }))
        }
        36 => Ok(Some(EventDetail::WeightRollback {
            restored_epoch_id: r.u64()?,
            reason: r.string()?,
        })),
        38 => Ok(Some(EventDetail::CalibrationRecorded {
            conf_0_20: r.u8()?,
            correct: r.u8()? != 0,
        })),
        41 => {
            let place = PlaceId::new(r.string()?);
            let arm_code = r.u8()?;
            let arm = GateArm::from_index(usize::from(arm_code)).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!("invalid gate arm code {arm_code}"))
            })?;
            let reward = r.f32()?;
            let is_delayed_one_sided = r.u8()? != 0;
            let context_hint = [r.f32()?, r.f32()?];
            let source_taint = decode_taint(r.u8()?)?;
            Ok(Some(EventDetail::AdaptFeedbackApplied {
                place,
                arm,
                reward,
                is_delayed_one_sided,
                context_hint,
                source_taint,
            }))
        }
        43 => {
            let place = PlaceId::new(r.string()?);
            let arm_code = r.u8()?;
            let arm = GateArm::from_index(usize::from(arm_code)).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!("invalid gate arm code {arm_code}"))
            })?;
            let reward = r.f32()?;
            let is_delayed_one_sided = r.u8()? != 0;
            let mut context_features = [0.0_f32; crate::neural::SYNAPTIC_DIM];
            for slot in &mut context_features {
                *slot = r.f32()?;
            }
            let context_hint = [r.f32()?, r.f32()?];
            let source_taint = decode_taint(r.u8()?)?;
            Ok(Some(EventDetail::SynapticFeedbackApplied {
                place,
                arm,
                reward,
                is_delayed_one_sided,
                context_features,
                context_hint,
                source_taint,
            }))
        }
        _ => Ok(None),
    }
}

pub(crate) fn encode_taint(t: Taint) -> u8 {
    match t {
        Taint::Untrusted => 0,
        Taint::Provisional => 1,
        Taint::Trusted => 2,
    }
}

pub(crate) fn decode_taint(code: u8) -> Result<Taint, EventFormatError> {
    match code {
        0 => Ok(Taint::Untrusted),
        1 => Ok(Taint::Provisional),
        2 => Ok(Taint::Trusted),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid taint tag {other}"
        ))),
    }
}

pub(super) fn encode_modality(m: ModalitySlot) -> u8 {
    match m {
        ModalitySlot::Image => 1,
        ModalitySlot::AudioVoice => 2,
        ModalitySlot::Video => 3,
        ModalitySlot::SensorBlob => 4,
    }
}

pub(super) fn decode_modality(code: u8) -> Result<ModalitySlot, EventFormatError> {
    match code {
        1 => Ok(ModalitySlot::Image),
        2 => Ok(ModalitySlot::AudioVoice),
        3 => Ok(ModalitySlot::Video),
        4 => Ok(ModalitySlot::SensorBlob),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid modality slot tag {other}"
        ))),
    }
}


pub(super) fn encode_numeric_features(w: &mut BinWriter, nf: &NumericFeatures) {
    match nf.f_modal {
        Some(FModal(vals)) => {
            w.u8(1);
            for v in vals {
                w.f32(v);
            }
        }
        None => w.u8(0),
    }
    w.u32(nf.orient.len() as u32);
    for o in &nf.orient {
        w.str(o.actor.as_str());
        w.f32(o.score);
    }
    w.opt_f32(nf.deg_soul);
    w.opt_f32(nf.dialogue_act_gap);
    w.opt_f64(nf.delta_obs);
    w.opt_u64(nf.length);
    w.opt_bool(nf.negative_flag);
    w.opt_bool(nf.repair);
    w.opt_bool(nf.continued_attention);
    w.u32(nf.slots.len() as u32);
    for &s in &nf.slots {
        w.f64(s);
    }
}

pub(super) fn skip_numeric_features(r: &mut BinReader<'_>) -> Result<(), EventFormatError> {
    match r.u8()? {
        0 => {}
        1 => r.skip(10 * 4)?,
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid f_modal tag {tag}"
            )));
        }
    }
    let orient_len = r.u32()? as usize;
    for _ in 0..orient_len {
        r.skip_bytes()?;
        r.skip(4)?;
    }
    r.skip_opt(4)?; // deg_soul
    r.skip_opt(4)?; // dialogue_act_gap
    r.skip_opt(8)?; // delta_obs
    r.skip_opt(8)?; // length
    r.skip_opt(1)?; // negative_flag
    r.skip_opt(1)?; // repair
    r.skip_opt(1)?; // continued_attention
    let slot_len = r.u32()? as usize;
    r.skip(slot_len.saturating_mul(8))?;
    Ok(())
}

pub(super) fn decode_numeric_features(r: &mut BinReader<'_>) -> Result<NumericFeatures, EventFormatError> {
    let f_modal = match r.u8()? {
        0 => None,
        1 => {
            let mut vals = [0.0f32; 10];
            for item in &mut vals {
                *item = r.f32()?;
            }
            Some(FModal(vals))
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid f_modal tag {tag}"
            )));
        }
    };
    let orient_len = r.u32()? as usize;
    let mut orient = Vec::with_capacity(orient_len.min(256));
    for _ in 0..orient_len {
        let actor = ActorId::new(r.string()?);
        let score = r.f32()?;
        orient.push(OrientScore { actor, score });
    }
    let deg_soul = r.opt_f32()?;
    let dialogue_act_gap = r.opt_f32()?;
    let delta_obs = r.opt_f64()?;
    let length = r.opt_u64()?;
    let negative_flag = r.opt_bool()?;
    let repair = r.opt_bool()?;
    let continued_attention = r.opt_bool()?;
    let slot_len = r.u32()? as usize;
    let mut slots = Vec::with_capacity(slot_len.min(256));
    for _ in 0..slot_len {
        slots.push(r.f64()?);
    }
    Ok(NumericFeatures {
        f_modal,
        orient,
        deg_soul,
        dialogue_act_gap,
        delta_obs,
        length,
        negative_flag,
        repair,
        continued_attention,
        slots,
    })
}


pub(crate) fn encode_tagged_embedding(w: &mut BinWriter, emb: &TaggedEmbedding) {
    w.str(&emb.tag.embed_model_ver);
    w.u32(emb.tag.dim_d);
    w.str(&emb.tag.prompt_regime_id);
    w.u32(emb.values.len() as u32);
    for &v in &emb.values {
        w.f32(v);
    }
}

pub(crate) fn decode_tagged_embedding(
    r: &mut BinReader<'_>,
) -> Result<TaggedEmbedding, EventFormatError> {
    let embed_model_ver = r.string()?;
    let dim_d = r.u32()?;
    let prompt_regime_id = r.string()?;
    let vlen = r.u32()? as usize;
    let mut values = Vec::with_capacity(vlen.min(4096));
    for _ in 0..vlen {
        values.push(r.f32()?);
    }
    Ok(TaggedEmbedding {
        tag: EmbeddingTag {
            embed_model_ver,
            dim_d,
            prompt_regime_id,
        },
        values,
    })
}

pub(crate) fn encode_tagged_embeddings_bin(w: &mut BinWriter, embs: &[TaggedEmbedding]) {
    w.u32(embs.len() as u32);
    for emb in embs {
        w.str(&emb.tag.embed_model_ver);
        w.u32(emb.tag.dim_d);
        w.str(&emb.tag.prompt_regime_id);
        w.u32(emb.values.len() as u32);
        for &v in &emb.values {
            w.f32(v);
        }
    }
}

pub(crate) fn decode_tagged_embeddings_bin(
    r: &mut BinReader<'_>,
) -> Result<Vec<TaggedEmbedding>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = Vec::with_capacity(len.min(64));
    for _ in 0..len {
        let embed_model_ver = r.string()?;
        let dim_d = r.u32()?;
        let prompt_regime_id = r.string()?;
        let vlen = r.u32()? as usize;
        let mut values = Vec::with_capacity(vlen.min(4096));
        for _ in 0..vlen {
            values.push(r.f32()?);
        }
        out.push(TaggedEmbedding {
            tag: EmbeddingTag {
                embed_model_ver,
                dim_d,
                prompt_regime_id,
            },
            values,
        });
    }
    Ok(out)
}


pub(super) fn encode_opt_f32(w: &mut BinWriter, v: Option<f32>) {
    match v {
        Some(x) => {
            w.u8(1);
            w.f32(x);
        }
        None => w.u8(0),
    }
}

pub(super) fn decode_opt_f32(r: &mut BinReader<'_>) -> Result<Option<f32>, EventFormatError> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(r.f32()?)),
        tag => Err(EventFormatError::MalformedRecord(format!(
            "invalid opt f32 tag {tag}"
        ))),
    }
}

pub(super) fn encode_decision_trace(
    w: &mut BinWriter,
    tr: &DecisionTrace,
    include_v22: bool,
    include_v3: bool,
) {
    let n = &tr.neural;
    for &x in &n.gate_logits {
        w.f32(x);
    }
    for &x in &n.gate_probs {
        w.f32(x);
    }
    w.u8(n.predicted_class as u8);
    w.f32(n.wait_delta_ms);
    w.f32(n.epistemic_uncertainty);
    w.u8(u8::from(n.cic_abstain));
    w.u32(n.h_next.len() as u32);
    for &x in &n.h_next {
        w.f32(x);
    }
    encode_opt_f32(w, n.p_uncertainty);
    encode_opt_f32(w, n.p_verify);
    encode_opt_f32(w, n.p_encode_importance);
    encode_opt_f32(w, n.p_memory_relevance);
    match n.model_blake3 {
        Some(hash) => {
            w.u8(1);
            w.raw(&hash);
        }
        None => w.u8(0),
    }
    w.u16(n.feature_schema_version);
    w.u8(u8::from(n.is_neutral_fallback));
    w.u8(u8::from(n.online_adaptation_applied));

    match tr.model_blake3 {
        Some(hash) => {
            w.u8(1);
            w.raw(&hash);
        }
        None => w.u8(0),
    }
    w.u16(tr.feature_schema_version);
    w.u8(u8::from(tr.online_adaptation_applied));
    w.u8(u8::from(tr.commitment_bypass));
    w.u8(u8::from(tr.self_caused));
    w.f64(tr.draw);
    w.f64(tr.probability);
    w.u8(tr.outcome.code());
    w.u8(tr.reason.code());
    if include_v22 {
        w.u32(n.h_actor_next.len() as u32);
        for &x in &n.h_actor_next {
            w.f32(x);
        }
        match n.compute_tier_probs {
            Some(probs) => {
                w.u8(1);
                for x in probs {
                    w.f32(x);
                }
            }
            None => w.u8(0),
        }
        match n.compute_tier {
            Some(tier) => {
                w.u8(1);
                w.u8(tier.code());
            }
            None => w.u8(0),
        }
        encode_opt_f32(w, n.p_user_correction);
        if include_v3 {
            match n.world_pred {
                Some(wp) => {
                    w.u8(1);
                    for x in wp {
                        w.f32(x);
                    }
                }
                None => w.u8(0),
            }
        }
    }
}

pub(super) fn decode_decision_trace(
    r: &mut BinReader<'_>,
    include_v22: bool,
    include_v3: bool,
) -> Result<DecisionTrace, EventFormatError> {
    let mut gate_logits = [0.0_f32; 4];
    for slot in &mut gate_logits {
        *slot = r.f32()?;
    }
    let mut gate_probs = [0.0_f32; 4];
    for slot in &mut gate_probs {
        *slot = r.f32()?;
    }
    let predicted_class = match r.u8()? {
        0 => GateClass::Silent,
        1 => GateClass::Note,
        2 => GateClass::Wait,
        3 => GateClass::Go,
        code => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid gate_class code {code}"
            )));
        }
    };
    let wait_delta_ms = r.f32()?;
    let epistemic_uncertainty = r.f32()?;
    let cic_abstain = r.u8()? != 0;
    let h_len = r.u32()? as usize;
    let mut h_next = Vec::with_capacity(h_len.min(1024));
    for _ in 0..h_len {
        h_next.push(r.f32()?);
    }
    let p_uncertainty = decode_opt_f32(r)?;
    let p_verify = decode_opt_f32(r)?;
    let p_encode_importance = decode_opt_f32(r)?;
    let p_memory_relevance = decode_opt_f32(r)?;
    let neural_model_blake3 = match r.u8()? {
        0 => None,
        1 => {
            let mut hash = [0_u8; 32];
            for slot in &mut hash {
                *slot = r.u8()?;
            }
            Some(hash)
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid neural model_blake3 tag {tag}"
            )));
        }
    };
    let neural_schema_version = r.u16()?;
    let is_neutral_fallback = r.u8()? != 0;
    let neural_online_adapt = r.u8()? != 0;

    let model_blake3 = match r.u8()? {
        0 => None,
        1 => {
            let mut hash = [0_u8; 32];
            for slot in &mut hash {
                *slot = r.u8()?;
            }
            Some(hash)
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid model_blake3 tag {tag}"
            )));
        }
    };
    let feature_schema_version = r.u16()?;
    let online_adaptation_applied = r.u8()? != 0;
    let commitment_bypass = r.u8()? != 0;
    let self_caused = r.u8()? != 0;
    let draw = r.f64()?;
    let probability = r.f64()?;
    let out_code = r.u8()?;
    let outcome = DecisionOutcome::from_code(out_code).ok_or_else(|| {
        EventFormatError::MalformedRecord(format!("invalid trace outcome code {out_code}"))
    })?;
    let rsn_code = r.u8()?;
    let reason = DecisionReason::from_code(rsn_code).ok_or_else(|| {
        EventFormatError::MalformedRecord(format!("invalid trace reason code {rsn_code}"))
    })?;

    let (h_actor_next, compute_tier_probs, compute_tier, p_user_correction) = if include_v22 {
        let ha_len = r.u32()? as usize;
        let mut ha = Vec::with_capacity(ha_len.min(512));
        for _ in 0..ha_len {
            ha.push(r.f32()?);
        }
        let ct_probs = match r.u8()? {
            0 => None,
            1 => Some([r.f32()?, r.f32()?, r.f32()?]),
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid opt compute_tier_probs tag {tag}"
                )));
            }
        };
        let ct = match r.u8()? {
            0 => None,
            1 => {
                let c = r.u8()?;
                Some(crate::neural::ComputeTier::from_code(c).ok_or_else(|| {
                    EventFormatError::MalformedRecord(format!("invalid compute_tier code {c}"))
                })?)
            }
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid opt compute_tier tag {tag}"
                )));
            }
        };
        let p_corr = decode_opt_f32(r)?;
        (ha, ct_probs, ct, p_corr)
    } else {
        (Vec::new(), None, None, None)
    };
    let world_pred = if include_v3 {
        match r.u8()? {
            0 => None,
            1 => Some([r.f32()?, r.f32()?, r.f32()?]),
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid opt world_pred tag {tag}"
                )));
            }
        }
    } else {
        None
    };

    Ok(DecisionTrace {
        neural: NeuralOutputs {
            gate_logits,
            gate_probs,
            predicted_class,
            wait_delta_ms,
            epistemic_uncertainty,
            cic_abstain,
            h_next,
            h_actor_next,
            p_uncertainty,
            p_verify,
            p_encode_importance,
            p_memory_relevance,
            compute_tier_probs,
            compute_tier,
            p_user_correction,
            world_pred,
            model_blake3: neural_model_blake3,
            feature_schema_version: neural_schema_version,
            is_neutral_fallback,
            online_adaptation_applied: neural_online_adapt,
        },
        model_blake3,
        feature_schema_version,
        online_adaptation_applied,
        commitment_bypass,
        self_caused,
        draw,
        probability,
        outcome,
        reason,
    })
}

