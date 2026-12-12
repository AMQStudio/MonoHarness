//! Deterministic binary snapshot serialization for Slim Core V2 [`CoreState`], organized
//! into `core`, `books`, and `neural` domain codecs with bit-identical `MGSN` framing.

mod books;
mod core;
mod neural;

pub(crate) use core::{
    decode_actor_facts, decode_identity_payload, encode_actor_facts_from_msg,
    encode_body_status, encode_identity_payload, parse_body_status,
};

use monoharness_protocol::Time;

use crate::event::{BinReader, BinWriter, EventFormatError, LogSeq};
use crate::state::CoreState;

const SNAPSHOT_MAGIC: &[u8; 4] = b"MGSN";
const SNAPSHOT_VERSION: u16 = 14;

pub fn encode_snapshot(state: &CoreState) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.raw(SNAPSHOT_MAGIC);
    w.u16(SNAPSHOT_VERSION);
    w.u64(state.last_seq.as_u64());
    w.u64(state.epoch);
    w.u64(state.next_action_seq);
    w.opt_u64(state.last_timestamp_ms.map(Time::as_millis));

    core::encode_core_maps(&mut w, state);
    neural::encode_place_neural_state(&mut w, state);
    core::encode_core_tail(&mut w, state);
    books::encode_context_and_books(&mut w, state);
    neural::encode_neural_v22_tail(&mut w, state);

    w.finish()
}

pub fn decode_snapshot(bytes: &[u8]) -> Result<CoreState, EventFormatError> {
    let mut r = BinReader::new(bytes);
    let magic = r.fixed::<4>()?;
    if &magic != SNAPSHOT_MAGIC {
        return Err(EventFormatError::MalformedRecord(
            "invalid snapshot magic header".to_owned(),
        ));
    }
    let version = r.u16()?;
    if !(10..=SNAPSHOT_VERSION).contains(&version) {
        return Err(EventFormatError::MalformedRecord(format!(
            "unsupported snapshot version {version} (supported 10..={SNAPSHOT_VERSION})"
        )));
    }

    let last_seq = LogSeq::new(r.u64()?);
    let epoch = r.u64()?;
    let next_action_seq = r.u64()?;
    let last_timestamp_ms = r.opt_u64()?.map(Time::from_millis);


    let core_maps = core::decode_core_maps(&mut r)?;
    let place_neural = neural::decode_place_neural_state(&mut r, version)?;
    let core_tail = core::decode_core_tail(&mut r, version)?;
    let ctx_books = books::decode_context_and_books(&mut r, version)?;
    let neural_tail = neural::decode_neural_v22_tail(&mut r, version)?;

    let startup_recovery_pending = !core_maps.unconsumed_inputs.is_empty();
    Ok(CoreState {
        last_seq,
        epoch,
        next_action_seq,
        last_timestamp_ms,
        identity: core_maps.identity,
        body_states: core_maps.body_states,
        actor_facts: core_maps.actor_facts,
        in_flight_actions: core_maps.in_flight_actions,
        pending_approvals: core_maps.pending_approvals,
        terminal_receipts: core_maps.terminal_receipts,
        unconsumed_inputs: core_maps.unconsumed_inputs,
        soul_actor_id: core_maps.soul_actor_id,
        place_presence: core_maps.place_presence,
        actor_exchanges: core_maps.actor_exchanges,
        place_history: core_maps.place_history,
        place_participants: core_maps.place_participants,
        talk_turns: core_maps.talk_turns,
        place_memory: place_neural.place_memory,
        actor_memory: neural_tail.actor_memory,
        place_adapt: place_neural.place_adapt,
        place_cos_baseline: neural_tail.place_cos_baseline,
        place_perception: neural_tail.place_perception,
        memory_candidates: core_tail.memory_candidates,
        open_promises: core_tail.open_promises,
        expectation_cues: core_tail.expectation_cues,
        event_authors: core_tail.event_authors,
        active_chains: core_tail.active_chains,
        dialogue_act_head: core_tail.dialogue_act_head,
        daily_budget_used: core_tail.daily_budget_used,
        daily_budget_limit: core_tail.daily_budget_limit,
        unconsolidated_count: core_tail.unconsolidated_count,
        last_sleep_ms: core_tail.last_sleep_ms,
        open_waits: core_tail.open_waits,
        memory_entries: core_tail.memory_entries,
        logged_declass_tokens: core_tail.logged_declass_tokens,
        expectation_book: core_tail.expectation_book,
        capability_descriptors: core_tail.capability_descriptors,
        startup_recovery_pending,
        identity_anchor: ctx_books.identity_anchor,
        principles: ctx_books.principles,
        capability_catalog: ctx_books.capability_catalog,
        procedures: ctx_books.procedures,
        knowledge_cutoff: ctx_books.knowledge_cutoff,
        domain_calibration_offsets: ctx_books.domain_calibration_offsets,
        active_wake_snapshots: ctx_books.active_wake_snapshots,
        auto_recall_states: ctx_books.auto_recall_states,
        recent_receipt_cues: ctx_books.recent_receipt_cues,
        wake_count_since_anchor_check: ctx_books.wake_count_since_anchor_check,
        anchor_check_pending_post_sleep: ctx_books.anchor_check_pending_post_sleep,
        last_sleep_seq: ctx_books.last_sleep_seq,
        reliability_alpha: ctx_books.reliability_alpha,
        reliability_beta: ctx_books.reliability_beta,
        latency_samples_ms: ctx_books.latency_samples_ms,
        turn_allocated_by_trigger: ctx_books.turn_allocated_by_trigger,
        calibration_samples: ctx_books.calibration_samples,
        calibration_brier_sum: ctx_books.calibration_brier_sum,
        principle_alpha: ctx_books.principle_alpha,
        principle_beta: ctx_books.principle_beta,
        contradiction_flags: ctx_books.contradiction_flags,
        belief_book: ctx_books.belief_book,
        episode_book: ctx_books.episode_book,
        pending_sleep_run: ctx_books.pending_sleep_run,
        last_global_activity_ms: ctx_books.last_global_activity_ms,
        skill_book: ctx_books.skill_book,
        ledger: ctx_books.ledger,
        procedure_links: ctx_books.procedure_links,
        recalibration_pending: ctx_books.recalibration_pending,
        recorded_config: neural_tail.recorded_config,
        config_loaded_count: neural_tail.config_loaded_count,
        decision_neural_hints: neural_tail.decision_neural_hints,
        decision_v22_hints: neural_tail.decision_v22_hints,
        consecutive_automated_turns_by_place: neural_tail.consecutive_automated_turns_by_place,
    })
}
