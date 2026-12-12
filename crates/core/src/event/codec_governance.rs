//! MGEV binary codecs for door verdicts, failures, hard-forget, declassification, self-card, and config details.

#[allow(unused_imports)]
use core::fmt;
use monoharness_protocol::{
    ActorId, Audience, CapabilityId,
    DeclassToken, EventId, OwnerSigned, PlaceId,
    Time,
};
use crate::config::{CURRENT_CORE_CONFIG_VERSION, CoreConfig};
/// Historical domain transition kind preserved strictly for wire tag `31` log decoding.
use super::*;

pub(super) fn encode_detail_governance(w: &mut BinWriter, detail: &EventDetail) -> bool {
    match detail {
        EventDetail::DoorVerdict {
            door,
            target_event_id,
            rule,
            verdict,
            removed_ids,
        } => {
            w.u8(8);
            w.u8(door.code());
            w.opt_u64(target_event_id.map(EventId::as_u64));
            w.str(rule);
            w.str(verdict);
            if !removed_ids.is_empty() {
                w.u32(removed_ids.len() as u32);
                for id in removed_ids {
                    w.u64(id.as_u64());
                }
            }
        }
        EventDetail::Failure {
            target_event_id,
            component,
            detail,
        } => {
            w.u8(9);
            w.opt_u64(target_event_id.map(EventId::as_u64));
            w.str(component);
            w.str(detail);
        }
        EventDetail::HardForget {
            target_event_ids,
            target_actor_ids,
            epoch,
            reason,
        } => {
            w.u8(10);
            w.u32(target_event_ids.len() as u32);
            for id in target_event_ids {
                w.u64(id.as_u64());
            }
            w.u32(target_actor_ids.len() as u32);
            for actor in target_actor_ids {
                w.str(actor.as_str());
            }
            w.u64(*epoch);
            w.str(reason);
        }
        EventDetail::DeclassGranted { signed_token } => {
            w.u8(16);
            w.str(signed_token.signer.as_str());
            w.u64(signed_token.signed_at_ms.as_millis());
            w.str(&signed_token.signature);
            w.str(&signed_token.payload.token_id);
            w.str(signed_token.payload.issuer.as_str());
            w.u32(signed_token.payload.scope.len() as u32);
            for id in &signed_token.payload.scope {
                w.u64(id.as_u64());
            }
            w.u64(signed_token.payload.expiry.as_millis());
            w.opt_str(
                signed_token
                    .payload
                    .target_place
                    .as_ref()
                    .map(PlaceId::as_str),
            );
            w.u32(signed_token.payload.target_audience.members.len() as u32);
            for m in &signed_token.payload.target_audience.members {
                w.str(m.as_str());
            }
            w.str(&signed_token.payload.signature);
        }
        EventDetail::SelfCardRecalibrated {
            degraded_capabilities,
            calibration_samples,
            budget_headroom_ratio,
            contradiction_flags,
            reason,
        } => {
            w.u8(37);
            w.u32(degraded_capabilities.len() as u32);
            for c in degraded_capabilities {
                w.str(c.as_str());
            }
            w.u64(*calibration_samples);
            w.f64(*budget_headroom_ratio);
            w.u64(*contradiction_flags);
            w.str(reason);
        }
        EventDetail::BudgetUpdated { used, limit } => {
            w.u8(39);
            w.f64(*used);
            w.f64(*limit);
        }
        EventDetail::ConfigLoaded {
            config,
            config_blake3,
        } => {
            w.u8(40);
            encode_core_config(w, config);
            w.raw(config_blake3);
        }
        _ => return false,
    }
    true
}

pub(super) fn decode_detail_governance(
    tag: u8,
    r: &mut BinReader<'_>,
) -> Result<Option<EventDetail>, EventFormatError> {
    match tag {
        8 => {
            let door_code = r.u8()?;
            let door = DoorKind::from_code(door_code).ok_or_else(|| {
                EventFormatError::MalformedRecord(format!("invalid door kind code {door_code}"))
            })?;
            let target_event_id = r.opt_u64()?.map(EventId::new);
            let rule = r.string()?;
            let verdict = r.string()?;
            let removed_ids = if r.remaining() > 0 {
                let len = r.u32()? as usize;
                let mut ids = Vec::with_capacity(len.min(1024));
                for _ in 0..len {
                    ids.push(EventId::new(r.u64()?));
                }
                ids
            } else {
                Vec::new()
            };
            Ok(Some(EventDetail::DoorVerdict {
                door,
                target_event_id,
                rule,
                verdict,
                removed_ids,
            }))
        }
        9 => Ok(Some(EventDetail::Failure {
            target_event_id: r.opt_u64()?.map(EventId::new),
            component: r.string()?,
            detail: r.string()?,
        })),
        10 => {
            let id_len = r.u32()? as usize;
            let mut target_event_ids = Vec::with_capacity(id_len.min(1024));
            for _ in 0..id_len {
                target_event_ids.push(EventId::new(r.u64()?));
            }
            let actor_len = r.u32()? as usize;
            let mut target_actor_ids = Vec::with_capacity(actor_len.min(1024));
            for _ in 0..actor_len {
                target_actor_ids.push(ActorId::new(r.string()?));
            }
            let epoch = r.u64()?;
            let reason = r.string()?;
            Ok(Some(EventDetail::HardForget {
                target_event_ids,
                target_actor_ids,
                epoch,
                reason,
            }))
        }
        16 => {
            let signer = ActorId::new(r.string()?);
            let signed_at_ms = Time::from_millis(r.u64()?);
            let outer_sig = r.string()?;
            let token_id = r.string()?;
            let issuer = ActorId::new(r.string()?);
            let scope_len = r.u32()? as usize;
            let mut scope = Vec::with_capacity(scope_len.min(1024));
            for _ in 0..scope_len {
                scope.push(EventId::new(r.u64()?));
            }
            let expiry = Time::from_millis(r.u64()?);
            let target_place = r.opt_string()?.map(PlaceId::new);
            let aud_len = r.u32()? as usize;
            let mut members = Vec::with_capacity(aud_len.min(1024));
            for _ in 0..aud_len {
                members.push(ActorId::new(r.string()?));
            }
            let inner_sig = r.string()?;
            Ok(Some(EventDetail::DeclassGranted {
                signed_token: OwnerSigned {
                    payload: DeclassToken {
                        token_id,
                        issuer,
                        scope,
                        expiry,
                        target_place,
                        target_audience: Audience::new(members),
                        signature: inner_sig,
                    },
                    signer,
                    signed_at_ms,
                    signature: outer_sig,
                },
            }))
        }
        37 => {
            let cap_len = r.u32()? as usize;
            let mut degraded_capabilities = Vec::with_capacity(cap_len);
            for _ in 0..cap_len {
                degraded_capabilities.push(CapabilityId::new(r.string()?));
            }
            let calibration_samples = r.u64()?;
            let budget_headroom_ratio = r.f64()?;
            let contradiction_flags = r.u64()?;
            let reason = r.string()?;
            Ok(Some(EventDetail::SelfCardRecalibrated {
                degraded_capabilities,
                calibration_samples,
                budget_headroom_ratio,
                contradiction_flags,
                reason,
            }))
        }
        39 => Ok(Some(EventDetail::BudgetUpdated {
            used: r.f64()?,
            limit: r.f64()?,
        })),
        40 => {
            let config = Box::new(decode_core_config(r)?);
            let mut config_blake3 = [0_u8; 32];
            for slot in &mut config_blake3 {
                *slot = r.u8()?;
            }
            Ok(Some(EventDetail::ConfigLoaded {
                config,
                config_blake3,
            }))
        }
        _ => Ok(None),
    }
}

pub(crate) fn encode_core_config(w: &mut BinWriter, c: &CoreConfig) {
    w.u16(c.format_version);
    w.u64(c.seed);
    w.f64(c.daily_budget_limit);
    w.u64(c.max_queue_class_a as u64);
    w.u64(c.max_queue_class_b as u64);
    w.u64(c.max_queue_class_c as u64);
    w.u64(c.max_backlog_chunks_per_wake as u64);
    w.u64(c.backlog_gap_ms);
    w.f32(c.max_wait_ms);
    w.u8(u8::from(c.stochastic_gate_sampling));
    w.u8(u8::from(c.online_adaptation));
    w.f32(c.adapt.max_adapt_delta);
    w.f32(c.adapt.ucb_c);
    w.f32(c.adapt.learning_rate);
    w.f32(c.adapt.warm_start_prior_weight);
    w.f32(c.adapt.delayed_negative_decay);
    w.f32(c.adapt.adapt_daily_lambda);
    w.opt_str(c.model_path.as_deref());
    match c.expected_blake3 {
        Some(hash) => {
            w.u8(1);
            w.raw(&hash);
        }
        None => w.u8(0),
    }
    w.u64(c.max_context_bytes as u64);
    w.u64(c.max_recalled_memories as u64);
    w.u64(c.recall_vector_top_k as u64);
    w.u64(c.recall_text_top_k as u64);
    w.u8(u8::from(c.auto_recall_enabled));
    w.u64(c.sleep_min_episodes as u64);
    w.u64(c.sleep_idle_ms);
    w.f64(c.vector_fade_threshold);
    w.u8(u8::from(c.self_guide_enabled));
    w.f64(c.certainty_bar);
}

pub(crate) fn decode_core_config(r: &mut BinReader<'_>) -> Result<CoreConfig, EventFormatError> {
    let format_version = r.u16()?;
    if format_version != CURRENT_CORE_CONFIG_VERSION {
        return Err(EventFormatError::MalformedRecord(format!(
            "unsupported CoreConfig version {format_version}"
        )));
    }
    let seed = r.u64()?;
    let daily_budget_limit = r.f64()?;
    let max_queue_class_a = r.u64()? as usize;
    let max_queue_class_b = r.u64()? as usize;
    let max_queue_class_c = r.u64()? as usize;
    let max_backlog_chunks_per_wake = r.u64()? as usize;
    let backlog_gap_ms = r.u64()?;
    let max_wait_ms = r.f32()?;
    let stochastic_gate_sampling = r.u8()? != 0;
    let online_adaptation = r.u8()? != 0;
    let max_adapt_delta = r.f32()?;
    let ucb_c = r.f32()?;
    let learning_rate = r.f32()?;
    let warm_start_prior_weight = r.f32()?;
    let delayed_negative_decay = r.f32()?;
    let adapt_daily_lambda = r.f32()?;
    let model_path = r.opt_string()?;
    let expected_blake3 = match r.u8()? {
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
                "invalid expected_blake3 tag {tag}"
            )));
        }
    };
    let max_context_bytes = r.u64()? as usize;
    let max_recalled_memories = r.u64()? as usize;
    let recall_vector_top_k = r.u64()? as usize;
    let recall_text_top_k = r.u64()? as usize;
    let auto_recall_enabled = r.u8()? != 0;
    let sleep_min_episodes = r.u64()? as usize;
    let sleep_idle_ms = r.u64()?;
    let vector_fade_threshold = r.f64()?;
    let self_guide_enabled = r.u8()? != 0;
    let certainty_bar = r.f64()?;
    Ok(CoreConfig {
        format_version,
        seed,
        daily_budget_limit,
        max_queue_class_a,
        max_queue_class_b,
        max_queue_class_c,
        max_backlog_chunks_per_wake,
        backlog_gap_ms,
        max_wait_ms,
        stochastic_gate_sampling,
        online_adaptation,
        adapt: crate::neural::AdaptConfig {
            online_adaptation,
            max_adapt_delta,
            ucb_c,
            learning_rate,
            warm_start_prior_weight,
            delayed_negative_decay,
            adapt_daily_lambda,
        },
        model_path,
        expected_blake3,
        max_context_bytes,
        max_recalled_memories,
        recall_vector_top_k,
        recall_text_top_k,
        auto_recall_enabled,
        sleep_min_episodes,
        sleep_idle_ms,
        vector_fade_threshold,
        self_guide_enabled,
        certainty_bar,
    })
}

