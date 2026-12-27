//! Whether a network action goes only to addresses that people or the web named.
//!
//! An address can carry data out: a hostile page may ask the assistant to open
//! `https://example.net/?q=<secret>`. An address that stood somewhere before the assistant wrote it
//! cannot hold anything the assistant put there.

use monoharness_protocol::{Action, CapabilityKind, PlaceId};

use crate::event::{EventDetail, EventKind, EventRecord};
use crate::mini_json::{Value, parse};
use crate::ports::Store;
use crate::state::CoreState;
use crate::{Core, CoreError};

/// How many messages and results of the conversation are searched for an address.
const SEARCHED: usize = 400;

/// True when `action` is a network action whose addresses all stand in a message of a person or in a
/// result of an earlier network action in `conversation`.
///
/// An argument is an address when the schema of the tool says so (`"format": "uri"`) or when it
/// looks like one. A network tool without a schema says nothing about its arguments, so the answer
/// is no.
pub(super) fn goes_only_to_known_addresses<S: Store>(
    core: &Core<S>,
    action: &Action,
    conversation: &PlaceId,
) -> Result<bool, CoreError> {
    let Some(tool) = core.state().capability_catalog.get(&action.capability_id) else {
        return Ok(false);
    };
    let (Some(CapabilityKind::Network), Some(schema)) =
        (tool.descriptor.flags.kind, &tool.descriptor.parameters)
    else {
        return Ok(false);
    };
    let payload = String::from_utf8_lossy(action.payload.as_bytes());
    let Some(Value::Obj(arguments)) = parse(&payload) else {
        return Ok(false);
    };
    let mut addresses = Vec::new();
    for (name, value) in &arguments {
        let declared = schema["properties"][name.as_str()]["format"].as_str() == Some("uri");
        collect_addresses(value, declared, &mut addresses);
    }
    if addresses.is_empty() {
        return Ok(true);
    }
    let kinds = [EventKind::Percept, EventKind::Receipt];
    let heard = core
        .store()
        .read_place_tail(conversation, &kinds, None, SEARCHED)?;
    for address in addresses {
        let mut known = false;
        for event in heard.iter().rev() {
            if names(&text_of(event), address) && from_outside(core, event, address)? {
                known = true;
                break;
            }
        }
        if !known {
            return Ok(false);
        }
    }
    Ok(true)
}

fn collect_addresses<'a>(value: &'a Value, declared: bool, out: &mut Vec<&'a str>) {
    match value {
        Value::Str(text) if declared || text.contains("://") => out.push(text),
        Value::Arr(items) => items
            .iter()
            .for_each(|item| collect_addresses(item, declared, out)),
        Value::Obj(fields) => fields
            .iter()
            .for_each(|(_, field)| collect_addresses(field, declared, out)),
        _ => {}
    }
}

/// Whether `text` holds the whole of `address`, not just its beginning.
fn names(text: &str, address: &str) -> bool {
    let address = address.trim().trim_end_matches('/');
    !address.is_empty()
        && text.match_indices(address).any(|(at, found)| {
            let rest = text[at + found.len()..].trim_start_matches('/');
            let mut next = rest.chars();
            match next.next() {
                // A full stop or comma ends the address only when nothing follows it.
                Some('.' | ',' | ':' | ';' | '!' | '?') => !next.next().is_some_and(continues),
                Some(c) => !continues(c),
                None => true,
            }
        })
}

fn continues(c: char) -> bool {
    c.is_alphanumeric() || "-_~%?=&+@$*.:".contains(c)
}

/// Whether the assistant did not write `address` in `event` itself: a person said it, or a network
/// action that was not given it brought it back.
fn from_outside<S: Store>(
    core: &Core<S>,
    event: &EventRecord,
    address: &str,
) -> Result<bool, CoreError> {
    match &event.detail {
        Some(EventDetail::Receipt {
            action_id,
            capability_id,
            ..
        }) => {
            if !is_network(core.state(), capability_id) {
                return Ok(false);
            }
            for cause in &event.caused_by {
                let Some(cause) = core.store().get(*cause)? else {
                    continue;
                };
                if matches!(&cause.detail, Some(EventDetail::Action { action_id: id, .. }) if id == action_id)
                {
                    return Ok(!text_of(&cause).contains(address.trim().trim_end_matches('/')));
                }
            }
            Ok(false)
        }
        _ => Ok(is_of_a_person(core.state(), event)),
    }
}

/// Whether a person wrote `event`, not a job in the background or another program.
pub(super) fn is_of_a_person(state: &CoreState, event: &EventRecord) -> bool {
    matches!(&event.detail, Some(EventDetail::PerceptMeta { channel, .. })
        if channel.as_ref().is_none_or(|channel| channel.as_str() != "core:background")
            && !state.is_automated_actor(&event.actor))
}

fn text_of(event: &EventRecord) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(event.payload.as_bytes())
}

fn is_network(state: &CoreState, capability: &monoharness_protocol::CapabilityId) -> bool {
    state
        .capability_catalog
        .get(capability)
        .is_some_and(|tool| tool.descriptor.flags.kind == Some(CapabilityKind::Network))
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn an_address_counts_only_as_a_whole() {
        let page = r#"{"url":"https://a.org/x?y=1","text":"See https://b.org/doc. Or https://c.org/#top"}"#;
        for known in [
            "https://a.org/x?y=1",
            "https://b.org/doc",
            "https://b.org/doc/",
            "https://c.org",
        ] {
            assert!(names(page, known), "{known}");
        }
        for unknown in [
            "https://a.org/x",
            "https://a.org/x?y=",
            "https://b.org/d",
            "https://b.org",
            "",
        ] {
            assert!(!names(page, unknown), "{unknown}");
        }
    }
}
