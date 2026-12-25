//! Groups of connected apps that the owner opened by name. People there do not call the assistant,
//! so what nobody addressed is weighed: is it something the assistant should answer?
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monoharness_core::Input;
use monoharness_core::{EventKind, ModelPurpose};
use monoharness_protocol::{ActorId, Percept, PlaceId};
use tokio::sync::{mpsc, watch};

use super::chats::both_sides;
use crate::GatewayOwner;
use crate::sync_util::UnpoisonedMutexExt;
use monoharness_reason::channel_routing::{GroupQuestion, build_group_request, parse_group_output};

/// People write one thing in several messages, and often somebody else answers.
const PAUSE: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_secs(45);
const RECENT: usize = 20;
/// More than this waiting in one group is a flood: it is kept in the chat and not weighed.
const MOST_WAITING: usize = 200;

/// A group, and the assistant that its app is linked to.
type Group = (Option<String>, PlaceId);
type Waiting = Arc<Mutex<BTreeMap<Group, Vec<Percept>>>>;

/// Takes what nobody addressed to an assistant, and hands it on with the assistant as addressee
/// where it should answer.
pub(super) async fn run_open_groups(
    owner: GatewayOwner,
    mut heard: mpsc::UnboundedReceiver<crate::waist2::Unaddressed>,
    mut shutdown: watch::Receiver<bool>,
) {
    let waiting = Waiting::default();
    loop {
        let (linked, percept) = tokio::select! {
            biased;
            _ = shutdown.changed() => { if *shutdown.borrow() { break; } continue; }
            heard = heard.recv() => match heard { Some(heard) => heard, None => break },
        };
        if !is_open(&owner, &percept) {
            hand_on(&owner, linked, percept).await;
            continue;
        }
        let group = (linked, percept.place.clone());
        let is_flood = (waiting.lock_unpoisoned("open groups lock").get(&group))
            .is_some_and(|said| said.len() >= MOST_WAITING);
        if is_flood {
            hand_on(&owner, group.0, percept).await;
            continue;
        }
        let is_first = {
            let mut waiting = waiting.lock_unpoisoned("open groups lock");
            let is_first = !waiting.contains_key(&group);
            waiting.entry(group.clone()).or_default().push(percept);
            is_first
        };
        if is_first {
            let group = weigh_group(
                owner.clone_without_guard(),
                group,
                Arc::clone(&waiting),
                shutdown.clone(),
            );
            tokio::spawn(group);
        }
    }
}

/// Weighs what is said in one group, in the order it was said, until it is quiet there.
async fn weigh_group(
    owner: GatewayOwner,
    group: Group,
    waiting: Waiting,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            () = tokio::time::sleep(PAUSE) => {}
            _ = shutdown.changed() => {}
        }
        let said = {
            let mut waiting = waiting.lock_unpoisoned("open groups lock");
            let said = waiting
                .get_mut(&group)
                .map(std::mem::take)
                .unwrap_or_default();
            if said.is_empty() {
                waiting.remove(&group);
                return;
            }
            said
        };
        let (linked, place) = &group;
        let (soul, name) = owner.assistant_at(linked.as_deref(), place);
        let meant = tokio::select! {
            meant = tokio::time::timeout(PATIENCE, meant_for_it(&owner, (&soul, &name), place, &said)) => meant.ok().flatten(),
            _ = shutdown.changed() => Some(Vec::new()),
        };
        // Nobody notices a question that was passed over. Without an opinion the assistant reads
        // them itself, and may still say nothing.
        let meant = meant.unwrap_or_else(|| {
            (owner.runlog()).warn(
                "groups",
                &format!("{place}: the assistant reads it unweighed"),
            );
            vec![said.len() - 1]
        });
        for (i, mut percept) in said.into_iter().enumerate() {
            if meant.contains(&i) {
                percept.addressees = vec![ActorId::new(&soul)];
            }
            hand_on(&owner, linked.clone(), percept).await;
        }
    }
}

async fn hand_on(owner: &GatewayOwner, linked: Option<String>, percept: Percept) {
    let input = Input::Percept(Box::new(percept));
    let ingress = owner.handle().ingress();
    if let Err(e) =
        (ingress.submit_with_retry_for_soul(linked, input, 20, Duration::from_millis(250))).await
    {
        (owner.runlog()).warn("groups", &format!("a message of a group was lost: {e}"));
    }
}

/// Whether the assistant answers in this group without being called.
fn is_open(owner: &GatewayOwner, percept: &Percept) -> bool {
    let message: serde_json::Value =
        serde_json::from_slice(percept.payload.as_bytes()).unwrap_or_default();
    let is = |mark: &str| message[mark].as_bool() == Some(true);
    let valve = &owner.config_snapshot().valve;
    message["chat_kind"].as_str() == Some("group")
        && message["type"]
            .as_str()
            .is_none_or(|kind| kind != "reaction")
        && !is("from_me")
        && !is("listen_only")
        && percept.named.is_empty()
        && (monoharness_valve::names_chat(&valve.always_answer, percept)
            || is_allowed_something(owner, percept))
        && !monoharness_valve::is_named(&valve.never_answer, percept)
}

/// Whether the owner said what this group may ask.
fn is_allowed_something(owner: &GatewayOwner, percept: &Percept) -> bool {
    !allowed_there(owner, &percept.place).is_empty()
}

/// What the owner allows the group `place` to ask.
fn allowed_there(owner: &GatewayOwner, place: &PlaceId) -> Vec<String> {
    let is_it = |account: &crate::config::PersonAccountConfig| {
        account.body_id.as_str() == crate::config::GROUP && account.account_id == place.as_str()
    };
    (owner.config_snapshot().persons.iter())
        .filter(|person| person.accounts.iter().any(is_it))
        .map(|person| (person.limits.as_ref()).map_or_else(String::new, |l| l.may.clone()))
        .collect()
}

/// Which of `said` the assistant should answer, or `None` when that could not be found out.
async fn meant_for_it(
    owner: &GatewayOwner,
    (soul, name): (&str, &str),
    place: &PlaceId,
    said: &[Percept],
) -> Option<Vec<usize>> {
    let words = |percept: &Percept| {
        let read = super::chats::AppMessage::read(place.as_str(), percept.payload.as_bytes());
        let read = read.filter(|message| !message.text.is_empty())?;
        Some((read.from.unwrap_or_default(), read.text, read.chat))
    };
    let new: Vec<(usize, String, String)> = said
        .iter()
        .enumerate()
        .filter_map(|(i, percept)| words(percept).map(|(from, text, _)| (i, from, text)))
        .collect();
    if new.is_empty() {
        return Some(Vec::new());
    }
    let instructions = if soul == crate::souls::DEFAULT_SOUL_ID {
        owner.soul_settings().instructions
    } else {
        owner.soul_record(soul).and_then(|soul| soul.instructions())
    };
    let mut instructions = instructions.unwrap_or_default();
    for may in (allowed_there(owner, place).iter()).filter(|may| !may.is_empty()) {
        instructions.push_str(&format!("\nThe owner allows this group: {may}"));
    }
    let kinds = [EventKind::Percept, EventKind::Action];
    let recent = owner
        .handle()
        .place_tail_for_soul(Some(soul), place.clone(), &kinds, None, RECENT)
        .await
        .unwrap_or_default();
    let recent: Vec<(String, String)> = both_sides(&recent)
        .into_iter()
        .map(|m| (m.from, m.text))
        .collect();
    let title = said.iter().find_map(|percept| words(percept)?.2);
    let (provider, model) = (owner.handle()).metered_classify_route_for_soul(Some(soul))?;
    let mut request = build_group_request(
        &model,
        &GroupQuestion {
            assistant: name,
            group: title.as_deref().unwrap_or_default(),
            instructions: &instructions,
            recent: &recent,
            new: &new,
        },
    );
    request.reasoning_effort = (owner.handle().live_model())
        .lowest_side_call_effort_for_soul(soul, ModelPurpose::Classify);
    let answer = tokio::task::spawn_blocking(move || provider.invoke(&request)).await;
    match answer {
        Ok(Ok(success)) => parse_group_output(&success.raw_text),
        Ok(Err(e)) => {
            (owner.runlog()).warn("groups", &format!("{place} was not weighed: {e}"));
            None
        }
        Err(_) => None,
    }
}
