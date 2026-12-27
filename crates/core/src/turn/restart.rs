//! What the previous process left unfinished, and how it goes on after a restart.

use std::collections::BTreeMap;

use monoharness_protocol::{
    ActionId, ActorId, Audience, OpaquePayload, OriginActor, Percept, PlaceId, ReceiptOutcome, Time,
};

use crate::event::{DecisionOutcome, EventDetail, EventKind, EventRecord, NumericFeatures};
use crate::gate::DecisionReason;
use crate::mini_json::{obj, s};
use crate::ports::{Doors, Store};
use crate::state::CoreState;
use crate::{Core, CoreError, Effect, Interrupted, OpenAction};

use super::context_emit::append_and_apply;
use super::logical::{self, FAILED, LogicalTurn, RECOVERY, RESTART};

/// The open turns, actions and messages of a replayed `state`.
pub(super) fn interrupted(state: &CoreState) -> Interrupted {
    let in_flight = state
        .in_flight_actions
        .values()
        .map(|a| (&a.action_id, &a.capability_id, a.places.clone()));
    let held = state
        .pending_approvals
        .values()
        .map(|a| (&a.action_id, &a.capability_id, Vec::new()));
    let mut messages: Vec<&EventRecord> = state
        .unconsumed_inputs
        .values()
        .filter(|event| is_addressed(event))
        .collect();
    messages.sort_by_key(|event| (event.timestamp_ms, event.seq));
    Interrupted {
        turns: state
            .turns
            .iter()
            .filter(|(_, turn)| turn.open)
            .map(|(id, _)| id.clone())
            .collect(),
        actions: in_flight
            .chain(held)
            .map(|(action_id, capability_id, places)| OpenAction {
                places,
                action_id: action_id.clone(),
                capability_id: capability_id.clone(),
            })
            .collect(),
        messages: messages.into_iter().map(|event| event.id).collect(),
    }
}

/// Whether `events`, the whole log of a soul, end in unfinished work.
#[must_use]
pub fn has_unfinished_work(events: &[EventRecord]) -> bool {
    let mut state = CoreState::new();
    for event in events {
        state.apply_event(event);
    }
    !interrupted(&state).is_empty()
}

/// Whether `event` is a message to someone, so that it may still need an answer.
pub(super) fn is_addressed(event: &EventRecord) -> bool {
    matches!(&event.detail, Some(EventDetail::PerceptMeta { addressees, .. }) if !addressees.is_empty())
}

/// The decision that closes a recorded input without an answer.
pub(super) fn closed_unanswered(input: &EventRecord) -> EventRecord {
    EventRecord::derived_from(
        input,
        EventKind::Decision,
        input.timestamp_ms,
        ActorId::new("core"),
        input.place.clone(),
        input.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Decision {
            target_event_id: input.id,
            outcome: DecisionOutcome::Processed,
            salience: 0.0,
            threshold: 0.0,
            probability: 0.0,
            draw: 0.0,
            reason: Some(DecisionReason::Recovered),
            trace: None,
        }),
    )
}

pub(super) fn resume_turns<S: Store>(
    core: &mut Core<S>,
    approved: &[ActionId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let found = core.take_interrupted();
    let state = core.state();
    let mut open: Vec<OpenAction> = found
        .actions
        .into_iter()
        .filter(|a| {
            // The core runs tasks itself: their own turns resume.
            (a.capability_id.as_str() != super::workers::TASK_START
                && state.in_flight_actions.contains_key(&a.action_id))
                || (state.pending_approvals.contains_key(&a.action_id)
                    && approved.contains(&a.action_id))
        })
        .collect();
    // A delivered line of speech wakes its turn unless a tool is still open. Settled before the
    // tools of the same step, it never adds a second wake.
    open.sort_by_key(|a| {
        !state
            .capability_descriptors
            .get(&a.capability_id)
            .is_some_and(|c| c.flags.communicative)
    });

    let mut effects = Vec::new();
    for id in &found.turns {
        if let Some((turn, started)) = logical::started_turn(core, id)? {
            effects.extend(resume_turn(core, &turn, &started, &open, now, doors)?);
        }
    }
    let mut conversations: BTreeMap<(PlaceId, Audience), Vec<EventRecord>> = BTreeMap::new();
    for id in found.messages {
        if let Some(message) = core.state().unconsumed_inputs.get(&id).cloned() {
            conversations
                .entry((message.place.clone(), message.audience.clone()))
                .or_default()
                .push(message);
        }
    }
    for mut messages in conversations.into_values() {
        // The newest one starts the turn; the others are part of the conversation it reads.
        let newest = messages.pop();
        for earlier in &messages {
            append_and_apply(core, closed_unanswered(earlier))?;
        }
        if let Some(message) = newest {
            let percept = Box::new(recorded_percept(&message));
            effects.extend(super::inbound::answer_recorded_percept(
                core, &message, percept, now, doors,
            )?);
        }
    }
    if !open.is_empty() {
        effects.push(Effect::AskOutcome(open));
    }
    Ok(effects)
}

/// Continues `turn` unless it waits for the owner. A turn that was already restarted without
/// getting anything done since then fails, so that it cannot stop the process forever.
fn resume_turn<S: Store>(
    core: &mut Core<S>,
    turn: &LogicalTurn,
    started: &EventRecord,
    open: &[OpenAction],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let progress = turn.read(core)?;
    if progress.terminal || progress.queued {
        return Ok(Vec::new());
    }
    let running = progress
        .unsettled()
        .any(|id| open.iter().any(|a| a.action_id.as_str() == id));
    let unseen = unseen_receipts(core, turn, &progress)?;
    if !running && unseen.is_empty() && !progress.waits_for_plugin_job() && progress.rests() {
        return Ok(Vec::new());
    }
    if progress.restarts > 0 {
        let reason = obj(vec![("reason".into(), s("restart_loop"))]);
        turn.record(core, started, FAILED, reason, now)?;
        return Ok(Vec::new());
    }
    let reason = obj(vec![("reason".into(), s(RESTART))]);
    let marker = turn.record(core, started, RECOVERY, reason, now)?;
    let mut effects = Vec::new();
    for (event, receipt) in &unseen {
        effects.extend(logical::settle(turn, core, event, receipt, now, doors)?);
    }
    let progress = turn.read(core)?;
    if effects.is_empty() && !running && !progress.terminal && !progress.rests() {
        effects = turn.wake(core, &marker, now, doors)?;
    }
    Ok(effects)
}

/// Final receipts in the log that `turn` was not told about before the process stopped.
fn unseen_receipts<S: Store>(
    core: &Core<S>,
    turn: &LogicalTurn,
    progress: &logical::Progress,
) -> Result<Vec<(EventRecord, monoharness_protocol::Receipt)>, CoreError> {
    let awaited: Vec<_> = progress
        .awaited()
        .chain(progress.running_tasks())
        .filter_map(|id| core.state().terminal_receipts.get(&ActionId::new(id)))
        .collect();
    if awaited.is_empty() {
        return Ok(Vec::new());
    }
    let events = core.store().read_in_order(Some(turn.root.id), usize::MAX)?;
    Ok(events
        .into_iter()
        .filter_map(|event| {
            let Some(EventDetail::Receipt {
                action_id, outcome, ..
            }) = &event.detail
            else {
                return None;
            };
            if *outcome == ReceiptOutcome::Held {
                return None;
            }
            let receipt = awaited.iter().find(|r| &r.action_id == action_id)?;
            Some((event, (*receipt).clone()))
        })
        .collect())
}

/// The percept that `record` was stored from.
#[must_use]
pub fn recorded_percept(record: &EventRecord) -> Percept {
    let mut percept = Percept::minimal(
        record.actor.clone(),
        record.place.clone(),
        record.audience.clone(),
        record.timestamp_ms,
        record.payload.clone(),
    );
    percept.origin_actor = Some(OriginActor::new(record.origin_actor.actor_id().clone()));
    percept.taint = record.taint;
    percept.attachments = record.attachments.clone();
    let features = &record.numeric_features;
    percept.f_modal = features.f_modal;
    percept.orient = features.orient.clone();
    percept.dialogue_act_gap = features.dialogue_act_gap;
    percept.delta_obs = features.delta_obs;
    percept.length = features.length;
    percept.negative_flag = features.negative_flag;
    percept.repair = features.repair;
    percept.continued_attention = features.continued_attention;
    if let Some(EventDetail::PerceptMeta {
        addressees,
        named,
        reply_to,
        correlation_id,
        embeddings,
        channel,
        peer_expertise_margin,
        ..
    }) = &record.detail
    {
        percept.addressees = addressees.clone();
        percept.named = named.clone();
        percept.reply_to = *reply_to;
        percept.correlation_id = correlation_id.clone();
        percept.embeddings = embeddings.clone();
        percept.channel = channel.clone();
        percept.peer_expertise_margin = *peer_expertise_margin;
    }
    percept
}
