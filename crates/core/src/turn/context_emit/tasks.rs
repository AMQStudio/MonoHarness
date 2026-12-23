//! Classify, task and consolidate plans, and applying a classify result.
use super::*;

fn select_caps_for_scope<S: Store>(
    core: &Core<S>,
    scope: &VisibleScope,
    now: Time,
) -> SelectedToolSet {
    let catalog = core.state().effective_capability_catalog();
    let procs: Vec<ProcedureEntry> = core.state().procedures.values().cloned().collect();
    let proc_ucb_scores = core
        .state()
        .skill_book
        .procedure_ucb_scores(DEFAULT_PROC_UCB_C);
    select_tools_for_context_with_ucb(
        &[],
        &[],
        &catalog,
        &procs,
        &proc_ucb_scores,
        scope,
        now,
        ToolSelectionBudget::default(),
    )
}

/// Segment for task material (an earlier message, a gist source, an episode event), or `None`
/// when the record is not conversation (bookkeeping, empty payload) or is outside `scope`.
pub(in crate::turn) fn task_segment_for<S: Store>(
    core: &Core<S>,
    id: EventId,
    scope: &VisibleScope,
    now: Time,
) -> Result<Option<ContextSegment>, String> {
    let rec = core
        .store()
        .get(id)
        .map_err(|e| format!("task material {id} unreadable: {e}"))?;
    let Some(rec) = rec else {
        return Ok(None);
    };
    let erased = core
        .state()
        .memory_entries
        .get(&rec.id)
        .is_some_and(|m| m.erased);
    if erased
        || rec.payload.is_empty()
        || !matches!(
            rec.kind,
            EventKind::Percept | EventKind::Action | EventKind::Thought
        )
        || !scope.allows_in(Some(&rec.place), &rec.audience, Some(rec.id), now)
    {
        return Ok(None);
    }
    let soul_id = core.state().soul_actor_id.clone();
    let basis = core.state().memory_entries.get(&rec.id).map(|m| m.basis);
    Ok(Some(segment_from_event(
        ContextSlotKind::Task,
        &rec,
        &soul_id,
        basis,
        false,
        "task_material",
    )))
}

/// Builds the classify task for an expectation and its triggering event.
fn classify_task_for<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    exp: &ExpectationRecord,
    now: Time,
) -> Result<ModelTask, String> {
    let is_silence = exp
        .response_spec
        .as_ref()
        .is_some_and(|s| s.is_judged_silence);
    if is_silence {
        let scope = core.state().visible_scope_for(
            trigger.audience.clone(),
            Some(trigger.place.clone()),
            now,
        );
        return match task_segment_for(core, exp.target_event_id, &scope, now)? {
            Some(earlier) => Ok(ModelTask::SilenceReask { earlier }),
            None => Err("the message the soul stayed silent on is not available".to_owned()),
        };
    }
    if exp.condition.trim().is_empty() {
        return Err("classification condition text is empty".to_owned());
    }
    if exp.kind == ExpectKind::Goal {
        Ok(ModelTask::GoalProgress {
            condition: exp.condition.clone(),
        })
    } else {
        Ok(ModelTask::ConditionMet {
            condition: exp.condition.clone(),
        })
    }
}

pub(in crate::turn) fn build_classify_plan<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    exp: &ExpectationRecord,
    now: Time,
    items: Vec<EventId>,
) -> Result<ContextPlan, String> {
    let task = classify_task_for(core, trigger, exp, now)?;
    let commitment = (!matches!(task, ModelTask::SilenceReask { .. })).then_some(exp);
    build_task_plan(core, trigger, task, commitment, now, items)
}

/// Builds a non-reasoning plan carrying `task`, the trigger and (optionally) one commitment.
pub(in crate::turn) fn build_task_plan<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    task: ModelTask,
    commitment: Option<&ExpectationRecord>,
    now: Time,
    items: Vec<EventId>,
) -> Result<ContextPlan, String> {
    if trigger.payload.as_bytes().is_empty() {
        return Err("classification trigger event has empty content".to_owned());
    }
    let scope =
        core.state()
            .visible_scope_for(trigger.audience.clone(), Some(trigger.place.clone()), now);
    if !scope.allows_in(
        Some(&trigger.place),
        &trigger.audience,
        Some(trigger.id),
        now,
    ) {
        return Err("classification trigger event is not visible in scope".to_owned());
    }
    let selected_tools = select_caps_for_scope(core, &scope, now);
    let trigger_seg = Some(trigger_segment(core, trigger));
    let commitments = commitment
        .map(|exp| CommitmentSlotItem {
            expectation_id: exp.expectation_id,
            kind: exp.kind,
            due_ms: exp.due_ms,
            expiry_ms: exp.expiry_ms,
            places: exp.places.clone(),
            people: exp.people.clone(),
            is_fired_or_overdue: exp.due_ms <= now || exp.is_overdue || exp.due_woken,
            condition: exp.condition.clone(),
            estimated_bytes: 96 + exp.condition.len(),
        })
        .into_iter()
        .collect();
    let sections = ContextSections {
        slot_0_anchor: core.state().identity_anchor.clone(),
        slot_0_principles: core.state().principles.clone(),
        static_core_caps: selected_tools.static_core,
        dynamic_caps: selected_tools.dynamic_caps,
        commitments,
        now_ms: now,
        knowledge_cutoff: core.state().knowledge_cutoff.clone(),
        trigger: trigger_seg,
        task: Some(task),
        budget_bytes: core.config().max_context_bytes,
        ..ContextSections::default()
    };
    Ok(ContextPlan {
        trigger_event_id: Some(trigger.id),
        place: Some(trigger.place.clone()),
        visible_scope: Some(scope),
        items,
        sections,
        ..ContextPlan::default()
    })
}

pub(in crate::turn) fn record_classify_refusal<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    now: Time,
    reason: &str,
) -> Result<(), CoreError> {
    let dv = EventRecord::derived_from(
        trigger,
        EventKind::DoorVerdict,
        now,
        ActorId::new("core"),
        trigger.place.clone(),
        trigger.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::DoorVerdict {
            door: DoorKind::Context,
            target_event_id: Some(trigger.id),
            rule: "classify_missing_inputs".to_owned(),
            verdict: format!("refused: {reason}"),
            removed_ids: Vec::new(),
        }),
    );
    append_and_apply(core, dv)?;
    Ok(())
}

pub(in crate::turn) fn build_consolidate_plan<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    place: PlaceId,
    scope: VisibleScope,
    now: Time,
    items: Vec<EventId>,
) -> ContextPlan {
    let selected_tools = select_caps_for_scope(core, &scope, now);
    let working_memory = visible_working_memory(core.state(), &place, &scope, now);
    let trigger_seg = Some(trigger_segment(core, trigger));
    let sections = ContextSections {
        slot_0_anchor: core.state().identity_anchor.clone(),
        slot_0_principles: core.state().principles.clone(),
        static_core_caps: selected_tools.static_core,
        dynamic_caps: selected_tools.dynamic_caps,
        working_memory,
        now_ms: now,
        knowledge_cutoff: core.state().knowledge_cutoff.clone(),
        trigger: trigger_seg,
        budget_bytes: core.config().max_context_bytes,
        ..ContextSections::default()
    };
    ContextPlan {
        trigger_event_id: Some(trigger.id),
        place: Some(place),
        visible_scope: Some(scope),
        items,
        sections,
        ..ContextPlan::default()
    }
}

pub(in crate::turn) fn handle_classify_result<S: Store>(
    core: &mut Core<S>,
    request_id: EventId,
    label: &str,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let Some(pending) = core
        .state_mut()
        .expectation_book
        .pending_classify
        .remove(&request_id)
    else {
        return Ok(Vec::new());
    };
    let positive = is_positive_verdict_label(label);
    let mut effects = Vec::new();
    let trigger_ev = core.store().get(request_id)?;

    match pending {
        PendingClassifyKind::Condition {
            expectation_id,
            similarity,
        } => {
            let verdict_rec = match &trigger_ev {
                Some(ev) => EventRecord::derived_from(
                    ev,
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    ev.place.clone(),
                    ev.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
                None => EventRecord::new_root(
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    PlaceId::new("core:verdict"),
                    Audience::new([core.state().soul_actor_id.clone()]),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
            };
            append_and_apply(core, verdict_rec)?;

            if positive
                && let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                && exp.is_active()
            {
                let to_state = if exp.kind == ExpectKind::Goal {
                    ExpectationLifecycleState::Reached
                } else if exp.kind == ExpectKind::Promise && now > exp.due_ms {
                    ExpectationLifecycleState::KeptLate
                } else {
                    ExpectationLifecycleState::Kept
                };
                let tr = EventRecord::new_root(
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    exp.places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PlaceId::new("core:expectation")),
                    exp.audience.clone(),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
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
                append_and_apply(core, tr)?;
                if to_state == ExpectationLifecycleState::Reached {
                    maybe_extract_procedure_from_goal(core, &exp, &tr_cause_fallback(&exp), now)?;
                }
                if let Some(ev) = &trigger_ev {
                    let cause = if exp.kind == ExpectKind::Monitor || exp.recurrence.is_some() {
                        crate::state::TurnCause::Proactive
                    } else {
                        crate::state::TurnCause::Requested
                    };
                    let mut wake_effects = super::super::logical::start_proactive(
                        core,
                        ev,
                        cause,
                        &[],
                        &[expectation_id],
                        now,
                        doors,
                    )?;
                    effects.append(&mut wake_effects);
                } else {
                    let mut wake_effects = wake_reasoning_for_expectation(core, &exp, now, doors)?;
                    effects.append(&mut wake_effects);
                }
            }
        }
        PendingClassifyKind::SilenceReask { expectation_id } => {
            if let Some(exp) = core
                .state_mut()
                .expectation_book
                .expectations
                .get_mut(&expectation_id)
                && let Some(rs) = &mut exp.response_spec
            {
                rs.awaiting_reask_classify = false;
                rs.pending_reask_event_id = None;
            }
            if positive
                && let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                && exp.is_active()
            {
                let prop = exp
                    .response_spec
                    .as_ref()
                    .and_then(|s| s.silence_sample_propensity)
                    .unwrap_or(1.0);
                let place = exp
                    .places
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PlaceId::new("core:silence"));
                let sj = EventRecord::new_root(
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    place.clone(),
                    exp.audience.clone(),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::SilenceJudged {
                        expectation_id,
                        target_event_id: exp.target_event_id,
                        missed: true,
                        reason: "reask_confirmed".to_owned(),
                        propensity: prop,
                    }),
                );
                append_and_apply(core, sj)?;
                let tr = EventRecord::new_root(
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    place,
                    exp.audience.clone(),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id,
                        action_id: None,
                        h_act: None,
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Failed,
                    }),
                );
                append_and_apply(core, tr)?;
            }
        }
        PendingClassifyKind::GoalAttribution {
            expectation_id,
            similarity,
        } => {
            let verdict_rec = match &trigger_ev {
                Some(ev) => EventRecord::derived_from(
                    ev,
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    ev.place.clone(),
                    ev.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
                None => EventRecord::new_root(
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    PlaceId::new("core:verdict"),
                    Audience::new([core.state().soul_actor_id.clone()]),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
            };
            append_and_apply(core, verdict_rec)?;

            if positive
                && let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                && exp.is_active()
            {
                let link_rec = EventRecord::new_root(
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    exp.places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PlaceId::new("core:goal")),
                    exp.audience.clone(),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationLinked {
                        expectation_id,
                        linked_event_id: request_id,
                        action_id: None,
                    }),
                );
                append_and_apply(core, link_rec)?;

                // Appraise through the gate WITHOUT bypassing it (R-07 Step 3).
                if let Some(ev) = &trigger_ev {
                    let gate = core.state().appraise_percept_record(ev);
                    if gate.outcome == DecisionOutcome::Go {
                        let cause = if exp.kind == ExpectKind::Monitor || exp.recurrence.is_some() {
                            crate::state::TurnCause::Proactive
                        } else {
                            crate::state::TurnCause::Requested
                        };
                        let mut wake_effects = super::super::logical::start_proactive(
                            core,
                            ev,
                            cause,
                            &[],
                            &[expectation_id],
                            now,
                            doors,
                        )?;
                        effects.append(&mut wake_effects);
                    }
                }
            }
        }
        PendingClassifyKind::GistVerification {
            gist_id,
            source_ids,
        } => {
            let norm = label.trim().to_ascii_lowercase();
            let faithful = matches!(
                norm.as_str(),
                "faithful"
                    | "verified"
                    | "supported"
                    | "consistent"
                    | "valid"
                    | "ok"
                    | "true"
                    | "yes"
                    | "confirmed"
            );
            let verdict_rec = EventRecord::new_root(
                EventKind::Verdict,
                now,
                ActorId::new("core"),
                PlaceId::new("core:sleep"),
                Audience::new([core.state().soul_actor_id.clone()]),
                OriginActor::new(core.state().soul_actor_id.clone()),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::Verdict {
                    target_event_id: gist_id,
                    label: if faithful {
                        format!("gist_faithful:{norm}")
                    } else {
                        format!("gist_conflict:{norm}")
                    },
                }),
            );
            let stored_verdict = append_and_apply(core, verdict_rec)?;
            if !faithful {
                let replacement = source_ids.first().copied().unwrap_or(stored_verdict.id);
                core.state_mut().supersede_memory(gist_id, replacement);
            }
        }
    }

    Ok(effects)
}

/// The trigger segment for `trigger`, with its memory basis when one is recorded.
fn trigger_segment<S: Store>(core: &Core<S>, trigger: &EventRecord) -> ContextSegment {
    segment_from_event(
        ContextSlotKind::Trigger,
        trigger,
        &core.state().soul_actor_id,
        core.state()
            .memory_entries
            .get(&trigger.id)
            .map(|m| m.basis),
        false,
        "trigger",
    )
}
