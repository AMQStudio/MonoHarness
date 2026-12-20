//! Core header maps, open waits, memory entries, declassification, and primitive snapshot codecs.

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    ActionId, ActorFacts, ActorId, AttachmentHandle, Audience, BodyId, BodyStatus,
    CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilitySchemaHash, ChannelId,
    DeclassToken, EmbeddingTag, EventId, ModalitySlot, OpaquePayload, OriginActor, OwnerSigned,
    PlaceId, Receipt, ReceiptOutcome, TaggedEmbedding, TerminationReason, Time,
};

use crate::activation::ActivationTrace;
use crate::event::{
    BinReader, BinWriter, EventFormatError, EventRecord, decode_opt_sensed_effect, decode_taint,
    encode_opt_sensed_effect, encode_taint,
};
use crate::expectations::ExpectationBook;
use crate::gate::{
    CandidateMemory, ExpectationCue, FrozenDialogueActHead, OpenWait, PlaceHistoryEntry,
    PromiseSummary,
};
use crate::recall::{ImportanceInputs, MemoryBasis, MemoryEntry};
use crate::state::{ActorFactsEntry, CoreState, InFlightAction, PendingApprovalEntry};

pub(super) struct DecodedCoreMaps {
    pub(super) identity: Option<OwnerSigned<OpaquePayload>>,
    pub(super) body_states: BTreeMap<BodyId, BodyStatus>,
    pub(super) actor_facts: BTreeMap<ActorId, ActorFactsEntry>,
    pub(super) in_flight_actions: BTreeMap<ActionId, InFlightAction>,
    pub(super) pending_approvals: BTreeMap<ActionId, PendingApprovalEntry>,
    pub(super) terminal_receipts: BTreeMap<ActionId, Receipt>,
    pub(super) unconsumed_inputs: BTreeMap<EventId, EventRecord>,
    pub(super) soul_actor_id: ActorId,
    pub(super) place_presence: BTreeMap<PlaceId, ActivationTrace>,
    pub(super) actor_exchanges: BTreeMap<ActorId, ActivationTrace>,
    pub(super) place_history: BTreeMap<PlaceId, Vec<PlaceHistoryEntry>>,
    pub(super) place_participants: BTreeMap<PlaceId, BTreeSet<ActorId>>,
    pub(super) talk_turns: BTreeMap<PlaceId, Vec<(Time, bool)>>,
}

pub(super) struct DecodedCoreTail {
    pub(super) memory_candidates: Vec<CandidateMemory>,
    pub(super) open_promises: BTreeMap<EventId, PromiseSummary>,
    pub(super) expectation_cues: Vec<ExpectationCue>,
    pub(super) event_authors: BTreeMap<EventId, ActorId>,
    pub(super) active_chains: BTreeSet<EventId>,
    pub(super) dialogue_act_head: Option<FrozenDialogueActHead>,
    pub(super) daily_budget_used: f64,
    pub(super) daily_budget_limit: f64,
    pub(super) unconsolidated_count: usize,
    pub(super) last_sleep_ms: Option<Time>,
    pub(super) open_waits: BTreeMap<EventId, OpenWait>,
    pub(super) memory_entries: BTreeMap<EventId, MemoryEntry>,
    pub(super) logged_declass_tokens: Vec<OwnerSigned<DeclassToken>>,
    pub(super) expectation_book: ExpectationBook,
    pub(super) capability_descriptors: BTreeMap<CapabilityId, CapabilityDescriptor>,
}

pub(super) fn encode_core_maps(w: &mut BinWriter, state: &CoreState) {
    match &state.identity {
        Some(id) => {
            w.u8(1);
            w.bytes(&encode_identity_payload(id));
        }
        None => w.u8(0),
    }

    w.u32(state.body_states.len() as u32);
    for (body_id, status) in &state.body_states {
        w.str(body_id.as_str());
        w.u8(encode_body_status(*status));
    }

    w.u32(state.actor_facts.len() as u32);
    for (actor_id, entry) in &state.actor_facts {
        w.str(actor_id.as_str());
        w.bytes(&encode_actor_facts(entry));
    }

    w.u32(state.in_flight_actions.len() as u32);
    for (action_id, act) in &state.in_flight_actions {
        w.str(action_id.as_str());
        w.str(act.capability_id.as_str());
        w.u32(act.places.len() as u32);
        for place in &act.places {
            w.str(place.as_str());
        }
        w.u64(act.dispatched_at_ms.as_millis());
        w.u64(act.event_id.as_u64());
    }

    w.u32(state.pending_approvals.len() as u32);
    for (action_id, pa) in &state.pending_approvals {
        w.str(action_id.as_str());
        w.str(pa.capability_id.as_str());
        w.opt_str(pa.h_act.as_ref().map(monoharness_protocol::HAct::as_str));
        w.u64(pa.held_at_ms.as_millis());
    }

    w.u32(state.terminal_receipts.len() as u32);
    for (action_id, receipt) in &state.terminal_receipts {
        w.str(action_id.as_str());
        w.str(receipt.capability_id.as_str());
        w.u8(encode_receipt_outcome(receipt.outcome));
        w.opt_str(receipt.reason_code.as_deref());
        w.opt_str(receipt.detail.as_deref());
        match receipt.termination_reason {
            Some(tr) => {
                w.u8(1);
                w.u8(encode_term_reason(tr));
            }
            None => w.u8(0),
        }
        w.opt_f32(receipt.progress);
        w.opt_u64(receipt.delivered_units);
        w.opt_str(
            receipt
                .h_act
                .as_ref()
                .map(monoharness_protocol::HAct::as_str),
        );
        w.u64(receipt.timestamp_ms.as_millis());
    }

    w.u32(state.unconsumed_inputs.len() as u32);
    for (&event_id, rec) in &state.unconsumed_inputs {
        w.u64(event_id.as_u64());
        w.bytes(&rec.encode_bytes());
    }

    w.str(state.soul_actor_id.as_str());

    w.u32(state.place_presence.len() as u32);
    for (place, tr) in &state.place_presence {
        w.str(place.as_str());
        encode_activation_trace(w, tr);
    }

    w.u32(state.actor_exchanges.len() as u32);
    for (actor, tr) in &state.actor_exchanges {
        w.str(actor.as_str());
        encode_activation_trace(w, tr);
    }

    w.u32(state.place_history.len() as u32);
    for (place, entries) in &state.place_history {
        w.str(place.as_str());
        w.u32(entries.len() as u32);
        for entry in entries {
            w.u64(entry.event_id.as_u64());
            w.str(entry.actor.as_str());
            encode_audience(w, &entry.audience);
            w.u64(entry.timestamp_ms.as_millis());
            w.u32(entry.deg_by_actor.len() as u32);
            for (a, &d) in &entry.deg_by_actor {
                w.str(a.as_str());
                w.f64(d);
            }
        }
    }

    w.u32(state.place_participants.len() as u32);
    for (place, set) in &state.place_participants {
        w.str(place.as_str());
        w.u32(set.len() as u32);
        for actor in set {
            w.str(actor.as_str());
        }
    }

    w.u32(state.talk_turns.len() as u32);
    for (place, turns) in &state.talk_turns {
        w.str(place.as_str());
        w.u32(turns.len() as u32);
        for &(ts, is_soul) in turns {
            w.u64(ts.as_millis());
            w.u8(u8::from(is_soul));
        }
    }
}

pub(super) fn decode_core_maps(r: &mut BinReader<'_>) -> Result<DecodedCoreMaps, EventFormatError> {
    let identity = match r.u8()? {
        0 => None,
        1 => Some(decode_identity_payload(&r.bytes()?)?),
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid identity tag {tag}"
            )));
        }
    };

    let b_len = r.u32()? as usize;
    let mut body_states = BTreeMap::new();
    for _ in 0..b_len {
        let id = BodyId::new(r.string()?);
        let st = decode_body_status(r.u8()?)?;
        body_states.insert(id, st);
    }

    let af_len = r.u32()? as usize;
    let mut actor_facts = BTreeMap::new();
    for _ in 0..af_len {
        let id = ActorId::new(r.string()?);
        let entry = decode_actor_facts(&r.bytes()?)?;
        actor_facts.insert(id, entry);
    }

    let inf_len = r.u32()? as usize;
    let mut in_flight_actions = BTreeMap::new();
    for _ in 0..inf_len {
        let action_id = ActionId::new(r.string()?);
        let capability_id = CapabilityId::new(r.string()?);
        let plen = r.u32()? as usize;
        let mut places = Vec::with_capacity(plen.min(128));
        for _ in 0..plen {
            places.push(PlaceId::new(r.string()?));
        }
        let dispatched_at_ms = Time::from_millis(r.u64()?);
        let event_id = EventId::new(r.u64()?);
        in_flight_actions.insert(
            action_id.clone(),
            InFlightAction {
                action_id,
                capability_id,
                places,
                dispatched_at_ms,
                event_id,
            },
        );
    }

    let pa_len = r.u32()? as usize;
    let mut pending_approvals = BTreeMap::new();
    for _ in 0..pa_len {
        let action_id = ActionId::new(r.string()?);
        let capability_id = CapabilityId::new(r.string()?);
        let h_act = r.opt_string()?.map(monoharness_protocol::HAct::new);
        let held_at_ms = Time::from_millis(r.u64()?);
        pending_approvals.insert(
            action_id.clone(),
            PendingApprovalEntry {
                action_id,
                capability_id,
                h_act,
                held_at_ms,
            },
        );
    }

    let tr_len = r.u32()? as usize;
    let mut terminal_receipts = BTreeMap::new();
    for _ in 0..tr_len {
        let action_id = ActionId::new(r.string()?);
        let capability_id = CapabilityId::new(r.string()?);
        let outcome = decode_receipt_outcome(r.u8()?)?;
        let reason_code = r.opt_string()?;
        let detail = r.opt_string()?;
        let termination_reason = match r.u8()? {
            0 => None,
            1 => Some(decode_term_reason(r.u8()?)?),
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid termination_reason tag {tag}"
                )));
            }
        };
        let progress = r.opt_f32()?;
        let delivered_units = r.opt_u64()?;
        let h_act = r.opt_string()?.map(monoharness_protocol::HAct::new);
        let timestamp_ms = Time::from_millis(r.u64()?);
        terminal_receipts.insert(
            action_id.clone(),
            Receipt {
                action_id,
                capability_id,
                outcome,
                reason_code,
                detail,
                termination_reason,
                progress,
                delivered_units,
                h_act,
                timestamp_ms,
            },
        );
    }

    let unc_len = r.u32()? as usize;
    let mut unconsumed_inputs = BTreeMap::new();
    for _ in 0..unc_len {
        let eid = EventId::new(r.u64()?);
        let raw = r.bytes()?;
        let rec = EventRecord::decode_and_upcast(&raw)?;
        unconsumed_inputs.insert(eid, rec);
    }

    let soul_actor_id = ActorId::new(r.string()?);

    let pp_len = r.u32()? as usize;
    let mut place_presence = BTreeMap::new();
    for _ in 0..pp_len {
        let place = PlaceId::new(r.string()?);
        let tr = decode_activation_trace(r)?;
        place_presence.insert(place, tr);
    }

    let ae_len = r.u32()? as usize;
    let mut actor_exchanges = BTreeMap::new();
    for _ in 0..ae_len {
        let actor = ActorId::new(r.string()?);
        let tr = decode_activation_trace(r)?;
        actor_exchanges.insert(actor, tr);
    }

    let ph_len = r.u32()? as usize;
    let mut place_history = BTreeMap::new();
    for _ in 0..ph_len {
        let place = PlaceId::new(r.string()?);
        let elen = r.u32()? as usize;
        let mut entries = Vec::with_capacity(elen.min(256));
        for _ in 0..elen {
            let event_id = EventId::new(r.u64()?);
            let actor = ActorId::new(r.string()?);
            let audience = decode_audience(r)?;
            let timestamp_ms = Time::from_millis(r.u64()?);
            let dlen = r.u32()? as usize;
            let mut deg_by_actor = BTreeMap::new();
            for _ in 0..dlen {
                let a = ActorId::new(r.string()?);
                let d = r.f64()?;
                deg_by_actor.insert(a, d);
            }
            entries.push(PlaceHistoryEntry {
                event_id,
                actor,
                audience,
                timestamp_ms,
                deg_by_actor,
            });
        }
        place_history.insert(place, entries);
    }

    let part_len = r.u32()? as usize;
    let mut place_participants = BTreeMap::new();
    for _ in 0..part_len {
        let place = PlaceId::new(r.string()?);
        let slen = r.u32()? as usize;
        let mut set = BTreeSet::new();
        for _ in 0..slen {
            set.insert(ActorId::new(r.string()?));
        }
        place_participants.insert(place, set);
    }

    let tt_len = r.u32()? as usize;
    let mut talk_turns = BTreeMap::new();
    for _ in 0..tt_len {
        let place = PlaceId::new(r.string()?);
        let tlen = r.u32()? as usize;
        let mut turns = Vec::with_capacity(tlen.min(1024));
        for _ in 0..tlen {
            let ts = Time::from_millis(r.u64()?);
            let is_soul = r.u8()? != 0;
            turns.push((ts, is_soul));
        }
        talk_turns.insert(place, turns);
    }

    Ok(DecodedCoreMaps {
        identity,
        body_states,
        actor_facts,
        in_flight_actions,
        pending_approvals,
        terminal_receipts,
        unconsumed_inputs,
        soul_actor_id,
        place_presence,
        actor_exchanges,
        place_history,
        place_participants,
        talk_turns,
    })
}

pub(super) fn encode_core_tail(w: &mut BinWriter, state: &CoreState) {
    w.u32(state.memory_candidates.len() as u32);
    for mem in &state.memory_candidates {
        w.u64(mem.event_id.as_u64());
        encode_audience(w, &mem.audience);
        encode_activation_trace(w, &mem.activation);
        w.f64(mem.importance);
        encode_tagged_embeddings(w, &mem.embeddings);
    }

    w.u32(state.open_promises.len() as u32);
    for (&eid, p) in &state.open_promises {
        w.u64(eid.as_u64());
        w.u64(p.due_ms.as_millis());
        w.f64(p.urgency_weight);
        w.u8(u8::from(p.is_recurring_monitor));
        w.u8(u8::from(p.active));
    }

    w.u32(state.expectation_cues.len() as u32);
    for cue in &state.expectation_cues {
        w.opt_u64(cue.expectation_id.map(EventId::as_u64));
        encode_audience(w, &cue.audience);
        w.opt_str(cue.counterparty.as_ref().map(ActorId::as_str));
        w.u8(u8::from(cue.answers_event));
        encode_tagged_embeddings(w, &cue.embeddings);
    }

    w.u32(state.event_authors.len() as u32);
    for (&eid, actor) in &state.event_authors {
        w.u64(eid.as_u64());
        w.str(actor.as_str());
    }

    w.u32(state.active_chains.len() as u32);
    for &eid in &state.active_chains {
        w.u64(eid.as_u64());
    }

    match &state.dialogue_act_head {
        Some(head) => {
            w.u8(1);
            w.u32(head.w_gap.len() as u32);
            for &val in &head.w_gap {
                w.f32(val);
            }
            w.f32(head.b_gap);
            match &head.expected_tag {
                Some(tag) => {
                    w.u8(1);
                    w.str(&tag.embed_model_ver);
                    w.u32(tag.dim_d);
                    w.str(&tag.prompt_regime_id);
                }
                None => w.u8(0),
            }
        }
        None => w.u8(0),
    }

    w.f64(state.daily_budget_used);
    w.f64(state.daily_budget_limit);
    w.u64(state.unconsolidated_count as u64);
    w.opt_u64(state.last_sleep_ms.map(Time::as_millis));

    encode_open_waits(w, &state.open_waits);
    encode_memory_entries(w, &state.memory_entries);
    encode_logged_declass_tokens(w, &state.logged_declass_tokens);
    state.expectation_book.encode(w);
    encode_capability_descriptors(w, &state.capability_descriptors);
}

pub(super) fn decode_core_tail(
    r: &mut BinReader<'_>,
    _version: u16,
) -> Result<DecodedCoreTail, EventFormatError> {
    let mc_len = r.u32()? as usize;
    let mut memory_candidates = Vec::with_capacity(mc_len.min(4096));
    for _ in 0..mc_len {
        let event_id = EventId::new(r.u64()?);
        let audience = decode_audience(r)?;
        let activation = decode_activation_trace(r)?;
        let importance = r.f64()?;
        let embeddings = decode_tagged_embeddings(r)?;
        memory_candidates.push(CandidateMemory {
            event_id,
            audience,
            activation,
            importance,
            embeddings,
        });
    }

    let op_len = r.u32()? as usize;
    let mut open_promises = BTreeMap::new();
    for _ in 0..op_len {
        let eid = EventId::new(r.u64()?);
        let due_ms = Time::from_millis(r.u64()?);
        let urgency_weight = r.f64()?;
        let is_recurring_monitor = r.u8()? != 0;
        let active = r.u8()? != 0;
        open_promises.insert(
            eid,
            PromiseSummary {
                due_ms,
                urgency_weight,
                is_recurring_monitor,
                active,
            },
        );
    }

    let ec_len = r.u32()? as usize;
    let mut expectation_cues = Vec::with_capacity(ec_len.min(1024));
    for _ in 0..ec_len {
        let expectation_id = r.opt_u64()?.map(EventId::new);
        let audience = decode_audience(r)?;
        let counterparty = r.opt_string()?.map(ActorId::new);
        let answers_event = r.u8()? != 0;
        let embeddings = decode_tagged_embeddings(r)?;
        expectation_cues.push(ExpectationCue {
            expectation_id,
            audience,
            counterparty,
            answers_event,
            embeddings,
        });
    }

    let ea_len = r.u32()? as usize;
    let mut event_authors = BTreeMap::new();
    for _ in 0..ea_len {
        let eid = EventId::new(r.u64()?);
        let actor = ActorId::new(r.string()?);
        event_authors.insert(eid, actor);
    }

    let ac_len = r.u32()? as usize;
    let mut active_chains = BTreeSet::new();
    for _ in 0..ac_len {
        active_chains.insert(EventId::new(r.u64()?));
    }

    let dialogue_act_head = match r.u8()? {
        0 => None,
        1 => {
            let w_len = r.u32()? as usize;
            let mut w_gap = Vec::with_capacity(w_len.min(4096));
            for _ in 0..w_len {
                w_gap.push(r.f32()?);
            }
            let b_gap = r.f32()?;
            let expected_tag = match r.u8()? {
                0 => None,
                1 => Some(EmbeddingTag {
                    embed_model_ver: r.string()?,
                    dim_d: r.u32()?,
                    prompt_regime_id: r.string()?,
                }),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid expected_tag tag {tag}"
                    )));
                }
            };
            Some(FrozenDialogueActHead {
                w_gap,
                b_gap,
                expected_tag,
            })
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid dialogue_act_head tag {tag}"
            )));
        }
    };

    let daily_budget_used = r.f64()?;
    let daily_budget_limit = r.f64()?;
    let unconsolidated_count = r.u64()? as usize;
    let last_sleep_ms = r.opt_u64()?.map(Time::from_millis);

    let open_waits = decode_open_waits(r)?;
    let memory_entries = decode_memory_entries(r)?;
    let logged_declass_tokens = decode_logged_declass_tokens(r)?;
    let expectation_book = ExpectationBook::decode(r)?;
    let capability_descriptors = decode_capability_descriptors(r)?;

    Ok(DecodedCoreTail {
        memory_candidates,
        open_promises,
        expectation_cues,
        event_authors,
        active_chains,
        dialogue_act_head,
        daily_budget_used,
        daily_budget_limit,
        unconsolidated_count,
        last_sleep_ms,
        open_waits,
        memory_entries,
        logged_declass_tokens,
        expectation_book,
        capability_descriptors,
    })
}

pub(super) fn encode_capability_descriptors(
    w: &mut BinWriter,
    caps: &BTreeMap<CapabilityId, CapabilityDescriptor>,
) {
    w.u32(caps.len() as u32);
    for (id, cap) in caps {
        w.str(id.as_str());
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

pub(super) fn decode_capability_descriptors(
    r: &mut BinReader<'_>,
) -> Result<BTreeMap<CapabilityId, CapabilityDescriptor>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = BTreeMap::new();
    for _ in 0..len {
        let id = CapabilityId::new(r.string()?);
        let description = r.string()?;
        let plen = r.u32()? as usize;
        let mut places = Vec::with_capacity(plen.min(128));
        for _ in 0..plen {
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
        out.insert(
            id.clone(),
            CapabilityDescriptor {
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
            },
        );
    }
    Ok(out)
}

pub(super) fn encode_activation_trace(w: &mut BinWriter, tr: &ActivationTrace) {
    w.u64(tr.count);
    w.u64(tr.first_ms.as_millis());
    w.u64(tr.last_ms.as_millis());
}

pub(super) fn decode_activation_trace(
    r: &mut BinReader<'_>,
) -> Result<ActivationTrace, EventFormatError> {
    Ok(ActivationTrace {
        count: r.u64()?,
        first_ms: Time::from_millis(r.u64()?),
        last_ms: Time::from_millis(r.u64()?),
    })
}

pub(super) fn encode_audience(w: &mut BinWriter, aud: &Audience) {
    w.u32(aud.members.len() as u32);
    for m in &aud.members {
        w.str(m.as_str());
    }
}

pub(super) fn decode_audience(r: &mut BinReader<'_>) -> Result<Audience, EventFormatError> {
    let len = r.u32()? as usize;
    let mut members = Vec::with_capacity(len.min(1024));
    for _ in 0..len {
        members.push(ActorId::new(r.string()?));
    }
    Ok(Audience::new(members))
}

pub(super) fn encode_tagged_embeddings(w: &mut BinWriter, embs: &[TaggedEmbedding]) {
    w.u32(embs.len() as u32);
    for emb in embs {
        encode_tagged_embedding(w, emb);
    }
}

pub(super) fn encode_tagged_embedding(w: &mut BinWriter, emb: &TaggedEmbedding) {
    w.str(&emb.tag.embed_model_ver);
    w.u32(emb.tag.dim_d);
    w.str(&emb.tag.prompt_regime_id);
    w.u32(emb.values.len() as u32);
    for &v in &emb.values {
        w.f32(v);
    }
}

pub(super) fn decode_tagged_embeddings(
    r: &mut BinReader<'_>,
) -> Result<Vec<TaggedEmbedding>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = Vec::with_capacity(len.min(64));
    for _ in 0..len {
        out.push(decode_tagged_embedding(r)?);
    }
    Ok(out)
}

pub(super) fn decode_tagged_embedding(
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

pub(crate) fn encode_body_status(status: BodyStatus) -> u8 {
    match status {
        BodyStatus::Ready => 1,
        BodyStatus::Busy => 2,
        BodyStatus::Degraded => 3,
        BodyStatus::Stopped => 4,
    }
}

pub(crate) fn decode_body_status(code: u8) -> Result<BodyStatus, EventFormatError> {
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

pub(crate) fn parse_body_status(bytes: &[u8]) -> Result<BodyStatus, EventFormatError> {
    if bytes.is_empty() {
        return Err(EventFormatError::MalformedRecord(
            "empty body status payload".to_owned(),
        ));
    }
    decode_body_status(bytes[0])
}

pub(crate) fn encode_actor_facts_from_msg(facts: &ActorFacts) -> Vec<u8> {
    encode_actor_facts(&ActorFactsEntry {
        alpha_0: facts.alpha_0,
        beta_0: facts.beta_0,
        teacher_weight: facts.teacher_weight,
        trusted_origin: facts.trusted_origin,
        automated_peer: facts.automated_peer,
    })
}

fn encode_actor_facts(entry: &ActorFactsEntry) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.f64(entry.alpha_0);
    w.f64(entry.beta_0);
    w.f64(entry.teacher_weight);
    w.u8(u8::from(entry.trusted_origin));
    w.u8(u8::from(entry.automated_peer));
    w.finish()
}

pub(crate) fn decode_actor_facts(bytes: &[u8]) -> Result<ActorFactsEntry, EventFormatError> {
    let mut r = BinReader::new(bytes);
    let alpha_0 = r.f64()?;
    let beta_0 = r.f64()?;
    let teacher_weight = r.f64()?;
    let trusted_origin = r.u8()? != 0;
    let automated_peer = if r.remaining() > 0 {
        r.u8()? != 0
    } else {
        false
    };
    Ok(ActorFactsEntry {
        alpha_0,
        beta_0,
        teacher_weight,
        trusted_origin,
        automated_peer,
    })
}

pub(crate) fn encode_identity_payload(signed: &OwnerSigned<OpaquePayload>) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.str(signed.signer.as_str());
    w.u64(signed.signed_at_ms.as_millis());
    w.str(&signed.signature);
    w.bytes(signed.payload.as_bytes());
    w.finish()
}

pub(crate) fn decode_identity_payload(
    bytes: &[u8],
) -> Result<OwnerSigned<OpaquePayload>, EventFormatError> {
    let mut r = BinReader::new(bytes);
    let signer = ActorId::new(r.string()?);
    let signed_at_ms = Time::from_millis(r.u64()?);
    let signature = r.string()?;
    let payload = OpaquePayload::from_bytes(r.bytes()?);
    Ok(OwnerSigned {
        payload,
        signer,
        signed_at_ms,
        signature,
    })
}

fn encode_receipt_outcome(o: ReceiptOutcome) -> u8 {
    match o {
        ReceiptOutcome::Done => 1,
        ReceiptOutcome::Refused => 2,
        ReceiptOutcome::Held => 3,
        ReceiptOutcome::Failed => 4,
        ReceiptOutcome::Unknown => 5,
    }
}

fn decode_receipt_outcome(code: u8) -> Result<ReceiptOutcome, EventFormatError> {
    match code {
        1 => Ok(ReceiptOutcome::Done),
        2 => Ok(ReceiptOutcome::Refused),
        3 => Ok(ReceiptOutcome::Held),
        4 => Ok(ReceiptOutcome::Failed),
        5 => Ok(ReceiptOutcome::Unknown),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid receipt outcome code {other}"
        ))),
    }
}

fn encode_term_reason(r: TerminationReason) -> u8 {
    match r {
        TerminationReason::Normal => 1,
        TerminationReason::CanceledByCore => 2,
        TerminationReason::PreemptedExternal => 3,
        TerminationReason::TimedOut => 4,
    }
}

fn decode_term_reason(code: u8) -> Result<TerminationReason, EventFormatError> {
    match code {
        1 => Ok(TerminationReason::Normal),
        2 => Ok(TerminationReason::CanceledByCore),
        3 => Ok(TerminationReason::PreemptedExternal),
        4 => Ok(TerminationReason::TimedOut),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid termination reason code {other}"
        ))),
    }
}

fn encode_open_waits(w: &mut BinWriter, waits: &BTreeMap<EventId, OpenWait>) {
    w.u32(waits.len() as u32);
    for (&eid, wait) in waits {
        w.u64(eid.as_u64());
        w.u64(wait.target_event_id.as_u64());
        w.str(wait.place.as_str());
        w.str(wait.sender.as_str());
        w.str(wait.medium.as_str());
        encode_audience(w, &wait.audience);
        w.u64(wait.opened_at_ms.as_millis());
        w.u64(wait.due_ms.as_millis());
    }
}

fn decode_open_waits(
    r: &mut BinReader<'_>,
) -> Result<BTreeMap<EventId, OpenWait>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = BTreeMap::new();
    for _ in 0..len {
        let expectation_id = EventId::new(r.u64()?);
        let target_event_id = EventId::new(r.u64()?);
        let place = PlaceId::new(r.string()?);
        let sender = ActorId::new(r.string()?);
        let medium = ChannelId::new(r.string()?);
        let audience = decode_audience(r)?;
        let opened_at_ms = Time::from_millis(r.u64()?);
        let due_ms = Time::from_millis(r.u64()?);
        out.insert(
            expectation_id,
            OpenWait {
                expectation_id,
                target_event_id,
                place,
                sender,
                medium,
                audience,
                opened_at_ms,
                due_ms,
            },
        );
    }
    Ok(out)
}

fn encode_memory_entries(w: &mut BinWriter, entries: &BTreeMap<EventId, MemoryEntry>) {
    w.u32(entries.len() as u32);
    for (&eid, entry) in entries {
        w.u64(eid.as_u64());
        w.u32(entry.source_ids.len() as u32);
        for &sid in &entry.source_ids {
            w.u64(sid.as_u64());
        }
        w.u8(u8::from(entry.is_gist));
        w.u64(entry.timestamp_ms.as_millis());
        w.str(entry.place.as_str());
        w.str(entry.actor.as_str());
        w.str(entry.origin_actor.actor_id().as_str());
        w.u8(entry.basis.code());
        w.u8(encode_taint(entry.taint));
        encode_audience(w, &entry.audience);
        w.u32(entry.attachments.len() as u32);
        for att in &entry.attachments {
            w.str(&att.handle_id);
            w.u8(match att.modality_slot {
                ModalitySlot::Image => 1,
                ModalitySlot::AudioVoice => 2,
                ModalitySlot::Video => 3,
                ModalitySlot::SensorBlob => 4,
            });
            w.u64(att.byte_len);
            w.u64(att.expires_at_ms.as_millis());
            w.str(&att.embed_model_ver);
        }
        encode_activation_trace(w, &entry.activation);
        w.f64(entry.importance.i_reason);
        w.u8(u8::from(entry.importance.linked_to_commitment));
        w.f64(entry.importance.i_surprise);
        encode_tagged_embeddings(w, &entry.embeddings);
        w.u32(entry.concepts.len() as u32);
        for c in &entry.concepts {
            w.str(c);
        }
        w.opt_u64(entry.superseded_by.map(EventId::as_u64));
        w.u8(u8::from(entry.erased));
    }
}

fn decode_memory_entries(
    r: &mut BinReader<'_>,
) -> Result<BTreeMap<EventId, MemoryEntry>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = BTreeMap::new();
    for _ in 0..len {
        let event_id = EventId::new(r.u64()?);
        let src_len = r.u32()? as usize;
        let mut source_ids = Vec::with_capacity(src_len.min(1024));
        for _ in 0..src_len {
            source_ids.push(EventId::new(r.u64()?));
        }
        let is_gist = r.u8()? != 0;
        let timestamp_ms = Time::from_millis(r.u64()?);
        let place = PlaceId::new(r.string()?);
        let actor = ActorId::new(r.string()?);
        let origin_actor = OriginActor::new(ActorId::new(r.string()?));
        let basis_code = r.u8()?;
        let basis = MemoryBasis::from_code(basis_code).ok_or_else(|| {
            EventFormatError::MalformedRecord(format!("invalid memory basis code {basis_code}"))
        })?;
        let taint = decode_taint(r.u8()?)?;
        let audience = decode_audience(r)?;
        let att_len = r.u32()? as usize;
        let mut attachments = Vec::with_capacity(att_len.min(256));
        for _ in 0..att_len {
            let handle_id = r.string()?;
            let modality_slot = match r.u8()? {
                1 => ModalitySlot::Image,
                2 => ModalitySlot::AudioVoice,
                3 => ModalitySlot::Video,
                4 => ModalitySlot::SensorBlob,
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid attachment modality tag {tag}"
                    )));
                }
            };
            let byte_len = r.u64()?;
            let expires_at_ms = Time::from_millis(r.u64()?);
            let embed_model_ver = r.string()?;
            attachments.push(AttachmentHandle {
                handle_id,
                modality_slot,
                byte_len,
                expires_at_ms,
                embed_model_ver,
                filename: None,
            });
        }
        let activation = decode_activation_trace(r)?;
        let i_reason = r.f64()?;
        let linked_to_commitment = r.u8()? != 0;
        let i_surprise = r.f64()?;
        let embeddings = decode_tagged_embeddings(r)?;
        let con_len = r.u32()? as usize;
        let mut concepts = Vec::with_capacity(con_len.min(256));
        for _ in 0..con_len {
            concepts.push(r.string()?);
        }
        let superseded_by = r.opt_u64()?.map(EventId::new);
        let erased = r.u8()? != 0;
        out.insert(
            event_id,
            MemoryEntry {
                event_id,
                source_ids,
                is_gist,
                timestamp_ms,
                place,
                actor,
                origin_actor,
                basis,
                taint,
                audience,
                attachments,
                activation,
                importance: ImportanceInputs {
                    i_reason,
                    linked_to_commitment,
                    i_surprise,
                },
                embeddings,
                concepts,
                superseded_by,
                erased,
            },
        );
    }
    Ok(out)
}

fn encode_declass_token(w: &mut BinWriter, token: &DeclassToken) {
    w.str(&token.token_id);
    w.str(token.issuer.as_str());
    w.u32(token.scope.len() as u32);
    for id in &token.scope {
        w.u64(id.as_u64());
    }
    w.u64(token.expiry.as_millis());
    w.opt_str(token.target_place.as_ref().map(PlaceId::as_str));
    encode_audience(w, &token.target_audience);
    w.str(&token.signature);
}

fn decode_declass_token(r: &mut BinReader<'_>) -> Result<DeclassToken, EventFormatError> {
    let token_id = r.string()?;
    let issuer = ActorId::new(r.string()?);
    let scope_len = r.u32()? as usize;
    let mut scope = Vec::with_capacity(scope_len.min(1024));
    for _ in 0..scope_len {
        scope.push(EventId::new(r.u64()?));
    }
    let expiry = Time::from_millis(r.u64()?);
    let target_place = r.opt_string()?.map(PlaceId::new);
    let target_audience = decode_audience(r)?;
    let signature = r.string()?;
    Ok(DeclassToken {
        token_id,
        issuer,
        scope,
        expiry,
        target_place,
        target_audience,
        signature,
    })
}

pub(super) fn encode_declass_tokens(w: &mut BinWriter, tokens: &[DeclassToken]) {
    w.u32(tokens.len() as u32);
    for token in tokens {
        encode_declass_token(w, token);
    }
}

pub(super) fn decode_declass_tokens(
    r: &mut BinReader<'_>,
) -> Result<Vec<DeclassToken>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = Vec::with_capacity(len.min(1024));
    for _ in 0..len {
        out.push(decode_declass_token(r)?);
    }
    Ok(out)
}

fn encode_logged_declass_tokens(w: &mut BinWriter, tokens: &[OwnerSigned<DeclassToken>]) {
    w.u32(tokens.len() as u32);
    for signed in tokens {
        w.str(signed.signer.as_str());
        w.u64(signed.signed_at_ms.as_millis());
        w.str(&signed.signature);
        encode_declass_token(w, &signed.payload);
    }
}

fn decode_logged_declass_tokens(
    r: &mut BinReader<'_>,
) -> Result<Vec<OwnerSigned<DeclassToken>>, EventFormatError> {
    let len = r.u32()? as usize;
    let mut out = Vec::with_capacity(len.min(1024));
    for _ in 0..len {
        let signer = ActorId::new(r.string()?);
        let signed_at_ms = Time::from_millis(r.u64()?);
        let signature = r.string()?;
        let payload = decode_declass_token(r)?;
        out.push(OwnerSigned {
            payload,
            signer,
            signed_at_ms,
            signature,
        });
    }
    Ok(out)
}
