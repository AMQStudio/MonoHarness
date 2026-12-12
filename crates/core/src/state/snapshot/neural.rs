//! Per-place neural state (`h_t`, `PlaceAdaptState`, `actor_memory`, V2.2/V3 hints) snapshot codecs.

use std::collections::BTreeMap;

use monoharness_protocol::{
    ActorId, EventId, PlaceId, Time,
};

use crate::state::{
    ActorMemorySlot, CoreState, DecisionV22Hints,
};
use crate::event::{
    BinReader, BinWriter, EventFormatError, decode_core_config, encode_core_config,
};
use crate::neural::{
    ComputeTier, PlaceAdaptState, PlaceCosBaseline, PlaceTurnPerceptionState,
    RecallDepthBanditState, SYNAPTIC_DIM, SynapticTrace,
};


use super::core::{decode_tagged_embeddings, encode_tagged_embeddings};

pub(super) struct DecodedPlaceNeural {
    pub(super) place_memory: BTreeMap<PlaceId, Vec<f32>>,
    pub(super) place_adapt: BTreeMap<PlaceId, PlaceAdaptState>,
}

pub(super) struct DecodedNeuralV22Tail {
    pub(super) recorded_config: Option<crate::config::CoreConfig>,
    pub(super) config_loaded_count: u64,
    pub(super) decision_neural_hints: BTreeMap<EventId, (Option<f32>, Option<f32>)>,
    pub(super) consecutive_automated_turns_by_place: BTreeMap<PlaceId, u32>,
    pub(super) actor_memory: BTreeMap<(PlaceId, [u8; 32], ActorId), ActorMemorySlot>,
    pub(super) decision_v22_hints: BTreeMap<EventId, DecisionV22Hints>,
    pub(super) place_cos_baseline: BTreeMap<PlaceId, PlaceCosBaseline>,
    pub(super) place_perception: BTreeMap<PlaceId, PlaceTurnPerceptionState>,
}

pub(super) fn encode_place_neural_state(w: &mut BinWriter, state: &CoreState) {
    // Per-place 64d recurrent neural state h_t and online adaptation equalizer state.
    w.u32(state.place_memory.len() as u32);
    for (place, h) in &state.place_memory {
        w.str(place.as_str());
        w.u32(h.len() as u32);
        for &v in h {
            w.f32(v);
        }
    }

    w.u32(state.place_adapt.len() as u32);
    for (place, ad) in &state.place_adapt {
        w.str(place.as_str());
        for &v in &ad.logit_offsets {
            w.f32(v);
        }
        for &v in &ad.film_scale_deltas {
            w.f32(v);
        }
        for &v in &ad.film_shift_deltas {
            w.f32(v);
        }
        for &v in &ad.arm_pulls {
            w.u64(v);
        }
        for &v in &ad.arm_reward_sums {
            w.f64(v);
        }
        w.u64(ad.total_pulls);
        w.opt_u64(ad.last_updated_ms.map(Time::as_millis));
        for &v in &ad.recall_depth_bandit.arm_pulls {
            w.u64(v);
        }
        for &v in &ad.recall_depth_bandit.arm_reward_sums {
            w.f64(v);
        }
        w.u64(ad.recall_depth_bandit.total_pulls);
        for row in &ad.synaptic_weights {
            for &val in row {
                w.f32(val);
            }
        }
        w.u32(ad.pending_traces.len() as u32);
        for trace in &ad.pending_traces {
            w.u64(trace.event_id.as_u64());
            w.u8(trace.arm as u8);
            for &f in &trace.features {
                w.f32(f);
            }
            w.u64(trace.timestamp_ms.as_millis());
        }
    }

}

pub(super) fn decode_place_neural_state(
    r: &mut BinReader<'_>,
    version: u16,
) -> Result<DecodedPlaceNeural, EventFormatError> {
    let pm_len = r.u32()? as usize;
    let mut place_memory = BTreeMap::new();
    for _ in 0..pm_len {
        let place = PlaceId::new(r.string()?);
        let h_len = r.u32()? as usize;
        let mut h = Vec::with_capacity(h_len.min(512));
        for _ in 0..h_len {
            let v = r.f32()?;
            if !v.is_finite() {
                return Err(EventFormatError::MalformedRecord(
                    "non-finite place_memory element in snapshot".to_owned(),
                ));
            }
            h.push(v);
        }
        place_memory.insert(place, h);
    }

    let pa_adapt_len = r.u32()? as usize;
    let mut place_adapt = BTreeMap::new();
    for _ in 0..pa_adapt_len {
        let place = PlaceId::new(r.string()?);
        let mut logit_offsets = [0.0_f32; 4];
        for s in &mut logit_offsets {
            *s = r.f32()?;
        }
        let mut film_scale_deltas = [0.0_f32; 2];
        for s in &mut film_scale_deltas {
            *s = r.f32()?;
        }
        let mut film_shift_deltas = [0.0_f32; 2];
        for s in &mut film_shift_deltas {
            *s = r.f32()?;
        }
        let mut arm_pulls = [0_u64; 4];
        for s in &mut arm_pulls {
            *s = r.u64()?;
        }
        let mut arm_reward_sums = [0.0_f64; 4];
        for s in &mut arm_reward_sums {
            *s = r.f64()?;
        }
        let total_pulls = r.u64()?;
        let last_updated_ms = if version >= 11 {
            r.opt_u64()?.map(Time::from_millis)
        } else {
            None
        };
        let recall_depth_bandit = if version >= 13 {
            let mut r_pulls = [0_u64; 4];
            for s in &mut r_pulls {
                *s = r.u64()?;
            }
            let mut r_sums = [0.0_f64; 4];
            for s in &mut r_sums {
                *s = r.f64()?;
            }
            let r_total = r.u64()?;
            RecallDepthBanditState {
                arm_pulls: r_pulls,
                arm_reward_sums: r_sums,
                total_pulls: r_total,
            }
        } else {
            RecallDepthBanditState::new()
        };
        let (synaptic_weights, pending_traces) = if version >= 14 {
            let mut weights = [[0.0_f32; SYNAPTIC_DIM]; 4];
            for row in &mut weights {
                for slot in row {
                    *slot = r.f32()?;
                }
            }
            let t_len = r.u32()? as usize;
            let mut traces = Vec::with_capacity(t_len.min(32));
            for _ in 0..t_len {
                let event_id = EventId::new(r.u64()?);
                let arm_code = r.u8()?;
                let arm = crate::neural::GateArm::from_index(usize::from(arm_code)).ok_or_else(
                    || {
                        EventFormatError::MalformedRecord(format!(
                            "invalid synaptic trace gate arm code {arm_code}"
                        ))
                    },
                )?;
                let mut features = [0.0_f32; SYNAPTIC_DIM];
                for slot in &mut features {
                    *slot = r.f32()?;
                }
                let timestamp_ms = Time::from_millis(r.u64()?);
                traces.push(SynapticTrace {
                    event_id,
                    arm,
                    features,
                    timestamp_ms,
                });
            }
            (weights, traces)
        } else {
            ([[0.0_f32; SYNAPTIC_DIM]; 4], Vec::new())
        };
        place_adapt.insert(
            place,
            PlaceAdaptState {
                logit_offsets,
                film_scale_deltas,
                film_shift_deltas,
                arm_pulls,
                arm_reward_sums,
                total_pulls,
                last_updated_ms,
                recall_depth_bandit,
                synaptic_weights,
                pending_traces,
            },
        );
    }

    Ok(DecodedPlaceNeural {
        place_memory,
        place_adapt,
    })
}

pub(super) fn encode_neural_v22_tail(w: &mut BinWriter, state: &CoreState) {

    match &state.recorded_config {
        Some(cfg) => {
            w.u8(1);
            encode_core_config(w, cfg);
        }
        None => w.u8(0),
    }
    w.u64(state.config_loaded_count);
    w.u32(state.decision_neural_hints.len() as u32);
    for (&eid, &(p_verify, p_uncertainty)) in &state.decision_neural_hints {
        w.u64(eid.as_u64());
        match p_verify {
            Some(v) => {
                w.u8(1);
                w.f32(v);
            }
            None => w.u8(0),
        }
        match p_uncertainty {
            Some(v) => {
                w.u8(1);
                w.f32(v);
            }
            None => w.u8(0),
        }
    }
    w.u32(state.consecutive_automated_turns_by_place.len() as u32);
    for (place, &count) in &state.consecutive_automated_turns_by_place {
        w.str(place.as_str());
        w.u32(count);
    }
    w.u32(state.actor_memory.len() as u32);
    for ((place, aud_hash, actor), slot) in &state.actor_memory {
        w.str(place.as_str());
        w.raw(aud_hash);
        w.str(actor.as_str());
        w.u32(slot.vector.len() as u32);
        for &v in &slot.vector {
            w.f32(v);
        }
        w.u64(slot.last_active_ms.as_millis());
    }
    w.u32(state.decision_v22_hints.len() as u32);
    for (&eid, hints) in &state.decision_v22_hints {
        w.u64(eid.as_u64());
        match hints.compute_tier {
            Some(tier) => {
                w.u8(1);
                w.u8(tier.code());
            }
            None => w.u8(0),
        }
        w.u32(hints.repair_context_ids.len() as u32);
        for &rid in &hints.repair_context_ids {
            w.u64(rid.as_u64());
        }
    }
    w.u32(state.place_cos_baseline.len() as u32);
    for (place, b) in &state.place_cos_baseline {
        w.str(place.as_str());
        w.f32(b.mean);
        w.f32(b.var);
        w.u64(b.count);
    }
    w.u32(state.place_perception.len() as u32);
    for (place, p) in &state.place_perception {
        w.str(place.as_str());
        match &p.last_emb {
            Some(emb) => {
                w.u8(1);
                encode_tagged_embeddings(w, std::slice::from_ref(emb));
            }
            None => w.u8(0),
        }
        w.f32(p.unanswered_gap_pressure);
        w.opt_u64(p.last_updated_ms.map(Time::as_millis));
    }

}

pub(super) fn decode_neural_v22_tail(
    r: &mut BinReader<'_>,
    version: u16,
) -> Result<DecodedNeuralV22Tail, EventFormatError> {

    let recorded_config = match r.u8()? {
        0 => None,
        1 => Some(decode_core_config(r)?),
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid recorded_config tag {tag}"
            )));
        }
    };
    let config_loaded_count = r.u64()?;
    let decision_neural_hints = if version >= 11 {
        let hint_len = r.u32()? as usize;
        let mut hints = BTreeMap::new();
        for _ in 0..hint_len {
            let eid = EventId::new(r.u64()?);
            let p_verify = match r.u8()? {
                0 => None,
                1 => Some(r.f32()?),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt p_verify tag {tag}"
                    )));
                }
            };
            let p_uncertainty = match r.u8()? {
                0 => None,
                1 => Some(r.f32()?),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt p_uncertainty tag {tag}"
                    )));
                }
            };
            hints.insert(eid, (p_verify, p_uncertainty));
        }
        hints
    } else {
        BTreeMap::new()
    };
    let consecutive_automated_turns_by_place = if version >= 12 {
        let cat_len = r.u32()? as usize;
        let mut map = BTreeMap::new();
        for _ in 0..cat_len {
            let place = PlaceId::new(r.string()?);
            let count = r.u32()?;
            map.insert(place, count);
        }
        map
    } else {
        BTreeMap::new()
    };
    let actor_memory = if version >= 13 {
        let am_len = r.u32()? as usize;
        let mut map = BTreeMap::new();
        for _ in 0..am_len {
            let place = PlaceId::new(r.string()?);
            let aud_hash = r.fixed::<32>()?;
            let actor = ActorId::new(r.string()?);
            let v_len = r.u32()? as usize;
            let mut vector = Vec::with_capacity(v_len.min(512));
            for _ in 0..v_len {
                let v = r.f32()?;
                if !v.is_finite() {
                    return Err(EventFormatError::MalformedRecord(
                        "non-finite actor_memory element in snapshot".to_owned(),
                    ));
                }
                vector.push(v);
            }
            let last_active_ms = Time::from_millis(r.u64()?);
            map.insert(
                (place, aud_hash, actor),
                ActorMemorySlot {
                    vector,
                    last_active_ms,
                },
            );
        }
        map
    } else {
        BTreeMap::new()
    };
    let decision_v22_hints = if version >= 13 {
        let h_len = r.u32()? as usize;
        let mut map = BTreeMap::new();
        for _ in 0..h_len {
            let eid = EventId::new(r.u64()?);
            let compute_tier = match r.u8()? {
                0 => None,
                1 => {
                    let c = r.u8()?;
                    Some(ComputeTier::from_code(c).ok_or_else(|| {
                        EventFormatError::MalformedRecord(format!("invalid compute_tier code {c}"))
                    })?)
                }
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt compute_tier tag {tag}"
                    )));
                }
            };
            let r_len = r.u32()? as usize;
            let mut repair_context_ids = Vec::with_capacity(r_len.min(16));
            for _ in 0..r_len {
                repair_context_ids.push(EventId::new(r.u64()?));
            }
            map.insert(
                eid,
                DecisionV22Hints {
                    compute_tier,
                    repair_context_ids,
                },
            );
        }
        map
    } else {
        BTreeMap::new()
    };
    let place_cos_baseline = if version >= 14 {
        let len = r.u32()? as usize;
        let mut map = BTreeMap::new();
        for _ in 0..len {
            let place = PlaceId::new(r.string()?);
            let mean = r.f32()?;
            let var = r.f32()?;
            let count = r.u64()?;
            map.insert(place, PlaceCosBaseline { mean, var, count });
        }
        map
    } else {
        BTreeMap::new()
    };
    let place_perception = if version >= 14 {
        let len = r.u32()? as usize;
        let mut map = BTreeMap::new();
        for _ in 0..len {
            let place = PlaceId::new(r.string()?);
            let last_emb = match r.u8()? {
                0 => None,
                1 => decode_tagged_embeddings(r)?.into_iter().next(),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid opt last_emb tag {tag}"
                    )));
                }
            };
            let unanswered_gap_pressure = r.f32()?;
            let last_updated_ms = r.opt_u64()?.map(Time::from_millis);
            map.insert(
                place,
                PlaceTurnPerceptionState {
                    last_emb,
                    unanswered_gap_pressure,
                    last_updated_ms,
                },
            );
        }
        map
    } else {
        BTreeMap::new()
    };

    Ok(DecodedNeuralV22Tail {
        recorded_config,
        config_loaded_count,
        decision_neural_hints,
        consecutive_automated_turns_by_place,
        actor_memory,
        decision_v22_hints,
        place_cos_baseline,
        place_perception,
    })
}
