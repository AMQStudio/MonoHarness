//! Percept appraisal, decision projection, and completed-percept state updates.

use super::*;

impl CoreState {
    /// Evaluates the V2 Neural Cognitive Controller gate for a recorded `Percept` event WITHOUT
    /// mutating `self` (strictly reading pre-event `VisibleScope`-filtered state).
    #[must_use]
    pub fn appraise_percept_record(
        &self,
        percept: &EventRecord,
        config: &CoreConfig,
        model: Option<&NeuralModel>,
        backlog_queue_depth: usize,
    ) -> GateOutcome {
        let (addressees, named, reply_to, embeddings, peer_expertise_margin) = match &percept.detail {
            Some(EventDetail::PerceptMeta {
                addressees,
                named,
                reply_to,
                embeddings,
                peer_expertise_margin,
                ..
            }) => (
                addressees.as_slice(),
                named.as_slice(),
                *reply_to,
                embeddings.as_slice(),
                *peer_expertise_margin,
            ),
            _ => (
                &[][..],
                &[][..],
                percept.caused_by.first().copied(),
                &[][..],
                None,
            ),
        };

        let visible_scope = self.visible_scope_for(
            percept.audience.clone(),
            Some(percept.place.clone()),
            percept.timestamp_ms,
        );

        let commitments = self.evaluate_percept_commitments(
            percept,
            &visible_scope,
            addressees,
            reply_to,
            embeddings,
        );

        let mut synthetic_percept = Percept::minimal(
            percept.actor.clone(),
            percept.place.clone(),
            percept.audience.clone(),
            percept.timestamp_ms,
            percept.payload.clone(),
        );
        synthetic_percept.taint = percept.taint;
        synthetic_percept.origin_actor = Some(percept.origin_actor.clone());
        synthetic_percept.addressees = addressees.to_vec();
        synthetic_percept.named = named.to_vec();
        synthetic_percept.reply_to = reply_to;
        synthetic_percept.embeddings = embeddings.to_vec();
        synthetic_percept.f_modal = percept.numeric_features.f_modal;
        synthetic_percept.dialogue_act_gap = percept.numeric_features.dialogue_act_gap;
        synthetic_percept.peer_expertise_margin = peer_expertise_margin;

        let x_num = extract_features_v3_from_state(
            self,
            &synthetic_percept,
            percept.timestamp_ms,
            backlog_queue_depth,
        );
        let d_emb = model.map_or(256, |m| m.config.d_in_emb);
        let e_256 = match model {
            Some(m) => extract_embedding_for_model_config(&synthetic_percept, &m.config),
            None => extract_embedding_for_model(&synthetic_percept, d_emb),
        };
        let h_dim = model.map_or(DEFAULT_H_DIM, |m| m.config.h_dim);
        let h_prev = self
            .place_memory
            .get(&percept.place)
            .filter(|v| v.len() == h_dim)
            .cloned()
            .unwrap_or_else(|| vec![0.0_f32; h_dim]);
        let h_actor_prev = model.and_then(|m| {
            if m.config.h_actor_dim > 0 {
                Some(self.get_actor_memory(
                    &percept.place,
                    &percept.audience,
                    &percept.actor,
                    m.config.h_actor_dim,
                ))
            } else {
                None
            }
        });
        let adapt_cfg = config.effective_adapt_config();
        let decayed_adapt = self
            .place_adapt
            .get(&percept.place)
            .map(|st| st.decayed_at(percept.timestamp_ms, &adapt_cfg));

        decide_gate_with_actor(
            self.draw_key(percept.id),
            config,
            model,
            &e_256,
            &x_num,
            &h_prev,
            h_actor_prev.as_deref(),
            decayed_adapt.as_ref(),
            commitments,
        )
    }


    fn evaluate_percept_commitments(
        &self,
        percept: &EventRecord,
        visible_scope: &VisibleScope,
        addressees: &[ActorId],
        reply_to: Option<EventId>,
        embeddings: &[monoharness_protocol::TaggedEmbedding],
    ) -> CommitmentInputs {
        let deg_soul = percept
            .numeric_features
            .deg_soul
            .or_else(|| {
                percept
                    .numeric_features
                    .orient
                    .iter()
                    .find(|o| o.actor == self.soul_actor_id)
                    .map(|o| o.score)
            })
            .unwrap_or(0.0);

        let turn_allocated = (f64::from(deg_soul) >= DEFAULT_DEG_ALLOC_THRESHOLD
            || addressees.contains(&self.soul_actor_id))
            && !self.is_peer_turn_allocation_suppressed(&percept.actor, &percept.place);
        let answers_cue = self.expectation_cues.iter().any(|c| {
            c.answers_event
                && visible_scope.allows(&c.audience, c.expectation_id, percept.timestamp_ms)
        });
        let answers_response = self
            .expectation_book
            .matches_any_response_prediction(percept, &self.soul_actor_id, reply_to)
            .is_some();
        let matches_goal = self.expectation_book.matches_goal_chain(percept).is_some();
        let matches_upper_condition =
            self.expectation_book
                .wake_gate
                .wake_gate_hi
                .is_some_and(|hi| {
                    self.expectation_book.expectations.values().any(|exp| {
                        exp.is_active()
                            && !exp.condition_embeddings.is_empty()
                            && percept.timestamp_ms <= exp.expiry_ms
                            && max_matching_cosine(embeddings, &exp.condition_embeddings)
                                .is_some_and(|s| s >= hi)
                    })
                });
        let fires_or_answers_expectation =
            answers_cue || answers_response || matches_goal || matches_upper_condition;
        let continues_active_chain = reply_to.is_some_and(|id| self.active_chains.contains(&id))
            || percept
                .caused_by
                .iter()
                .any(|id| self.active_chains.contains(id));

        CommitmentInputs {
            turn_allocated,
            fires_or_answers_expectation,
            continues_active_chain,
        }
    }

    /// Computes a non-waking recurrent memory step (`h_next`) for a `SelfCaused` percept (`C-9`)
    /// when a neural model is loaded, returning `None` under neutral fallback (`model = None`).
    #[must_use]
    pub fn step_self_caused_neural(
        &self,
        percept: &EventRecord,
        model: Option<&NeuralModel>,
    ) -> Option<DecisionTrace> {
        let m = model?;
        let (embeddings, peer_expertise_margin) = match &percept.detail {
            Some(EventDetail::PerceptMeta {
                embeddings,
                peer_expertise_margin,
                ..
            }) => (embeddings.as_slice(), *peer_expertise_margin),
            _ => (&[][..], None),
        };
        let mut synthetic_percept = Percept::minimal(
            percept.actor.clone(),
            percept.place.clone(),
            percept.audience.clone(),
            percept.timestamp_ms,
            percept.payload.clone(),
        );
        synthetic_percept.taint = percept.taint;
        synthetic_percept.origin_actor = Some(percept.origin_actor.clone());
        synthetic_percept.embeddings = embeddings.to_vec();
        synthetic_percept.f_modal = percept.numeric_features.f_modal;
        synthetic_percept.dialogue_act_gap = percept.numeric_features.dialogue_act_gap;
        synthetic_percept.peer_expertise_margin = peer_expertise_margin;

        let x_num = extract_features_v3_from_state(self, &synthetic_percept, percept.timestamp_ms, 0);
        let e_256 = extract_embedding_for_model_config(&synthetic_percept, &m.config);
        let h_dim = m.config.h_dim;
        let h_prev = self
            .place_memory
            .get(&percept.place)
            .filter(|v| v.len() == h_dim)
            .cloned()
            .unwrap_or_else(|| vec![0.0_f32; h_dim]);
        let h_actor_prev = if m.config.h_actor_dim > 0 {
            Some(self.get_actor_memory(
                &percept.place,
                &percept.audience,
                &percept.actor,
                m.config.h_actor_dim,
            ))
        } else {
            None
        };

        let neural =
            forward_step_with_actor(Some(m), &e_256, &x_num, &h_prev, h_actor_prev.as_deref(), None)
                .ok()?;
        Some(DecisionTrace {
            neural,
            model_blake3: Some(m.blake3),
            feature_schema_version: m.config.feature_schema_version,
            online_adaptation_applied: false,
            commitment_bypass: false,
            self_caused: true,
            draw: 0.0,
            probability: 0.0,
            outcome: DecisionOutcome::Processed,
            reason: DecisionReason::SelfCaused,
        })
    }


    pub(super) fn apply_percept_event(&mut self, record: &EventRecord) {
        if record.id.as_u64() != 0 {
            self.event_authors.insert(record.id, record.actor.clone());
        }
        self.last_global_activity_ms = Some(
            self.last_global_activity_ms
                .map_or(record.timestamp_ms, |p| p.max(record.timestamp_ms)),
        );
        self.unconsolidated_count = self.unconsolidated_count.saturating_add(1);
    }

    pub(super) fn apply_decision_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::Decision {
            target_event_id,
            outcome,
            reason,
            trace: Some(tr),
            ..
        }) = &record.detail
        {
            if (!matches!(outcome, DecisionOutcome::DoorBlocked | DecisionOutcome::Processed)
                || *reason == Some(DecisionReason::SelfCaused))
                && !tr.neural.h_next.is_empty()
                && tr.neural.h_next.iter().all(|v| v.is_finite())
            {
                self.place_memory
                    .insert(record.place.clone(), tr.neural.h_next.clone());
            }
            if (!matches!(outcome, DecisionOutcome::DoorBlocked | DecisionOutcome::Processed)
                || *reason == Some(DecisionReason::SelfCaused))
                && !tr.neural.h_actor_next.is_empty()
                && tr.neural.h_actor_next.iter().all(|v| v.is_finite())
                && let Some(sender) = self.event_authors.get(target_event_id).cloned()
            {
                self.upsert_actor_memory(
                    &record.place,
                    &record.audience,
                    &sender,
                    tr.neural.h_actor_next.clone(),
                    record.timestamp_ms,
                );
            }
            if !tr.neural.is_neutral_fallback
                && (tr.neural.p_verify.is_some() || tr.neural.p_uncertainty.is_some())
            {
                self.decision_neural_hints.insert(
                    *target_event_id,
                    (tr.neural.p_verify, tr.neural.p_uncertainty),
                );
            }
            if !tr.neural.is_neutral_fallback {
                let repair_context_ids = if tr
                    .neural
                    .p_user_correction
                    .is_some_and(|p| p.is_finite() && p >= USER_CORRECTION_REPAIR_THRESHOLD)
                    && let Some(sender) = self.event_authors.get(target_event_id).cloned()
                    && sender != self.soul_actor_id
                {
                    self.find_recent_repair_context_ids(
                        &record.place,
                        &record.audience,
                        &sender,
                        record.timestamp_ms,
                        Some(*target_event_id),
                    )
                } else {
                    Vec::new()
                };
                if tr.neural.compute_tier.is_some() || !repair_context_ids.is_empty() {
                    self.decision_v22_hints.insert(
                        *target_event_id,
                        DecisionV22Hints {
                            compute_tier: tr.neural.compute_tier,
                            repair_context_ids,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn record_self_caused_percept(&mut self, percept: &EventRecord) {
        if percept.id.as_u64() != 0 {
            let embeddings = match &percept.detail {
                Some(EventDetail::PerceptMeta { embeddings, .. }) => embeddings.clone(),
                _ => Vec::new(),
            };
            let mut act_trace = ActivationTrace::default();
            act_trace.record(percept.timestamp_ms);
            let entry = MemoryEntry {
                event_id: percept.id,
                source_ids: vec![percept.id],
                is_gist: false,
                timestamp_ms: percept.timestamp_ms,
                place: percept.place.clone(),
                actor: percept.actor.clone(),
                origin_actor: percept.origin_actor.clone(),
                basis: MemoryBasis::SelfCaused,
                taint: percept.taint,
                audience: percept.audience.clone(),
                attachments: percept.attachments.clone(),
                activation: act_trace,
                importance: ImportanceInputs::default(),
                embeddings,
                concepts: Vec::new(),
                superseded_by: None,
                erased: false,
            };
            self.upsert_memory_entry(entry);
        }
    }


    pub(super) fn apply_completed_percept(
        &mut self,
        percept: &EventRecord,
        trace: Option<&DecisionTrace>,
    ) {
        if let Some(tr) = trace
            && let Some(enc_imp) = tr.neural.p_encode_importance
            && enc_imp.is_finite()
            && let Some(entry) = self.memory_entries.get_mut(&percept.id)
        {
            entry.importance.i_surprise = entry
                .importance
                .i_surprise
                .max(f64::from(enc_imp.clamp(0.0, 1.0)));
        }
        if percept.audience.contains(&self.soul_actor_id) || percept.actor == self.soul_actor_id {
            self.place_presence
                .entry(percept.place.clone())
                .or_default()
                .record(percept.timestamp_ms);
        }

        if percept.actor != self.soul_actor_id && percept.id.as_u64() != 0 {
            self.ledger.record_witnessed(
                &percept.actor,
                percept.id,
                percept.place.clone(),
                percept.timestamp_ms,
            );
        }
        let participants = self
            .place_participants
            .entry(percept.place.clone())
            .or_default();
        participants.insert(percept.actor.clone());
        for member in &percept.audience.members {
            participants.insert(member.clone());
        }

        self.record_talk_turn(
            &percept.place,
            percept.timestamp_ms,
            percept.actor == self.soul_actor_id,
        );
        if self.is_automated_actor(&percept.actor) {
            let count = self
                .consecutive_automated_turns_by_place
                .entry(percept.place.clone())
                .or_insert(0);
            *count = count.saturating_add(1);
        } else {
            self.consecutive_automated_turns_by_place
                .insert(percept.place.clone(), 0);
        }

        let mut deg_by_actor = BTreeMap::new();
        if let Some(ds) = percept.numeric_features.deg_soul {
            deg_by_actor.insert(self.soul_actor_id.clone(), f64::from(ds));
        }
        if percept.actor != self.soul_actor_id {
            self.actor_exchanges
                .entry(percept.actor.clone())
                .or_default()
                .record(percept.timestamp_ms);
        }
        let hist = self.place_history.entry(percept.place.clone()).or_default();
        hist.push(PlaceHistoryEntry {
            event_id: percept.id,
            actor: percept.actor.clone(),
            audience: percept.audience.clone(),
            timestamp_ms: percept.timestamp_ms,
            deg_by_actor,
        });
        if hist.len() > MAX_PLACE_HISTORY_ENTRIES {
            let drain = hist.len() - MAX_PLACE_HISTORY_ENTRIES;
            hist.drain(0..drain);
        }

        let (addressees, named, embeddings, reply_to, peer_expertise_margin) = match &percept.detail
        {
            Some(EventDetail::PerceptMeta {
                addressees,
                named,
                embeddings,
                reply_to,
                peer_expertise_margin,
                ..
            }) => (
                addressees.clone(),
                named.clone(),
                embeddings.clone(),
                *reply_to,
                *peer_expertise_margin,
            ),
            _ => (Vec::new(), Vec::new(), Vec::new(), None, None),
        };


        self.apply_completed_percept_neural_and_episodes(
            percept,
            trace,
            addressees,
            named,
            embeddings,
            reply_to,
            peer_expertise_margin,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_completed_percept_neural_and_episodes(
        &mut self,
        percept: &EventRecord,
        trace: Option<&DecisionTrace>,
        addressees: Vec<ActorId>,
        named: Vec<ActorId>,
        embeddings: Vec<monoharness_protocol::TaggedEmbedding>,
        reply_to: Option<EventId>,
        peer_expertise_margin: Option<f32>,
    ) {
        let adapt_cfg = self.effective_adapt_config();
        if adapt_cfg.online_adaptation
            && percept.taint != Taint::Untrusted
            && let Some(tr) = trace
            && !tr.commitment_bypass
            && !tr.neural.is_neutral_fallback
        {
            let mut syn_percept = Percept::minimal(
                percept.actor.clone(),
                percept.place.clone(),
                percept.audience.clone(),
                percept.timestamp_ms,
                percept.payload.clone(),
            );
            syn_percept.taint = percept.taint;
            syn_percept.origin_actor = Some(percept.origin_actor.clone());
            syn_percept.addressees = addressees;
            syn_percept.named = named;
            syn_percept.reply_to = reply_to;
            syn_percept.embeddings = embeddings.clone();
            syn_percept.f_modal = percept.numeric_features.f_modal;
            syn_percept.dialogue_act_gap = percept.numeric_features.dialogue_act_gap;
            syn_percept.peer_expertise_margin = peer_expertise_margin;
            let x_v3 =
                extract_features_v3_from_state(self, &syn_percept, percept.timestamp_ms, 0);
            let syn_trace = SynapticTrace {
                event_id: percept.id,
                arm: tr.neural.predicted_class,
                features: synaptic_features_from_x_num(&x_v3),
                timestamp_ms: percept.timestamp_ms,
            };
            self.place_adapt
                .entry(percept.place.clone())
                .or_default()
                .record_synaptic_trace(syn_trace, &adapt_cfg);
        }

        if percept.actor != self.soul_actor_id && !embeddings.is_empty() {
            let max_cos = max_visible_memory_cosine(
                self,
                &embeddings,
                &percept.audience,
                &percept.place,
                percept.timestamp_ms,
            );
            if max_cos > 0.0 {
                self.place_cos_baseline
                    .entry(percept.place.clone())
                    .or_default()
                    .observe(max_cos);
            }
        }
        let gap_for_turn = percept
            .numeric_features
            .dialogue_act_gap
            .map(f64::from)
            .or_else(|| {
                self.dialogue_act_head
                    .as_ref()
                    .and_then(|head| head.score(&embeddings))
            });
        self.place_perception
            .entry(percept.place.clone())
            .or_default()
            .observe_turn(
                percept.actor == self.soul_actor_id,
                gap_for_turn,
                embeddings.first(),
                percept.timestamp_ms,
            );

        if percept.id.as_u64() != 0 {
            let mut ep_participants = BTreeSet::new();
            ep_participants.insert(percept.actor.clone());
            for m in &percept.audience.members {
                if m != &self.soul_actor_id {
                    ep_participants.insert(m.clone());
                }
            }
            let ep_config = self.recorded_config.clone().unwrap_or_default();
            let ep_outcome = self.episode_book.admit_event_with_thread(
                EpisodeAdmitParams {
                    event_id: percept.id,
                    place: &percept.place,
                    timestamp_ms: percept.timestamp_ms,
                    participants: ep_participants,
                    taint: percept.taint,
                    embeddings: &embeddings,
                    missed_expectation: false,
                },
                Some(&percept.audience),
                reply_to,
                &ep_config,
            );
            if let Some((stale_gist, reopen_ev)) = ep_outcome.reopened_stale_gist {
                self.supersede_memory(stale_gist, reopen_ev);
            }
            self.unconsolidated_count = self.episode_book.unconsolidated_events.len();

            let mut act_trace = ActivationTrace::default();
            act_trace.record(percept.timestamp_ms);
            let basis = if percept.actor == self.soul_actor_id {
                MemoryBasis::SelfCaused
            } else if percept.taint == Taint::Trusted {
                MemoryBasis::Observed
            } else {
                MemoryBasis::Told
            };
            let entry = MemoryEntry {
                event_id: percept.id,
                source_ids: vec![percept.id],
                is_gist: false,
                timestamp_ms: percept.timestamp_ms,
                place: percept.place.clone(),
                actor: percept.actor.clone(),
                origin_actor: percept.origin_actor.clone(),
                basis,
                taint: percept.taint,
                audience: percept.audience.clone(),
                attachments: percept.attachments.clone(),
                activation: act_trace,
                importance: ImportanceInputs {
                    i_surprise: if ep_outcome.is_boundary { 1.0 } else { 0.0 },
                    ..ImportanceInputs::default()
                },
                embeddings,
                concepts: Vec::new(),
                superseded_by: None,
                erased: false,
            };
            self.upsert_memory_entry(entry);
        }
    }


    pub(super) fn record_talk_turn(&mut self, place: &PlaceId, timestamp_ms: Time, is_soul: bool) {
        let turns = self.talk_turns.entry(place.clone()).or_default();
        turns.push((timestamp_ms, is_soul));
        let cutoff = Time::from_millis(
            timestamp_ms
                .as_millis()
                .saturating_sub(24 * MS_PER_HOUR as u64),
        );
        turns.retain(|&(ts, _)| ts >= cutoff);
        if turns.len() > MAX_TALK_TURNS_PER_PLACE {
            let drain = turns.len() - MAX_TALK_TURNS_PER_PLACE;
            turns.drain(0..drain);
        }
    }

}
