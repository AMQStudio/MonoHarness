//! Per-(place, audience) wake serialization and burst debouncing.

use super::*;

pub(super) type WakeKey = (PlaceId, Vec<ActorId>);

pub(super) fn wake_key_for_plan(plan: &ContextPlan) -> Option<WakeKey> {
    let place = plan.place.clone().or_else(|| {
        plan.visible_scope
            .as_ref()
            .and_then(|s| s.target_place.clone())
    })?;
    let members = plan
        .visible_scope
        .as_ref()
        .map(|s| s.audience.members.iter().cloned().collect())
        .unwrap_or_default();
    Some(wake_key(place, members))
}

pub(super) fn wake_key(place: PlaceId, mut members: Vec<ActorId>) -> WakeKey {
    members.sort();
    members.dedup();
    (place, members)
}

/// The turn that the events of one step belong to.
pub(super) fn turn_of_step(events: &[EventRecord]) -> Option<String> {
    events.iter().find_map(|event| match &event.detail {
        Some(monoharness_core::EventDetail::Verdict { label, .. })
            if label.starts_with("turn.") =>
        {
            let data: serde_json::Value = serde_json::from_slice(event.payload.as_bytes()).ok()?;
            data["turn_id"].as_str().map(ToOwned::to_owned)
        }
        _ => None,
    })
}

#[derive(Default)]
pub(super) struct WakeSlot {
    pub(super) active_request_id: Option<EventId>,
    /// Plans that wait for the active call or for the pre-wake debounce, oldest first. Every one
    /// belongs to another turn, so they are sent one after the other and never merged.
    pub(super) waiting: std::collections::VecDeque<ContextPlan>,
    /// Arrival timestamp of the first bubble in an idle pre-wake debounce batch.
    debounce_first_at: Option<Time>,
    /// Sliding deadline (`min(now + burst_debounce_ms, first_at + burst_max_wait_ms)`) for an
    /// idle pre-wake debounce batch.
    debounce_deadline: Option<Time>,
}

impl WakeSlot {
    fn stop_debounce(&mut self) {
        self.debounce_first_at = None;
        self.debounce_deadline = None;
    }

    /// Waits a little longer for the next bubble of somebody who is still typing.
    pub(super) fn slide_debounce(&mut self, debounce_ms: u64, max_wait_ms: u64, now: Time) {
        let first_at = *self.debounce_first_at.get_or_insert(now);
        let cap = first_at.saturating_add_ms(max_wait_ms.max(debounce_ms));
        self.debounce_deadline = Some(now.saturating_add_ms(debounce_ms).min(cap));
    }
}

#[derive(Default)]
pub(super) struct WakeCoordinator {
    pub(super) slots: std::collections::HashMap<WakeKey, WakeSlot>,
    pub(super) request_to_key: std::collections::HashMap<EventId, WakeKey>,
}

impl WakeCoordinator {
    pub(super) fn earliest_debounce_deadline(&self) -> Option<Time> {
        self.slots
            .values()
            .filter(|slot| slot.active_request_id.is_none())
            .filter_map(|slot| slot.debounce_deadline)
            .min()
    }

    pub(super) fn flush_expired_debounces(
        &mut self,
        soul: &mut Soul,
        ctx: &mut OwnerTaskContext,
        now: Time,
    ) {
        let ready_keys: Vec<WakeKey> = self
            .slots
            .iter()
            .filter(|(_, slot)| {
                slot.active_request_id.is_none()
                    && slot
                        .debounce_deadline
                        .is_some_and(|deadline| deadline <= now)
            })
            .map(|(k, _)| k.clone())
            .collect();

        for key in ready_keys {
            self.send_next(soul, ctx, &key, now);
        }
    }

    /// Sends the oldest waiting plan of an idle slot whose turn still runs, and forgets the slot
    /// when there is none.
    pub(super) fn send_next(
        &mut self,
        soul: &mut Soul,
        ctx: &mut OwnerTaskContext,
        key: &WakeKey,
        now: Time,
    ) {
        let Some(slot) = self.slots.get_mut(key) else {
            return;
        };
        slot.stop_debounce();
        while let Some(mut plan) = slot.waiting.pop_front() {
            if !refresh_waiting_plan(soul, ctx, &mut plan, now) {
                continue;
            }
            slot.active_request_id = plan.trigger_event_id;
            if let Some(rid) = plan.trigger_event_id {
                self.request_to_key.insert(rid, key.clone());
            }
            spawn_model_effect(&soul.core, ctx, ModelPurpose::Reason, plan);
            return;
        }
        self.slots.remove(key);
    }

    /// A message joined a turn at `key`. When its first prompt still waits for the person to
    /// finish typing, it waits a little longer.
    pub(super) fn slide_debounce(
        &mut self,
        key: &WakeKey,
        debounce_ms: u64,
        max_wait_ms: u64,
        now: Time,
    ) {
        if let Some(slot) = self.slots.get_mut(key)
            && slot.debounce_deadline.is_some()
        {
            slot.slide_debounce(debounce_ms, max_wait_ms, now);
        }
    }
}

pub(super) fn is_percept_trigger<S: Store>(core: &Core<S>, plan: &ContextPlan) -> bool {
    plan.trigger_event_id.is_some_and(|id| {
        core.store()
            .get(id)
            .ok()
            .flatten()
            .is_some_and(|rec| rec.kind == EventKind::Percept)
    })
}
