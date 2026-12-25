//! Door verdict, identity, hard-forget erasure, and config-loaded state projection.

use super::*;

impl CoreState {
    pub(super) fn apply_door_verdict_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::DeclassGranted { signed_token }) = &record.detail
            && !self
                .logged_declass_tokens
                .iter()
                .any(|t| t.payload.token_id == signed_token.payload.token_id)
        {
            self.logged_declass_tokens.push(signed_token.clone());
        } else if matches!(
            &record.detail,
            Some(EventDetail::SelfCardRecalibrated { .. })
        ) {
            self.ledger.mark_recalibrated(record.timestamp_ms);
            self.recalibration_pending = false;
        }
    }

    pub(super) fn apply_identity_changed_event(&mut self, record: &EventRecord) {
        if let Ok(signed) = snapshot::decode_identity_payload(record.payload.as_bytes()) {
            self.identity_anchor = Some(IdentityAnchor::from_owner_signed(&signed));
            self.identity = Some(signed);
        }
    }

    pub(super) fn apply_hard_forget_event(&mut self, record: &EventRecord) {
        if let Some(EventDetail::HardForget {
            target_event_ids,
            target_actor_ids,
            epoch,
            ..
        }) = &record.detail
        {
            let next_epoch = (*epoch).max(self.epoch.saturating_add(1));
            self.epoch = next_epoch;

            let mut tainted_places = BTreeSet::new();
            for ev in target_event_ids {
                self.erased_event_ids.insert(*ev);
                if let Some(mem) = self.memory_entries.get(ev) {
                    tainted_places.insert(mem.place.clone());
                }
                self.unconsumed_inputs.remove(ev);
                self.event_authors.remove(ev);
                self.active_chains.remove(ev);
                self.open_promises.remove(ev);
                self.open_waits
                    .retain(|exp_id, w| exp_id != ev && &w.target_event_id != ev);
                self.memory_entries.remove(ev);
                self.active_wake_snapshots.remove(ev);
                self.procedures.remove(ev);
            }
            for (place, hist) in &self.place_history {
                if hist.iter().any(|h| {
                    target_event_ids.contains(&h.event_id)
                        || target_actor_ids.contains(&h.actor)
                        || target_actor_ids.iter().any(|a| h.audience.contains(a))
                }) {
                    tainted_places.insert(place.clone());
                }
            }
            for place in &tainted_places {
                self.consecutive_automated_turns_by_place.remove(place);
            }

            self.memory_candidates
                .retain(|m| !target_event_ids.contains(&m.event_id));
            self.expectation_cues.retain(|c| {
                c.expectation_id
                    .is_none_or(|eid| !target_event_ids.contains(&eid))
            });
            for tok in &mut self.logged_declass_tokens {
                tok.payload
                    .scope
                    .retain(|id| !target_event_ids.contains(id));
            }
            self.logged_declass_tokens
                .retain(|tok| !tok.payload.scope.is_empty());

            self.expectation_book.expectations.retain(|_, exp| {
                !target_event_ids.contains(&exp.origin_event_id)
                    && !target_event_ids.contains(&exp.target_event_id)
                    && !exp.about_ids.iter().any(|id| target_event_ids.contains(id))
                    && !target_actor_ids
                        .iter()
                        .any(|a| exp.audience.contains(a) || exp.people.contains(a))
            });
            for actor in target_actor_ids {
                self.actor_facts.remove(actor);
                self.actor_exchanges.remove(actor);
                self.open_waits.retain(|_, w| &w.sender != actor);
                self.memory_entries.retain(|_, m| {
                    &m.actor != actor
                        && m.origin_actor.actor_id() != actor
                        && !m.audience.contains(actor)
                });
                for set in self.place_participants.values_mut() {
                    set.remove(actor);
                }
                for hist in self.place_history.values_mut() {
                    hist.retain(|h| &h.actor != actor && !h.audience.contains(actor));
                }
                self.memory_candidates
                    .retain(|m| !m.audience.contains(actor));
                self.expectation_cues.retain(|c| {
                    c.counterparty.as_ref() != Some(actor) && !c.audience.contains(actor)
                });
                self.skill_book.remove_actor(actor);
                self.ledger.remove_actor(actor);
            }
            for entry in self.memory_entries.values_mut() {
                if entry.erased
                    || entry
                        .source_ids
                        .iter()
                        .any(|sid| target_event_ids.contains(sid))
                {
                    entry.embeddings.clear();
                }
            }
            self.memory_candidates.retain(|c| {
                self.memory_entries
                    .get(&c.event_id)
                    .is_some_and(|e| !e.erased && !e.embeddings.is_empty())
            });
            self.expectation_book
                .forget(target_event_ids, target_actor_ids);
            self.open_promises = self.expectation_book.promise_summaries();
            self.procedures
                .retain(|_, p| !target_actor_ids.iter().any(|a| p.audience.contains(a)));
            self.skill_book.forget(target_event_ids, target_actor_ids);
            self.receipt_artifacts.retain(|_, art| {
                !art.source_event_ids
                    .iter()
                    .any(|id| target_event_ids.contains(id))
                    && !target_actor_ids.iter().any(|a| art.audience.contains(a))
            });
            self.compacted_summaries.retain(|id, sum| {
                !target_event_ids.contains(id)
                    && !sum
                        .source_event_ids
                        .iter()
                        .any(|src| target_event_ids.contains(src))
                    && !target_actor_ids.iter().any(|a| sum.audience.contains(a))
            });
            for place in &tainted_places {
                self.recent_tool_fingerprints.remove(place);
                self.recent_tool_errors.remove(place);
            }
            self.episode_book.forget(target_event_ids, target_actor_ids);
            self.episode_book
                .recompute_centroids_from_entries(&self.memory_entries);
            self.belief_book
                .recompute_after_forget(target_event_ids, target_actor_ids);
            self.working_memory.retain(|_, wm| {
                !target_actor_ids.iter().any(|a| wm.audience.contains(a))
                    && !wm
                        .last_event_id
                        .is_some_and(|eid| target_event_ids.contains(&eid))
            });
            self.unconsolidated_count = self.episode_book.unconsolidated_events.len();
            if let Some(run) = &mut self.pending_sleep_run {
                run.covered_event_ids
                    .retain(|id| !target_event_ids.contains(id));
                run.pending_episode_ids
                    .retain(|id| !target_event_ids.contains(id));
                run.completed_episode_ids
                    .retain(|id| !target_event_ids.contains(id));
                run.produced_gist_ids
                    .retain(|id| !target_event_ids.contains(id));
            }
        }
    }

    pub(super) fn apply_config_loaded_event(&mut self, record: &EventRecord) {
        self.config_loaded_count = self.config_loaded_count.saturating_add(1);
        if let Some(EventDetail::ConfigLoaded { config, .. }) = &record.detail {
            self.recorded_config = Some((**config).clone());
            self.sync_config(config);
        }
    }
}
