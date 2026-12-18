//! Deterministic binary snapshot serialization for Slim Core V2 [`CoreState`], organized
//! into `core`, `books`, and `tail` domain codecs with bit-identical `MGSN` framing.

mod books;
mod core;
mod tail;

pub(crate) use core::{
    decode_actor_facts, decode_identity_payload, encode_actor_facts_from_msg, encode_body_status,
    encode_identity_payload, parse_body_status,
};

use monoharness_protocol::Time;

use crate::event::{BinReader, BinWriter, EventFormatError, LogSeq};
use crate::state::CoreState;

const SNAPSHOT_MAGIC: &[u8; 4] = b"MGSN";
const SNAPSHOT_VERSION: u16 = 17;

pub fn encode_snapshot(state: &CoreState) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.raw(SNAPSHOT_MAGIC);
    w.u16(SNAPSHOT_VERSION);
    w.u64(state.last_seq.as_u64());
    w.u64(state.epoch);
    w.u64(state.next_action_seq);
    w.opt_u64(state.last_timestamp_ms.map(Time::as_millis));

    core::encode_core_maps(&mut w, state);
    core::encode_core_tail(&mut w, state);
    books::encode_context_and_books(&mut w, state);
    tail::encode_tail(&mut w, state);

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
    if !(15..=SNAPSHOT_VERSION).contains(&version) {
        return Err(EventFormatError::MalformedRecord(format!(
            "unsupported snapshot version {version} (supported 15..={SNAPSHOT_VERSION})"
        )));
    }

    let last_seq = LogSeq::new(r.u64()?);
    let epoch = r.u64()?;
    let next_action_seq = r.u64()?;
    let last_timestamp_ms = r.opt_u64()?.map(Time::from_millis);

    let core_maps = core::decode_core_maps(&mut r)?;
    let core_tail = core::decode_core_tail(&mut r, version)?;
    let ctx_books = books::decode_context_and_books(&mut r, version)?;
    let tail = tail::decode_tail(&mut r, version)?;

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
        soul_timezone: "UTC".to_owned(),
        local_cron_mapper: None,
        place_presence: core_maps.place_presence,
        actor_exchanges: core_maps.actor_exchanges,
        place_history: core_maps.place_history,
        place_participants: core_maps.place_participants,
        talk_turns: core_maps.talk_turns,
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
        recorded_config: tail.recorded_config,
        config_loaded_count: tail.config_loaded_count,
        consecutive_automated_turns_by_place: tail.consecutive_automated_turns_by_place,
        working_memory: tail.working_memory,
        receipt_artifacts: tail.receipt_artifacts,
        recent_tool_fingerprints: tail.recent_tool_fingerprints,
        recent_tool_errors: std::collections::BTreeMap::new(),
        working_memory_wake_streak: std::collections::BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use monoharness_protocol::{
        ActionId, ActorId, Audience, CapabilityId, EventId, PlaceId, Taint, Time,
    };

    use super::*;
    use crate::consolidation::{RecordSimAttemptParams, SimAttemptOutcome, SimModelCondition};
    use crate::event::LogSeq;
    use crate::state::{ReceiptArtifact, ToolCallFingerprint};
    use crate::working_memory::{PlanStep, PlanStepStatus};

    fn encode_for_version(state: &CoreState, version: u16) -> Vec<u8> {
        let mut w = BinWriter::new();
        w.raw(SNAPSHOT_MAGIC);
        w.u16(version);
        w.u64(state.last_seq.as_u64());
        w.u64(state.epoch);
        w.u64(state.next_action_seq);
        w.opt_u64(state.last_timestamp_ms.map(Time::as_millis));

        core::encode_core_maps(&mut w, state);
        core::encode_core_tail(&mut w, state);
        books::encode_context_and_books_for_version(&mut w, state, version);
        tail::encode_tail_for_version(&mut w, state, version);

        w.finish()
    }

    #[test]
    fn snapshot_v16_backward_compatibility_decodes_cleanly_into_v17() {
        let mut state = CoreState::new();
        state.last_seq = LogSeq::new(42);
        state.epoch = 3;
        state.next_action_seq = 9;
        state.last_timestamp_ms = Some(Time::from_millis(123_456));
        state.working_memory.active_goal = Some("Ship v0.1 reliability".to_owned());
        state.working_memory.plan_steps.push(PlanStep {
            step: "Verify v16 decode".to_owned(),
            status: PlanStepStatus::InProgress,
        });

        let aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);
        state.skill_book.record_sim_attempt(RecordSimAttemptParams {
            problem_id: Some(EventId::new(77)),
            root_cause: "cargo: test failure".to_owned(),
            domain: None,
            capability_id: Some(CapabilityId::new("shell.exec")),
            audience: aud.clone(),
            taint: Taint::Trusted,
            what: "Ran cargo test with --all-targets".to_owned(),
            predicted: Some("all tests green".to_owned()),
            outcome: SimAttemptOutcome::Succeeded,
            accepted: true,
            model_condition: SimModelCondition::Universal,
            embedding: None,
            source_event_id: Some(EventId::new(77)),
            timestamp_ms: Time::from_millis(120_000),
        });
        state.store_receipt_artifact(ReceiptArtifact {
            hash_hex: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            capability_id: CapabilityId::new("shell.exec"),
            action_id: ActionId::new("act-5"),
            audience: aud,
            taint: Taint::Trusted,
            total_bytes: 5_000,
            total_lines: 100,
            content: "line1\nline2\n".to_owned(),
            created_at_ms: Time::from_millis(121_000),
            source_event_ids: vec![EventId::new(77)],
        });
        state.record_tool_fingerprint(
            &PlaceId::new("cli:terminal"),
            ToolCallFingerprint {
                capability_id: CapabilityId::new("shell.exec"),
                args_hash: [0xAB; 32],
            },
        );

        // 1. Decode legacy v16 bytes -> preserves working_memory and initializes v17 fields empty.
        let v16_bytes = encode_for_version(&state, 16);
        let decoded_v16 = decode_snapshot(&v16_bytes).expect("decode v16 snapshot into v17");
        assert_eq!(decoded_v16.last_seq, LogSeq::new(42));
        assert_eq!(
            decoded_v16.working_memory.active_goal.as_deref(),
            Some("Ship v0.1 reliability")
        );
        assert!(decoded_v16.skill_book.sim_problems.is_empty());
        assert!(decoded_v16.receipt_artifacts.is_empty());
        assert!(decoded_v16.recent_tool_fingerprints.is_empty());

        // 2. Decode legacy v15 bytes -> succeeds cleanly with defaults.
        let v15_bytes = encode_for_version(&state, 15);
        let decoded_v15 = decode_snapshot(&v15_bytes).expect("decode v15 snapshot into v17");
        assert_eq!(decoded_v15.last_seq, LogSeq::new(42));
        assert!(decoded_v15.working_memory.is_empty());
        assert!(decoded_v15.skill_book.sim_problems.is_empty());

        // 3. Re-encode & round-trip v17 -> preserves all SIM, artifact, and loop-brake state.
        let v17_bytes = encode_snapshot(&state);
        let decoded_v17 = decode_snapshot(&v17_bytes).expect("decode v17 snapshot");
        assert_eq!(decoded_v17, state);
    }
}
