//! Generic snapshot tail codec: recorded config + automated-turn counters.

use std::collections::BTreeMap;

use monoharness_protocol::PlaceId;

use crate::event::{
    BinReader, BinWriter, EventFormatError, decode_core_config, encode_core_config,
};
use crate::state::CoreState;
use crate::working_memory::{
    WorkingMemoryState, decode_working_memory_state, encode_working_memory_state,
};

pub(super) struct DecodedTail {
    pub(super) recorded_config: Option<crate::config::CoreConfig>,
    pub(super) config_loaded_count: u64,
    pub(super) consecutive_automated_turns_by_place: BTreeMap<PlaceId, u32>,
    pub(super) working_memory: WorkingMemoryState,
}

pub(super) fn encode_tail(w: &mut BinWriter, state: &CoreState) {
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
    encode_working_memory_state(w, &state.working_memory);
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
    Ok(DecodedTail {
        recorded_config,
        config_loaded_count,
        consecutive_automated_turns_by_place,
        working_memory,
    })
}
