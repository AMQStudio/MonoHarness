//! ModelResult thought-act execution, pre-act guards, batch gating, and action dispatch.

use std::collections::BTreeSet;

use monoharness_protocol::{
    Action, ActionId, ActorId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityId, ConsolidateOutput,
    DomainId, EventId, ExpectKind, OpaquePayload, OriginActor, PlaceId, Taint, ThoughtAct, Time,
};

use crate::beliefs::{DEFAULT_DOMAIN_ID, parse_basis_str, verify_claimed_basis};
use crate::consolidation::{RecordLessonParams, RegisterProcedureParams, join_episode_taint};
use crate::context::{
    AutoRecallTriggerState, ModelTask, PrincipleSeverity, calibrate_confidence_0_20,
    compute_report_threshold,
};
use crate::event::{
    DecisionOutcome, DoorKind, EventDetail, EventKind, EventRecord, ExpectationLifecycleState,
    NumericFeatures,
};
use crate::expectations::{
    DeferredDependentAct, PendingClassifyKind, is_fulfilled_state, map_resolve_outcome,
};
use crate::ports::{Doors, ModelPurpose, Store};
use crate::recall::{MemoryBasis, MemoryEntry};
use crate::{Core, CoreError, Effect};

use super::context_emit::{
    append_and_apply, build_task_plan, check_citation_lock, dispatch_action_and_open_predictions,
    execute_memory_recall_act, find_linked_expectation_for_act, join_min_taint, record_act_refused,
    record_act_refused_with_reason, record_classify_refusal, record_withheld, task_segment_for,
    wake_reasoning_for_event, wake_reasoning_for_event_with_extra,
};
use super::sleep_and_beliefs::maybe_extract_procedure_from_goal;
use super::wake::flush_deferred_dependents;

const DEFAULT_GOAL_EXPIRY_MS: u64 = 86_400_000;
const AUTO_RECALL_MAX_ATTEMPTS: u8 = 2;
const DEFAULT_SPEAKING_BAR: u8 = 3;

pub(super) fn handle_model_result_input<S: Store>(
    core: &mut Core<S>,
    request_id: EventId,
    acts: Vec<ThoughtAct>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    for act in &acts {
        act.validate()?;
    }
    let causing = core.store().get(request_id)?;
    let logical_turn = match &causing {
        Some(cause) => super::logical::for_event(core, cause)?,
        None => None,
    };
    if let Some(turn) = &logical_turn
        && turn.read(core)?.terminal
    {
        return Ok(Vec::new());
    }
    let wake_snapshot = core.state().active_wake_snapshots.get(&request_id).cloned();
    let turn_allocated = wake_snapshot
        .as_ref()
        .map(|w| w.turn_allocated)
        .unwrap_or_else(|| {
            causing
                .as_ref()
                .is_none_or(|c| core.state().lookup_turn_allocated(c))
        });

    // Monotonic `min(taint)` across causing event and all cited `used_ids` (7.2).
    let mut turn_taint = causing.as_ref().map_or(Taint::Untrusted, |c| c.taint);
    for act in &acts {
        let ids: &[EventId] = match act {
            ThoughtAct::Think { used_ids, .. } | ThoughtAct::Act { used_ids, .. } => used_ids,
            ThoughtAct::Expect { about_ids, .. } => about_ids,
            _ => &[],
        };
        for &uid in ids {
            if let Some(m) = core.state().memory_entries.get(&uid) {
                turn_taint = join_min_taint(turn_taint, m.taint);
            } else if let Some(rec) = core.store().get(uid)? {
                turn_taint = join_min_taint(turn_taint, rec.taint);
            }
        }
    }

    let mut thought_rec = match &causing {
        Some(cause) => EventRecord::derived_from(
            cause,
            EventKind::Thought,
            now,
            ActorId::new("soul"),
            cause.place.clone(),
            cause.audience.clone(),
            None,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            None,
        ),
        None => {
            let mut r = EventRecord::new_root(
                EventKind::Thought,
                now,
                ActorId::new("soul"),
                PlaceId::new("unknown"),
                Audience::new([ActorId::new("soul")]),
                OriginActor::new(core.state().soul_actor_id.clone()),
                Taint::Untrusted,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                None,
            );
            if request_id.as_u64() != 0 {
                r.caused_by.push(request_id);
            }
            r
        }
    };
    // Preserve `origin_actor` from causing chain (unforgeable), propagate monotonic `min(taint)`.
    thought_rec.taint = turn_taint;
    if let Some(thought_text) = acts.iter().find_map(|a| match a {
        ThoughtAct::Think { thought, .. } => Some(thought),
        ThoughtAct::Consolidate {
            output: ConsolidateOutput::Gist { summary, .. },
        } => Some(summary),
        _ => None,
    }) {
        thought_rec.payload = OpaquePayload::from_bytes(thought_text.as_bytes());
    }
    let stored_thought = append_and_apply(core, thought_rec)?;
    core.state_mut()
        .turn_allocated_by_trigger
        .insert(stored_thought.id, turn_allocated);

    let mut turn_created_ids: BTreeSet<EventId> = BTreeSet::new();
    turn_created_ids.insert(stored_thought.id);
    let mut last_think_stakes: Option<(Option<f32>, Option<f32>, Option<DomainId>)> = None;

    let batch_has_tool_act = acts.iter().any(|a| match a {
        ThoughtAct::Act { capability_id, .. } => {
            capability_id.as_str() != "working_memory.update"
                && !is_communicative_capability(core.state(), capability_id)
                && (capability_id.as_str() == "memory.recall"
                    || capability_id.as_str() == "artifact.read"
                    || core.state().capability_descriptors.is_empty()
                    || wake_snapshot.as_ref().map_or_else(
                        || {
                            core.state()
                                .capability_descriptors
                                .contains_key(capability_id)
                        },
                        |snap| snap.disclosed_capabilities.contains(capability_id),
                    ))
        }
        _ => false,
    });

    // When a batch mixes non-communicative tool acts with communicative acts, run tool acts
    // first so communicative acts are withheld ONLY if a tool act was actually dispatched
    // (avoiding silent hangs when every tool act in the batch is Held or Refused by Valve).
    let batch_has_required_action = acts.iter().any(|act| {
        matches!(act,
            ThoughtAct::Act { capability_id, .. }
            if !matches!(capability_id.as_str(), "chat.speak" | "working_memory.update")
        )
    });
    // A batch that updates the task plan to a pending/in-progress state still has
    // work to do even when it carries no tool act yet: a `chat.speak` in the same
    // batch is an opening/progress line, never the final answer.
    let batch_plan_pending = acts.iter().any(|act| match act {
        ThoughtAct::Act {
            capability_id,
            payload,
            ..
        } if capability_id.as_str() == "working_memory.update" => {
            let raw = String::from_utf8_lossy(payload.as_bytes());
            crate::mini_json::parse(&raw)
                .as_ref()
                .and_then(super::logical::plan_pending_from_payload)
                .unwrap_or(false)
        }
        _ => false,
    });
    let batch_has_work = batch_has_required_action || batch_plan_pending;
    let acts = if batch_has_tool_act && logical_turn.is_none() {
        let mut ordered = Vec::with_capacity(acts.len());
        let mut deferred_comm = Vec::new();
        for act in acts {
            let is_comm_act = matches!(
                &act,
                ThoughtAct::Act { capability_id, .. }
                    if is_communicative_capability(core.state(), capability_id)
            );
            if is_comm_act {
                deferred_comm.push(act);
            } else {
                ordered.push(act);
            }
        }
        ordered.extend(deferred_comm);
        ordered
    } else {
        acts
    };

    let batch_had_working_memory_update = acts.iter().any(|act| {
        matches!(
            act,
            ThoughtAct::Act { capability_id, .. }
                if capability_id.as_str() == "working_memory.update"
        )
    });
    let batch_had_other_act = acts.iter().any(|act| match act {
        ThoughtAct::Act { capability_id, .. } => capability_id.as_str() != "working_memory.update",
        _ => false,
    });
    let before_acts_seq = core.state().last_seq;
    let mut effects = Vec::new();
    for act in acts {
        match act {
            ThoughtAct::Think {
                thought,
                importance,
                used_ids,
                basis,
                value,
                cost,
                domain,
                ..
            } => {
                if let Some(bad_id) =
                    check_citation_lock(core, wake_snapshot.as_ref(), &turn_created_ids, &used_ids)?
                {
                    let dv = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::DoorVerdict,
                        now,
                        ActorId::new("core"),
                        stored_thought.place.clone(),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::DoorVerdict {
                            door: DoorKind::Action,
                            target_event_id: Some(stored_thought.id),
                            rule: "citation_lock".to_owned(),
                            verdict: format!("refuse: ungrounded citation {}", bad_id.as_u64()),
                            removed_ids: Vec::new(),
                        }),
                    );
                    append_and_apply(core, dv)?;
                    record_withheld(core, &stored_thought, 0, 0.0, 0.0, "citation_lock", now)?;
                    break;
                }

                if let Some(imp) = importance {
                    let imp_val = f64::from(imp).clamp(0.0, 1.0);
                    for &uid in &used_ids {
                        if let Some(entry) = core.state_mut().memory_entries.get_mut(&uid) {
                            entry.importance.i_reason = entry.importance.i_reason.max(imp_val);
                        }
                    }
                }

                let requested_basis = basis
                    .as_deref()
                    .and_then(parse_basis_str)
                    .unwrap_or(MemoryBasis::Inferred);
                let (verified_basis, basis_downgraded) = verify_claimed_basis(
                    requested_basis,
                    &used_ids,
                    &core.state().memory_entries,
                    &core.state().soul_actor_id,
                    false,
                );
                if basis.is_some() {
                    let resolved_domain = domain
                        .clone()
                        .unwrap_or_else(|| DomainId::new(DEFAULT_DOMAIN_ID));
                    let belief_bytes = clip_utf8_prefix(&thought, 4096).into_bytes();
                    let mut belief_rec = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::BeliefChanged,
                        now,
                        ActorId::new("core"),
                        stored_thought.place.clone(),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::from_bytes(belief_bytes),
                        Vec::new(),
                        Some(EventDetail::BeliefChanged {
                            belief_id: stored_thought.id,
                            claim_key: format!("thought:{}", stored_thought.id.as_u64()),
                            requested_basis,
                            basis: verified_basis,
                            basis_downgraded,
                            source_actor: if verified_basis == MemoryBasis::Told {
                                Some(stored_thought.origin_actor.actor_id().clone())
                            } else {
                                None
                            },
                            domain: resolved_domain,
                            source_event_ids: used_ids.clone(),
                            taint: stored_thought.taint,
                            valid_from_ms: now,
                            valid_to_ms: None,
                            replaced_by: None,
                            alpha_0: 1.0,
                            beta_0: 1.0,
                            is_mind_inference: false,
                        }),
                    );
                    belief_rec.caused_by.extend(used_ids.iter().copied());
                    append_and_apply(core, belief_rec)?;
                }

                // Index soul's thought into recallable memory with verified basis & monotonic `turn_taint` (7.2, 7.4, 10.1).
                let mut trace = crate::activation::ActivationTrace::default();
                trace.record(now);
                let mut concepts = Vec::new();
                for tok in thought
                    .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                    .filter(|s| s.len() >= 2)
                {
                    if !concepts.iter().any(|c: &String| c == tok) {
                        concepts.push(tok.to_owned());
                    }
                }
                let mut imp_inputs = crate::recall::ImportanceInputs::default();
                if let Some(imp) = importance {
                    imp_inputs.i_reason = f64::from(imp).clamp(0.0, 1.0);
                }
                let soul_actor_id = core.state().soul_actor_id.clone();
                core.state_mut().upsert_memory_entry(MemoryEntry {
                    event_id: stored_thought.id,
                    source_ids: if used_ids.is_empty() {
                        vec![stored_thought.id]
                    } else {
                        used_ids
                    },
                    is_gist: false,
                    timestamp_ms: now,
                    place: stored_thought.place.clone(),
                    actor: soul_actor_id,
                    origin_actor: stored_thought.origin_actor.clone(),
                    basis: MemoryBasis::Inferred,
                    taint: stored_thought.taint,
                    audience: stored_thought.audience.clone(),
                    attachments: Vec::new(),
                    activation: trace,
                    importance: imp_inputs,
                    embeddings: Vec::new(),
                    concepts,
                    superseded_by: None,
                    erased: false,
                });
                last_think_stakes = Some((value, cost, domain));
            }
            ThoughtAct::Expect {
                expect_kind,
                about_ids,
                places,
                people,
                condition,
                due_ms,
                expiry_ms,
                recurrence,
                promise_meta,
                domain,
            } => {
                for &uid in &about_ids {
                    if let Some(entry) = core.state_mut().memory_entries.get_mut(&uid) {
                        entry.importance.linked_to_commitment = true;
                    }
                }

                if expect_kind == ExpectKind::Promise
                    && let Some(conflict) = core.state().expectation_book.check_conflict(
                        &places,
                        promise_meta.as_ref(),
                        None,
                    )
                {
                    let conflict_rec = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        places
                            .first()
                            .cloned()
                            .unwrap_or_else(|| stored_thought.place.clone()),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ConflictFlagged {
                            proposed_expectation_id: None,
                            conflicting_expectation_id: conflict.conflicting_expectation_id,
                            conflict_key: conflict.conflict_key,
                            overlapping_places: conflict.overlapping_places,
                        }),
                    );
                    let stored_conflict = append_and_apply(core, conflict_rec)?;
                    let mut wake_effects =
                        wake_reasoning_for_event(core, &stored_conflict, now, doors)?;
                    effects.append(&mut wake_effects);
                    continue;
                }

                let mut cond_embs = Vec::new();
                for &aid in &about_ids {
                    if let Some(entry) = core.state().memory_entries.get(&aid) {
                        cond_embs.extend(entry.embeddings.clone());
                    }
                }

                let effective_due = due_ms.unwrap_or(expiry_ms);
                let effective_expiry = if expect_kind == ExpectKind::Goal && expiry_ms <= now {
                    now.saturating_add_ms(DEFAULT_GOAL_EXPIRY_MS)
                } else {
                    expiry_ms
                };
                let urgency = match expect_kind {
                    ExpectKind::Monitor => 0.0,
                    ExpectKind::Promise | ExpectKind::Goal => 1.0,
                    _ => 0.5,
                };
                let mut open_rec = EventRecord::derived_from(
                    &stored_thought,
                    EventKind::ExpectationOpened,
                    now,
                    ActorId::new("core"),
                    places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| stored_thought.place.clone()),
                    stored_thought.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    None,
                );
                let next_exp_id =
                    EventId::new(core.state().last_seq.as_u64().saturating_add(1).max(1));
                turn_created_ids.insert(next_exp_id);
                open_rec.detail = Some(EventDetail::ExpectationRecordOpened {
                    expectation_id: next_exp_id,
                    origin_event_id: request_id,
                    target_event_id: stored_thought.id,
                    kind: expect_kind,
                    places,
                    people,
                    domain,
                    condition,
                    condition_embeddings: cond_embs,
                    due_ms: effective_due,
                    expiry_ms: effective_expiry,
                    recurrence,
                    promise_meta,
                    urgency_weight: urgency,
                    action_id: None,
                    capability_id: None,
                    channel: None,
                    lat_min_ms: 0,
                    lat_max_ms: 0,
                    delta_pred: None,
                    sigma_channel: None,
                    correlation_id: None,
                    declared_sensor: false,
                    act_embeddings: Vec::new(),
                    expected_reply_embeddings: Vec::new(),
                    is_judged_silence: false,
                    silence_propensity: None,
                    silence_sender: None,
                    stakes: 1.0,
                    medium: None,
                    about_ids,
                    accept_done_receipt: false,
                    expected_latency_ms: 0,
                });
                append_and_apply(core, open_rec)?;
            }
            ThoughtAct::Revise {
                target_id,
                new_version,
                condition,
                due_ms,
                expiry_ms,
                places,
                people,
                domain,
            } => {
                let is_open_expectation = core
                    .state()
                    .expectation_book
                    .expectations
                    .contains_key(&target_id);
                let immutable_target = !is_open_expectation
                    && core.store().get(target_id)?.is_some_and(|rec| {
                        matches!(
                            rec.kind,
                            EventKind::IdentityChanged
                                | EventKind::Percept
                                | EventKind::Action
                                | EventKind::Receipt
                                | EventKind::Decision
                                | EventKind::DoorVerdict
                                | EventKind::Verdict
                                | EventKind::MemoryUsed
                                | EventKind::Withheld
                        )
                    });
                if immutable_target {
                    let dv = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::DoorVerdict,
                        now,
                        ActorId::new("core"),
                        stored_thought.place.clone(),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::DoorVerdict {
                            door: DoorKind::Action,
                            target_event_id: Some(stored_thought.id),
                            rule: "immutable_revise".to_owned(),
                            verdict: format!("refuse: immutable_target {}", target_id.as_u64()),
                            removed_ids: Vec::new(),
                        }),
                    );
                    append_and_apply(core, dv)?;
                    record_withheld(core, &stored_thought, 0, 0.0, 0.0, "immutable_revise", now)?;
                    continue;
                }

                let new_id = stored_thought.id;
                core.state_mut().supersede_memory(target_id, new_id);
                if is_open_expectation {
                    let rev_rec = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        places
                            .first()
                            .cloned()
                            .unwrap_or_else(|| stored_thought.place.clone()),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ExpectationRevised {
                            expectation_id: target_id,
                            wake_event_id: stored_thought.id,
                            new_version,
                            condition,
                            due_ms,
                            expiry_ms,
                            places,
                            people,
                            domain,
                        }),
                    );
                    append_and_apply(core, rev_rec)?;
                }
            }
            ThoughtAct::Consolidate { output } => match output {
                ConsolidateOutput::Gist {
                    about_ids,
                    places,
                    people,
                    ..
                } => {
                    let place = places
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| stored_thought.place.clone());

                    // Monotonic `min(trust)` across all linked source events (`13.2`).
                    let mut source_taints: Vec<Taint> = vec![stored_thought.taint];
                    let mut source_audiences: Vec<Audience> = Vec::new();
                    for &sid in &about_ids {
                        if let Some(entry) = core.state().memory_entries.get(&sid) {
                            source_taints.push(entry.taint);
                            source_audiences.push(entry.audience.clone());
                        } else if let Some(rec) = core.store().get(sid)? {
                            source_taints.push(rec.taint);
                            source_audiences.push(rec.audience);
                        }
                    }
                    let min_taint = join_episode_taint(source_taints.iter());

                    // Match pending sleep episode (preventing duplicate gists on resumed runs, `12.1`).
                    let matched_ep_id = {
                        let about_set: BTreeSet<EventId> = about_ids.iter().copied().collect();
                        core.state()
                            .episode_book
                            .episodes
                            .values()
                            .find(|ep| ep.event_ids.iter().any(|id| about_set.contains(id)))
                            .map(|ep| ep.episode_id)
                            .or_else(|| {
                                core.state()
                                    .pending_sleep_run
                                    .as_ref()
                                    .and_then(|r| r.pending_episode_ids.first().copied())
                            })
                    };

                    if let (Some(ep_id), Some(run)) =
                        (matched_ep_id, core.state().pending_sleep_run.as_ref())
                        && run.completed_episode_ids.contains(&ep_id)
                    {
                        // Already consolidated before interruption; skip duplicate gist.
                        continue;
                    }

                    let gist_embeddings: Vec<monoharness_protocol::TaggedEmbedding> = {
                        let ep_embs: Vec<monoharness_protocol::TaggedEmbedding> = matched_ep_id
                            .and_then(|ep_id| core.state().episode_book.episodes.get(&ep_id))
                            .and_then(|ep| ep.centroid.clone())
                            .into_iter()
                            .collect();
                        if ep_embs.is_empty() {
                            centroid_from_about_ids(&about_ids, &core.state().memory_entries)
                                .into_iter()
                                .collect()
                        } else {
                            ep_embs
                        }
                    };
                    let mut trace = crate::activation::ActivationTrace::default();
                    trace.record(now);
                    let gist_entry_embs = gist_embeddings.clone();
                    let entry = MemoryEntry {
                        event_id: stored_thought.id,
                        source_ids: about_ids.clone(),
                        is_gist: true,
                        timestamp_ms: now,
                        place: place.clone(),
                        actor: ActorId::new("soul"),
                        origin_actor: stored_thought.origin_actor.clone(),
                        basis: MemoryBasis::Inferred,
                        taint: min_taint,
                        audience: stored_thought.audience.clone(),
                        attachments: Vec::new(),
                        activation: trace,
                        importance: Default::default(),
                        embeddings: gist_embeddings,
                        concepts: people.into_iter().map(|p| p.into_inner()).collect(),
                        superseded_by: None,
                        erased: false,
                    };
                    core.state_mut().upsert_memory_entry(entry);
                    for emb in gist_entry_embs {
                        core.store_mut().index_vector(stored_thought.id, emb)?;
                    }

                    if let Some(ep_id) = matched_ep_id {
                        let (prev_gist, ep_state_label, ep_events) =
                            if let Some(ep) = core.state().episode_book.episodes.get(&ep_id) {
                                (
                                    ep.gist_id,
                                    ep.state.as_str().to_owned(),
                                    ep.event_ids.clone(),
                                )
                            } else {
                                (None, "sealed".to_owned(), about_ids.clone())
                            };
                        let ep_closed = EventRecord::derived_from(
                            &stored_thought,
                            EventKind::EpisodeClosed,
                            now,
                            ActorId::new("core"),
                            place.clone(),
                            stored_thought.audience.clone(),
                            Some(min_taint),
                            NumericFeatures::default(),
                            OpaquePayload::default(),
                            Vec::new(),
                            Some(EventDetail::EpisodeClosed {
                                episode_id: ep_id,
                                place: place.clone(),
                                state_label: ep_state_label,
                                event_ids: ep_events,
                                gist_id: Some(stored_thought.id),
                                superseded_gist_id: prev_gist,
                                merged_from: Vec::new(),
                            }),
                        );
                        append_and_apply(core, ep_closed)?;
                    }

                    // Trigger post-sleep `consolidate` verbatim-vs-gist verification (`10.2`).
                    // The verdict is a classification (faithful / conflict) over the
                    // gist and its sources, so it is requested as `Classify`; a
                    // `Consolidate` request would be answered with a new gist instead.
                    if !about_ids.is_empty() {
                        let scope = core.state().visible_scope_for(
                            stored_thought.audience.clone(),
                            Some(stored_thought.place.clone()),
                            now,
                        );
                        let mut sources = Vec::new();
                        let mut material_err = None;
                        for &sid in &about_ids {
                            match task_segment_for(core, sid, &scope, now) {
                                Ok(Some(seg)) => sources.push(seg),
                                Ok(None) => {}
                                Err(e) => material_err = Some(e),
                            }
                        }
                        let mut items = vec![stored_thought.id];
                        items.extend(about_ids.iter().copied());
                        let planned = match material_err {
                            Some(e) => Err(e),
                            None if sources.is_empty() => {
                                Err("no source message of the gist is available".to_owned())
                            }
                            None => build_task_plan(
                                core,
                                &stored_thought,
                                ModelTask::GistFaithful { sources },
                                None,
                                now,
                                items,
                            ),
                        };
                        match planned {
                            Ok(plan) => {
                                core.state_mut().expectation_book.pending_classify.insert(
                                    stored_thought.id,
                                    PendingClassifyKind::GistVerification {
                                        gist_id: stored_thought.id,
                                        source_ids: about_ids.clone(),
                                    },
                                );
                                effects.push(Effect::Model {
                                    purpose: ModelPurpose::Classify,
                                    plan,
                                });
                            }
                            Err(reason) => {
                                record_classify_refusal(core, &stored_thought, now, &reason)?;
                            }
                        }
                    }

                    // Update active PendingSleepRun and finalize SleepRun if all episodes finished.
                    let finished_run =
                        if let Some(run) = core.state_mut().pending_sleep_run.as_mut() {
                            if let Some(ep_id) = matched_ep_id {
                                run.pending_episode_ids.retain(|id| *id != ep_id);
                                if !run.completed_episode_ids.contains(&ep_id) {
                                    run.completed_episode_ids.push(ep_id);
                                }
                            }
                            if !run.produced_gist_ids.contains(&stored_thought.id) {
                                run.produced_gist_ids.push(stored_thought.id);
                            }
                            if run.pending_episode_ids.is_empty() {
                                Some(run.clone())
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                    if let Some(done_run) = finished_run {
                        let sleep_rec = EventRecord::derived_from(
                            &stored_thought,
                            EventKind::SleepRun,
                            now,
                            ActorId::new("core"),
                            stored_thought.place.clone(),
                            stored_thought.audience.clone(),
                            None,
                            NumericFeatures::default(),
                            OpaquePayload::default(),
                            Vec::new(),
                            Some(EventDetail::SleepRun {
                                snapshot_ms: done_run.snapshot_ms,
                                snapshot_seq: done_run.snapshot_seq,
                                covered_event_ids: done_run.covered_event_ids,
                                produced_ids: done_run.produced_gist_ids,
                                tokens_used: done_run.tokens_used,
                                episodes_processed: done_run.completed_episode_ids.len() as u64,
                                cost_usd: 0.0,
                                completed: true,
                            }),
                        );
                        append_and_apply(core, sleep_rec)?;
                    }
                }
                ConsolidateOutput::Procedure {
                    name,
                    steps,
                    required_cap_ids,
                    capability_schema_hash,
                    domain,
                } => {
                    // Write Door (`R-43`): untrusted procedural consolidation is refused.
                    if stored_thought.taint != Taint::Trusted {
                        let dv = EventRecord::derived_from(
                            &stored_thought,
                            EventKind::DoorVerdict,
                            now,
                            ActorId::new("core"),
                            stored_thought.place.clone(),
                            stored_thought.audience.clone(),
                            None,
                            NumericFeatures::default(),
                            OpaquePayload::default(),
                            Vec::new(),
                            Some(EventDetail::DoorVerdict {
                                door: DoorKind::Action,
                                target_event_id: Some(stored_thought.id),
                                rule: "write_door_procedure_taint".to_owned(),
                                verdict: "refuse: untrusted_procedure".to_owned(),
                                removed_ids: Vec::new(),
                            }),
                        );
                        append_and_apply(core, dv)?;
                        continue;
                    }
                    let params = RegisterProcedureParams {
                        procedure_id: Some(stored_thought.id),
                        name: name.clone(),
                        steps: steps.clone(),
                        required_cap_ids: required_cap_ids.clone(),
                        capability_schema_hash: capability_schema_hash.clone(),
                        audience: stored_thought.audience.clone(),
                        domain: domain.clone(),
                        taint: stored_thought.taint,
                        now_ms: now,
                    };
                    let catalog_c = core.state().capability_catalog.clone();
                    if let Some(tp) = core
                        .state_mut()
                        .skill_book
                        .register_consolidated_procedure(params, &catalog_c)
                    {
                        core.state_mut().register_procedure(tp.to_context_entry());
                        let proc_ev = EventRecord::derived_from(
                            &stored_thought,
                            EventKind::LearningChange,
                            now,
                            ActorId::new("core"),
                            stored_thought.place.clone(),
                            stored_thought.audience.clone(),
                            None,
                            NumericFeatures::default(),
                            OpaquePayload::default(),
                            Vec::new(),
                            Some(EventDetail::ProcedureUpdated {
                                procedure_id: tp.procedure_id,
                                name: tp.name,
                                steps: tp.steps,
                                required_cap_ids: tp.required_cap_ids,
                                capability_schema_hash: tp.capability_schema_hash,
                                domain: tp.domain,
                                state_code: tp.state.code(),
                                reason: tp.retired_reason,
                            }),
                        );
                        append_and_apply(core, proc_ev)?;
                    }
                }
                ConsolidateOutput::Lesson {
                    pattern,
                    failure_signature,
                    contrastive_success_ids,
                    failure_ids,
                    domain,
                } => {
                    if stored_thought.taint != Taint::Trusted {
                        let dv = EventRecord::derived_from(
                            &stored_thought,
                            EventKind::DoorVerdict,
                            now,
                            ActorId::new("core"),
                            stored_thought.place.clone(),
                            stored_thought.audience.clone(),
                            None,
                            NumericFeatures::default(),
                            OpaquePayload::default(),
                            Vec::new(),
                            Some(EventDetail::DoorVerdict {
                                door: DoorKind::Action,
                                target_event_id: Some(stored_thought.id),
                                rule: "write_door_lesson_taint".to_owned(),
                                verdict: "refuse: untrusted_lesson".to_owned(),
                                removed_ids: Vec::new(),
                            }),
                        );
                        append_and_apply(core, dv)?;
                        continue;
                    }
                    let params = RecordLessonParams {
                        lesson_id: Some(stored_thought.id),
                        pattern,
                        failure_signature,
                        failure_ids,
                        contrastive_success_ids,
                        domain,
                        audience: stored_thought.audience.clone(),
                        taint: stored_thought.taint,
                        now_ms: now,
                    };
                    if let Some(lesson) = core
                        .state_mut()
                        .skill_book
                        .record_consolidated_lesson(params)
                    {
                        let l_rec = EventRecord::derived_from(
                            &stored_thought,
                            EventKind::LearningChange,
                            now,
                            ActorId::new("core"),
                            stored_thought.place.clone(),
                            stored_thought.audience.clone(),
                            None,
                            NumericFeatures::default(),
                            OpaquePayload::default(),
                            Vec::new(),
                            Some(EventDetail::LessonRecorded {
                                lesson_id: lesson.lesson_id,
                                pattern: lesson.pattern,
                                failure_signature: lesson.failure_signature,
                                failure_ids: lesson.failure_ids,
                                contrastive_success_ids: lesson.contrastive_success_ids,
                                domain: lesson.domain,
                            }),
                        );
                        append_and_apply(core, l_rec)?;
                    }
                }
            },
            ThoughtAct::Resolve {
                expectation_id,
                outcome,
                places,
                ..
            } => {
                if let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                {
                    let to_state = map_resolve_outcome(outcome, exp.due_ms, now, exp.kind);
                    let res_rec = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::ExpectationChanged,
                        now,
                        ActorId::new("core"),
                        places
                            .first()
                            .cloned()
                            .or_else(|| exp.places.first().cloned())
                            .unwrap_or_else(|| stored_thought.place.clone()),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ExpectationTransition {
                            expectation_id,
                            action_id: None,
                            h_act: None,
                            from_state: Some(exp.state),
                            to_state,
                        }),
                    );
                    append_and_apply(core, res_rec)?;
                    if to_state == ExpectationLifecycleState::Reached
                        && exp.kind == ExpectKind::Goal
                    {
                        maybe_extract_procedure_from_goal(core, &exp, &stored_thought, now)?;
                    }
                    if is_fulfilled_state(to_state) {
                        let mut unblocked =
                            flush_deferred_dependents(core, expectation_id, now, doors)?;
                        effects.append(&mut unblocked);
                    }
                }
            }
            ThoughtAct::Act {
                capability_id,
                mut places,
                mut people,
                payload,
                motivation,
                confidence_0_20,
                used_ids,
                expected,
                domain,
            } => {
                let mut payload = payload;
                let mut speech_role = None;
                let mut question = None;
                if capability_id.as_str() == "chat.speak"
                    && let Some(turn) = &logical_turn
                {
                    let state = turn.read(core)?;
                    let Some(speech) =
                        super::logical::classify_speech(&payload, &state, batch_has_work)
                    else {
                        continue;
                    };
                    speech_role = Some(speech.role);
                    question = speech.question;
                    payload = OpaquePayload::from_bytes(speech.text.as_bytes());
                }
                if let Some(snap) = wake_snapshot.as_ref() {
                    places = redirect_communicative_places(
                        core.state(),
                        &capability_id,
                        places,
                        &snap.wake_place,
                    );
                }
                people.retain(|person| !places.iter().any(|pl| pl.as_str() == person.as_str()));
                let action_seq = core.state().next_action_seq.max(1);
                let action_id = ActionId::new(format!("act-{action_seq}"));
                let mut act_taint = stored_thought.taint;
                for &uid in &used_ids {
                    if let Some(m) = core.state().memory_entries.get(&uid) {
                        act_taint = join_min_taint(act_taint, m.taint);
                    }
                }
                let action = Action {
                    protocol_version: CURRENT_PROTOCOL_VERSION,
                    action_id: action_id.clone(),
                    capability_id: capability_id.clone(),
                    places: places.clone(),
                    audience: stored_thought.audience.clone(),
                    origin_actor: stored_thought.origin_actor.clone(),
                    taint: act_taint,
                    payload: payload.clone(),
                    correlation_id: logical_turn
                        .as_ref()
                        .map(|turn| monoharness_protocol::CorrelationId::new(&turn.id)),
                    expected_effect: expected,
                    h_act: None,
                    timestamp_ms: now,
                };
                action.validate(CURRENT_PROTOCOL_VERSION)?;

                // Guard 1: CitationLock (7.3)
                if let Some(bad_id) =
                    check_citation_lock(core, wake_snapshot.as_ref(), &turn_created_ids, &used_ids)?
                {
                    record_act_refused(
                        core,
                        &stored_thought,
                        &action,
                        "citation_lock",
                        format!("refuse: ungrounded citation {}", bad_id.as_u64()),
                        now,
                    )?;
                    continue;
                }

                // Guard 2: Unknown / non-disclosed capability (7.5)
                if capability_id.as_str() != "memory.recall"
                    && capability_id.as_str() != "working_memory.update"
                    && capability_id.as_str() != "artifact.read"
                    && !core.state().capability_descriptors.is_empty()
                {
                    let disclosed = wake_snapshot.as_ref().map_or_else(
                        || {
                            core.state()
                                .capability_descriptors
                                .contains_key(&capability_id)
                        },
                        |snap| snap.disclosed_capabilities.contains(&capability_id),
                    );
                    if !disclosed {
                        record_act_refused(
                            core,
                            &stored_thought,
                            &action,
                            "unknown_capability",
                            format!(
                                "refuse: capability '{}' not disclosed",
                                capability_id.as_str()
                            ),
                            now,
                        )?;
                        continue;
                    }
                }

                // Guard 3: `[ANCHOR_CHECK]` & `PrincipleAudit` (7.3)
                let is_identity_changing = core
                    .state()
                    .capability_descriptors
                    .get(&capability_id)
                    .is_some_and(|d| d.flags.identity_changing);
                let mut anchor_rule: Option<(&str, String)> = None;
                for p in &core.state().principles {
                    if p.payload.severity == PrincipleSeverity::Advisory {
                        continue;
                    }
                    if p.payload.forbid_identity_change && is_identity_changing {
                        anchor_rule = Some((
                            "anchor_check",
                            format!("refuse: anchor violates {}", p.payload.id),
                        ));
                        break;
                    }
                    if p.payload.blocked_capabilities.contains(&capability_id) {
                        anchor_rule = Some((
                            "principle_audit",
                            format!(
                                "refuse: principle {} blocks {}",
                                p.payload.id,
                                capability_id.as_str()
                            ),
                        ));
                        break;
                    }
                    if p.payload.forbid_untrusted_taint && act_taint == Taint::Untrusted {
                        anchor_rule = Some((
                            "principle_audit_taint",
                            format!("refuse: principle {} rejects untrusted act", p.payload.id),
                        ));
                        break;
                    }
                }
                if let Some((rule, msg)) = anchor_rule {
                    core.state_mut().contradiction_flags += 1;
                    core.state_mut().principle_beta += 1.0;
                    if core
                        .state_mut()
                        .ledger
                        .record_principle_verdict(false, true)
                    {
                        core.state_mut().recalibration_pending = true;
                    }
                    record_act_refused(core, &stored_thought, &action, rule, msg, now)?;
                    continue;
                }

                let linked_exp_id = find_linked_expectation_for_act(
                    core.state(),
                    request_id,
                    &used_ids,
                    &stored_thought,
                );

                // Guard 4: `CommitCheck` against active exclusive/conflicting promises (7.3)
                let conflicting_promise = core
                    .state()
                    .expectation_book
                    .expectations
                    .values()
                    .find(|exp| {
                        exp.is_active()
                            && exp.kind == ExpectKind::Promise
                            && Some(exp.expectation_id) != linked_exp_id
                            && exp.places.iter().any(|p| places.contains(p))
                            && exp
                                .promise_meta
                                .as_ref()
                                .is_some_and(|m| m.conflict_key.is_some())
                    })
                    .map(|exp| exp.expectation_id);
                if let Some(conf_id) = conflicting_promise {
                    core.state_mut().contradiction_flags += 1;
                    core.state_mut().principle_beta += 1.0;
                    if core
                        .state_mut()
                        .ledger
                        .record_principle_verdict(false, true)
                    {
                        core.state_mut().recalibration_pending = true;
                    }
                    record_act_refused(
                        core,
                        &stored_thought,
                        &action,
                        "commit_check",
                        format!("refuse: conflicts with promise {}", conf_id.as_u64()),
                        now,
                    )?;
                    continue;
                }

                // Guard 4b (relaxed): a friendly `chat.speak` preamble may
                // always accompany tool acts or precede a `PendingApproval` in the
                // same batch, so the user is never left staring at silence or a bare
                // approval bar. The turn loop still continues on tool receipts and
                // only exits on a step with zero new tool calls (or approval/stop),
                // so an early preamble cannot end the turn prematurely.

                // Guard 5: `[0, 20]` confidence + `1-5` motivation bars & `P_rc` report control (7.4)
                if capability_id.as_str() != "memory.recall"
                    && capability_id.as_str() != "working_memory.update"
                    && capability_id.as_str() != "artifact.read"
                {
                    let (think_val, think_cost, think_dom) = match &last_think_stakes {
                        Some((v, c, d)) => (*v, *c, d.clone()),
                        None => (None, None, None),
                    };
                    let eff_domain = domain.clone().or(think_dom);
                    let dom_offset = eff_domain
                        .as_ref()
                        .and_then(|d| core.state().domain_calibration_offsets.get(d).copied())
                        .unwrap_or(0.0);
                    let c_cal = calibrate_confidence_0_20(confidence_0_20, dom_offset);
                    let p_rc = compute_report_threshold(
                        think_val,
                        think_cost,
                        core.config().certainty_bar,
                        true,
                    );

                    if !turn_allocated && motivation < DEFAULT_SPEAKING_BAR {
                        record_withheld(
                            core,
                            &stored_thought,
                            confidence_0_20,
                            c_cal,
                            core.config().certainty_bar,
                            "below_speaking_bar",
                            now,
                        )?;
                        continue;
                    }

                    let has_explicit_stakes = think_val.is_some() || think_cost.is_some();
                    let existing_ar = core.state().auto_recall_states.get(&request_id).cloned();
                    let should_check_prc =
                        !turn_allocated || has_explicit_stakes || existing_ar.is_some();

                    if should_check_prc && c_cal < p_rc {
                        let is_communicative =
                            is_communicative_capability(core.state(), &capability_id);
                        let mut ar = existing_ar.unwrap_or(AutoRecallTriggerState {
                            active: true,
                            attempt: 0,
                            max_attempts: AUTO_RECALL_MAX_ATTEMPTS,
                            coarser_grain_allowed: false,
                            last_reason: None,
                        });
                        if core.config().auto_recall_enabled
                            && ar.attempt < AUTO_RECALL_MAX_ATTEMPTS
                        {
                            ar.attempt = ar.attempt.saturating_add(1);
                            ar.active = true;
                            ar.max_attempts = AUTO_RECALL_MAX_ATTEMPTS;
                            ar.last_reason = Some("below_p_rc".to_owned());
                            core.state_mut()
                                .auto_recall_states
                                .insert(request_id, ar.clone());
                            core.state_mut()
                                .auto_recall_states
                                .insert(stored_thought.id, ar.clone());

                            let recall_action_seq = core.state().next_action_seq.max(1);
                            let recall_action_id =
                                ActionId::new(format!("act-{recall_action_seq}"));
                            let primary_place = places
                                .first()
                                .cloned()
                                .unwrap_or_else(|| stored_thought.place.clone());
                            let recall_action = Action {
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                action_id: recall_action_id.clone(),
                                capability_id: CapabilityId::new("memory.recall"),
                                places: vec![primary_place.clone()],
                                audience: stored_thought.audience.clone(),
                                origin_actor: stored_thought.origin_actor.clone(),
                                taint: stored_thought.taint,
                                payload: OpaquePayload::from_bytes(b"auto_recall"),
                                correlation_id: None,
                                expected_effect: None,
                                h_act: None,
                                timestamp_ms: now,
                            };
                            let recall_rec = EventRecord::derived_from(
                                &stored_thought,
                                EventKind::Action,
                                now,
                                ActorId::new("soul"),
                                primary_place.clone(),
                                stored_thought.audience.clone(),
                                None,
                                NumericFeatures::default(),
                                recall_action.payload.clone(),
                                Vec::new(),
                                Some(EventDetail::Action {
                                    action_id: recall_action_id,
                                    capability_id: CapabilityId::new("memory.recall"),
                                    h_act: None,
                                    correlation_id: None,
                                }),
                            );
                            let stored_recall_act = append_and_apply(core, recall_rec)?;
                            core.state_mut()
                                .turn_allocated_by_trigger
                                .insert(stored_recall_act.id, turn_allocated);
                            core.state_mut()
                                .auto_recall_states
                                .insert(stored_recall_act.id, ar.clone());
                            let query_ev = used_ids
                                .first()
                                .copied()
                                .or_else(|| causing.as_ref().map(|c| c.id));
                            if let Some(eff) = execute_memory_recall_act(
                                core,
                                &stored_recall_act,
                                &recall_action,
                                query_ev,
                                &primary_place,
                                &people,
                                now,
                                doors,
                            )? {
                                if let Effect::Model { plan, .. } = &eff
                                    && let Some(new_tid) = plan.trigger_event_id
                                {
                                    core.state_mut()
                                        .auto_recall_states
                                        .insert(new_tid, ar.clone());
                                    core.state_mut()
                                        .turn_allocated_by_trigger
                                        .insert(new_tid, turn_allocated);
                                }
                                effects.push(eff);
                            }
                            continue;
                        } else if is_communicative && !ar.coarser_grain_allowed {
                            ar.coarser_grain_allowed = true;
                            ar.active = true;
                            ar.last_reason = Some("coarser_grain_requested".to_owned());
                            core.state_mut()
                                .auto_recall_states
                                .insert(request_id, ar.clone());
                            core.state_mut()
                                .auto_recall_states
                                .insert(stored_thought.id, ar.clone());
                            let mut wake_effects = wake_reasoning_for_event_with_extra(
                                core,
                                &stored_thought,
                                &[request_id],
                                now,
                                doors,
                            )?;
                            effects.append(&mut wake_effects);
                            continue;
                        } else {
                            record_withheld(
                                core,
                                &stored_thought,
                                confidence_0_20,
                                c_cal,
                                p_rc,
                                "below_p_rc",
                                now,
                            )?;
                            continue;
                        }
                    } else if !turn_allocated && c_cal < core.config().certainty_bar {
                        record_withheld(
                            core,
                            &stored_thought,
                            confidence_0_20,
                            c_cal,
                            core.config().certainty_bar,
                            "below_certainty_bar",
                            now,
                        )?;
                        continue;
                    }
                }

                core.state_mut().principle_alpha += 1.0;
                let _ = core
                    .state_mut()
                    .ledger
                    .record_principle_verdict(true, false);

                let mut act_embeddings = Vec::new();
                for &uid in &used_ids {
                    if let Some(m) = core.state().memory_entries.get(&uid) {
                        act_embeddings.extend(m.embeddings.clone());
                    }
                }

                if let Some(eid) = linked_exp_id
                    && let Some(exp) = core.state().expectation_book.expectations.get(&eid)
                    && let Some(dep_id) = exp.promise_meta.as_ref().and_then(|m| m.depends_on)
                    && core.state().expectation_book.is_dependency_open(dep_id)
                {
                    core.state_mut()
                        .expectation_book
                        .deferred_acts
                        .push(DeferredDependentAct {
                            expectation_id: eid,
                            depends_on: dep_id,
                            thought_event_id: stored_thought.id,
                            action,
                            people,
                            stakes: 1.0,
                            act_embeddings,
                            expected_reply_embeddings: Vec::new(),
                        });
                    let dv = EventRecord::derived_from(
                        &stored_thought,
                        EventKind::DoorVerdict,
                        now,
                        ActorId::new("core"),
                        stored_thought.place.clone(),
                        stored_thought.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::DoorVerdict {
                            door: DoorKind::Action,
                            target_event_id: Some(stored_thought.id),
                            rule: "depends_on".to_owned(),
                            verdict: format!("deferred_on:{dep_id}"),
                            removed_ids: Vec::new(),
                        }),
                    );
                    append_and_apply(core, dv)?;
                    continue;
                }

                if let (Some(turn), Some(mut question)) = (&logical_turn, question) {
                    if matches!(
                        doors.action(&mut action.clone()),
                        crate::ports::DoorDecision::Allow
                            | crate::ports::DoorDecision::Strip { .. }
                    ) {
                        question.set(
                            "question_id",
                            crate::mini_json::Value::Str(format!(
                                "{}-question-{}",
                                turn.id,
                                stored_thought.id.as_u64(),
                            )),
                        );
                        turn.record(
                            core,
                            &stored_thought,
                            super::logical::WAIT_QUESTION,
                            question,
                            now,
                        )?;
                    }
                    continue;
                }

                let is_non_comm_tool = !is_communicative_capability(core.state(), &capability_id)
                    && capability_id.as_str() != "working_memory.update";
                let loop_place = wake_snapshot
                    .as_ref()
                    .map_or_else(|| stored_thought.place.clone(), |s| s.wake_place.clone());
                let tool_target = extract_tool_target_key(payload.as_bytes());
                let tool_fp = is_non_comm_tool.then(|| crate::state::ToolCallFingerprint {
                    capability_id: capability_id.clone(),
                    args_hash: crate::blake3::hash(payload.as_bytes()),
                });
                let error_loop_code = is_non_comm_tool
                    .then(|| {
                        core.state()
                            .would_trip_error_doom_loop(&loop_place, &capability_id, &tool_target)
                            .map(str::to_owned)
                    })
                    .flatten();
                // No brake on successful calls. Identical or ping-pong tool
                // calls that previously succeeded (or are still in flight) always
                // dispatch — reading several skills/files in a row is normal work.
                // The only remaining guard stops a capability after >= 5 consecutive
                // identical failing receipts on the same target.
                if tool_fp.is_some()
                    && let Some(err_code) = error_loop_code.as_deref()
                {
                    let recovery_cue = format!(
                        "tool_loop_brake: [doom_loop] stopped '{}' after >= 5 repeated '{}' failures on target '{}' in place '{}'; re-read target or change approach instead of repeating failing edits.",
                        capability_id.as_str(),
                        err_code,
                        tool_target,
                        loop_place.as_str()
                    );
                    record_act_refused_with_reason(
                        core,
                        &stored_thought,
                        &action,
                        "tool_loop_brake",
                        recovery_cue.clone(),
                        Some("tool_loop_brake".to_owned()),
                        Some(recovery_cue),
                        now,
                    )?;
                    continue;
                }

                // Successful-call loop brake for `artifact.read`: identical reads (same
                // hash + same args) repeated >= 3 times are refused with a recovery cue
                // telling the model to advance the cursor or change the query. Different
                // args (e.g. the next offset_bytes) have a different fingerprint and pass.
                if capability_id.as_str() == "artifact.read"
                    && tool_fp.as_ref().is_some_and(|fp| {
                        core.state()
                            .identical_tool_fingerprint_count(&loop_place, fp)
                            >= 3
                    })
                {
                    let recovery_cue = format!(
                        "tool_loop_brake: [artifact_read_loop] stopped identical artifact.read for target '{}' after 3 repeats; use the next_cursor (offset_bytes/offset_line) from the previous slice, a different query, or answer with what you already read.",
                        tool_target
                    );
                    let before_refusal = core.state().last_seq;
                    record_act_refused_with_reason(
                        core,
                        &stored_thought,
                        &action,
                        "tool_loop_brake",
                        recovery_cue.clone(),
                        Some("tool_loop_brake".to_owned()),
                        Some(recovery_cue),
                        now,
                    )?;
                    if let Some(refused_ev) = core
                        .store()
                        .read_after_seq(Some(before_refusal), 16)?
                        .into_iter()
                        .rev()
                        .find(|e| matches!(e.kind, EventKind::Receipt))
                    {
                        let mut wake = wake_reasoning_for_event_with_extra(
                            core,
                            &refused_ev,
                            &[stored_thought.id],
                            now,
                            doors,
                        )?;
                        effects.append(&mut wake);
                    }
                    continue;
                }

                let before_action = core.state().last_seq;
                let mut dispatched = dispatch_action_and_open_predictions(
                    core,
                    &stored_thought,
                    action,
                    &used_ids,
                    &people,
                    linked_exp_id,
                    &act_embeddings,
                    &[],
                    now,
                    doors,
                )?;
                let is_held_pending_approval =
                    core.state().pending_approvals.contains_key(&action_id);
                if let Some(fp) = tool_fp
                    && !is_held_pending_approval
                {
                    core.state_mut().record_tool_fingerprint(&loop_place, fp);
                }
                if let Some(turn) = &logical_turn {
                    super::logical::record_step_action(
                        turn,
                        core,
                        &stored_thought,
                        before_action,
                        &action_id,
                        capability_id.as_str(),
                        speech_role,
                        now,
                    )?;
                }
                effects.append(&mut dispatched);
            }
        }
    }

    let dec = EventRecord::derived_from(
        &stored_thought,
        EventKind::Decision,
        now,
        ActorId::new("core"),
        stored_thought.place.clone(),
        stored_thought.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Decision {
            target_event_id: stored_thought.id,
            outcome: DecisionOutcome::Processed,
            salience: 0.0,
            threshold: 0.0,
            probability: 0.0,
            draw: 0.0,
            reason: None,
            trace: None,
        }),
    );
    append_and_apply(core, dec)?;
    if let Some(turn) = &logical_turn
        && effects.is_empty()
    {
        effects.extend(turn.recover(core, &stored_thought, now, doors)?);
    } else if effects.is_empty() && batch_had_working_memory_update && !batch_had_other_act {
        // Non-logical wakes (scheduled reminders, adapter wakes) have no logical-turn
        // recovery. A model step that only updates working memory must wake again with
        // its receipt so it can produce the visible reply; bounded to avoid a loop.
        let place = stored_thought.place.clone();
        let streak = core
            .state()
            .working_memory_wake_streak
            .get(&place)
            .copied()
            .unwrap_or(0);
        if streak < 2
            && let Some(receipt_ev) = core
                .store()
                .read_after_seq(Some(before_acts_seq), 64)?
                .into_iter()
                .rev()
                .find(|e| e.kind == EventKind::Receipt)
        {
            core.state_mut()
                .working_memory_wake_streak
                .insert(place, streak + 1);
            let mut wake = wake_reasoning_for_event_with_extra(
                core,
                &receipt_ev,
                &[stored_thought.id],
                now,
                doors,
            )?;
            effects.append(&mut wake);
        }
    }
    if !effects.is_empty() || batch_had_other_act {
        core.state_mut()
            .working_memory_wake_streak
            .remove(&stored_thought.place);
    }
    Ok(effects)
}

/// Returns `true` when `capability_id` is a communicative capability according to
/// registered capability descriptors (falling back to well-known conversational names
/// only when no descriptor is registered, e.g. minimal unit tests).
pub(crate) fn is_communicative_capability(
    state: &crate::state::CoreState,
    capability_id: &CapabilityId,
) -> bool {
    state.capability_descriptors.get(capability_id).map_or_else(
        || {
            let s = capability_id.as_str();
            s.contains("chat") || s.contains("reply") || s.contains("message")
        },
        |d| d.flags.communicative,
    )
}

/// Returns `true` when `place` is a dynamic adapter conversation target (for example
/// `wa:dm:<jid>` or `wa:group:<jid>`) whose namespace matches a declared place on the
/// capability (such as `wa:system`), even if no prior inbound message has been recorded
/// in `place_participants` yet.
fn is_dynamic_namespace_place(
    state: &crate::state::CoreState,
    capability_id: &CapabilityId,
    place: &PlaceId,
) -> bool {
    let raw = place.as_str();
    if raw.ends_with(":system") {
        return false;
    }
    let Some((ns, rest)) = raw.split_once(':') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    state
        .capability_descriptors
        .get(capability_id)
        .is_some_and(|d| {
            !d.places.contains(place)
                && d.places.iter().any(|dp| {
                    dp.as_str()
                        .split_once(':')
                        .is_some_and(|(dns, _)| dns == ns)
                })
        })
}

/// Redirects a communicative act addressed only to places that never hosted a conversation
/// (for example an adapter's static system place such as `wa:system`) to the wake's own
/// conversation place, so replies are never swallowed by adapter control places. Acts that
/// already target the wake place, any place with recorded participants, or an explicit
/// dynamic conversation place under a declared adapter namespace (such as `wa:dm:...`)
/// are unchanged.
pub(crate) fn redirect_communicative_places(
    state: &crate::state::CoreState,
    capability_id: &CapabilityId,
    places: Vec<PlaceId>,
    wake_place: &PlaceId,
) -> Vec<PlaceId> {
    let communicative = state
        .capability_descriptors
        .get(capability_id)
        .is_some_and(|d| d.flags.communicative);
    if !communicative
        || places.contains(wake_place)
        || !state.place_participants.contains_key(wake_place)
    {
        return places;
    }
    let none_conversational = places.iter().all(|p| {
        !state.place_participants.contains_key(p)
            && !is_dynamic_namespace_place(state, capability_id, p)
    });
    if none_conversational {
        vec![wake_place.clone()]
    } else {
        places
    }
}

fn centroid_from_about_ids(
    about_ids: &[EventId],
    memories: &std::collections::BTreeMap<EventId, MemoryEntry>,
) -> Option<monoharness_protocol::TaggedEmbedding> {
    let mut target_tag: Option<monoharness_protocol::EmbeddingTag> = None;
    let mut sum: Vec<f64> = Vec::new();
    let mut count = 0_usize;
    for &sid in about_ids {
        let Some(entry) = memories.get(&sid) else {
            continue;
        };
        let Some(emb) = (match &target_tag {
            None => entry.embeddings.first(),
            Some(tag) => entry.embeddings.iter().find(|e| &e.tag == tag),
        }) else {
            continue;
        };
        if target_tag.is_none() {
            target_tag = Some(emb.tag.clone());
            sum.resize(emb.values.len(), 0.0);
        }
        if emb.values.len() == sum.len() {
            for (acc, &v) in sum.iter_mut().zip(emb.values.iter()) {
                *acc += f64::from(v);
            }
            count += 1;
        }
    }
    let tag = target_tag?;
    if count == 0 {
        return None;
    }
    let norm_sq: f64 = sum.iter().map(|v| v * v).sum();
    let inv = if norm_sq > 0.0 && norm_sq.is_finite() {
        1.0 / norm_sq.sqrt()
    } else {
        1.0 / (count as f64)
    };
    Some(monoharness_protocol::TaggedEmbedding {
        tag,
        values: sum.into_iter().map(|v| (v * inv) as f32).collect(),
    })
}

fn clip_utf8_prefix(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

pub(crate) fn extract_tool_target_key(payload: &[u8]) -> String {
    let Ok(raw) = std::str::from_utf8(payload) else {
        return String::new();
    };
    for key in ["path", "file", "job_id", "id", "command", "url"] {
        if let Some(val) = find_json_str_field(raw, key) {
            let norm = val.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                return format!("{key}:{norm}");
            }
        }
    }
    String::new()
}

fn find_json_str_field(json: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let mut offset = 0usize;
    while let Some(pos) = json[offset..].find(&needle) {
        let after_key = &json[offset + pos + needle.len()..];
        let trimmed = after_key.trim_start();
        if let Some(rest) = trimmed.strip_prefix(':') {
            let rest = rest.trim_start();
            if let Some(inner) = rest.strip_prefix('"') {
                let mut out = String::new();
                let mut escaped = false;
                for ch in inner.chars() {
                    if escaped {
                        out.push(ch);
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        return Some(out);
                    } else {
                        out.push(ch);
                    }
                }
            }
        }
        offset += pos + needle.len();
    }
    None
}
