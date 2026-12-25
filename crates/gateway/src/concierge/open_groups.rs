//! Groups of connected apps that the owner opened by name. People there do not call the assistant,
//! so what nobody addressed is weighed: is it something the assistant should answer?
//!
//! A model weighs, but not for every message. In a quiet group it is asked at once. In a busy one
//! it is asked less often: soon about what has a question mark, later about everything else
//! together. In doubt the assistant waits, so that people can answer themselves, and looks again.
//! What people there did not want answered is remembered.
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monoharness_core::Input;
use monoharness_core::{EventKind, ModelPurpose};
use monoharness_protocol::{ActorId, Percept, PlaceId};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::chats::both_sides;
use crate::GatewayOwner;
use crate::sync_util::UnpoisonedMutexExt as _;
use monoharness_reason::channel_routing::{
    GroupQuestion, GroupVerdict, build_group_request, parse_group_output,
};

/// People write one thing in several messages, and often somebody else answers.
const PAUSE: Duration = Duration::from_secs(2);
/// The longest pause between two questions to the model in a busy group.
const LONGEST_PAUSE: Duration = Duration::from_secs(15);
/// So long a message without a question mark in a busy group, or a doubtful one, is kept back.
const LATER: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(45);
/// More questions to the model than this within [`BUSY_FOR`] make a group busy.
const QUIET: usize = 4;
const BUSY_FOR: Duration = Duration::from_mins(3);
const RECENT: usize = 20;
/// More than this waiting in one group is a flood: it is kept in the chat and not weighed.
const MOST_WAITING: usize = 200;
const MOST_LESSONS: usize = 5;
/// What was passed over is weighed again when, this soon after it, another assistant takes over
/// the group or the owner changes what may be answered there.
const FRESH: Duration = Duration::from_mins(10);
const LOOK_BACK: Duration = Duration::from_secs(5);
const LESSONS_FILE: &str = "group_lessons.json";

/// A group, and the assistant that its app is linked to.
type Group = (Option<String>, PlaceId);

/// A message that nobody answered, and what held in its group then.
struct Passed {
    percept: Percept,
    since: Instant,
    linked: Option<String>,
    /// `None` when the group was not open.
    rules: Option<String>,
}

type PassedOver = Arc<Mutex<Vec<Passed>>>;

/// Takes out what has to be weighed again, because now `rules_now` says something else about the
/// place of a message than when it was passed over.
fn to_weigh_again(
    passed: &PassedOver,
    rules_now: impl Fn(Option<&str>, &Percept) -> Option<(Option<String>, String)>,
) -> Vec<(Option<String>, Held)> {
    let mut passed = passed.lock_unpoisoned("messages passed over lock");
    let mut again = Vec::new();
    for mut item in std::mem::take(&mut *passed) {
        if item.since.elapsed() >= FRESH {
            continue;
        }
        match rules_now(item.linked.as_deref(), &item.percept) {
            Some((linked, rules)) if item.rules.as_ref() != Some(&rules) => {
                let name = |soul: &Option<String>| {
                    ActorId::new(soul.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID))
                };
                if item.percept.audience.members.remove(&name(&item.linked)) {
                    item.percept.audience.members.insert(name(&linked));
                }
                let held = Held {
                    since: item.since,
                    has_waited: true,
                    is_recorded: item.linked == linked,
                    ..Held::new(item.percept)
                };
                again.push((linked, held));
            }
            _ => passed.push(item),
        }
    }
    again
}

/// Who answers in a group now, and by which rules, for what the app of `linked` heard there. `None`
/// when nobody does without being called.
fn rules_now(
    owner: &GatewayOwner,
    linked: Option<&str>,
    percept: &Percept,
) -> Option<(Option<String>, String)> {
    if !is_open(owner, percept) {
        return None;
    }
    let router = owner.handle().router();
    // It is still that assistant's app, unless another one has it now.
    let taken_over = (!router.has_app_at(linked, &percept.place))
        .then(|| router.body_of_place_or_prefix(&percept.place))
        .flatten();
    let linked = match taken_over {
        Some(body) => router.body_soul(&body),
        None => linked.map(ToOwned::to_owned),
    }
    .filter(|soul| soul != crate::souls::DEFAULT_SOUL_ID);
    let (soul, _) = owner.assistant_at(linked.as_deref(), &percept.place);
    let rules = rules(&soul, &instructions_there(owner, &soul, &percept.place));
    Some((linked, rules))
}

fn rules(soul: &str, instructions: &str) -> String {
    format!("{soul}\n{instructions}")
}

/// Takes what nobody addressed to an assistant, and hands it on with the assistant as addressee
/// where it should answer.
pub(super) async fn run_open_groups(
    owner: GatewayOwner,
    mut heard: mpsc::UnboundedReceiver<crate::waist2::Unaddressed>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut groups: BTreeMap<Group, mpsc::Sender<Held>> = BTreeMap::new();
    let passed = PassedOver::default();
    let mut look_back = tokio::time::interval(LOOK_BACK);
    loop {
        let arrived = tokio::select! {
            biased;
            _ = shutdown.changed() => { if *shutdown.borrow() { break; } continue; }
            heard = heard.recv() => match heard {
                Some((linked, percept)) if is_open(&owner, &percept) => {
                    vec![(linked, Held::new(percept))]
                }
                Some((linked, percept)) => {
                    if is_said_in_a_group(&percept) {
                        passed.lock_unpoisoned("messages passed over lock").push(Passed {
                            percept: percept.clone(),
                            since: Instant::now(),
                            linked: linked.clone(),
                            rules: None,
                        });
                    }
                    hand_on(&owner, linked, percept).await;
                    continue;
                }
                None => break,
            },
            _ = look_back.tick() => to_weigh_again(&passed, |linked, percept| rules_now(&owner, linked, percept)),
        };
        for (linked, held) in arrived {
            let group = (linked, held.percept.place.clone());
            let listener = groups.entry(group.clone()).or_insert_with(|| {
                let (listener, heard) = mpsc::channel(MOST_WAITING);
                let owner = owner.clone_without_guard();
                let passed = Arc::clone(&passed);
                tokio::spawn(listen(
                    owner,
                    group.clone(),
                    heard,
                    passed,
                    shutdown.clone(),
                ));
                listener
            });
            if let Err(e) = listener.try_send(held) {
                record(&owner, group.0, e.into_inner()).await;
            }
        }
    }
}

/// A message that is not decided yet.
struct Held {
    percept: Percept,
    since: Instant,
    need: Option<Need>,
    /// It was doubtful once, and people had time to answer.
    has_waited: bool,
    /// The assistant has it in its log already, so only an answer is still to come.
    is_recorded: bool,
}

impl Held {
    fn new(percept: Percept) -> Self {
        Self {
            percept,
            since: Instant::now(),
            need: None,
            has_waited: false,
            is_recorded: false,
        }
    }

    fn is_kept_back(&self) -> bool {
        self.has_waited && self.need == Some(Need::Later) && self.since.elapsed() < LATER
    }
}

/// How soon the model has to look at a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Only pictures of faces, or no words at all.
    Never,
    Later,
    Soon,
}

impl Need {
    fn of(percept: &Percept, is_busy: bool) -> Self {
        match words(percept) {
            Some((_, text, _)) if text.chars().any(char::is_alphanumeric) => {
                if is_busy && !text.contains(['?', '？', '؟']) {
                    Self::Later
                } else {
                    Self::Soon
                }
            }
            _ => Self::Never,
        }
    }
}

/// What is known about a group while the program runs.
#[derive(Default)]
struct Habits {
    weighed: VecDeque<Instant>,
}

impl Habits {
    fn is_busy(&mut self) -> bool {
        while (self.weighed.front()).is_some_and(|at| at.elapsed() > BUSY_FOR) {
            self.weighed.pop_front();
        }
        self.weighed.len() > QUIET
    }

    fn pause(&self) -> Duration {
        let busy = self.weighed.len().saturating_sub(QUIET);
        (PAUSE * u32::try_from(busy).unwrap_or(u32::MAX).min(100)).min(LONGEST_PAUSE)
    }

    fn is_due(&self, held: &[Held]) -> bool {
        let rested = (self.weighed.back()).is_none_or(|last| last.elapsed() >= self.pause());
        let ready = || held.iter().filter(|h| !h.is_kept_back());
        ready().any(|h| h.need == Some(Need::Soon) && rested || h.since.elapsed() >= LATER)
            || ready().next().is_some() && ready().all(|h| h.need == Some(Need::Never))
    }
}

/// Weighs what is said in one group, in the order it was said.
async fn listen(
    owner: GatewayOwner,
    group: Group,
    mut heard: mpsc::Receiver<Held>,
    passed: PassedOver,
    mut shutdown: watch::Receiver<bool>,
) {
    let (linked, place) = &group;
    let mut habits = Habits::default();
    let mut held: Vec<Held> = Vec::new();
    loop {
        if held.is_empty() {
            let Some(first) = heard.recv().await else {
                return;
            };
            held.push(first);
        }
        let is_ending = tokio::select! {
            () = tokio::time::sleep(PAUSE) => false,
            _ = shutdown.changed() => true,
        };
        while let Ok(next) = heard.try_recv() {
            held.push(next);
        }
        if is_ending {
            for held in held {
                record(&owner, linked.clone(), held).await;
            }
            return;
        }
        let (soul, name) = owner.assistant_at(linked.as_deref(), place);
        let instructions = instructions_there(&owner, &soul, place);
        let is_busy = habits.is_busy();
        for held in &mut held {
            (held.need).get_or_insert_with(|| Need::of(&held.percept, is_busy));
        }
        if !habits.is_due(&held) {
            continue;
        }
        let (kept, batch): (Vec<Held>, Vec<Held>) = held.into_iter().partition(Held::is_kept_back);
        held = kept;
        let is_wordless = |h: &Held| h.need == Some(Need::Never);
        let verdict = if batch.iter().all(is_wordless) {
            GroupVerdict::default()
        } else {
            habits.weighed.push_back(Instant::now());
            let weighing = weigh(&owner, (&soul, &name), &instructions, place, &held, &batch);
            let verdict = tokio::select! {
                verdict = tokio::time::timeout(PATIENCE, weighing) => verdict.ok().flatten(),
                _ = shutdown.changed() => Some(GroupVerdict::default()),
            };
            // Nobody notices a question that was passed over. Without an opinion the assistant
            // reads them itself, and may still say nothing.
            verdict.unwrap_or_else(|| {
                (owner.runlog()).warn(
                    "groups",
                    &format!("{place}: the assistant reads it unweighed"),
                );
                GroupVerdict {
                    answer: batch
                        .iter()
                        .rposition(|h| !is_wordless(h))
                        .into_iter()
                        .collect(),
                    ..GroupVerdict::default()
                }
            })
        };
        (owner.runlog()).info(
            "groups",
            &format!(
                "{place}: {name} weighed {} new, answers {}, waits with {}",
                batch.len(),
                verdict.answer.len(),
                verdict.wait.len()
            ),
        );
        if let Some(lesson) = &verdict.lesson {
            Lessons::of(&owner).learn(place, lesson);
        }
        for (i, mut item) in batch.into_iter().enumerate() {
            if verdict.answer.contains(&i) {
                item.percept.addressees = vec![ActorId::new(&soul)];
            } else if verdict.wait.contains(&i) && !item.has_waited {
                item.has_waited = true;
                item.since = Instant::now();
                item.need = Some(Need::Later);
                held.push(item);
                continue;
            } else if !is_wordless(&item) {
                passed
                    .lock_unpoisoned("messages passed over lock")
                    .push(Passed {
                        percept: item.percept.clone(),
                        since: item.since,
                        linked: linked.clone(),
                        rules: Some(rules(&soul, &instructions)),
                    });
            }
            record(&owner, linked.clone(), item).await;
        }
    }
}

/// What people of each group did not want answered, kept in one file.
struct Lessons(PathBuf);

impl Lessons {
    fn of(owner: &GatewayOwner) -> Self {
        Self(owner.data_dir().join(LESSONS_FILE))
    }

    fn all(&self) -> BTreeMap<String, Vec<String>> {
        (std::fs::read(&self.0).ok())
            .and_then(|file| serde_json::from_slice(&file).ok())
            .unwrap_or_default()
    }

    fn there(&self, place: &PlaceId) -> Vec<String> {
        self.all().remove(place.as_str()).unwrap_or_default()
    }

    fn learn(&self, place: &PlaceId, lesson: &str) {
        let lesson: String = lesson.trim().chars().take(200).collect();
        let mut all = self.all();
        let there = all.entry(place.as_str().to_owned()).or_default();
        if lesson.is_empty() || there.contains(&lesson) {
            return;
        }
        there.push(lesson);
        if there.len() > MOST_LESSONS {
            there.remove(0);
        }
        // A lesson that cannot be written is learned again the next time.
        if let Ok(file) = serde_json::to_vec_pretty(&all) {
            let _ = std::fs::write(&self.0, file);
        }
    }
}

/// Gives a message to the log of its assistant, unless it is there and nothing is to be answered.
async fn record(owner: &GatewayOwner, linked: Option<String>, held: Held) {
    if !held.is_recorded || !held.percept.addressees.is_empty() {
        hand_on(owner, linked, held.percept).await;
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

/// Words of a person to a group, and not to an assistant by name.
fn is_said_in_a_group(percept: &Percept) -> bool {
    let message: serde_json::Value =
        serde_json::from_slice(percept.payload.as_bytes()).unwrap_or_default();
    let is = |mark: &str| message[mark].as_bool() == Some(true);
    message["chat_kind"].as_str() == Some("group")
        && message["type"].as_str() != Some("reaction")
        && !is("from_me")
        && !is("listen_only")
        && percept.named.is_empty()
}

/// Whether the assistant answers in this group without being called.
fn is_open(owner: &GatewayOwner, percept: &Percept) -> bool {
    let valve = &owner.config_snapshot().valve;
    is_said_in_a_group(percept)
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

/// Who wrote what, and in which chat. Nothing for a message without words.
fn words(percept: &Percept) -> Option<(String, String, Option<String>)> {
    let read = super::chats::AppMessage::read(percept.place.as_str(), percept.payload.as_bytes());
    let read = read.filter(|message| !message.text.is_empty())?;
    Some((read.from.unwrap_or_default(), read.text, read.chat))
}

/// What the assistant is told to do, and what the owner allows in this group.
fn instructions_there(owner: &GatewayOwner, soul: &str, place: &PlaceId) -> String {
    let instructions = if soul == crate::souls::DEFAULT_SOUL_ID {
        owner.soul_settings().instructions
    } else {
        owner.soul_record(soul).and_then(|soul| soul.instructions())
    };
    let mut instructions = instructions.unwrap_or_default();
    for may in (allowed_there(owner, place).iter()).filter(|may| !may.is_empty()) {
        instructions.push_str(&format!("\nThe owner allows this group: {may}"));
    }
    instructions
}

/// Which messages of `batch` the assistant should answer, or `None` when that could not be found
/// out. `kept` are older ones that are not decided now.
async fn weigh(
    owner: &GatewayOwner,
    (soul, name): (&str, &str),
    instructions: &str,
    place: &PlaceId,
    kept: &[Held],
    batch: &[Held],
) -> Option<GroupVerdict> {
    let mut new: Vec<(usize, String, String)> = Vec::new();
    let mut aside: Vec<(String, String)> = Vec::new();
    for (i, held) in batch.iter().enumerate() {
        let Some((from, text, _)) = words(&held.percept) else {
            continue;
        };
        match held.need {
            Some(Need::Never) => aside.push((from, text)),
            _ if held.has_waited => new.push((i, from, format!("{text} (waited)"))),
            _ => new.push((i, from, text)),
        }
    }
    if new.is_empty() {
        return Some(GroupVerdict::default());
    }
    let kinds = [EventKind::Percept, EventKind::Action];
    let recent = owner
        .handle()
        .place_tail_for_soul(Some(soul), place.clone(), &kinds, None, RECENT)
        .await
        .unwrap_or_default();
    let kept =
        (kept.iter()).filter_map(|held| words(&held.percept).map(|(from, text, _)| (from, text)));
    let recent: Vec<(String, String)> = (both_sides(&recent).into_iter())
        .map(|m| (m.from, m.text))
        .chain(kept)
        .chain(aside)
        .collect();
    let title = batch.iter().find_map(|held| words(&held.percept)?.2);
    let (provider, model) = (owner.handle()).metered_classify_route_for_soul(Some(soul))?;
    let mut request = build_group_request(
        &model,
        &GroupQuestion {
            assistant: name,
            group: title.as_deref().unwrap_or_default(),
            instructions,
            recent: &recent,
            new: &new,
            lessons: &Lessons::of(owner).there(place),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn held(need: Need, ago: u64, has_waited: bool) -> Held {
        let nobody = ActorId::new("app:user:1");
        let percept = Percept::minimal(
            nobody.clone(),
            PlaceId::new("app:group:1"),
            monoharness_protocol::Audience::new([nobody]),
            monoharness_protocol::Time::from_millis(1),
            monoharness_protocol::OpaquePayload::from_bytes(b"{}"),
        );
        let since = Instant::now()
            .checked_sub(Duration::from_secs(ago))
            .expect("the computer runs for longer");
        Held {
            percept,
            since,
            need: Some(need),
            has_waited,
            is_recorded: false,
        }
    }

    fn weighed(times: usize) -> Habits {
        Habits {
            weighed: std::iter::repeat_n(Instant::now(), times).collect(),
        }
    }

    #[test]
    fn what_was_passed_over_is_weighed_again_once_somebody_may_answer_it() {
        let said = |ago, rules: Option<&str>| Passed {
            percept: held(Need::Soon, 0, false).percept,
            since: held(Need::Soon, ago, false).since,
            linked: None,
            rules: rules.map(ToOwned::to_owned),
        };
        let now = |_: Option<&str>, _: &Percept| {
            Some((Some("info".to_owned()), "info: meetings".to_owned()))
        };
        let passed = PassedOver::default();
        *passed.lock().expect("lock") = vec![
            said(FRESH.as_secs() + 1, None),
            said(50, None),
            said(50, Some("mono: nothing")),
            said(50, Some("info: meetings")),
        ];
        assert!(
            to_weigh_again(&passed, |_, _| None).is_empty(),
            "still closed"
        );
        let again = to_weigh_again(&passed, now);
        assert_eq!(again.len(), 2);
        assert!((again.iter()).all(|(to, held)| to.as_deref() == Some("info") && held.has_waited));
        assert!(to_weigh_again(&passed, now).is_empty(), "only once");
    }

    #[test]
    fn a_busy_group_is_asked_about_less_often_and_a_quiet_one_at_once() {
        assert_eq!(weighed(QUIET).pause(), Duration::ZERO);
        assert!(weighed(QUIET).is_due(&[held(Need::Soon, 0, false)]));
        assert_eq!(weighed(QUIET + 3).pause(), PAUSE * 3);
        assert_eq!(weighed(90).pause(), LONGEST_PAUSE);
        assert!(!weighed(90).is_due(&[held(Need::Soon, 0, false)]));
        assert!(weighed(90).is_due(&[held(Need::Soon, 30, false)]));
    }

    #[test]
    fn what_can_wait_is_collected_and_what_has_no_words_needs_no_model() {
        let habits = weighed(0);
        assert!(!habits.is_due(&[held(Need::Later, 5, false)]));
        assert!(habits.is_due(&[held(Need::Later, 30, false)]));
        assert!(habits.is_due(&[held(Need::Never, 0, false)]));
        // Doubtful once: people get their time, whatever else is said meanwhile.
        assert!(!habits.is_due(&[held(Need::Later, 5, true)]));
        assert!(held(Need::Later, 5, true).is_kept_back());
        assert!(!held(Need::Later, 30, true).is_kept_back());
    }

    #[test]
    fn in_a_busy_group_a_question_mark_is_looked_at_first() {
        let need = |text: &str, is_busy: bool| {
            let mut held = held(Need::Soon, 0, false);
            let said =
                serde_json::json!({ "chat_kind": "group", "sender_name": "Joko", "text": text });
            held.percept.payload =
                monoharness_protocol::OpaquePayload::from_bytes(said.to_string().as_bytes());
            Need::of(&held.percept, is_busy)
        };
        assert_eq!(need("when is the meeting?", true), Need::Soon);
        assert_eq!(need("see you there", true), Need::Later);
        assert_eq!(need("see you there", false), Need::Soon);
        assert_eq!(need("👍👍", false), Need::Never);
    }
}
