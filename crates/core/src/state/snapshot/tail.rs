//! Generic snapshot tail codec: recorded config + automated-turn counters.

use std::collections::BTreeMap;

use monoharness_protocol::{ActionId, CapabilityId, EventId, PlaceId, Time};

use crate::event::{
    BinReader, BinWriter, EventFormatError, decode_core_config, decode_taint, encode_core_config,
    encode_taint,
};
use crate::state::{CoreState, ReceiptArtifact, ToolCallFingerprint};
use crate::working_memory::{
    WorkingMemoryState, decode_working_memory_state, encode_working_memory_state,
};

use super::core::{decode_audience, encode_audience};

pub(super) struct DecodedTail {
    pub(super) recorded_config: Option<crate::config::CoreConfig>,
    pub(super) config_loaded_count: u64,
    pub(super) consecutive_automated_turns_by_place: BTreeMap<PlaceId, u32>,
    pub(super) working_memory: WorkingMemoryState,
    pub(super) receipt_artifacts: BTreeMap<String, ReceiptArtifact>,
    pub(super) recent_tool_fingerprints: BTreeMap<PlaceId, Vec<ToolCallFingerprint>>,
}

pub(super) fn encode_tail(w: &mut BinWriter, state: &CoreState) {
    encode_tail_for_version(w, state, super::SNAPSHOT_VERSION);
}

pub(super) fn encode_tail_for_version(w: &mut BinWriter, state: &CoreState, version: u16) {
    match &state.recorded_config {
        Some(cfg) => {
            w.u8(1);
            encode_core_config(w, cfg);
        }
        None => w.u8(0),
    }
    w.u64(state.config_loaded_count);
    w.u32(state.consecutive_automated_turns_by_place.len() as u32);
    for (place, &count) in &state.consecutive_automated_turns_by_place {
        w.str(place.as_str());
        w.u32(count);
    }
    if version >= 16 {
        encode_working_memory_state(w, &state.working_memory);
    }
    if version >= 17 {
        w.u32(state.receipt_artifacts.len() as u32);
        for (hash_hex, art) in &state.receipt_artifacts {
            w.str(hash_hex);
            w.str(art.capability_id.as_str());
            w.str(art.action_id.as_str());
            encode_audience(w, &art.audience);
            w.u8(encode_taint(art.taint));
            w.u64(art.total_bytes as u64);
            w.u64(art.total_lines as u64);
            w.str(&art.content);
            w.u64(art.created_at_ms.as_millis());
            w.u32(art.source_event_ids.len() as u32);
            for eid in &art.source_event_ids {
                w.u64(eid.as_u64());
            }
        }
        w.u32(state.recent_tool_fingerprints.len() as u32);
        for (place, fps) in &state.recent_tool_fingerprints {
            w.str(place.as_str());
            w.u32(fps.len() as u32);
            for fp in fps {
                w.str(fp.capability_id.as_str());
                w.bytes(&fp.args_hash);
            }
        }
    }
}

pub(super) fn decode_tail(
    r: &mut BinReader<'_>,
    version: u16,
) -> Result<DecodedTail, EventFormatError> {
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
    let cat_len = r.u32()? as usize;
    let mut consecutive_automated_turns_by_place = BTreeMap::new();
    for _ in 0..cat_len {
        let place = PlaceId::new(r.string()?);
        let count = r.u32()?;
        consecutive_automated_turns_by_place.insert(place, count);
    }
    let working_memory = if version >= 16 {
        decode_working_memory_state(r)?
    } else {
        WorkingMemoryState::default()
    };
    let mut receipt_artifacts = BTreeMap::new();
    let mut recent_tool_fingerprints = BTreeMap::new();
    if version >= 17 {
        let art_len = r.u32()? as usize;
        for _ in 0..art_len {
            let hash_hex = r.string()?;
            let capability_id = CapabilityId::new(r.string()?);
            let action_id = ActionId::new(r.string()?);
            let audience = decode_audience(r)?;
            let taint = decode_taint(r.u8()?)?;
            let total_bytes = r.u64()? as usize;
            let total_lines = r.u64()? as usize;
            let content = r.string()?;
            let created_at_ms = Time::from_millis(r.u64()?);
            let src_len = r.u32()? as usize;
            let mut source_event_ids = Vec::with_capacity(src_len.min(64));
            for _ in 0..src_len {
                source_event_ids.push(EventId::new(r.u64()?));
            }
            receipt_artifacts.insert(
                hash_hex.clone(),
                ReceiptArtifact {
                    hash_hex,
                    capability_id,
                    action_id,
                    audience,
                    taint,
                    total_bytes,
                    total_lines,
                    content,
                    created_at_ms,
                    source_event_ids,
                },
            );
        }
        let fp_places = r.u32()? as usize;
        for _ in 0..fp_places {
            let place = PlaceId::new(r.string()?);
            let fp_len = r.u32()? as usize;
            let mut fps = Vec::with_capacity(fp_len.min(32));
            for _ in 0..fp_len {
                let capability_id = CapabilityId::new(r.string()?);
                let hash_bytes = r.bytes()?;
                if hash_bytes.len() != 32 {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "expected 32-byte tool args_hash, got {}",
                        hash_bytes.len()
                    )));
                }
                let mut args_hash = [0_u8; 32];
                args_hash.copy_from_slice(&hash_bytes);
                fps.push(ToolCallFingerprint {
                    capability_id,
                    args_hash,
                });
            }
            recent_tool_fingerprints.insert(place, fps);
        }
    }
    Ok(DecodedTail {
        recorded_config,
        config_loaded_count,
        consecutive_automated_turns_by_place,
        working_memory,
        receipt_artifacts,
        recent_tool_fingerprints,
    })
}
