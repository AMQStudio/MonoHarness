//! Action, receipt, expectation, body-state, and actor-facts state projection.

use super::*;

impl CoreState {
    pub(super) fn apply_action_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::Action {
            action_id,
            capability_id,
            ..
        }) = &record.detail
        {
            self.in_flight_actions.insert(
                action_id.clone(),
                InFlightAction {
                    action_id: action_id.clone(),
                    capability_id: capability_id.clone(),
                    places: vec![record.place.clone()],
                    dispatched_at_ms: record.timestamp_ms,
                    event_id: record.id,
                },
            );
            self.next_action_seq = self.next_action_seq.saturating_add(1).max(1);
            if capability_id.as_str() != "memory.recall"
                && capability_id.as_str() != "working_memory.update"
                && capability_id.as_str() != "artifact.read"
            {
                let count = self
                    .consecutive_automated_turns_by_place
                    .entry(record.place.clone())
                    .or_insert(0);
                *count = count.saturating_add(1);
            }
        }
        if record.id.as_u64() != 0 {
            self.event_authors
                .insert(record.id, self.soul_actor_id.clone());
            self.active_chains.insert(record.id);
        }
        for &cid in &record.caused_by {
            self.active_chains.insert(cid);
        }
        self.place_presence
            .entry(record.place.clone())
            .or_default()
            .record(record.timestamp_ms);
        self.record_talk_turn(&record.place, record.timestamp_ms, true);
        for recipient in record
            .audience
            .members
            .iter()
            .filter(|a| *a != &self.soul_actor_id)
        {
            self.actor_exchanges
                .entry(recipient.clone())
                .or_default()
                .record(record.timestamp_ms);
        }
    }

    pub(super) fn apply_receipt_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::Receipt {
            action_id,
            capability_id,
            outcome,
            reason_code,
            detail,
            termination_reason,
            progress,
            delivered_units,
            h_act,
        }) = &record.detail
        {
            // A refusal recorded by the core itself (door or guard) has no `Action`
            // event, so the id it used must still be consumed: otherwise the next real
            // action is allocated the same id and its receipt is a duplicate.
            if !self.in_flight_actions.contains_key(action_id)
                && let Some(n) = action_id
                    .as_str()
                    .strip_prefix("act-")
                    .and_then(|n| n.parse::<u64>().ok())
            {
                self.next_action_seq = self.next_action_seq.max(n.saturating_add(1));
            }
            let receipt = Receipt {
                action_id: action_id.clone(),
                capability_id: capability_id.clone(),
                outcome: *outcome,
                reason_code: reason_code.clone(),
                detail: detail.clone(),
                termination_reason: *termination_reason,
                progress: *progress,
                delivered_units: *delivered_units,
                h_act: h_act.clone(),
                timestamp_ms: record.timestamp_ms,
            };
            if *outcome == ReceiptOutcome::Held {
                self.in_flight_actions.remove(action_id);
                self.pending_approvals.insert(
                    action_id.clone(),
                    PendingApprovalEntry {
                        action_id: action_id.clone(),
                        capability_id: capability_id.clone(),
                        h_act: h_act.clone(),
                        held_at_ms: record.timestamp_ms,
                    },
                );
                self.push_receipt_cue(format!(
                    "held:{}:{}",
                    capability_id.as_str(),
                    action_id.as_str()
                ));
            } else {
                let latency_ms = self.in_flight_actions.get(action_id).map(|inflight| {
                    record
                        .timestamp_ms
                        .as_millis()
                        .saturating_sub(inflight.dispatched_at_ms.as_millis())
                });
                if let Some(elapsed) = latency_ms {
                    if *outcome == ReceiptOutcome::Done {
                        self.reliability_alpha += 1.0;
                        self.latency_samples_ms.push(elapsed);
                        if self.latency_samples_ms.len() > 64 {
                            let drain = self.latency_samples_ms.len() - 64;
                            self.latency_samples_ms.drain(0..drain);
                        }
                    } else if *outcome == ReceiptOutcome::Refused {
                        self.reliability_beta += 1.0;
                        let detail_snippet = String::from_utf8_lossy(record.payload.as_bytes());
                        let trimmed = detail_snippet.trim();
                        let cue = if trimmed.is_empty() {
                            format!("refused:{}:{}", capability_id.as_str(), action_id.as_str())
                        } else {
                            let capped: String = trimmed.chars().take(240).collect();
                            format!(
                                "refused:{}:{}:{}",
                                capability_id.as_str(),
                                action_id.as_str(),
                                capped
                            )
                        };
                        self.push_receipt_cue(cue);
                    } else if *outcome == ReceiptOutcome::Failed {
                        let non_fault = matches!(
                            termination_reason,
                            Some(
                                TerminationReason::PreemptedExternal
                                    | TerminationReason::CanceledByCore
                            )
                        );
                        if !non_fault {
                            self.reliability_beta += 1.0;
                            let detail_snippet = String::from_utf8_lossy(record.payload.as_bytes());
                            let trimmed = detail_snippet.trim();
                            if !trimmed.is_empty() {
                                let capped: String = trimmed.chars().take(240).collect();
                                self.push_receipt_cue(format!(
                                    "failed:{}:{}:{}",
                                    capability_id.as_str(),
                                    action_id.as_str(),
                                    capped
                                ));
                            }
                        }
                    }
                } else if *outcome == ReceiptOutcome::Refused
                    && reason_code.as_deref() == Some("tool_loop_brake")
                {
                    let cue = detail
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            format!(
                                "tool_loop_brake:{}:{}",
                                capability_id.as_str(),
                                action_id.as_str()
                            )
                        });
                    self.push_receipt_cue(cue);
                }
                // Core/Valve guard refusals (actor `core`) never reached a body, so they
                // say nothing about the capability's health and must not degrade it.
                let gate_refusal = record.actor.as_str() == "core";
                let non_fault = matches!(
                    termination_reason,
                    Some(TerminationReason::PreemptedExternal | TerminationReason::CanceledByCore)
                );
                if !self.terminal_receipts.contains_key(action_id) {
                    if !gate_refusal
                        && let Some(full_text) =
                            format_receipt_text(reason_code.as_deref(), detail.as_deref())
                        && full_text.len() > RECEIPT_SPILLOVER_THRESHOLD_BYTES
                    {
                        let spill = build_receipt_spillover(&full_text);
                        let mut source_event_ids = Vec::with_capacity(1 + record.caused_by.len());
                        if record.id.as_u64() != 0 {
                            source_event_ids.push(record.id);
                        }
                        source_event_ids.extend(record.caused_by.iter().copied());
                        self.store_receipt_artifact(ReceiptArtifact {
                            hash_hex: spill.hash_hex,
                            capability_id: capability_id.clone(),
                            action_id: action_id.clone(),
                            audience: record.audience.clone(),
                            taint: record.taint,
                            total_bytes: spill.total_bytes,
                            total_lines: spill.total_lines,
                            content: spill.stored_content,
                            created_at_ms: record.timestamp_ms,
                            source_event_ids,
                        });
                    }
                    if !gate_refusal && !non_fault {
                        self.record_sim_outcome_from_receipt(
                            record,
                            capability_id,
                            *outcome,
                            reason_code.as_deref(),
                            detail.as_deref(),
                        );
                    }
                    let status_changed = !gate_refusal
                        && self.ledger.record_capability_receipt(
                            capability_id.clone(),
                            *outcome,
                            *termination_reason,
                            latency_ms,
                            record.timestamp_ms,
                        );
                    if status_changed {
                        self.recalibration_pending = true;
                    }
                    if let Some(&proc_id) = self.procedure_links.get(action_id) {
                        self.skill_book.monitor_procedure_outcome(
                            proc_id,
                            *outcome,
                            *termination_reason,
                            record.timestamp_ms,
                        );
                        if let Some(tp) = self.skill_book.procedures.get(&proc_id) {
                            self.procedures.insert(proc_id, tp.to_context_entry());
                        }
                    }
                    self.in_flight_actions.remove(action_id);
                    self.pending_approvals.remove(action_id);
                    self.terminal_receipts.insert(action_id.clone(), receipt);
                }
            }
        }
    }

    fn record_sim_outcome_from_receipt(
        &mut self,
        record: &EventRecord,
        capability_id: &CapabilityId,
        outcome: ReceiptOutcome,
        reason_code: Option<&str>,
        detail: Option<&str>,
    ) {
        let source_event_id = (record.id.as_u64() != 0).then_some(record.id);
        match outcome {
            ReceiptOutcome::Failed | ReceiptOutcome::Refused => {
                let rc_suffix = reason_code
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        detail
                            .and_then(|d| d.lines().find(|l| !l.trim().is_empty()))
                            .map(str::trim)
                    })
                    .unwrap_or(if outcome == ReceiptOutcome::Refused {
                        "refused"
                    } else {
                        "failed"
                    });
                let rc_capped: String = rc_suffix.chars().take(96).collect();
                let root_cause = format!("{}: {rc_capped}", capability_id.as_str());
                let detail_line = detail
                    .and_then(|d| d.lines().find(|l| !l.trim().is_empty()))
                    .map(str::trim)
                    .unwrap_or("");
                let what = if detail_line.is_empty() {
                    format!("{} ({rc_capped})", capability_id.as_str())
                } else {
                    let d_cap: String = detail_line.chars().take(160).collect();
                    format!("{} failed ({rc_capped}): {d_cap}", capability_id.as_str())
                };
                self.skill_book.record_sim_attempt(RecordSimAttemptParams {
                    problem_id: source_event_id,
                    root_cause,
                    domain: None,
                    capability_id: Some(capability_id.clone()),
                    audience: record.audience.clone(),
                    taint: record.taint,
                    what,
                    predicted: None,
                    outcome: if outcome == ReceiptOutcome::Refused {
                        SimAttemptOutcome::Rejected
                    } else {
                        SimAttemptOutcome::Failed
                    },
                    accepted: false,
                    model_condition: SimModelCondition::Universal,
                    embedding: None,
                    source_event_id,
                    timestamp_ms: record.timestamp_ms,
                });
            }
            ReceiptOutcome::Done => {
                let pending_root_cause = self
                    .skill_book
                    .sim_problems
                    .values()
                    .filter(|e| {
                        e.capability_id.as_ref() == Some(capability_id)
                            && e.audience == record.audience
                            && e.attempts.last().is_some_and(|a| !a.accepted)
                    })
                    .max_by_key(|e| (e.updated_at_ms.as_millis(), e.problem_id.as_u64()))
                    .map(|e| e.root_cause.clone());
                if let Some(root_cause) = pending_root_cause {
                    let detail_line = detail
                        .and_then(|d| d.lines().find(|l| !l.trim().is_empty()))
                        .map(str::trim)
                        .unwrap_or("succeeded");
                    let d_cap: String = detail_line.chars().take(160).collect();
                    let what = format!("{} recovered: {d_cap}", capability_id.as_str());
                    self.skill_book.record_sim_attempt(RecordSimAttemptParams {
                        problem_id: None,
                        root_cause,
                        domain: None,
                        capability_id: Some(capability_id.clone()),
                        audience: record.audience.clone(),
                        taint: record.taint,
                        what,
                        predicted: None,
                        outcome: SimAttemptOutcome::Succeeded,
                        accepted: true,
                        model_condition: SimModelCondition::Universal,
                        embedding: None,
                        source_event_id,
                        timestamp_ms: record.timestamp_ms,
                    });
                }
            }
            ReceiptOutcome::Held | ReceiptOutcome::Unknown => {}
        }
    }

    pub(super) fn apply_expectation_opened_event(&mut self, record: &EventRecord) {
        match &record.detail {
            Some(EventDetail::ExpectationOpened {
                expectation_id,
                target_event_id,
                kind: ExpectKind::Wait,
                place,
                sender,
                medium,
                due_ms,
                ..
            }) => {
                self.open_waits.insert(
                    *expectation_id,
                    OpenWait {
                        expectation_id: *expectation_id,
                        target_event_id: *target_event_id,
                        place: place.clone(),
                        sender: sender.clone(),
                        medium: medium.clone(),
                        audience: record.audience.clone(),
                        opened_at_ms: record.timestamp_ms,
                        due_ms: *due_ms,
                    },
                );
            }
            Some(EventDetail::ExpectationRecordOpened { .. }) => {
                self.apply_expectation_record_opened(record);
            }
            _ => {}
        }
    }

    fn apply_expectation_record_opened(&mut self, record: &EventRecord) {
        if let Some(EventDetail::ExpectationRecordOpened {
            expectation_id,
            origin_event_id,
            target_event_id,
            kind,
            places,
            people,
            domain,
            condition,
            condition_embeddings,
            due_ms,
            expiry_ms,
            recurrence,
            promise_meta,
            urgency_weight,
            action_id,
            capability_id,
            channel,
            lat_min_ms,
            lat_max_ms,
            delta_pred,
            sigma_channel,
            correlation_id,
            declared_sensor,
            act_embeddings,
            expected_reply_embeddings,
            is_judged_silence,
            silence_propensity,
            silence_sender,
            stakes,
            medium,
            about_ids,
            accept_done_receipt,
            expected_latency_ms,
        }) = &record.detail
        {
            let effect_spec = if *kind == ExpectKind::Effect {
                Some(EffectPredictionSpec {
                    action_id: action_id.clone().unwrap_or_else(|| ActionId::new("")),
                    capability_id: capability_id
                        .clone()
                        .unwrap_or_else(|| CapabilityId::new("")),
                    channel: channel.clone().unwrap_or_else(|| ChannelId::new("default")),
                    lat_min_ms: *lat_min_ms,
                    lat_max_ms: *lat_max_ms,
                    delta_pred: delta_pred.unwrap_or(0.0),
                    sigma_channel: sigma_channel.unwrap_or(0.0),
                    correlation_id: correlation_id.clone(),
                    declared_sensor: *declared_sensor,
                })
            } else {
                None
            };
            let response_spec = if *kind == ExpectKind::Response {
                Some(ResponsePredictionSpec {
                    action_id: action_id.clone(),
                    medium: medium.clone().unwrap_or_else(|| ChannelId::new("chat")),
                    addressees: people.clone(),
                    accept_done_receipt: *accept_done_receipt,
                    act_embeddings: act_embeddings.clone(),
                    expected_reply_embeddings: expected_reply_embeddings.clone(),
                    is_judged_silence: *is_judged_silence,
                    silence_sample_propensity: *silence_propensity,
                    silence_sender: silence_sender.clone(),
                    awaiting_reask_classify: false,
                    pending_reask_event_id: None,
                    stakes: *stakes,
                    expected_latency_ms: *expected_latency_ms,
                })
            } else {
                None
            };
            let monitor_spec = if *kind == ExpectKind::Monitor {
                Some(MonitorState::default())
            } else {
                None
            };
            let rec = ExpectationRecord {
                expectation_id: *expectation_id,
                origin_event_id: *origin_event_id,
                target_event_id: *target_event_id,
                kind: *kind,
                state: ExpectationLifecycleState::Open,
                version: 1,
                places: places.clone(),
                people: people.clone(),
                audience: record.audience.clone(),
                domain: domain.clone(),
                condition: condition.clone(),
                condition_embeddings: condition_embeddings.clone(),
                about_ids: about_ids.clone(),
                created_at_ms: record.timestamp_ms,
                updated_at_ms: record.timestamp_ms,
                due_ms: *due_ms,
                expiry_ms: *expiry_ms,
                recurrence: recurrence.clone(),
                promise_meta: promise_meta.clone(),
                urgency_weight: *urgency_weight,
                is_overdue: *due_ms <= record.timestamp_ms && *kind == ExpectKind::Promise,
                due_woken: false,
                retry_count: 0,
                next_retry_at_ms: None,
                retry_action: None,
                last_action_id: action_id.clone(),
                last_capability_id: capability_id.clone(),
                last_h_act: None,
                delivered_units: None,
                termination_reason: None,
                approval_prompt_emitted: false,
                effect_spec,
                response_spec,
                monitor_spec,
                goal_chain_ids: if *kind == ExpectKind::Goal {
                    let mut ids = vec![*expectation_id, *target_event_id];
                    for &aid in about_ids {
                        if !ids.contains(&aid) {
                            ids.push(aid);
                        }
                    }
                    ids
                } else {
                    Vec::new()
                },
                linked_action_ids: action_id.iter().cloned().collect(),
                linked_expectation_id: None,
            };
            let id = *expectation_id;
            self.expectation_book.expectations.insert(id, rec);
            self.sync_expectation_entry(id);
        }
    }

    pub(super) fn apply_expectation_changed_event(&mut self, record: &EventRecord) {
        match &record.detail {
            Some(EventDetail::ExpectationTransition { .. }) => {
                self.apply_expectation_transition(record);
            }
            Some(EventDetail::ExpectationRevised {
                expectation_id,
                new_version,
                condition,
                due_ms,
                expiry_ms,
                places,
                people,
                domain,
                ..
            }) => {
                if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                    exp.version = *new_version;
                    exp.updated_at_ms = record.timestamp_ms;
                    if let Some(cond) = condition {
                        exp.condition = cond.clone();
                    }
                    if let Some(due) = due_ms {
                        exp.due_ms = *due;
                        exp.due_woken = false;
                        exp.is_overdue = *due <= record.timestamp_ms;
                    }
                    if let Some(expiry) = expiry_ms {
                        exp.expiry_ms = *expiry;
                    }
                    if !places.is_empty() {
                        exp.places = places.clone();
                    }
                    if !people.is_empty() {
                        exp.people = people.clone();
                    }
                    if domain.is_some() {
                        exp.domain = domain.clone();
                    }
                }
                self.sync_expectation_entry(*expectation_id);
            }
            Some(EventDetail::ExpectationRetryScheduled {
                expectation_id,
                action_id,
                retry_count,
                next_retry_at_ms,
            }) => {
                if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                    exp.last_action_id = Some(action_id.clone());
                    exp.retry_count = *retry_count;
                    exp.next_retry_at_ms = Some(*next_retry_at_ms);
                    exp.updated_at_ms = record.timestamp_ms;
                }
            }
            Some(EventDetail::MonitorFired {
                expectation_id,
                fired_at_ms,
                next_due_ms,
                coalesced,
                skipped_slots,
            }) => {
                if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                    exp.due_ms = *next_due_ms;
                    exp.updated_at_ms = record.timestamp_ms;
                    let ms = exp.monitor_spec.get_or_insert_with(MonitorState::default);
                    if *coalesced || *skipped_slots == 0 {
                        ms.last_fired_ms = Some(*fired_at_ms);
                        if *coalesced {
                            ms.catchup_fired_count = ms.catchup_fired_count.saturating_add(1);
                        }
                    }
                    ms.skipped_slots = ms.skipped_slots.saturating_add(*skipped_slots);
                }
                self.sync_expectation_entry(*expectation_id);
            }
            Some(EventDetail::ExpectationLinked {
                expectation_id,
                linked_event_id,
                action_id,
            }) => {
                if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                    if !exp.goal_chain_ids.contains(linked_event_id) {
                        exp.goal_chain_ids.push(*linked_event_id);
                    }
                    if let Some(aid) = action_id
                        && !exp.linked_action_ids.contains(aid)
                    {
                        exp.linked_action_ids.push(aid.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn apply_expectation_transition(&mut self, record: &EventRecord) {
        if let Some(EventDetail::ExpectationTransition {
            expectation_id,
            action_id,
            h_act,
            to_state,
            ..
        }) = &record.detail
        {
            if let Some(aid) = action_id
                && matches!(
                    to_state,
                    ExpectationLifecycleState::Approved
                        | ExpectationLifecycleState::Rejected
                        | ExpectationLifecycleState::Cancelled
                        | ExpectationLifecycleState::Expired
                )
            {
                self.pending_approvals.remove(aid);
            }
            if let Some(exp) = self.expectation_book.expectations.get_mut(expectation_id) {
                exp.state = *to_state;
                exp.updated_at_ms = record.timestamp_ms;
                if let Some(aid) = action_id {
                    exp.last_action_id = Some(aid.clone());
                }
                if let Some(h) = h_act {
                    exp.last_h_act = Some(h.clone());
                }
                if *to_state == ExpectationLifecycleState::PendingApproval {
                    exp.kind = ExpectKind::PendingApproval;
                    exp.approval_prompt_emitted = true;
                    exp.next_retry_at_ms = None;
                }
                if is_terminal_state(*to_state) {
                    exp.next_retry_at_ms = None;
                    exp.retry_action = None;
                    if exp.kind == ExpectKind::Response
                        && let Some(rs) = &exp.response_spec
                    {
                        let elapsed = record.timestamp_ms.saturating_sub_ms(exp.created_at_ms);
                        let place = exp
                            .places
                            .first()
                            .cloned()
                            .unwrap_or_else(|| record.place.clone());
                        match to_state {
                            ExpectationLifecycleState::Answered => {
                                self.expectation_book.response_latency.observe_response(
                                    &place,
                                    &rs.medium,
                                    elapsed,
                                    DEFAULT_LATENCY_DECAY_RHO,
                                );
                            }
                            ExpectationLifecycleState::Expired
                            | ExpectationLifecycleState::Failed => {
                                self.expectation_book.response_latency.observe_censored(
                                    &place,
                                    &rs.medium,
                                    elapsed,
                                    DEFAULT_LATENCY_DECAY_RHO,
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
            self.sync_expectation_entry(*expectation_id);

            if is_terminal_state(*to_state) {
                self.open_promises.remove(expectation_id);
                self.open_waits.remove(expectation_id);
            }
        }
    }

    pub(super) fn apply_body_state_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::BodyCapabilities {
            body_id,
            status,
            capabilities,
        }) = &record.detail
        {
            self.body_states.insert(body_id.clone(), *status);
            for cap in capabilities {
                let merged_desc = match self.capability_descriptors.get_mut(&cap.id) {
                    Some(existing) => {
                        merge_capability_descriptor(existing, cap);
                        existing.clone()
                    }
                    None => {
                        let mut fresh = cap.clone();
                        fresh.places.sort();
                        fresh.places.dedup();
                        self.capability_descriptors
                            .insert(cap.id.clone(), fresh.clone());
                        fresh
                    }
                };
                let pin_static = merged_desc.flags.pin_static_core;
                self.capability_catalog
                    .entry(cap.id.clone())
                    .and_modify(|e| {
                        e.descriptor = merged_desc.clone();
                        e.active = true;
                        if pin_static {
                            e.is_static_core = true;
                            e.owner_signed = true;
                        }
                    })
                    .or_insert_with(|| CapabilityCatalogEntry {
                        descriptor: merged_desc,
                        is_static_core: pin_static,
                        owner_signed: pin_static,
                        active: true,
                        audience: Audience::default(),
                        embedding: None,
                    });
            }
            let retired_ids = self.skill_book.invalidate_procedures_on_schema_change(
                Some(body_id),
                &self.capability_catalog,
                record.timestamp_ms,
            );
            for pid in retired_ids {
                if let Some(tp) = self.skill_book.procedures.get(&pid) {
                    self.procedures.insert(pid, tp.to_context_entry());
                }
            }
            self.recalibration_pending = true;
        } else if let Ok(status) = snapshot::parse_body_status(record.payload.as_bytes()) {
            let body_id = BodyId::new(record.actor.as_str());
            self.body_states.insert(body_id, status);
            self.recalibration_pending = true;
        }
    }

    pub(super) fn apply_actor_facts_event(&mut self, record: &EventRecord) {
        if let Ok(entry) = snapshot::decode_actor_facts(record.payload.as_bytes()) {
            self.belief_book
                .set_actor_prior(record.actor.clone(), entry.alpha_0, entry.beta_0);
            self.ledger.set_actor_facts(
                record.actor.clone(),
                entry.alpha_0,
                entry.beta_0,
                entry.trusted_origin,
            );
            self.actor_facts.insert(record.actor.clone(), entry);
        }
    }
}
