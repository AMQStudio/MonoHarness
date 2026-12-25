//! Which actions may run at the same time: reads together, writes to one resource one by one.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use monoharness_protocol::{Action, CapabilityKind};
use tokio::sync::Notify;

use super::{BodyConnection, BodyRouter, RouterState};
use crate::sync_util::UnpoisonedMutexExt;

/// Something an action needs: shared with others that share it, or for itself alone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Claim {
    key: String,
    exclusive: bool,
}

#[derive(Debug, Default)]
struct Queues {
    next_ticket: u64,
    waiting: BTreeMap<String, VecDeque<(u64, bool)>>,
}

/// Queues of the actions per plugin and resource, in the order in which they were called.
#[derive(Debug, Clone, Default)]
pub(super) struct Turnstile {
    queues: Arc<Mutex<Queues>>,
    moved: Arc<Notify>,
}

impl Turnstile {
    /// Queues for all claims at once, so that two actions never wait for each other.
    fn enter(&self, request: Option<Claim>, resources: Vec<Claim>) -> Ticket {
        let mut queues = self.queues.lock_unpoisoned("turnstile lock");
        let id = queues.next_ticket;
        queues.next_ticket += 1;
        for claim in request.iter().chain(&resources) {
            let queue = queues.waiting.entry(claim.key.clone()).or_default();
            queue.push_back((id, claim.exclusive));
        }
        Ticket {
            turnstile: self.clone(),
            id,
            request,
            resources,
        }
    }

    fn is_first(&self, id: u64, claim: &Claim) -> bool {
        let queues = self.queues.lock_unpoisoned("turnstile lock");
        let Some(queue) = queues.waiting.get(&claim.key) else {
            return true;
        };
        queue
            .iter()
            .take_while(|(other, _)| *other != id)
            .all(|(_, exclusive)| !claim.exclusive && !exclusive)
    }

    fn leave<'a>(&self, id: u64, claims: impl Iterator<Item = &'a Claim>) {
        let mut queues = self.queues.lock_unpoisoned("turnstile lock");
        for claim in claims {
            if let Some(queue) = queues.waiting.get_mut(&claim.key) {
                queue.retain(|(other, _)| *other != id);
                if queue.is_empty() {
                    queues.waiting.remove(&claim.key);
                }
            }
        }
        drop(queues);
        self.moved.notify_waiters();
    }
}

/// The place of one action in the queues. Dropping it lets the next ones go.
#[derive(Debug)]
pub(super) struct Ticket {
    turnstile: Turnstile,
    id: u64,
    /// The one request that a plugin takes at a time.
    request: Option<Claim>,
    /// What the action works on until it has settled.
    resources: Vec<Claim>,
}

impl Ticket {
    /// Waits until everything that was called before and is in the way has finished.
    pub(super) async fn ready(&self) {
        loop {
            let moved = self.turnstile.moved.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            let mut claims = self.request.iter().chain(&self.resources);
            if claims.all(|claim| self.turnstile.is_first(self.id, claim)) {
                return;
            }
            moved.await;
        }
    }

    /// The plugin has answered the request, so it can take the next one.
    pub(super) fn answered(&mut self) {
        let request = self.request.take();
        self.turnstile.leave(self.id, request.iter());
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let claims = self.request.iter().chain(&self.resources);
        self.turnstile.leave(self.id, claims);
    }
}

impl BodyRouter {
    /// Queues `action` behind the ones called before it. Call it in call order.
    pub(super) fn enter(&self, action: &Action, soul_id: Option<&str>) -> Ticket {
        let state = self.inner.lock_unpoisoned("router lock");
        let (request, resources) = match plugin_of(&state, action, soul_id) {
            Some(plugin) => claims(plugin, action),
            // The plugin still has to start: nothing is known about it yet.
            None => (None, vec![exclusive("starting".to_owned())]),
        };
        self.turnstile.enter(request, resources)
    }
}

fn exclusive(key: String) -> Claim {
    Claim {
        key,
        exclusive: true,
    }
}

/// The connected plugin that will run `action`: the owner of its place, or any that can.
fn plugin_of<'a>(
    state: &'a RouterState,
    action: &'a Action,
    soul_id: Option<&str>,
) -> Option<&'a BodyConnection> {
    // It will be refused: no reason to wait for the account of somebody else.
    let is_away = (action.places.iter()).any(|p| super::has_app_switched_on(state, soul_id, p));
    let own = super::own_app_for(state, soul_id, action);
    if is_away || own.is_some() {
        return own;
    }
    let can_run = |plugin: &&BodyConnection| {
        let bound = state.body_soul.get(&plugin.body_id);
        plugin.is_alive()
            && plugin.capability(action).is_some()
            && bound.is_none_or(|soul| soul_id.is_none_or(|id| id == soul))
    };
    let owner = action
        .places
        .iter()
        .find_map(|place| state.place_to_body.get(place));
    owner
        .and_then(|id| state.bodies.get(id))
        .filter(can_run)
        .or_else(|| {
            let mut able: Vec<_> = state.bodies.values().filter(can_run).collect();
            // A plugin that runs for this assistant only comes first.
            able.sort_by_key(|plugin| !state.body_soul.contains_key(&plugin.body_id));
            able.first().copied()
        })
}

/// The request slot of a plugin that takes one request at a time, and the resources.
fn claims(plugin: &BodyConnection, action: &Action) -> (Option<Claim>, Vec<Claim>) {
    // The other assistant needs the same tools to answer: whoever waited in line for it would keep
    // it from answering.
    if action.capability_id.as_str() == crate::concierge::CAP_ASSISTANT_ASK {
        return (None, Vec::new());
    }
    let owner = plugin.body_id.as_str();
    let flags = plugin.capability(action).map(|found| found.flags);
    let flags = flags.unwrap_or_default();
    let changes = !matches!(
        flags.kind,
        Some(CapabilityKind::Read | CapabilityKind::Network)
    );
    let resource = if flags.communicative {
        // Messages keep their order within a conversation.
        action.places.first().map(|place| place.as_str().to_owned())
    } else {
        plugin.resource_of(action)
    };
    let claim = |key: String, exclusive: bool| Claim { key, exclusive };
    let mut resources = Vec::new();
    if let Some(resource) = resource {
        resources.push(claim(format!("{owner}\n{resource}"), changes));
        if plugin.concurrent {
            resources.push(claim(owner.to_owned(), false));
        }
    } else if plugin.concurrent {
        // Without a declared resource the action may touch anything of the plugin.
        resources.push(claim(owner.to_owned(), changes));
    }
    let request = (!plugin.concurrent).then(|| exclusive(format!("{owner}\nrequest\n")));
    (request, resources)
}

impl BodyConnection {
    pub(super) fn capability(
        &self,
        action: &Action,
    ) -> Option<&monoharness_protocol::CapabilityDescriptor> {
        self.capabilities
            .iter()
            .find(|capability| capability.id == action.capability_id)
    }

    /// The value that the declared pointer finds in the payload of `action`.
    fn resource_of(&self, action: &Action) -> Option<String> {
        let pointer = self.resources.get(action.capability_id.as_str())?;
        let payload: serde_json::Value = serde_json::from_slice(action.payload.as_bytes()).ok()?;
        match payload.pointer(pointer)? {
            serde_json::Value::Null => None,
            serde_json::Value::String(text) => Some(text.trim().to_owned()),
            other => Some(other.to_string()),
        }
    }
}
