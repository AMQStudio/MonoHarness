//! Tells the action door where an action comes from and who reads the place it speaks to.

use std::collections::BTreeSet;

use monoharness_protocol::{Action, ActorId, Audience, PlaceId, Taint};

use crate::event::{EventKind, EventRecord};
use crate::ports::{DoorDecision, Doors, Store};
use crate::{Core, CoreError};

use super::actions::is_communicative_capability;

/// The name adapters give the assistant in an audience, whichever soul answers.
const ASSISTANT: &str = "soul";

/// Asks the action door about `action`, after telling it which conversation it came from and, when
/// the message leaves that conversation, who reads the destination. `source` is the event `action.audience` was taken from.
pub(super) fn ask_action_door<S: Store>(
    core: &Core<S>,
    action: &mut Action,
    source: &EventRecord,
    doors: &mut dyn Doors,
) -> Result<DoorDecision, CoreError> {
    if trusted_words_started(core, source)? {
        doors.observe_trusted_start(&action.action_id);
    }
    let home = conversation_of(core, source)?;
    doors.observe_conversation(&action.action_id, home.as_ref());
    if let Some(home) = &home
        && super::known_address::goes_only_to_known_addresses(core, action, home)?
    {
        doors.observe_known_address(&action.action_id);
    }
    if let Some(turn) = &action.correlation_id
        && super::logical::unread_words(core, turn.as_str())?.is_some()
    {
        doors.observe_unread_message(&action.action_id);
    }
    if is_communicative_capability(core.state(), &action.capability_id) {
        let fallback = [source.place.clone()];
        let places = if action.places.is_empty() {
            &fallback[..]
        } else {
            &action.places[..]
        };
        let elsewhere: Vec<&PlaceId> = places
            .iter()
            .filter(|place| Some(*place) != home.as_ref())
            .collect();
        if !elsewhere.is_empty() {
            doors.observe_destination(&action.action_id, readers_of(core, &elsewhere));
        }
    }
    Ok(doors.action(action))
}

/// Whether the turn of `event` was started by trusted words, and only such words joined it.
fn trusted_words_started<S: Store>(core: &Core<S>, event: &EventRecord) -> Result<bool, CoreError> {
    let Some(turn) = super::logical::for_event(core, event)? else {
        return Ok(false);
    };
    let progress = turn.read(core)?;
    for id in progress.messages.iter().chain(&progress.pending_input) {
        if (core.store().get(*id)?).is_none_or(|joined| joined.taint != Taint::Trusted) {
            return Ok(false);
        }
    }
    Ok(turn.root.kind == EventKind::Percept && turn.root.taint == Taint::Trusted)
}

/// Place of the message that started the chain `event` belongs to. An event in between may carry
/// another place (a promise about a room is filed under that room), so only the start counts.
fn conversation_of<S: Store>(
    core: &Core<S>,
    event: &EventRecord,
) -> Result<Option<PlaceId>, CoreError> {
    let mut current = event.clone();
    while current.kind != EventKind::Percept && super::logical::label(&current).is_none() {
        let Some(parent) = current.caused_by.first() else {
            break;
        };
        match core.store().get(*parent)? {
            Some(event) => current = event,
            None => return Ok(None),
        }
    }
    Ok(Some(current.place))
}

/// Everyone known to read `places`, or `None` when that is unknown for one of them.
fn readers_of<S: Store>(core: &Core<S>, places: &[&PlaceId]) -> Option<Audience> {
    let state = core.state();
    let mut readers: BTreeSet<ActorId> = BTreeSet::new();
    for place in places {
        readers.extend(state.place_participants.get(*place)?.iter().cloned());
    }
    readers.retain(|actor| *actor != state.soul_actor_id && actor.as_str() != ASSISTANT);
    (!readers.is_empty()).then(|| Audience::new(readers))
}
