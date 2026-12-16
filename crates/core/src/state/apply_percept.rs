//! Percept appraisal, decision projection, and completed-percept state updates.

use super::*;

impl CoreState {
    /// Evaluates the deterministic gate for a recorded `Percept` event WITHOUT
    /// mutating `self` (strictly reading pre-event `VisibleScope`-filtered state).
    #[must_use]
    pub fn appraise_percept_record(&self, percept: &EventRecord) -> GateOutcome {
        let (addressees, _named, reply_to, embeddings, _peer_expertise_margin) =
            match &percept.detail {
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

        decide_gate(commitments)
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

    pub(super) fn apply_decision_event(&mut self, _record: &EventRecord) {}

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
        _trace: Option<&DecisionTrace>,
    ) {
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
            self.recent_tool_fingerprints.remove(&percept.place);
            self.recent_tool_errors.remove(&percept.place);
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

        self.apply_completed_percept_and_episodes(
            percept,
            _trace,
            addressees,
            named,
            embeddings,
            reply_to,
            peer_expertise_margin,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_completed_percept_and_episodes(
        &mut self,
        percept: &EventRecord,
        _trace: Option<&DecisionTrace>,
        _addressees: Vec<ActorId>,
        _named: Vec<ActorId>,
        embeddings: Vec<monoharness_protocol::TaggedEmbedding>,
        reply_to: Option<EventId>,
        _peer_expertise_margin: Option<f32>,
    ) {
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
