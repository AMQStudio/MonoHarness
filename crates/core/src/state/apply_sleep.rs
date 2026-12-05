//! Memory usage, vector release, verdicts, beliefs, episodes, sleep, and learning projection.

use super::*;

impl CoreState {
    pub(super) fn apply_memory_used_event(&mut self, record: &EventRecord) {
        let mut used = BTreeSet::new();
        for &cid in &record.caused_by {
            used.insert(cid);
        }
        if let Some(EventDetail::MemoryUsed { used_ids }) = &record.detail {
            for &uid in used_ids {
                used.insert(uid);
            }
        }
        for uid in used {
            if let Some(entry) = self.memory_entries.get_mut(&uid) {
                entry.activation.record(record.timestamp_ms);
            }
            for cand in &mut self.memory_candidates {
                if cand.event_id == uid {
                    cand.activation.record(record.timestamp_ms);
                }
            }
        }
    }

    pub(super) fn apply_vector_released_event(&mut self, record: &EventRecord) {
        for &cid in &record.caused_by {
            if let Some(entry) = self.memory_entries.get_mut(&cid) {
                entry.embeddings.clear();
            }
            self.memory_candidates.retain(|c| c.event_id != cid);
        }
        if let Some(EventDetail::Verdict {
            target_event_id, ..
        }) = &record.detail
        {
            if let Some(entry) = self.memory_entries.get_mut(target_event_id) {
                entry.embeddings.clear();
            }
            self.memory_candidates
                .retain(|c| &c.event_id != target_event_id);
        }
        if let Some(EventDetail::VectorReleased { event_id, .. }) = &record.detail {
            if let Some(entry) = self.memory_entries.get_mut(event_id) {
                entry.embeddings.clear();
            }
            self.memory_candidates.retain(|c| &c.event_id != event_id);
        }
    }

    pub(super) fn apply_verdict_event(&mut self, record: &EventRecord) {
        match &record.detail {
        Some(EventDetail::ConditionVerdict {
            expectation_id,
            target_event_id,
            similarity,
            met,
            ..
        }) => {
            self.expectation_book.wake_gate.record_verdict(
                *target_event_id,
                *expectation_id,
                *similarity,
                *met,
            );
            self.expectation_book
                .pending_classify
                .remove(target_event_id);
        }
        Some(EventDetail::CalibrationRecorded { conf_0_20, correct }) => {
            self.ledger.record_calibration_outcome(*conf_0_20, *correct);
            self.calibration_samples = self.ledger.calibration.samples;
            self.calibration_brier_sum = self.ledger.calibration.brier_sum;
        }
        Some(EventDetail::BudgetUpdated { used, limit }) => {
            self.daily_budget_used = *used;
            self.daily_budget_limit = *limit;
            if self.ledger.update_budget(*used, *limit) {
                self.recalibration_pending = true;
            }
        }
        Some(EventDetail::AdaptFeedbackApplied {
            place,
            arm,
            reward,
            is_delayed_one_sided,
            context_hint,
            source_taint,
        }) => {
            let adapt_cfg = self.effective_adapt_config();
            if adapt_cfg.online_adaptation
                && !(*source_taint == Taint::Untrusted
                    && (*reward < 0.0 || *is_delayed_one_sided))
            {
                let st = self.place_adapt.entry(place.clone()).or_default();
                st.record_feedback_at(
                    AdaptFeedback {
                        arm: *arm,
                        reward: *reward,
                        is_delayed_one_sided: *is_delayed_one_sided,
                        context_hint: *context_hint,
                    },
                    &adapt_cfg,
                    Some(record.timestamp_ms),
                    *source_taint,
                );
            }
        }
        Some(EventDetail::SynapticFeedbackApplied {
            place,
            arm,
            reward,
            is_delayed_one_sided,
            context_features,
            context_hint,
            source_taint,
        }) => {
            let adapt_cfg = self.effective_adapt_config();
            if adapt_cfg.online_adaptation
                && !(*source_taint == Taint::Untrusted
                    && (*reward < 0.0 || *is_delayed_one_sided))
            {
                let st = self.place_adapt.entry(place.clone()).or_default();
                st.record_synaptic_feedback_at(
                    *arm,
                    *reward,
                    *is_delayed_one_sided,
                    context_features,
                    *context_hint,
                    &adapt_cfg,
                    Some(record.timestamp_ms),
                    *source_taint,
                );
            }
        }
        _ => {}
        }
    }

    pub(super) fn apply_belief_changed_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::BeliefChanged {
            belief_id,
            claim_key,
            requested_basis,
            basis,
            basis_downgraded,
            source_actor,
            domain,
            source_event_ids,
            taint,
            valid_from_ms,
            valid_to_ms,
            replaced_by,
            alpha_0,
            beta_0,
            is_mind_inference,
        }) = &record.detail
        {
            let log_entry = BeliefLogEntry::BeliefRecorded {
                event_id: if belief_id.as_u64() != 0 {
                    *belief_id
                } else {
                    record.id
                },
                timestamp_ms: record.timestamp_ms,
                seq: record.seq,
                claim_key: claim_key.clone(),
                requested_basis: *requested_basis,
                basis: *basis,
                basis_downgraded: *basis_downgraded,
                source_actor: source_actor.clone(),
                domain: domain.clone(),
                audience: record.audience.clone(),
                source_event_ids: source_event_ids.clone(),
                taint: *taint,
                valid_from_ms: *valid_from_ms,
                valid_to_ms: *valid_to_ms,
                replaced_by: *replaced_by,
                alpha_0: *alpha_0,
                beta_0: *beta_0,
                is_mind_inference: *is_mind_inference,
            };
            self.belief_book.apply_log_entry(log_entry, true);
            if let Some(src) = source_actor
                && *basis == MemoryBasis::Told
                && src != &self.soul_actor_id
            {
                let eid = if belief_id.as_u64() != 0 {
                    *belief_id
                } else {
                    record.id
                };
                self.ledger.record_told_claim(
                    src,
                    eid,
                    claim_key.clone(),
                    record.timestamp_ms,
                );
            }
        }
    }

    pub(super) fn apply_evidence_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::Evidence {
            target_id,
            source_actor,
            domain,
            positive,
            negative,
            is_convention,
            place,
            pattern_id,
            cited_ids,
        }) = &record.detail
        {
            let targets: Vec<EventId> = if cited_ids.is_empty() {
                vec![*target_id]
            } else {
                cited_ids.clone()
            };
            for tid in targets {
                let log_entry = BeliefLogEntry::EvidenceApplied {
                    event_id: record.id,
                    timestamp_ms: record.timestamp_ms,
                    seq: record.seq,
                    target_id: tid,
                    source_actor: source_actor.clone(),
                    domain: domain.clone(),
                    positive: *positive,
                    negative: *negative,
                    is_convention: *is_convention,
                    place: place.clone(),
                    pattern_id: pattern_id.clone(),
                };
                self.belief_book.apply_log_entry(log_entry, true);
                if !*is_convention
                    && let Some(b) = self.belief_book.beliefs.get(&tid)
                    && let Some(orig_src) = &b.source_actor
                    && orig_src != &self.soul_actor_id
                {
                    if *positive > *negative {
                        self.ledger.resolve_told_claim(
                            orig_src,
                            tid,
                            &b.claim_key,
                            true,
                            record.timestamp_ms,
                        );
                    } else if *negative > *positive {
                        self.ledger.resolve_told_claim(
                            orig_src,
                            tid,
                            &b.claim_key,
                            false,
                            record.timestamp_ms,
                        );
                    }
                }
            }
        }
    }

    pub(super) fn apply_episode_closed_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::EpisodeClosed {
            episode_id,
            state_label,
            gist_id,
            superseded_gist_id,
            ..
        }) = &record.detail
        {
            if let Some(old_gist) = superseded_gist_id
                && let Some(new_gist) = gist_id
            {
                self.supersede_memory(*old_gist, *new_gist);
            }
            if let Some(parsed) = EpisodeState::parse(state_label) {
                if let Some(ep) = self.episode_book.episodes.get_mut(episode_id) {
                    ep.state = parsed;
                }
                if matches!(parsed, EpisodeState::Provisional | EpisodeState::Sealed)
                    && let Some(gid) = gist_id
                {
                    self.episode_book
                        .mark_episode_consolidated(*episode_id, *gid);
                }
            }
            self.unconsolidated_count = self.episode_book.unconsolidated_events.len();
        }
    }

    pub(super) fn apply_sleep_run_event(&mut self, record: &EventRecord) {
        match &record.detail {
        Some(EventDetail::SleepRun {
            completed: false, ..
        }) => {
            self.last_sleep_seq = record.seq;
        }
        _ => {
            self.pending_sleep_run = None;
            self.last_sleep_ms = Some(record.timestamp_ms);
            self.last_sleep_seq = record.seq;
            self.anchor_check_pending_post_sleep = true;
            self.unconsolidated_count = self.episode_book.unconsolidated_events.len();
        }
        }
    }

    pub(super) fn apply_learning_change_event(&mut self, record: &EventRecord) {
        match &record.detail {
        Some(EventDetail::LessonRecorded {
            lesson_id,
            pattern,
            failure_signature,
            failure_ids,
            contrastive_success_ids,
            domain,
        }) => {
            if !self.skill_book.lessons.contains_key(lesson_id) {
                let _ = self.skill_book.record_consolidated_lesson(
                    crate::consolidation::RecordLessonParams {
                        lesson_id: Some(*lesson_id),
                        pattern: pattern.clone(),
                        failure_signature: failure_signature.clone(),
                        failure_ids: failure_ids.clone(),
                        contrastive_success_ids: contrastive_success_ids.clone(),
                        domain: domain.clone(),
                        audience: record.audience.clone(),
                        taint: record.taint,
                        now_ms: record.timestamp_ms,
                    },
                );
            }
        }
        Some(EventDetail::ProcedureUpdated {
            procedure_id,
            name,
            steps,
            required_cap_ids,
            capability_schema_hash,
            domain,
            state_code,
            reason,
        }) => {
            let parsed_state = ProcedureLifecycleState::from_code(*state_code)
                .unwrap_or(ProcedureLifecycleState::Active);
            if let Some(existing) = self.skill_book.procedures.get_mut(procedure_id) {
                existing.state = parsed_state;
                if reason.is_some() {
                    existing.retired_reason = reason.clone();
                }
                if parsed_state == ProcedureLifecycleState::Retired
                    && existing.retired_at_ms.is_none()
                {
                    existing.retired_at_ms = Some(record.timestamp_ms);
                }
                existing.updated_at_ms = record.timestamp_ms;
                self.procedures
                    .insert(*procedure_id, existing.to_context_entry());
            } else {
                let tp = TrackedProcedure {
                    procedure_id: *procedure_id,
                    name: name.clone(),
                    steps: steps.clone(),
                    required_cap_ids: required_cap_ids.clone(),
                    capability_schema_hash: capability_schema_hash.clone(),
                    domain: domain.clone(),
                    places: Vec::new(),
                    actors: Vec::new(),
                    audience: record.audience.clone(),
                    owner_signed: false,
                    embedding: None,
                    source_goal_id: None,
                    source_event_ids: record.caused_by.clone(),
                    taint: record.taint,
                    state: parsed_state,
                    retired_reason: reason.clone(),
                    retired_at_ms: (parsed_state == ProcedureLifecycleState::Retired)
                        .then_some(record.timestamp_ms),
                    created_at_ms: record.timestamp_ms,
                    updated_at_ms: record.timestamp_ms,
                    alpha: 1.0,
                    beta: 1.0,
                    trial_count: 0,
                    success_count: 0,
                    cusum_baseline_p0: None,
                    cusum_stat: 0.0,
                    warn_count: 0,
                };
                self.procedures.insert(*procedure_id, tp.to_context_entry());
                self.skill_book.procedures.insert(*procedure_id, tp);
            }
        }
        _ => {}
        }
    }
}
