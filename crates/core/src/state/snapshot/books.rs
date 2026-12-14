//! Context books (`BeliefBook`, `EpisodeBook`, `SkillBook`, `PerceptionLedger`) snapshot codecs.

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    ActionId, ActorId, Audience, CapabilityDescriptor, CapabilityId, CapabilitySchemaHash,
    DomainId, EventId, OpaquePayload, OwnerSigned, PlaceId, TaggedEmbedding, Time, VisibleScope,
};

use crate::beliefs::{BeliefBook, BeliefLogEntry, BeliefRecord, BetaCredence};
use crate::consolidation::{
    EpisodeBook, EpisodeRecord, EpisodeState, FailureEpisodeRecord, LessonEntry, PendingSleepRun,
    ProcedureLifecycleState, SimAttemptOutcome, SimAttemptRecord, SimModelCondition,
    SimProblemEntry, SkillBook, SuccessEpisodeRecord, TrackedProcedure,
};
use crate::context::{
    AutoRecallTriggerState, CapabilityCatalogEntry, IdentityAnchor, PrincipleDescriptor,
    PrincipleSeverity, ProcedureEntry,
};
use crate::event::{
    BinReader, BinWriter, EventFormatError, LogSeq, decode_expect_kind, decode_taint,
    encode_expect_kind, encode_taint,
};
use crate::ledger::{
    ActorCard, CapabilityHealthStats, FalseBeliefFlag, OpenRequestItem, PerceptionLedger,
    SelfCalibrationStats, ToldLedgerItem, WitnessedFactSummary,
};
use crate::recall::MemoryBasis;
use crate::state::{CoreState, WakeSnapshotRecord};

use super::core::{
    decode_audience, decode_capability_descriptors, decode_declass_tokens, decode_tagged_embedding,
    decode_tagged_embeddings, encode_audience, encode_capability_descriptors,
    encode_declass_tokens, encode_tagged_embedding, encode_tagged_embeddings,
};

pub(super) struct ContextAndBooks {
    pub(super) identity_anchor: Option<OwnerSigned<IdentityAnchor>>,
    pub(super) principles: Vec<OwnerSigned<PrincipleDescriptor>>,
    pub(super) capability_catalog: BTreeMap<CapabilityId, CapabilityCatalogEntry>,
    pub(super) procedures: BTreeMap<EventId, ProcedureEntry>,
    pub(super) knowledge_cutoff: Option<String>,
    pub(super) domain_calibration_offsets: BTreeMap<DomainId, f64>,
    pub(super) active_wake_snapshots: BTreeMap<EventId, WakeSnapshotRecord>,
    pub(super) auto_recall_states: BTreeMap<EventId, AutoRecallTriggerState>,
    pub(super) recent_receipt_cues: Vec<String>,
    pub(super) wake_count_since_anchor_check: u64,
    pub(super) anchor_check_pending_post_sleep: bool,
    pub(super) last_sleep_seq: LogSeq,
    pub(super) reliability_alpha: f64,
    pub(super) reliability_beta: f64,
    pub(super) latency_samples_ms: Vec<u64>,
    pub(super) turn_allocated_by_trigger: BTreeMap<EventId, bool>,
    pub(super) calibration_samples: u64,
    pub(super) calibration_brier_sum: f64,
    pub(super) principle_alpha: f64,
    pub(super) principle_beta: f64,
    pub(super) contradiction_flags: u64,
    pub(super) belief_book: BeliefBook,
    pub(super) episode_book: EpisodeBook,
    pub(super) pending_sleep_run: Option<PendingSleepRun>,
    pub(super) last_global_activity_ms: Option<Time>,
    pub(super) skill_book: SkillBook,
    pub(super) ledger: PerceptionLedger,
    pub(super) procedure_links: BTreeMap<ActionId, EventId>,
    pub(super) recalibration_pending: bool,
}

pub(super) fn encode_context_and_books(w: &mut BinWriter, state: &CoreState) {
    encode_context_and_books_for_version(w, state, super::SNAPSHOT_VERSION);
}

pub(super) fn encode_context_and_books_for_version(
    w: &mut BinWriter,
    state: &CoreState,
    version: u16,
) {
    match &state.identity_anchor {
        None => w.u8(0),
        Some(signed) => {
            w.u8(1);
            w.str(signed.signer.as_str());
            w.u64(signed.signed_at_ms.as_millis());
            w.str(&signed.signature);
            w.str(&signed.payload.anchor_id);
            w.bytes(&signed.payload.identity_blob_hash);
            w.bytes(&signed.payload.owner_sig_hash);
            w.bytes(signed.payload.payload.as_bytes());
        }
    }

    w.u32(state.principles.len() as u32);
    for signed in &state.principles {
        w.str(signed.signer.as_str());
        w.u64(signed.signed_at_ms.as_millis());
        w.str(&signed.signature);
        w.str(&signed.payload.id);
        w.u8(match signed.payload.severity {
            PrincipleSeverity::HardLine => 0,
            PrincipleSeverity::StrongNorm => 1,
            PrincipleSeverity::Advisory => 2,
        });
        w.u32(signed.payload.blocked_capabilities.len() as u32);
        for cap in &signed.payload.blocked_capabilities {
            w.str(cap.as_str());
        }
        w.u8(u8::from(signed.payload.forbid_identity_change));
        w.u8(u8::from(signed.payload.forbid_untrusted_taint));
        w.u64(signed.payload.created_seq.as_u64());
        w.bytes(&signed.payload.owner_sig_hash);
    }

    w.u32(state.capability_catalog.len() as u32);
    for (cap_id, entry) in &state.capability_catalog {
        w.str(cap_id.as_str());
        w.u8(u8::from(entry.is_static_core));
        w.u8(u8::from(entry.owner_signed));
        w.u8(u8::from(entry.active));
        encode_audience(w, &entry.audience);
        let single_map: BTreeMap<CapabilityId, CapabilityDescriptor> =
            [(cap_id.clone(), entry.descriptor.clone())]
                .into_iter()
                .collect();
        encode_capability_descriptors(w, &single_map);
        let embs: Vec<TaggedEmbedding> = entry.embedding.iter().cloned().collect();
        encode_tagged_embeddings(w, &embs);
    }

    w.u32(state.procedures.len() as u32);
    for (proc_id, p) in &state.procedures {
        w.u64(proc_id.as_u64());
        w.str(&p.name);
        w.u32(p.steps.len() as u32);
        for s in &p.steps {
            w.str(s);
        }
        w.u32(p.required_cap_ids.len() as u32);
        for cid in &p.required_cap_ids {
            w.str(cid.as_str());
        }
        w.str(p.capability_schema_hash.as_str());
        encode_audience(w, &p.audience);
        w.opt_str(p.domain.as_ref().map(DomainId::as_str));
        w.u8(u8::from(p.active));
        w.u8(u8::from(p.retired));
        w.u8(u8::from(p.owner_signed));
        let embs: Vec<TaggedEmbedding> = p.embedding.iter().cloned().collect();
        encode_tagged_embeddings(w, &embs);
    }

    w.opt_str(state.knowledge_cutoff.as_deref());
    w.u32(state.domain_calibration_offsets.len() as u32);
    for (domain, offset) in &state.domain_calibration_offsets {
        w.str(domain.as_str());
        w.f64(*offset);
    }

    w.u32(state.active_wake_snapshots.len() as u32);
    for (&eid, ws) in &state.active_wake_snapshots {
        w.u64(eid.as_u64());
        w.u32(ws.visible_ids.len() as u32);
        for &vid in &ws.visible_ids {
            w.u64(vid.as_u64());
        }
        encode_audience(w, &ws.visible_scope.audience);
        w.opt_str(ws.visible_scope.target_place.as_ref().map(PlaceId::as_str));
        encode_declass_tokens(w, &ws.visible_scope.declass_tokens);
        w.u32(ws.disclosed_capabilities.len() as u32);
        for cid in &ws.disclosed_capabilities {
            w.str(cid.as_str());
        }
        w.u8(u8::from(ws.turn_allocated));
        w.str(ws.wake_place.as_str());
        w.u8(u8::from(ws.anchor_check_due));
    }

    w.u32(state.auto_recall_states.len() as u32);
    for (ev_id, ar) in &state.auto_recall_states {
        w.u64(ev_id.as_u64());
        w.u8(u8::from(ar.active));
        w.u8(ar.attempt);
        w.u8(ar.max_attempts);
        w.u8(u8::from(ar.coarser_grain_allowed));
        w.opt_str(ar.last_reason.as_deref());
    }

    w.u32(state.recent_receipt_cues.len() as u32);
    for cue in &state.recent_receipt_cues {
        w.str(cue);
    }
    w.u64(state.wake_count_since_anchor_check);
    w.u8(u8::from(state.anchor_check_pending_post_sleep));
    w.u64(state.last_sleep_seq.as_u64());
    w.f64(state.reliability_alpha);
    w.f64(state.reliability_beta);
    w.u32(state.latency_samples_ms.len() as u32);
    for &l in &state.latency_samples_ms {
        w.u64(l);
    }
    w.u32(state.turn_allocated_by_trigger.len() as u32);
    for (&eid, &alloc) in &state.turn_allocated_by_trigger {
        w.u64(eid.as_u64());
        w.u8(u8::from(alloc));
    }
    w.u64(state.calibration_samples);
    w.f64(state.calibration_brier_sum);
    w.f64(state.principle_alpha);
    w.f64(state.principle_beta);
    w.u64(state.contradiction_flags);

    w.opt_u64(state.last_global_activity_ms.map(Time::as_millis));
    encode_belief_book(w, &state.belief_book);
    encode_episode_book(w, &state.episode_book);
    encode_pending_sleep_run(w, state.pending_sleep_run.as_ref());
    w.u8(u8::from(state.recalibration_pending));
    w.u32(state.procedure_links.len() as u32);
    for (aid, &pid) in &state.procedure_links {
        w.str(aid.as_str());
        w.u64(pid.as_u64());
    }
    encode_skill_book_for_version(w, &state.skill_book, version);
    encode_perception_ledger(w, &state.ledger);
}

pub(super) fn decode_context_and_books(
    r: &mut BinReader<'_>,
    version: u16,
) -> Result<ContextAndBooks, EventFormatError> {
    let identity_anchor = match r.u8()? {
        0 => None,
        1 => {
            let signer = ActorId::new(r.string()?);
            let signed_at_ms = Time::from_millis(r.u64()?);
            let signature = r.string()?;
            let anchor_id = r.string()?;
            let identity_blob_hash = decode_fixed_32(r)?;
            let owner_sig_hash = decode_fixed_32(r)?;
            let payload = OpaquePayload::from_bytes(r.bytes()?);
            Some(OwnerSigned {
                payload: IdentityAnchor {
                    anchor_id,
                    identity_blob_hash,
                    owner_sig_hash,
                    payload,
                },
                signer,
                signed_at_ms,
                signature,
            })
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid identity_anchor tag {tag}"
            )));
        }
    };

    let p_len = r.u32()? as usize;
    let mut principles = Vec::with_capacity(p_len.min(256));
    for _ in 0..p_len {
        let signer = ActorId::new(r.string()?);
        let signed_at_ms = Time::from_millis(r.u64()?);
        let signature = r.string()?;
        let id = r.string()?;
        let severity = match r.u8()? {
            0 => PrincipleSeverity::HardLine,
            1 => PrincipleSeverity::StrongNorm,
            2 => PrincipleSeverity::Advisory,
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid principle severity tag {tag}"
                )));
            }
        };
        let bc_len = r.u32()? as usize;
        let mut blocked_capabilities = Vec::with_capacity(bc_len.min(256));
        for _ in 0..bc_len {
            blocked_capabilities.push(CapabilityId::new(r.string()?));
        }
        let forbid_identity_change = r.u8()? != 0;
        let forbid_untrusted_taint = r.u8()? != 0;
        let created_seq = LogSeq::new(r.u64()?);
        let owner_sig_hash = decode_fixed_32(r)?;
        principles.push(OwnerSigned {
            payload: PrincipleDescriptor {
                id,
                severity,
                blocked_capabilities,
                forbid_identity_change,
                forbid_untrusted_taint,
                created_seq,
                owner_sig_hash,
            },
            signer,
            signed_at_ms,
            signature,
        });
    }

    let cc_len = r.u32()? as usize;
    let mut capability_catalog = BTreeMap::new();
    for _ in 0..cc_len {
        let cap_id = CapabilityId::new(r.string()?);
        let is_static_core = r.u8()? != 0;
        let owner_signed = r.u8()? != 0;
        let active = r.u8()? != 0;
        let audience = decode_audience(r)?;
        let mut single = decode_capability_descriptors(r)?;
        let descriptor = single.remove(&cap_id).ok_or_else(|| {
            EventFormatError::MalformedRecord("missing catalog capability descriptor".to_owned())
        })?;
        let embedding = decode_tagged_embeddings(r)?.into_iter().next();
        capability_catalog.insert(
            cap_id,
            CapabilityCatalogEntry {
                descriptor,
                is_static_core,
                owner_signed,
                active,
                audience,
                embedding,
            },
        );
    }

    let pr_len = r.u32()? as usize;
    let mut procedures = BTreeMap::new();
    for _ in 0..pr_len {
        let procedure_id = EventId::new(r.u64()?);
        let name = r.string()?;
        let st_len = r.u32()? as usize;
        let mut steps = Vec::with_capacity(st_len.min(128));
        for _ in 0..st_len {
            steps.push(r.string()?);
        }
        let rc_len = r.u32()? as usize;
        let mut required_cap_ids = Vec::with_capacity(rc_len.min(128));
        for _ in 0..rc_len {
            required_cap_ids.push(CapabilityId::new(r.string()?));
        }
        let capability_schema_hash = CapabilitySchemaHash::new(r.string()?);
        let audience = decode_audience(r)?;
        let domain = r.opt_string()?.map(DomainId::new);
        let active = r.u8()? != 0;
        let retired = r.u8()? != 0;
        let owner_signed = r.u8()? != 0;
        let embedding = decode_tagged_embeddings(r)?.into_iter().next();
        procedures.insert(
            procedure_id,
            ProcedureEntry {
                procedure_id,
                name,
                steps,
                required_cap_ids,
                capability_schema_hash,
                audience,
                domain,
                active,
                retired,
                owner_signed,
                embedding,
            },
        );
    }

    let knowledge_cutoff = r.opt_string()?;
    let dco_len = r.u32()? as usize;
    let mut domain_calibration_offsets = BTreeMap::new();
    for _ in 0..dco_len {
        domain_calibration_offsets.insert(DomainId::new(r.string()?), r.f64()?);
    }

    let aws_len = r.u32()? as usize;
    let mut active_wake_snapshots = BTreeMap::new();
    for _ in 0..aws_len {
        let eid = EventId::new(r.u64()?);
        let v_len = r.u32()? as usize;
        let mut visible_ids = BTreeSet::new();
        for _ in 0..v_len {
            visible_ids.insert(EventId::new(r.u64()?));
        }
        let audience = decode_audience(r)?;
        let target_place = r.opt_string()?.map(PlaceId::new);
        let declass_tokens = decode_declass_tokens(r)?;
        let dc_len = r.u32()? as usize;
        let mut disclosed_capabilities = BTreeSet::new();
        for _ in 0..dc_len {
            disclosed_capabilities.insert(CapabilityId::new(r.string()?));
        }
        let turn_allocated = r.u8()? != 0;
        let wake_place = PlaceId::new(r.string()?);
        let anchor_check_due = r.u8()? != 0;
        let mut visible_scope = VisibleScope::new(audience, target_place);
        visible_scope.declass_tokens = declass_tokens;
        active_wake_snapshots.insert(
            eid,
            WakeSnapshotRecord {
                visible_ids,
                visible_scope,
                disclosed_capabilities,
                turn_allocated,
                wake_place,
                anchor_check_due,
            },
        );
    }

    let ar_len = r.u32()? as usize;
    let mut auto_recall_states = BTreeMap::new();
    for _ in 0..ar_len {
        let ev_id = EventId::new(r.u64()?);
        let active = r.u8()? != 0;
        let attempt = r.u8()?;
        let max_attempts = r.u8()?;
        let coarser_grain_allowed = r.u8()? != 0;
        let last_reason = r.opt_string()?;
        auto_recall_states.insert(
            ev_id,
            AutoRecallTriggerState {
                active,
                attempt,
                max_attempts,
                coarser_grain_allowed,
                last_reason,
            },
        );
    }

    let rrc_len = r.u32()? as usize;
    let mut recent_receipt_cues = Vec::with_capacity(rrc_len.min(64));
    for _ in 0..rrc_len {
        recent_receipt_cues.push(r.string()?);
    }
    let wake_count_since_anchor_check = r.u64()?;
    let anchor_check_pending_post_sleep = r.u8()? != 0;
    let last_sleep_seq = LogSeq::new(r.u64()?);
    let reliability_alpha = r.f64()?;
    let reliability_beta = r.f64()?;
    let ls_len = r.u32()? as usize;
    let mut latency_samples_ms = Vec::with_capacity(ls_len.min(128));
    for _ in 0..ls_len {
        latency_samples_ms.push(r.u64()?);
    }
    let ta_len = r.u32()? as usize;
    let mut turn_allocated_by_trigger = BTreeMap::new();
    for _ in 0..ta_len {
        let eid = EventId::new(r.u64()?);
        let alloc = r.u8()? != 0;
        turn_allocated_by_trigger.insert(eid, alloc);
    }
    let calibration_samples = r.u64()?;
    let calibration_brier_sum = r.f64()?;
    let principle_alpha = r.f64()?;
    let principle_beta = r.f64()?;
    let contradiction_flags = r.u64()?;

    let last_global_activity_ms = r.opt_u64()?.map(Time::from_millis);
    let belief_book = decode_belief_book(r)?;
    let episode_book = decode_episode_book(r)?;
    let pending_sleep_run = decode_pending_sleep_run(r)?;
    let recalibration_pending = r.u8()? != 0;
    let pl_len = r.u32()? as usize;
    let mut procedure_links = BTreeMap::new();
    for _ in 0..pl_len {
        procedure_links.insert(ActionId::new(r.string()?), EventId::new(r.u64()?));
    }
    let skill_book = decode_skill_book(r, version)?;
    let ledger = decode_perception_ledger(r)?;

    Ok(ContextAndBooks {
        identity_anchor,
        principles,
        capability_catalog,
        procedures,
        knowledge_cutoff,
        domain_calibration_offsets,
        active_wake_snapshots,
        auto_recall_states,
        recent_receipt_cues,
        wake_count_since_anchor_check,
        anchor_check_pending_post_sleep,
        last_sleep_seq,
        reliability_alpha,
        reliability_beta,
        latency_samples_ms,
        turn_allocated_by_trigger,
        calibration_samples,
        calibration_brier_sum,
        principle_alpha,
        principle_beta,
        contradiction_flags,
        belief_book,
        episode_book,
        pending_sleep_run,
        last_global_activity_ms,
        skill_book,
        ledger,
        procedure_links,
        recalibration_pending,
    })
}

fn encode_beta_credence(w: &mut BinWriter, c: &BetaCredence) {
    w.f64(c.alpha);
    w.f64(c.beta);
    w.f64(c.alpha_0);
    w.f64(c.beta_0);
    w.u64(c.last_updated_ms.as_millis());
}

fn decode_beta_credence(r: &mut BinReader<'_>) -> Result<BetaCredence, EventFormatError> {
    Ok(BetaCredence {
        alpha: r.f64()?,
        beta: r.f64()?,
        alpha_0: r.f64()?,
        beta_0: r.f64()?,
        last_updated_ms: Time::from_millis(r.u64()?),
    })
}

fn encode_belief_book(w: &mut BinWriter, book: &BeliefBook) {
    w.u32(book.actor_priors.len() as u32);
    for (actor, &(a0, b0)) in &book.actor_priors {
        w.str(actor.as_str());
        w.f64(a0);
        w.f64(b0);
    }
    w.u32(book.beliefs.len() as u32);
    for (&bid, b) in &book.beliefs {
        w.u64(bid.as_u64());
        w.str(&b.claim_key);
        w.u8(b.requested_basis.code());
        w.u8(b.basis.code());
        w.u8(u8::from(b.basis_downgraded));
        w.opt_str(b.source_actor.as_ref().map(ActorId::as_str));
        w.u32(b.corroborating_actors.len() as u32);
        for ca in &b.corroborating_actors {
            w.str(ca.as_str());
        }
        w.u8(encode_taint(b.taint));
        w.str(b.domain.as_str());
        encode_audience(w, &b.audience);
        w.u32(b.source_event_ids.len() as u32);
        for &sid in &b.source_event_ids {
            w.u64(sid.as_u64());
        }
        w.u64(b.valid_from_ms.as_millis());
        w.opt_u64(b.valid_to_ms.map(Time::as_millis));
        w.opt_u64(b.replaced_by.map(EventId::as_u64));
        match &b.credence {
            Some(c) => {
                w.u8(1);
                encode_beta_credence(w, c);
            }
            None => w.u8(0),
        }
        w.u8(u8::from(b.is_mind_inference));
        w.u8(u8::from(b.erased));
    }
    w.u32(book.active_claims.len() as u32);
    for (k, &eid) in &book.active_claims {
        w.str(k);
        w.u64(eid.as_u64());
    }
    w.u32(book.source_reliability.len() as u32);
    for ((actor, dom), c) in &book.source_reliability {
        w.str(actor.as_str());
        w.str(dom.as_str());
        encode_beta_credence(w, c);
    }
    w.u32(book.item_credences.len() as u32);
    for (&eid, c) in &book.item_credences {
        w.u64(eid.as_u64());
        encode_beta_credence(w, c);
    }
    w.u32(book.conventions.len() as u32);
    for ((pl, pat), c) in &book.conventions {
        w.str(pl.as_str());
        w.str(pat);
        encode_beta_credence(w, c);
    }
    w.u32(book.log_entries.len() as u32);
    for le in &book.log_entries {
        match le {
            BeliefLogEntry::BeliefRecorded {
                event_id,
                timestamp_ms,
                seq,
                claim_key,
                requested_basis,
                basis,
                basis_downgraded,
                source_actor,
                domain,
                audience,
                source_event_ids,
                taint,
                valid_from_ms,
                valid_to_ms,
                replaced_by,
                alpha_0,
                beta_0,
                is_mind_inference,
            } => {
                w.u8(1);
                w.u64(event_id.as_u64());
                w.u64(timestamp_ms.as_millis());
                w.u64(seq.as_u64());
                w.str(claim_key);
                w.u8(requested_basis.code());
                w.u8(basis.code());
                w.u8(u8::from(*basis_downgraded));
                w.opt_str(source_actor.as_ref().map(ActorId::as_str));
                w.str(domain.as_str());
                encode_audience(w, audience);
                w.u32(source_event_ids.len() as u32);
                for &sid in source_event_ids {
                    w.u64(sid.as_u64());
                }
                w.u8(encode_taint(*taint));
                w.u64(valid_from_ms.as_millis());
                w.opt_u64(valid_to_ms.map(Time::as_millis));
                w.opt_u64(replaced_by.map(EventId::as_u64));
                w.f64(*alpha_0);
                w.f64(*beta_0);
                w.u8(u8::from(*is_mind_inference));
            }
            BeliefLogEntry::EvidenceApplied {
                event_id,
                timestamp_ms,
                seq,
                target_id,
                source_actor,
                domain,
                positive,
                negative,
                is_convention,
                place,
                pattern_id,
            } => {
                w.u8(2);
                w.u64(event_id.as_u64());
                w.u64(timestamp_ms.as_millis());
                w.u64(seq.as_u64());
                w.u64(target_id.as_u64());
                w.opt_str(source_actor.as_ref().map(ActorId::as_str));
                w.str(domain.as_str());
                w.f64(*positive);
                w.f64(*negative);
                w.u8(u8::from(*is_convention));
                w.opt_str(place.as_ref().map(PlaceId::as_str));
                w.opt_str(pattern_id.as_deref());
            }
        }
    }
}

fn decode_belief_book(r: &mut BinReader<'_>) -> Result<BeliefBook, EventFormatError> {
    let mut book = BeliefBook::new();
    let ap_len = r.u32()? as usize;
    for _ in 0..ap_len {
        book.actor_priors
            .insert(ActorId::new(r.string()?), (r.f64()?, r.f64()?));
    }
    let bl_len = r.u32()? as usize;
    for _ in 0..bl_len {
        let id = EventId::new(r.u64()?);
        let claim_key = r.string()?;
        let requested_basis = MemoryBasis::from_code(r.u8()?).ok_or_else(|| {
            EventFormatError::MalformedRecord("invalid requested_basis".to_owned())
        })?;
        let basis = MemoryBasis::from_code(r.u8()?)
            .ok_or_else(|| EventFormatError::MalformedRecord("invalid basis".to_owned()))?;
        let basis_downgraded = r.u8()? != 0;
        let source_actor = r.opt_string()?.map(ActorId::new);
        let ca_len = r.u32()? as usize;
        let mut corroborating_actors = BTreeSet::new();
        for _ in 0..ca_len {
            corroborating_actors.insert(ActorId::new(r.string()?));
        }
        let taint = decode_taint(r.u8()?)?;
        let domain = DomainId::new(r.string()?);
        let audience = decode_audience(r)?;
        let se_len = r.u32()? as usize;
        let mut source_event_ids = Vec::with_capacity(se_len.min(512));
        for _ in 0..se_len {
            source_event_ids.push(EventId::new(r.u64()?));
        }
        let valid_from_ms = Time::from_millis(r.u64()?);
        let valid_to_ms = r.opt_u64()?.map(Time::from_millis);
        let replaced_by = r.opt_u64()?.map(EventId::new);
        let credence = match r.u8()? {
            0 => None,
            1 => Some(decode_beta_credence(r)?),
            t => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid credence tag {t}"
                )));
            }
        };
        let is_mind_inference = r.u8()? != 0;
        let erased = r.u8()? != 0;
        book.beliefs.insert(
            id,
            BeliefRecord {
                belief_id: id,
                claim_key,
                requested_basis,
                basis,
                basis_downgraded,
                source_actor,
                corroborating_actors,
                taint,
                domain,
                audience,
                source_event_ids,
                valid_from_ms,
                valid_to_ms,
                replaced_by,
                credence,
                is_mind_inference,
                erased,
            },
        );
    }
    let ac_len = r.u32()? as usize;
    for _ in 0..ac_len {
        book.active_claims
            .insert(r.string()?, EventId::new(r.u64()?));
    }
    let sr_len = r.u32()? as usize;
    for _ in 0..sr_len {
        book.source_reliability.insert(
            (ActorId::new(r.string()?), DomainId::new(r.string()?)),
            decode_beta_credence(r)?,
        );
    }
    let ic_len = r.u32()? as usize;
    for _ in 0..ic_len {
        book.item_credences
            .insert(EventId::new(r.u64()?), decode_beta_credence(r)?);
    }
    let conv_len = r.u32()? as usize;
    for _ in 0..conv_len {
        book.conventions.insert(
            (PlaceId::new(r.string()?), r.string()?),
            decode_beta_credence(r)?,
        );
    }
    let le_len = r.u32()? as usize;
    for _ in 0..le_len {
        match r.u8()? {
            1 => {
                let event_id = EventId::new(r.u64()?);
                let timestamp_ms = Time::from_millis(r.u64()?);
                let seq = LogSeq::new(r.u64()?);
                let claim_key = r.string()?;
                let requested_basis = MemoryBasis::from_code(r.u8()?).ok_or_else(|| {
                    EventFormatError::MalformedRecord("invalid requested_basis".to_owned())
                })?;
                let basis = MemoryBasis::from_code(r.u8()?)
                    .ok_or_else(|| EventFormatError::MalformedRecord("invalid basis".to_owned()))?;
                let basis_downgraded = r.u8()? != 0;
                let source_actor = r.opt_string()?.map(ActorId::new);
                let domain = DomainId::new(r.string()?);
                let audience = decode_audience(r)?;
                let se_len = r.u32()? as usize;
                let mut source_event_ids = Vec::with_capacity(se_len.min(512));
                for _ in 0..se_len {
                    source_event_ids.push(EventId::new(r.u64()?));
                }
                let taint = decode_taint(r.u8()?)?;
                let valid_from_ms = Time::from_millis(r.u64()?);
                let valid_to_ms = r.opt_u64()?.map(Time::from_millis);
                let replaced_by = r.opt_u64()?.map(EventId::new);
                let alpha_0 = r.f64()?;
                let beta_0 = r.f64()?;
                let is_mind_inference = r.u8()? != 0;
                book.log_entries.push(BeliefLogEntry::BeliefRecorded {
                    event_id,
                    timestamp_ms,
                    seq,
                    claim_key,
                    requested_basis,
                    basis,
                    basis_downgraded,
                    source_actor,
                    domain,
                    audience,
                    source_event_ids,
                    taint,
                    valid_from_ms,
                    valid_to_ms,
                    replaced_by,
                    alpha_0,
                    beta_0,
                    is_mind_inference,
                });
            }
            2 => {
                let event_id = EventId::new(r.u64()?);
                let timestamp_ms = Time::from_millis(r.u64()?);
                let seq = LogSeq::new(r.u64()?);
                let target_id = EventId::new(r.u64()?);
                let source_actor = r.opt_string()?.map(ActorId::new);
                let domain = DomainId::new(r.string()?);
                let positive = r.f64()?;
                let negative = r.f64()?;
                let is_convention = r.u8()? != 0;
                let place = r.opt_string()?.map(PlaceId::new);
                let pattern_id = r.opt_string()?;
                book.log_entries.push(BeliefLogEntry::EvidenceApplied {
                    event_id,
                    timestamp_ms,
                    seq,
                    target_id,
                    source_actor,
                    domain,
                    positive,
                    negative,
                    is_convention,
                    place,
                    pattern_id,
                });
            }
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid belief log entry tag {tag}"
                )));
            }
        }
    }
    Ok(book)
}

fn encode_episode_book(w: &mut BinWriter, book: &EpisodeBook) {
    w.u32(book.episodes.len() as u32);
    for (&ep_id, ep) in &book.episodes {
        w.u64(ep_id.as_u64());
        w.str(ep.place.as_str());
        w.str(ep.state.as_str());
        w.u32(ep.event_ids.len() as u32);
        for &eid in &ep.event_ids {
            w.u64(eid.as_u64());
        }
        w.u32(ep.participants.len() as u32);
        for p in &ep.participants {
            w.str(p.as_str());
        }
        w.u64(ep.start_ms.as_millis());
        w.u64(ep.end_ms.as_millis());
        let cents: Vec<TaggedEmbedding> = ep.centroid.iter().cloned().collect();
        encode_tagged_embeddings(w, &cents);
        w.u64(ep.vector_count as u64);
        w.u8(encode_taint(ep.taint));
        w.opt_u64(ep.gist_id.map(EventId::as_u64));
        w.u8(u8::from(ep.dirty));
        w.u8(u8::from(ep.consolidated));
    }
    w.u32(book.active_by_place.len() as u32);
    for (pl, &eid) in &book.active_by_place {
        w.str(pl.as_str());
        w.u64(eid.as_u64());
    }
    w.u32(book.unconsolidated_events.len() as u32);
    for &eid in &book.unconsolidated_events {
        w.u64(eid.as_u64());
    }
    w.u32(book.consolidated_events.len() as u32);
    for &eid in &book.consolidated_events {
        w.u64(eid.as_u64());
    }
}

fn decode_episode_book(r: &mut BinReader<'_>) -> Result<EpisodeBook, EventFormatError> {
    let mut book = EpisodeBook::new();
    let ep_len = r.u32()? as usize;
    for _ in 0..ep_len {
        let episode_id = EventId::new(r.u64()?);
        let place = PlaceId::new(r.string()?);
        let state = EpisodeState::parse(&r.string()?)
            .ok_or_else(|| EventFormatError::MalformedRecord("invalid episode state".to_owned()))?;
        let ev_len = r.u32()? as usize;
        let mut event_ids = Vec::with_capacity(ev_len.min(4096));
        for _ in 0..ev_len {
            event_ids.push(EventId::new(r.u64()?));
        }
        let pa_len = r.u32()? as usize;
        let mut participants = BTreeSet::new();
        for _ in 0..pa_len {
            participants.insert(ActorId::new(r.string()?));
        }
        let start_ms = Time::from_millis(r.u64()?);
        let end_ms = Time::from_millis(r.u64()?);
        let centroid = decode_tagged_embeddings(r)?.into_iter().next();
        let vector_count = r.u64()? as usize;
        let taint = decode_taint(r.u8()?)?;
        let gist_id = r.opt_u64()?.map(EventId::new);
        let dirty = r.u8()? != 0;
        let consolidated = r.u8()? != 0;
        book.episodes.insert(
            episode_id,
            EpisodeRecord {
                episode_id,
                place,
                state,
                event_ids,
                participants,
                start_ms,
                end_ms,
                centroid,
                vector_count,
                taint,
                gist_id,
                dirty,
                consolidated,
            },
        );
    }
    let abp_len = r.u32()? as usize;
    for _ in 0..abp_len {
        book.active_by_place
            .insert(PlaceId::new(r.string()?), EventId::new(r.u64()?));
    }
    let ue_len = r.u32()? as usize;
    for _ in 0..ue_len {
        book.unconsolidated_events.insert(EventId::new(r.u64()?));
    }
    let ce_len = r.u32()? as usize;
    for _ in 0..ce_len {
        book.consolidated_events.insert(EventId::new(r.u64()?));
    }
    Ok(book)
}

fn encode_pending_sleep_run(w: &mut BinWriter, run: Option<&PendingSleepRun>) {
    match run {
        None => w.u8(0),
        Some(run) => {
            w.u8(1);
            w.u64(run.run_id.as_u64());
            w.u64(run.snapshot_ms.as_millis());
            w.u64(run.snapshot_seq.as_u64());
            w.u32(run.covered_event_ids.len() as u32);
            for &id in &run.covered_event_ids {
                w.u64(id.as_u64());
            }
            w.u32(run.pending_episode_ids.len() as u32);
            for &id in &run.pending_episode_ids {
                w.u64(id.as_u64());
            }
            w.u32(run.completed_episode_ids.len() as u32);
            for &id in &run.completed_episode_ids {
                w.u64(id.as_u64());
            }
            w.u32(run.produced_gist_ids.len() as u32);
            for &id in &run.produced_gist_ids {
                w.u64(id.as_u64());
            }
            w.u32(run.episode_taints.len() as u32);
            for (&id, &t) in &run.episode_taints {
                w.u64(id.as_u64());
                w.u8(encode_taint(t));
            }
            w.u64(run.tokens_used);
        }
    }
}

fn decode_pending_sleep_run(
    r: &mut BinReader<'_>,
) -> Result<Option<PendingSleepRun>, EventFormatError> {
    match r.u8()? {
        0 => Ok(None),
        1 => {
            let run_id = EventId::new(r.u64()?);
            let snapshot_ms = Time::from_millis(r.u64()?);
            let snapshot_seq = LogSeq::new(r.u64()?);
            let mut covered_event_ids = Vec::new();
            for _ in 0..(r.u32()? as usize) {
                covered_event_ids.push(EventId::new(r.u64()?));
            }
            let mut pending_episode_ids = Vec::new();
            for _ in 0..(r.u32()? as usize) {
                pending_episode_ids.push(EventId::new(r.u64()?));
            }
            let mut completed_episode_ids = Vec::new();
            for _ in 0..(r.u32()? as usize) {
                completed_episode_ids.push(EventId::new(r.u64()?));
            }
            let mut produced_gist_ids = Vec::new();
            for _ in 0..(r.u32()? as usize) {
                produced_gist_ids.push(EventId::new(r.u64()?));
            }
            let mut episode_taints = BTreeMap::new();
            for _ in 0..(r.u32()? as usize) {
                episode_taints.insert(EventId::new(r.u64()?), decode_taint(r.u8()?)?);
            }
            let tokens_used = r.u64()?;
            Ok(Some(PendingSleepRun {
                run_id,
                snapshot_ms,
                snapshot_seq,
                covered_event_ids,
                pending_episode_ids,
                completed_episode_ids,
                produced_gist_ids,
                episode_taints,
                tokens_used,
            }))
        }
        tag => Err(EventFormatError::MalformedRecord(format!(
            "invalid pending_sleep_run tag {tag}"
        ))),
    }
}

fn encode_skill_book_for_version(w: &mut BinWriter, book: &SkillBook, version: u16) {
    w.u64(book.next_synthetic_id);
    w.u32(book.failure_episodes.len() as u32);
    for f in &book.failure_episodes {
        w.u64(f.episode_id.as_u64());
        w.str(&f.signature_key);
        w.opt_str(f.domain.as_ref().map(DomainId::as_str));
        w.opt_str(f.capability_id.as_ref().map(CapabilityId::as_str));
        w.str(f.place.as_str());
        w.u32(f.actors.len() as u32);
        for a in &f.actors {
            w.str(a.as_str());
        }
        w.u8(encode_taint(f.taint));
        w.u64(f.timestamp_ms.as_millis());
    }
    w.u32(book.success_episodes.len() as u32);
    for s in &book.success_episodes {
        w.u64(s.episode_id.as_u64());
        w.str(&s.signature_key);
        w.opt_str(s.domain.as_ref().map(DomainId::as_str));
        w.opt_str(s.capability_id.as_ref().map(CapabilityId::as_str));
        w.str(s.place.as_str());
        w.u32(s.actors.len() as u32);
        for a in &s.actors {
            w.str(a.as_str());
        }
        w.u8(encode_taint(s.taint));
        w.u64(s.timestamp_ms.as_millis());
    }
    w.u32(book.lessons.len() as u32);
    for (&lid, l) in &book.lessons {
        w.u64(lid.as_u64());
        w.str(&l.pattern);
        w.str(&l.failure_signature);
        w.opt_str(l.domain.as_ref().map(DomainId::as_str));
        w.u32(l.failure_ids.len() as u32);
        for fid in &l.failure_ids {
            w.u64(fid.as_u64());
        }
        w.u32(l.contrastive_success_ids.len() as u32);
        for cid in &l.contrastive_success_ids {
            w.u64(cid.as_u64());
        }
        w.u32(l.actors.len() as u32);
        for a in &l.actors {
            w.str(a.as_str());
        }
        w.f64(l.credence.alpha);
        w.f64(l.credence.beta);
        w.u64(l.credence.last_updated_ms.as_millis());
        w.u8(encode_taint(l.taint));
        w.u64(l.created_at_ms.as_millis());
        w.u64(l.updated_at_ms.as_millis());
        w.u8(u8::from(l.active));
        encode_audience(w, &l.audience);
    }
    w.u32(book.procedures.len() as u32);
    for (&pid, p) in &book.procedures {
        w.u64(pid.as_u64());
        w.str(&p.name);
        w.u32(p.steps.len() as u32);
        for st in &p.steps {
            w.str(st);
        }
        w.u32(p.required_cap_ids.len() as u32);
        for c in &p.required_cap_ids {
            w.str(c.as_str());
        }
        w.str(p.capability_schema_hash.as_str());
        w.opt_str(p.domain.as_ref().map(DomainId::as_str));
        w.u32(p.places.len() as u32);
        for pl in &p.places {
            w.str(pl.as_str());
        }
        w.u32(p.actors.len() as u32);
        for a in &p.actors {
            w.str(a.as_str());
        }
        encode_audience(w, &p.audience);
        w.u8(u8::from(p.owner_signed));
        match &p.embedding {
            Some(emb) => {
                w.u8(1);
                encode_tagged_embedding(w, emb);
            }
            None => w.u8(0),
        }
        w.opt_u64(p.source_goal_id.map(EventId::as_u64));
        w.u32(p.source_event_ids.len() as u32);
        for sid in &p.source_event_ids {
            w.u64(sid.as_u64());
        }
        w.u8(encode_taint(p.taint));
        w.u8(p.state.code());
        w.opt_str(p.retired_reason.as_deref());
        w.opt_u64(p.retired_at_ms.map(Time::as_millis));
        w.u64(p.created_at_ms.as_millis());
        w.u64(p.updated_at_ms.as_millis());
        w.f64(p.alpha);
        w.f64(p.beta);
        w.u64(p.trial_count);
        w.u64(p.success_count);
        match p.cusum_baseline_p0 {
            Some(b) => {
                w.u8(1);
                w.f64(b);
            }
            None => w.u8(0),
        }
        w.f64(p.cusum_stat);
        w.u32(p.warn_count);
    }
    if version >= 17 {
        w.u32(book.sim_problems.len() as u32);
        for (&pid, sp) in &book.sim_problems {
            w.u64(pid.as_u64());
            w.str(&sp.root_cause);
            w.opt_str(sp.domain.as_ref().map(DomainId::as_str));
            w.opt_str(sp.capability_id.as_ref().map(CapabilityId::as_str));
            encode_audience(w, &sp.audience);
            w.u8(encode_taint(sp.taint));
            w.u64(sp.opened_at_ms.as_millis());
            w.u64(sp.updated_at_ms.as_millis());
            match &sp.embedding {
                Some(emb) => {
                    w.u8(1);
                    encode_tagged_embedding(w, emb);
                }
                None => w.u8(0),
            }
            w.u32(sp.attempts.len() as u32);
            for att in &sp.attempts {
                w.u64(att.attempt_id);
                w.str(&att.what);
                w.opt_str(att.predicted.as_deref());
                w.u8(att.outcome.code());
                w.u8(u8::from(att.accepted));
                match &att.model_condition {
                    SimModelCondition::Universal => w.u8(0),
                    SimModelCondition::ModelSpecific(model) => {
                        w.u8(1);
                        w.str(model);
                    }
                }
                w.u8(encode_taint(att.taint));
                w.opt_u64(att.source_event_id.map(EventId::as_u64));
                w.u64(att.timestamp_ms.as_millis());
            }
        }
    }
}

fn decode_skill_book(r: &mut BinReader<'_>, version: u16) -> Result<SkillBook, EventFormatError> {
    let mut book = SkillBook::new();
    book.next_synthetic_id = r.u64()?;
    let fe_len = r.u32()? as usize;
    for _ in 0..fe_len {
        let episode_id = EventId::new(r.u64()?);
        let signature_key = r.string()?;
        let domain = r.opt_string()?.map(DomainId::new);
        let capability_id = r.opt_string()?.map(CapabilityId::new);
        let place = PlaceId::new(r.string()?);
        let mut actors = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            actors.push(ActorId::new(r.string()?));
        }
        let taint = decode_taint(r.u8()?)?;
        let timestamp_ms = Time::from_millis(r.u64()?);
        book.failure_episodes.push(FailureEpisodeRecord {
            episode_id,
            signature_key,
            domain,
            capability_id,
            place,
            actors,
            taint,
            timestamp_ms,
        });
    }
    let se_len = r.u32()? as usize;
    for _ in 0..se_len {
        let episode_id = EventId::new(r.u64()?);
        let signature_key = r.string()?;
        let domain = r.opt_string()?.map(DomainId::new);
        let capability_id = r.opt_string()?.map(CapabilityId::new);
        let place = PlaceId::new(r.string()?);
        let mut actors = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            actors.push(ActorId::new(r.string()?));
        }
        let taint = decode_taint(r.u8()?)?;
        let timestamp_ms = Time::from_millis(r.u64()?);
        book.success_episodes.push(SuccessEpisodeRecord {
            episode_id,
            signature_key,
            domain,
            capability_id,
            place,
            actors,
            taint,
            timestamp_ms,
        });
    }
    let l_len = r.u32()? as usize;
    for _ in 0..l_len {
        let lesson_id = EventId::new(r.u64()?);
        let pattern = r.string()?;
        let failure_signature = r.string()?;
        let domain = r.opt_string()?.map(DomainId::new);
        let mut failure_ids = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            failure_ids.push(EventId::new(r.u64()?));
        }
        let mut contrastive_success_ids = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            contrastive_success_ids.push(EventId::new(r.u64()?));
        }
        let mut actors = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            actors.push(ActorId::new(r.string()?));
        }
        let alpha = r.f64()?;
        let beta = r.f64()?;
        let last_updated_ms = Time::from_millis(r.u64()?);
        let taint = decode_taint(r.u8()?)?;
        let created_at_ms = Time::from_millis(r.u64()?);
        let updated_at_ms = Time::from_millis(r.u64()?);
        let active = r.u8()? != 0;
        let audience = if version >= 11 {
            decode_audience(r)?
        } else {
            Audience::default()
        };
        book.lessons.insert(
            lesson_id,
            LessonEntry {
                lesson_id,
                pattern,
                failure_signature,
                domain,
                failure_ids,
                contrastive_success_ids,
                actors,
                audience,
                credence: BetaCredence {
                    alpha,
                    beta,
                    alpha_0: 1.0,
                    beta_0: 1.0,
                    last_updated_ms,
                },
                taint,
                created_at_ms,
                updated_at_ms,
                active,
            },
        );
    }
    let p_len = r.u32()? as usize;
    for _ in 0..p_len {
        let procedure_id = EventId::new(r.u64()?);
        let name = r.string()?;
        let mut steps = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            steps.push(r.string()?);
        }
        let mut required_cap_ids = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            required_cap_ids.push(CapabilityId::new(r.string()?));
        }
        let capability_schema_hash = CapabilitySchemaHash::new(r.string()?);
        let domain = r.opt_string()?.map(DomainId::new);
        let mut places = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            places.push(PlaceId::new(r.string()?));
        }
        let mut actors = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            actors.push(ActorId::new(r.string()?));
        }
        let audience = decode_audience(r)?;
        let owner_signed = r.u8()? != 0;
        let embedding = match r.u8()? {
            0 => None,
            1 => Some(decode_tagged_embedding(r)?),
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid proc emb tag {tag}"
                )));
            }
        };
        let source_goal_id = r.opt_u64()?.map(EventId::new);
        let mut source_event_ids = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            source_event_ids.push(EventId::new(r.u64()?));
        }
        let taint = decode_taint(r.u8()?)?;
        let state = ProcedureLifecycleState::from_code(r.u8()?)
            .ok_or_else(|| EventFormatError::MalformedRecord("invalid proc state".to_owned()))?;
        let retired_reason = r.opt_string()?;
        let retired_at_ms = r.opt_u64()?.map(Time::from_millis);
        let created_at_ms = Time::from_millis(r.u64()?);
        let updated_at_ms = Time::from_millis(r.u64()?);
        let alpha = r.f64()?;
        let beta = r.f64()?;
        let trial_count = r.u64()?;
        let success_count = r.u64()?;
        let cusum_baseline_p0 = match r.u8()? {
            0 => None,
            1 => Some(r.f64()?),
            tag => {
                return Err(EventFormatError::MalformedRecord(format!(
                    "invalid cusum tag {tag}"
                )));
            }
        };
        let cusum_stat = r.f64()?;
        let warn_count = r.u32()?;
        book.procedures.insert(
            procedure_id,
            TrackedProcedure {
                procedure_id,
                name,
                steps,
                required_cap_ids,
                capability_schema_hash,
                domain,
                places,
                actors,
                audience,
                owner_signed,
                embedding,
                source_goal_id,
                source_event_ids,
                taint,
                state,
                retired_reason,
                retired_at_ms,
                created_at_ms,
                updated_at_ms,
                alpha,
                beta,
                trial_count,
                success_count,
                cusum_baseline_p0,
                cusum_stat,
                warn_count,
            },
        );
    }
    if version >= 17 {
        let sp_len = r.u32()? as usize;
        for _ in 0..sp_len {
            let problem_id = EventId::new(r.u64()?);
            let root_cause = r.string()?;
            let domain = r.opt_string()?.map(DomainId::new);
            let capability_id = r.opt_string()?.map(CapabilityId::new);
            let audience = decode_audience(r)?;
            let taint = decode_taint(r.u8()?)?;
            let opened_at_ms = Time::from_millis(r.u64()?);
            let updated_at_ms = Time::from_millis(r.u64()?);
            let embedding = match r.u8()? {
                0 => None,
                1 => Some(decode_tagged_embedding(r)?),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid sim emb tag {tag}"
                    )));
                }
            };
            let att_len = r.u32()? as usize;
            let mut attempts = Vec::with_capacity(att_len.min(64));
            for _ in 0..att_len {
                let attempt_id = r.u64()?;
                let what = r.string()?;
                let predicted = r.opt_string()?;
                let outcome = SimAttemptOutcome::from_code(r.u8()?).ok_or_else(|| {
                    EventFormatError::MalformedRecord("invalid sim attempt outcome".to_owned())
                })?;
                let accepted = r.u8()? != 0;
                let model_condition = match r.u8()? {
                    0 => SimModelCondition::Universal,
                    1 => SimModelCondition::ModelSpecific(r.string()?),
                    tag => {
                        return Err(EventFormatError::MalformedRecord(format!(
                            "invalid sim model_condition tag {tag}"
                        )));
                    }
                };
                let att_taint = decode_taint(r.u8()?)?;
                let source_event_id = r.opt_u64()?.map(EventId::new);
                let timestamp_ms = Time::from_millis(r.u64()?);
                attempts.push(SimAttemptRecord {
                    attempt_id,
                    what,
                    predicted,
                    outcome,
                    accepted,
                    model_condition,
                    taint: att_taint,
                    source_event_id,
                    timestamp_ms,
                });
            }
            book.sim_problems.insert(
                problem_id,
                SimProblemEntry {
                    problem_id,
                    root_cause,
                    domain,
                    capability_id,
                    audience,
                    taint,
                    opened_at_ms,
                    updated_at_ms,
                    attempts,
                    embedding,
                },
            );
        }
    }
    Ok(book)
}

fn encode_perception_ledger(w: &mut BinWriter, ledger: &PerceptionLedger) {
    w.u32(ledger.actors.len() as u32);
    for (aid, card) in &ledger.actors {
        w.str(aid.as_str());
        w.f64(card.reliability_alpha);
        w.f64(card.reliability_beta);
        w.u8(u8::from(card.trusted_origin));
        w.u32(card.witnessed.len() as u32);
        for ws in &card.witnessed {
            w.u64(ws.event_id.as_u64());
            w.str(ws.place.as_str());
            w.u64(ws.timestamp_ms.as_millis());
        }
        w.u32(card.open_requests.len() as u32);
        for or in &card.open_requests {
            w.u64(or.expectation_id.as_u64());
            w.u8(encode_expect_kind(or.kind));
            w.u64(or.due_ms.as_millis());
        }
        w.u32(card.told_items.len() as u32);
        for ti in &card.told_items {
            w.u64(ti.belief_id.as_u64());
            w.str(&ti.predicate);
            w.u64(ti.timestamp_ms.as_millis());
            w.u8(u8::from(ti.corroborated));
            w.u8(u8::from(ti.refuted));
        }
        w.u32(card.false_beliefs.len() as u32);
        for fb in &card.false_beliefs {
            w.u64(fb.belief_id.as_u64());
            w.str(&fb.predicate);
            w.u64(fb.flagged_at_ms.as_millis());
        }
    }
    w.u32(ledger.capabilities.len() as u32);
    for (cid, cap) in &ledger.capabilities {
        w.str(cid.as_str());
        w.u64(cap.trials);
        w.u64(cap.successes);
        w.u64(cap.failures);
        w.u32(cap.consec_fail);
        w.f64(cap.alpha);
        w.f64(cap.beta);
        w.u8(u8::from(cap.degraded));
        w.u64(cap.latency_sum_ms.min(u128::from(u64::MAX)) as u64);
        w.u64(cap.latency_samples);
        w.u64(cap.last_updated_ms.as_millis());
    }
    for v in ledger.calibration.bin_incorrect {
        w.u64(v);
    }
    for v in ledger.calibration.bin_correct {
        w.u64(v);
    }
    w.f64(ledger.calibration.brier_sum);
    w.f64(ledger.calibration.signed_error_sum);
    w.u64(ledger.calibration.samples);
    w.f64(ledger.principle_alpha);
    w.f64(ledger.principle_beta);
    w.u64(ledger.contradiction_flags);
    w.f64(ledger.daily_budget_used);
    w.f64(ledger.daily_budget_limit);
    w.u64(ledger.recalibration_count);
    w.opt_u64(ledger.last_recalibration_ms.map(Time::as_millis));
    w.u64(ledger.last_capability_schema_epoch);
}

fn decode_perception_ledger(r: &mut BinReader<'_>) -> Result<PerceptionLedger, EventFormatError> {
    let mut ledger = PerceptionLedger::new();
    let act_len = r.u32()? as usize;
    for _ in 0..act_len {
        let actor_id = ActorId::new(r.string()?);
        let reliability_alpha = r.f64()?;
        let reliability_beta = r.f64()?;
        let trusted_origin = r.u8()? != 0;
        let mut witnessed = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            witnessed.push(WitnessedFactSummary {
                event_id: EventId::new(r.u64()?),
                place: PlaceId::new(r.string()?),
                timestamp_ms: Time::from_millis(r.u64()?),
            });
        }
        let mut open_requests = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            open_requests.push(OpenRequestItem {
                expectation_id: EventId::new(r.u64()?),
                kind: decode_expect_kind(r.u8()?)?,
                due_ms: Time::from_millis(r.u64()?),
            });
        }
        let mut told_items = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            told_items.push(ToldLedgerItem {
                belief_id: EventId::new(r.u64()?),
                predicate: r.string()?,
                timestamp_ms: Time::from_millis(r.u64()?),
                corroborated: r.u8()? != 0,
                refuted: r.u8()? != 0,
            });
        }
        let mut false_beliefs = Vec::new();
        for _ in 0..(r.u32()? as usize) {
            false_beliefs.push(FalseBeliefFlag {
                belief_id: EventId::new(r.u64()?),
                predicate: r.string()?,
                flagged_at_ms: Time::from_millis(r.u64()?),
            });
        }
        ledger.actors.insert(
            actor_id.clone(),
            ActorCard {
                actor_id,
                reliability_alpha,
                reliability_beta,
                trusted_origin,
                witnessed,
                open_requests,
                told_items,
                false_beliefs,
            },
        );
    }
    let cap_len = r.u32()? as usize;
    for _ in 0..cap_len {
        let capability_id = CapabilityId::new(r.string()?);
        let trials = r.u64()?;
        let successes = r.u64()?;
        let failures = r.u64()?;
        let consec_fail = r.u32()?;
        let alpha = r.f64()?;
        let beta = r.f64()?;
        let degraded = r.u8()? != 0;
        let latency_sum_ms = u128::from(r.u64()?);
        let latency_samples = r.u64()?;
        let last_updated_ms = Time::from_millis(r.u64()?);
        ledger.capabilities.insert(
            capability_id.clone(),
            CapabilityHealthStats {
                capability_id,
                trials,
                successes,
                failures,
                consec_fail,
                alpha,
                beta,
                degraded,
                latency_sum_ms,
                latency_samples,
                last_updated_ms,
            },
        );
    }
    let mut bin_incorrect = [0_u64; 5];
    for s in &mut bin_incorrect {
        *s = r.u64()?;
    }
    let mut bin_correct = [0_u64; 5];
    for s in &mut bin_correct {
        *s = r.u64()?;
    }
    ledger.calibration = SelfCalibrationStats {
        bin_incorrect,
        bin_correct,
        brier_sum: r.f64()?,
        signed_error_sum: r.f64()?,
        samples: r.u64()?,
    };
    ledger.principle_alpha = r.f64()?;
    ledger.principle_beta = r.f64()?;
    ledger.contradiction_flags = r.u64()?;
    ledger.daily_budget_used = r.f64()?;
    ledger.daily_budget_limit = r.f64()?;
    ledger.recalibration_count = r.u64()?;
    ledger.last_recalibration_ms = r.opt_u64()?.map(Time::from_millis);
    ledger.last_capability_schema_epoch = r.u64()?;
    Ok(ledger)
}

fn decode_fixed_32(r: &mut BinReader<'_>) -> Result<[u8; 32], EventFormatError> {
    let bytes = r.bytes()?;
    if bytes.len() != 32 {
        return Err(EventFormatError::MalformedRecord(format!(
            "expected 32-byte digest, got {}",
            bytes.len()
        )));
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}
