//! Groups of connected apps that the owner opened by name. People there do not call the assistant,
//! so what nobody addressed is weighed: is it something the assistant should answer?
//!
//! A model weighs, but not for every message. In a quiet group it is asked at once. In a busy one
//! it is asked less often: soon about what has a question mark, later about everything else
//! together. The model says who is left waiting if the assistant stays silent, and for whom. What
//! anybody could answer waits first, so that people can do it themselves, and is looked at again.
//! What people there did not want answered is remembered. While the model does not say anything
//! usable, nobody is meant to have called: the messages wait for the next try, and nothing is
//! answered meanwhile except what does call the assistant.
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monoharness_core::EventKind;
use monoharness_core::Input;
use monoharness_protocol::{ActorId, OpaquePayload, Percept, PlaceId, UNCALLED_MEMBER};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::chats::{Heard, both_sides};
use crate::GatewayOwner;
use crate::notices::{render_offline_missed_groups, render_unread_groups};
use crate::sync_util::UnpoisonedMutexExt as _;
use monoharness_reason::channel_routing::{GroupQuestion, GroupRole, GroupVerdict};

/// People write one thing in several messages, and often somebody else answers.
const PAUSE: Duration = Duration::from_secs(2);
/// The longest pause between two questions to the model in a busy group.
const LONGEST_PAUSE: Duration = Duration::from_secs(15);
/// So long a message without a question mark in a busy group, or a doubtful one, is kept back.
const LATER: Duration = Duration::from_secs(30);
/// More questions to the model than this within [`BUSY_FOR`] make a group busy.
const QUIET: usize = 4;
const BUSY_FOR: Duration = Duration::from_mins(3);
const RECENT: usize = 20;
/// So much of a quoted message is shown to the model.
const QUOTED: usize = 150;
/// How long the model is left alone after it could not weigh a group: twice as long each time.
const RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_mins(2);
const QUESTION_MARKS: [char; 3] = ['?', '？', '؟'];
/// More than this waiting in one group is a flood: it is kept in the chat and not weighed.
const MOST_WAITING: usize = 200;
const MOST_LESSONS: usize = 5;
/// What was passed over is weighed again when, this soon after it, another assistant takes over
/// the group or the owner changes what may be answered there. What could not be weighed is too old
/// for an answer after that.
const FRESH: Duration = Duration::from_mins(10);
const LOOK_BACK: Duration = Duration::from_secs(5);
const LESSONS_FILE: &str = "group_lessons.json";
const PENDING_WEIGH_FILE: &str = "pending_weigh.json";

type AckTx = tokio::sync::oneshot::Sender<Result<crate::TurnOutcome, crate::GatewayError>>;

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingEntry {
    linked: Option<String>,
    percept: Percept,
    saved_ms: u64,
}

#[derive(Default)]
struct PendingWeighInner {
    path: Option<PathBuf>,
    entries: BTreeMap<u64, PendingEntry>,
    next_id: u64,
}

/// Durable list of unaddressed group messages already written to `hot.db` and waiting to be
/// weighed. Survives `SIGKILL` and clean stops so nothing waiting on the weigher is lost.
#[derive(Clone, Default)]
struct PendingWeighLog(Arc<Mutex<PendingWeighInner>>);

type RestoredPending = Vec<(u64, Option<String>, Percept)>;
type ExpiredPending = Vec<(Option<String>, Percept)>;

impl PendingWeighLog {
    fn load(data_dir: &std::path::Path, now_ms: u64) -> (Self, RestoredPending, ExpiredPending) {
        let path = data_dir.join(PENDING_WEIGH_FILE);
        let fresh_ms = u64::try_from(FRESH.as_millis()).unwrap_or(u64::MAX);
        let loaded: BTreeMap<u64, PendingEntry> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let before = loaded.len();
        let mut entries = BTreeMap::new();
        let mut next_id = 1_u64;
        let mut restored = Vec::new();
        let mut expired = Vec::new();
        for (id, entry) in loaded {
            next_id = next_id.max(id.saturating_add(1));
            if now_ms.saturating_sub(entry.saved_ms) < fresh_ms {
                restored.push((id, entry.linked.clone(), entry.percept.clone()));
                entries.insert(id, entry);
            } else {
                expired.push((entry.linked, entry.percept));
            }
        }
        let log = Self(Arc::new(Mutex::new(PendingWeighInner {
            path: Some(path),
            entries,
            next_id,
        })));
        if log.0.lock_unpoisoned("pending weigh lock").entries.len() != before {
            log.persist();
        }
        (log, restored, expired)
    }

    fn contains_same(&self, linked: &Option<String>, percept: &Percept) -> bool {
        let guard = self.0.lock_unpoisoned("pending weigh lock");
        guard.entries.values().any(|entry| {
            &entry.linked == linked
                && entry.percept.place == percept.place
                && entry.percept.actor == percept.actor
                && entry.percept.payload == percept.payload
        })
    }

    fn add(&self, linked: Option<String>, percept: Percept, saved_ms: u64) -> u64 {
        let mut guard = self.0.lock_unpoisoned("pending weigh lock");
        let id = guard.next_id;
        guard.next_id = guard.next_id.saturating_add(1);
        guard.entries.insert(
            id,
            PendingEntry {
                linked,
                percept,
                saved_ms,
            },
        );
        let snap = Self::serialize(&guard);
        drop(guard);
        if let Some((path, bytes)) = snap {
            write_atomic_file(&path, &bytes);
        }
        id
    }

    fn remove_many(&self, ids: impl IntoIterator<Item = u64>) {
        let mut guard = self.0.lock_unpoisoned("pending weigh lock");
        let mut changed = false;
        for id in ids {
            changed |= guard.entries.remove(&id).is_some();
        }
        if !changed {
            return;
        }
        let snap = Self::serialize(&guard);
        drop(guard);
        if let Some((path, bytes)) = snap {
            write_atomic_file(&path, &bytes);
        }
    }

    fn persist(&self) {
        let guard = self.0.lock_unpoisoned("pending weigh lock");
        let snap = Self::serialize(&guard);
        drop(guard);
        if let Some((path, bytes)) = snap {
            write_atomic_file(&path, &bytes);
        }
    }

    fn serialize(inner: &PendingWeighInner) -> Option<(PathBuf, Vec<u8>)> {
        let path = inner.path.as_ref()?;
        let bytes = serde_json::to_vec(&inner.entries).ok()?;
        Some((path.clone(), bytes))
    }
}

fn write_atomic_file(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn submit_with_ack(
    owner: &GatewayOwner,
    linked: Option<String>,
    percept: Percept,
    ack: Option<AckTx>,
) {
    let input = Input::Percept(Box::new(percept));
    if let Err(err) = owner
        .handle()
        .ingress()
        .try_submit_for_soul(linked, input, ack)
    {
        (owner.runlog()).warn(
            "groups",
            &format!("a message of a group was not queued: {err}"),
        );
    }
}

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

/// Whether the owner knows that groups cannot be weighed now. Any group that is weighed ends that.
type Told = Arc<AtomicBool>;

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
                    pending_id: None,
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
    let role = role_in(owner, percept)?;
    let router = owner.handle().router();
    // It is still that assistant's app, unless another one has it now.
    let taken_over = (!owner.has_app_of(linked, &percept.place))
        .then(|| router.body_of_place_or_prefix(&percept.place))
        .flatten();
    let linked = match taken_over {
        Some(body) => router.body_soul(&body),
        None => linked.map(ToOwned::to_owned),
    }
    .filter(|soul| soul != crate::souls::DEFAULT_SOUL_ID);
    let (soul, _) = owner.assistant_at(linked.as_deref(), &percept.place);
    let rules = rules(
        &soul,
        role,
        &instructions_there(owner, &soul, &percept.place),
    );
    Some((linked, rules))
}

fn rules(soul: &str, role: GroupRole, instructions: &str) -> String {
    format!("{soul} {}\n{instructions}", role.as_str())
}

/// Takes what nobody addressed to an assistant, stores it durably before weighing and acking,
/// and hands it on with the assistant as addressee where it should answer.
pub(super) async fn run_open_groups(
    owner: GatewayOwner,
    mut heard: mpsc::UnboundedReceiver<crate::waist2::Unaddressed>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut groups: BTreeMap<Group, mpsc::Sender<Held>> = BTreeMap::new();
    let passed = PassedOver::default();
    let told = Told::default();
    let now_ms = owner.handle().clock().now().as_millis();
    let (pending, restored, expired_offline) = PendingWeighLog::load(owner.data_dir(), now_ms);
    let mut told_offline = std::collections::BTreeSet::new();
    for (linked, percept) in expired_offline {
        let (soul, _) = owner.assistant_at(linked.as_deref(), &percept.place);
        let lang = owner.config_snapshot().soul.language.clone();
        record_expired(
            owner.handle().channels(),
            owner.runlog(),
            &percept.place,
            &soul,
            "expired_while_offline",
            &lang,
            now_ms,
        );
        if told_offline.insert((soul.clone(), percept.place.clone())) {
            let title = words(&percept).and_then(|(_, _, t)| t);
            let group = title.as_deref().unwrap_or(percept.place.as_str());
            (owner.tell_owner(&soul, |language| {
                render_offline_missed_groups(language, group)
            }))
            .await;
        }
    }
    let mut look_back = tokio::time::interval(LOOK_BACK);
    for (pid, linked, percept) in restored {
        if role_in(&owner, &percept).is_none() {
            pending.remove_many([pid]);
            continue;
        }
        let group = (linked, percept.place.clone());
        let held = Held {
            is_recorded: true,
            pending_id: Some(pid),
            ..Held::new(percept)
        };
        let listener = groups.entry(group.clone()).or_insert_with(|| {
            let (listener, heard) = mpsc::channel(MOST_WAITING);
            let owner = owner.clone_without_guard();
            let shared = (Arc::clone(&passed), Arc::clone(&told), pending.clone());
            tokio::spawn(listen(
                owner,
                group.clone(),
                heard,
                shared,
                shutdown.clone(),
            ));
            listener
        });
        if listener.try_send(held).is_err() {
            pending.remove_many([pid]);
        }
    }
    loop {
        let arrived = tokio::select! {
            biased;
            _ = shutdown.changed() => { if *shutdown.borrow() { break; } continue; }
            heard = heard.recv() => match heard {
                Some((linked, percept, ack)) => {
                    let Some(role) = role_in(&owner, &percept) else {
                        if is_said_in_a_group(&percept) && percept.addressees.is_empty() {
                            passed.lock_unpoisoned("messages passed over lock").push(Passed {
                                percept: percept.clone(),
                                since: Instant::now(),
                                linked: linked.clone(),
                                rules: None,
                            });
                        }
                        submit_with_ack(&owner, linked, percept, ack);
                        continue;
                    };
                    // Persist with `uncalled_member` in both `pending_weigh.json` and `hot.db` before
                    // acking, so `recorded_unaddressed` reuses the single log event when weighing
                    // later addresses it, and replays match `is_in_the_log` ignoring `uncalled_member`.
                    let mut raw = uncalled(percept, role);
                    raw.addressees.clear();
                    if pending.contains_same(&linked, &raw) {
                        submit_with_ack(&owner, linked, raw, ack);
                        continue;
                    }
                    let now_ms = owner.handle().clock().now().as_millis();
                    let pid = pending.add(linked.clone(), raw.clone(), now_ms);
                    submit_with_ack(&owner, linked.clone(), raw.clone(), ack);
                    let held = Held {
                        is_recorded: true,
                        pending_id: Some(pid),
                        ..Held::new(raw)
                    };
                    vec![(linked, held)]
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
                let shared = (Arc::clone(&passed), Arc::clone(&told), pending.clone());
                tokio::spawn(listen(
                    owner,
                    group.clone(),
                    heard,
                    shared,
                    shutdown.clone(),
                ));
                listener
            });
            if let Err(e) = listener.try_send(held) {
                let overflow = e.into_inner();
                if let Some(pid) = overflow.pending_id {
                    pending.remove_many([pid]);
                }
                record(&owner, group.0, overflow).await;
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
    /// Entry id in [`PendingWeighLog`], removed once weighed and settled.
    pending_id: Option<u64>,
}

impl Held {
    /// Only the weighing says whom the message is for, so a quote alone addresses nobody.
    fn new(mut percept: Percept) -> Self {
        percept.addressees.clear();
        Self {
            percept,
            since: Instant::now(),
            need: None,
            has_waited: false,
            is_recorded: false,
            pending_id: None,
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
                if is_busy && !text.contains(QUESTION_MARKS) {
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
    /// How often in a row the group could not be weighed, and when that is tried again.
    failed: u32,
    again_at: Option<Instant>,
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

    /// Notes whether the model weighed the group.
    fn note(&mut self, has_worked: bool) {
        self.failed = if has_worked { 0 } else { self.failed + 1 };
        let rest = RETRY * 2_u32.saturating_pow(self.failed.saturating_sub(1)).min(100);
        self.again_at = (!has_worked).then(|| Instant::now() + rest.min(LONGEST_RETRY));
    }

    fn is_due(&self, held: &[Held]) -> bool {
        if self.again_at.is_some_and(|at| at > Instant::now()) {
            return false;
        }
        let rested = (self.weighed.back()).is_none_or(|last| last.elapsed() >= self.pause());
        let ready = || held.iter().filter(|h| !h.is_kept_back());
        ready().any(|h| h.need == Some(Need::Soon) && rested || h.since.elapsed() >= LATER)
            || ready().next().is_some() && ready().all(|h| h.need == Some(Need::Never))
    }
}

/// Records a quiet reason on `place` and emits a log line when waiting group messages expire.
fn record_expired(
    channels: &std::sync::Arc<std::sync::Mutex<crate::channels::ChannelStore>>,
    runlog: &crate::runlog::RunLog,
    place: &PlaceId,
    soul_id: &str,
    reason: &str,
    language: &str,
    timestamp_ms: u64,
) {
    let is_id = crate::notices::normalize_soul_language(language) == Some("id");
    let detail = match (reason, is_id) {
        ("expired_while_offline", true) => "Mono berhenti sebelum sempat membaca pesan ini",
        ("expired_while_offline", false) => "Mono stopped before it could read this message",
        (_, true) => "Pesan sudah lebih dari 10 menit sebelum sempat ditimbang",
        (_, false) => "Message became older than 10 minutes before it could be weighed",
    };
    let mut ch_store = channels.lock().unwrap_or_else(|e| e.into_inner());
    let _ = ch_store.push_quiet(
        place.as_str(),
        crate::channels::QuietRecord {
            soul_id: soul_id.to_owned(),
            reason: reason.to_owned(),
            kind: Some(detail.to_owned()),
            timestamp_ms,
        },
    );
    drop(ch_store);
    runlog.warn(
        "groups",
        &format!(
            "{place}: waiting message dropped ({reason}, older than {}m), not answered",
            FRESH.as_secs() / 60
        ),
    );
}

/// Records `weigh_unavailable` on the group's quiet log once per failed round (not per retry).
fn note_weigh_failure(
    channels: &std::sync::Arc<std::sync::Mutex<crate::channels::ChannelStore>>,
    place: &PlaceId,
    soul_id: &str,
    failed_count: u32,
    timestamp_ms: u64,
) {
    if failed_count != 1 {
        return;
    }
    let mut ch_store = channels.lock().unwrap_or_else(|e| e.into_inner());
    let _ = ch_store.push_quiet(
        place.as_str(),
        crate::channels::QuietRecord {
            soul_id: soul_id.to_owned(),
            reason: "weigh_unavailable".to_owned(),
            kind: None,
            timestamp_ms,
        },
    );
}

/// Weighs what is said in one group, in the order it was said.
async fn listen(
    owner: GatewayOwner,
    group: Group,
    mut heard: mpsc::Receiver<Held>,
    (passed, told, pending): (PassedOver, Told, PendingWeighLog),
    mut shutdown: watch::Receiver<bool>,
) {
    let (linked, place) = &group;
    let mut habits = Habits::default();
    let mut held: Vec<Held> = Vec::new();
    loop {
        if *shutdown.borrow() {
            return;
        }
        if held.is_empty() {
            let Some(first) = heard.recv().await else {
                return;
            };
            held.push(first);
        }
        let is_ending = tokio::select! {
            () = tokio::time::sleep(PAUSE) => false,
            _ = shutdown.changed() => *shutdown.borrow(),
        };
        while let Ok(next) = heard.try_recv() {
            held.push(next);
        }
        if is_ending {
            for item in held {
                // Pending entries are already in `hot.db` and stay in `pending_weigh.json`
                // so the next start finishes weighing them.
                if item.pending_id.is_none() {
                    record(&owner, linked.clone(), item).await;
                }
            }
            return;
        }
        let (soul, name) = owner.assistant_at(linked.as_deref(), place);
        let instructions = instructions_there(&owner, &soul, place);
        let role = (held.last().and_then(|held| role_in(&owner, &held.percept)))
            .unwrap_or(GroupRole::Guest);
        let is_busy = habits.is_busy();
        for held in &mut held {
            (held.need).get_or_insert_with(|| Need::of(&held.percept, is_busy));
        }
        if !habits.is_due(&held) {
            continue;
        }
        let (kept, mut batch): (Vec<Held>, Vec<Held>) =
            held.into_iter().partition(Held::is_kept_back);
        for item in batch.iter_mut().filter(|_| habits.failed > 0) {
            item.has_waited |= item.since.elapsed() >= LATER;
        }
        held = kept;
        let is_wordless = |h: &Held| h.need == Some(Need::Never);
        let verdict = if batch.iter().all(is_wordless) {
            GroupVerdict::default()
        } else {
            habits.weighed.push_back(Instant::now());
            let weighing = weigh(
                &owner,
                (&soul, &name, role),
                &instructions,
                place,
                &held,
                &batch,
            );
            let verdict = tokio::select! {
                verdict = weighing => verdict,
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return;
                    }
                    Some(GroupVerdict::default())
                }
            };
            habits.note(verdict.is_some());
            let Some(verdict) = verdict else {
                (owner.runlog()).warn(
                    "groups",
                    &format!("{place}: could not be weighed, so nothing is answered yet"),
                );
                note_weigh_failure(
                    owner.handle().channels(),
                    place,
                    &soul,
                    habits.failed,
                    owner.handle().clock().now().as_millis(),
                );
                let title = batch.iter().find_map(|held| words(&held.percept)?.2);
                for item in batch.iter_mut().filter(|item| !item.is_recorded) {
                    hand_on(&owner, linked.clone(), item.percept.clone()).await;
                    item.is_recorded = true;
                }
                let batch_ids: Vec<u64> = batch.iter().filter_map(|h| h.pending_id).collect();
                let had_old = keep_for_later(batch, &mut held);
                let still_pending: std::collections::BTreeSet<u64> =
                    held.iter().filter_map(|h| h.pending_id).collect();
                pending.remove_many(
                    batch_ids
                        .into_iter()
                        .filter(|id| !still_pending.contains(id)),
                );
                if had_old {
                    let lang = owner.config_snapshot().soul.language.clone();
                    record_expired(
                        owner.handle().channels(),
                        owner.runlog(),
                        place,
                        &soul,
                        "expired_waiting",
                        &lang,
                        owner.handle().clock().now().as_millis(),
                    );
                }
                if had_old && !told.swap(true, Ordering::Relaxed) {
                    let group = title.as_deref().unwrap_or(place.as_str());
                    (owner.tell_owner(&soul, |language| render_unread_groups(language, group)))
                        .await;
                }
                continue;
            };
            told.store(false, Ordering::Relaxed);
            verdict
        };
        (owner.runlog()).info(
            "groups",
            &format!(
                "{place}: {name} weighed {} new, and {}",
                batch.len(),
                if verdict.answers.is_empty() {
                    "nobody waits for it".to_owned()
                } else {
                    let immediate = verdict.answers.iter().filter(|a| !a.is_for_anyone).count();
                    let waiting = verdict.answers.len() - immediate;
                    format!("answers {immediate}, waits on {waiting} for anyone")
                }
            ),
        );
        if let Some(lesson) = &verdict.lesson {
            Lessons::of(&owner).learn(place, lesson);
        }
        let (to_record, to_hold, to_pass) = partition_verdict(batch, &verdict, &soul, is_wordless);
        held.extend(to_hold);
        if !to_pass.is_empty() {
            let mut passed_guard = passed.lock_unpoisoned("messages passed over lock");
            for (percept, since) in to_pass {
                passed_guard.push(Passed {
                    percept,
                    since,
                    linked: linked.clone(),
                    rules: Some(rules(&soul, role, &instructions)),
                });
            }
        }
        let mut done_ids = Vec::new();
        for mut item in to_record {
            let pid = item.pending_id.take();
            record(&owner, linked.clone(), item).await;
            if let Some(id) = pid {
                done_ids.push(id);
            }
        }
        pending.remove_many(done_ids);
    }
}

/// Splits a weighed batch into `(to_record, to_hold, to_pass)`. Every message matched by
/// `verdict.answers` is addressed once (or held once if `is_for_anyone` and not yet waited).
fn partition_verdict(
    batch: Vec<Held>,
    verdict: &GroupVerdict,
    soul: &str,
    is_wordless: impl Fn(&Held) -> bool,
) -> (Vec<Held>, Vec<Held>, Vec<(Percept, Instant)>) {
    let mut to_record = Vec::new();
    let mut to_hold = Vec::new();
    let mut to_pass = Vec::new();
    for (i, mut item) in batch.into_iter().enumerate() {
        if let Some(ans) = verdict.answer_for(i) {
            if ans.is_for_anyone && !item.has_waited {
                item.has_waited = true;
                item.since = Instant::now();
                item.need = Some(Need::Later);
                to_hold.push(item);
                continue;
            }
            item.percept.addressees = vec![ActorId::new(soul)];
        } else if !is_wordless(&item) {
            to_pass.push((item.percept.clone(), item.since));
        }
        to_record.push(item);
    }
    (to_record, to_hold, to_pass)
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

/// Keeps in `held` what could not be weighed, for the next try: the newest messages with words.
/// Whether something was given up, because it is too old for an answer now.
fn keep_for_later(batch: Vec<Held>, held: &mut Vec<Held>) -> bool {
    let (fresh, old): (Vec<Held>, Vec<Held>) = (batch.into_iter())
        .filter(|item| item.need != Some(Need::Never))
        .partition(|item| item.since.elapsed() < FRESH);
    let too_many = fresh.len().saturating_sub(RECENT);
    held.extend(fresh.into_iter().skip(too_many));
    held.sort_by_key(|item| item.since);
    !old.is_empty()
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

/// Whether nothing but a quote of the assistant's own words calls it in a group. People quote also
/// to laugh about something or to show it to others, so that is weighed. An answer to a question of
/// the assistant is for it.
pub(crate) fn is_only_quoted(percept: &Percept) -> bool {
    let message: serde_json::Value =
        serde_json::from_slice(percept.payload.as_bytes()).unwrap_or_default();
    let has_asked = (message["quoted_text"].as_str()).is_some_and(|quoted| {
        let is_end = |c: char| c.is_alphanumeric() || QUESTION_MARKS.contains(&c);
        (quoted.chars().rev().find(|c| is_end(*c))).is_some_and(|c| QUESTION_MARKS.contains(&c))
    });
    message["quoted_from"]["me"].as_bool() == Some(true)
        && !has_asked
        && is_said_in_a_group(percept)
}

/// Marks a message that called nobody with what the assistant is in that group, so that it knows both
/// when it is to answer.
fn uncalled(mut percept: Percept, role: GroupRole) -> Percept {
    let message = serde_json::from_slice(percept.payload.as_bytes());
    if let Ok(serde_json::Value::Object(mut message)) = message {
        message.insert(UNCALLED_MEMBER.to_owned(), role.as_str().into());
        let marked = serde_json::Value::Object(message).to_string();
        percept.payload = OpaquePayload::from_bytes(marked.as_bytes());
    }
    percept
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

/// What the assistant is in this group, or `None` when it answers there only when it is called. As a
/// guest it says less, so that counts where the owner named the group twice.
fn role_in(owner: &GatewayOwner, percept: &Percept) -> Option<GroupRole> {
    let valve = &owner.config_snapshot().valve;
    if !is_said_in_a_group(percept) || monoharness_valve::is_named(&valve.never_answer, percept) {
        None
    } else if monoharness_valve::names_chat(&valve.guest_in, percept) {
        Some(GroupRole::Guest)
    } else {
        (monoharness_valve::names_chat(&valve.always_answer, percept)
            || is_allowed_something(owner, percept))
        .then_some(GroupRole::Host)
    }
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

/// `text`, and in front of it which message it answers.
fn with_quote(quote: Option<&(String, String)>, text: &str) -> String {
    let Some((whom, quoted)) = quote else {
        return text.to_owned();
    };
    let quoted: String = quoted.chars().take(QUOTED).collect();
    format!("[replying to {whom}: \"{quoted}\"] {text}")
}

/// What the assistant is told to do, and what the owner allows in this group.
fn instructions_there(owner: &GatewayOwner, soul: &str, place: &PlaceId) -> String {
    let mut instructions = owner.soul_instructions(soul);
    for may in (allowed_there(owner, place).iter()).filter(|may| !may.is_empty()) {
        instructions.push_str(&format!("\nThe owner allows this group: {may}"));
    }
    instructions
}

/// Which messages of `batch` the assistant should answer, or `None` when that could not be found
/// out. `kept_back` are older ones that are not decided now.
async fn weigh(
    owner: &GatewayOwner,
    (soul, name, role): (&str, &str, GroupRole),
    instructions: &str,
    place: &PlaceId,
    kept_back: &[Held],
    batch: &[Held],
) -> Option<GroupVerdict> {
    let mut new: Vec<(usize, String, String)> = Vec::new();
    let mut aside: Vec<(String, String)> = Vec::new();
    for (i, held) in batch.iter().enumerate() {
        let Some((from, text, _)) = words(&held.percept) else {
            continue;
        };
        let quote = super::chats::quote_of(held.percept.payload.as_bytes());
        let text = with_quote(quote.as_ref(), &text);
        match held.need {
            Some(Need::Never) => aside.push((from, text)),
            _ => new.push((i, from, text)),
        }
    }
    let Some(&(last, _, _)) = new.last() else {
        return Some(GroupVerdict::default());
    };
    let kinds = [EventKind::Percept, EventKind::Action];
    let recent = owner
        .handle()
        .place_tail_for_soul(Some(soul), place.clone(), &kinds, None, RECENT)
        .await
        .unwrap_or_default();
    let kept = (kept_back.iter())
        .filter_map(|held| words(&held.percept).map(|(from, text, _)| (from, text)));
    let mut recent = both_sides(&recent);
    // What could not be weighed before is in the log already, and is asked about as new.
    let is_asked = |m: &Heard| {
        (batch
            .iter()
            .chain(kept_back)
            .filter(|held| held.is_recorded))
        .filter_map(|held| words(&held.percept))
        .any(|(from, text, _)| (from, text) == (m.from.clone(), m.text.clone()))
    };
    while recent.last().is_some_and(is_asked) {
        recent.pop();
    }
    let recent: Vec<(String, String)> = (recent.into_iter())
        .map(|m| (m.from, with_quote(m.quote.as_ref(), &m.text)))
        .chain(kept)
        .chain(aside)
        .collect();
    let title = batch.iter().find_map(|held| words(&held.percept)?.2);
    owner
        .weigh_group(
            soul,
            place.as_str(),
            &GroupQuestion {
                assistant: name,
                group: title.as_deref().unwrap_or_default(),
                role,
                instructions,
                recent: &recent,
                new: &new,
                lessons: &Lessons::of(owner).there(place),
            },
            last,
        )
        .await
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
            pending_id: None,
        }
    }

    #[test]
    fn pending_weigh_log_persists_dedups_expires_and_removes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = held(Need::Soon, 0, false).percept;
        let (log, restored, expired) = PendingWeighLog::load(dir.path(), 1_000_000);
        assert!(restored.is_empty());
        assert!(expired.is_empty());

        let id1 = log.add(None, p.clone(), 1_000_000);
        assert!(log.contains_same(&None, &p));

        // Reload simulates restart after SIGKILL or clean stop while weighing.
        let (log2, restored2, expired2) = PendingWeighLog::load(dir.path(), 1_005_000);
        assert_eq!(restored2.len(), 1);
        assert!(expired2.is_empty());
        assert_eq!(restored2[0].0, id1);
        assert!(log2.contains_same(&None, &p));

        // Remove clears disk state so message is never re-weighed twice.
        log2.remove_many([id1]);
        let (_, restored3, expired3) = PendingWeighLog::load(dir.path(), 1_006_000);
        assert!(restored3.is_empty());
        assert!(expired3.is_empty());

        // Entries older than FRESH are returned as expired on reload (nothing restored).
        let fresh_ms = u64::try_from(FRESH.as_millis()).unwrap();
        let _ = log2.add(None, p, 1_000_000);
        let eleven_min = fresh_ms + 60_000;
        let (_, restored4, expired4) = PendingWeighLog::load(dir.path(), 1_000_000 + eleven_min);
        assert!(restored4.is_empty());
        assert_eq!(expired4.len(), 1);

        let store = std::sync::Arc::new(std::sync::Mutex::new(
            crate::channels::ChannelStore::default(),
        ));
        let runlog = crate::runlog::RunLog::new(
            std::sync::Arc::new(crate::clock::SystemClock::new()),
            crate::DiagnosticSink::new(&monoharness_reason::ProviderSecrets::default()),
            None,
        );
        let place = &expired4[0].1.place;
        record_expired(
            &store,
            &runlog,
            place,
            "soul",
            "expired_while_offline",
            "id",
            1_000_000 + eleven_min,
        );
        let quiet = store.lock().unwrap().quiet_for_place(place.as_str());
        assert_eq!(quiet.len(), 1);
        assert_eq!(quiet[0].reason, "expired_while_offline");
        assert!(
            quiet[0]
                .kind
                .as_deref()
                .is_some_and(|k| k.contains("Mono berhenti sebelum sempat membaca")),
            "quiet={quiet:?}"
        );
        assert!(
            runlog
                .snapshot()
                .iter()
                .any(|e| e.message.contains("expired_while_offline"))
        );
        assert!(
            render_offline_missed_groups("id", "Panitia")
                .contains("Mono berhenti sebelum sempat membaca")
        );
        assert!(
            render_offline_missed_groups("en", "Panitia")
                .contains("Mono stopped before it could read")
        );
    }

    fn weighed(times: usize) -> Habits {
        Habits {
            weighed: std::iter::repeat_n(Instant::now(), times).collect(),
            ..Habits::default()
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
    fn passed_over_messages_older_than_fresh_expire_quietly_without_quiet_entry_or_warning() {
        let passed = PassedOver::default();
        let make = |rules: Option<&str>| Passed {
            percept: held(Need::Soon, 0, false).percept,
            since: held(Need::Soon, FRESH.as_secs() + 10, false).since,
            linked: None,
            rules: rules.map(ToOwned::to_owned),
        };
        let mut items = Vec::new();
        for _ in 0..10 {
            items.push(make(Some("soul host\n")));
        }
        for _ in 0..10 {
            items.push(make(None));
        }
        *passed.lock().expect("lock") = items;
        let again = to_weigh_again(&passed, |_, _| Some((None, "soul host\n".to_owned())));
        assert!(again.is_empty());
        assert!(passed.lock().expect("lock").is_empty());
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
    fn a_model_that_cannot_weigh_is_asked_again_after_longer_and_longer_rests() {
        let mut habits = weighed(0);
        let rest = |habits: &Habits| {
            let left = habits
                .again_at
                .expect("a rest")
                .duration_since(Instant::now());
            Duration::from_secs(left.as_secs_f32().round() as u64)
        };
        for expected in [RETRY, RETRY * 2, RETRY * 4] {
            habits.note(false);
            assert_eq!(rest(&habits), expected);
        }
        assert!(!habits.is_due(&[held(Need::Soon, 60, false)]));
        for _ in 0..40 {
            habits.note(false);
        }
        assert_eq!(rest(&habits), LONGEST_RETRY);
        habits.note(true);
        assert!(habits.is_due(&[held(Need::Soon, 0, false)]));
    }

    #[test]
    fn what_could_not_be_weighed_is_kept_until_it_is_too_old_for_an_answer() {
        let mut kept = Vec::new();
        let batch = vec![
            held(Need::Soon, 40, false),
            held(Need::Never, 30, false),
            held(Need::Later, 20, false),
        ];
        assert!(!keep_for_later(batch, &mut kept));
        assert_eq!(kept.len(), 2, "a sticker needs no second try");
        assert!(keep_for_later(
            vec![held(Need::Soon, FRESH.as_secs() + 1, false)],
            &mut kept
        ));
        assert_eq!(kept.len(), 2);
        let many = (0..100).map(|_| held(Need::Soon, 5, false)).collect();
        let mut kept = Vec::new();
        keep_for_later(many, &mut kept);
        assert_eq!(
            kept.len(),
            RECENT,
            "only the end of a long talk still matters"
        );
    }

    #[test]
    fn a_quote_of_the_assistant_alone_calls_it_only_as_an_answer_to_its_question() {
        let is_only_quoted = |message: serde_json::Value| {
            let mut percept = held(Need::Soon, 0, false).percept;
            percept.payload = OpaquePayload::from_bytes(message.to_string().as_bytes());
            is_only_quoted(&percept)
        };
        let reply = |kind: &str, me: bool, quoted: &str| serde_json::json!({ "chat_kind": kind, "text": "haha", "quoted_text": quoted, "quoted_from": { "name": "Mono", "me": me } });
        assert!(is_only_quoted(reply("group", true, "We meet at 6.")));
        assert!(!is_only_quoted(reply("group", true, "Which day? 🙂")));
        assert!(!is_only_quoted(reply("group", true, "何時ですか？")));
        assert!(!is_only_quoted(reply("group", false, "We meet at 6.")));
        assert!(!is_only_quoted(reply("dm", true, "We meet at 6.")));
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

    #[test]
    fn two_requests_and_chatter_in_one_batch_answer_both_requests_and_pass_chatter() {
        use monoharness_reason::channel_routing::GroupAnswer;
        let batch = vec![
            held(Need::Soon, 2, false),
            held(Need::Soon, 1, false),
            held(Need::Later, 1, false),
            held(Need::Never, 1, false),
        ];
        let verdict = GroupVerdict {
            answers: vec![
                GroupAnswer {
                    message: 0,
                    is_for_anyone: false,
                    is_urgent: false,
                },
                GroupAnswer {
                    message: 1,
                    is_for_anyone: false,
                    is_urgent: false,
                },
            ],
            lesson: None,
        };
        let (to_record, to_hold, to_pass) = partition_verdict(batch, &verdict, "sekretaris", |h| {
            h.need == Some(Need::Never)
        });
        assert_eq!(to_hold.len(), 0);
        assert_eq!(
            to_pass.len(),
            1,
            "only chatter (not wordless) goes to passed"
        );
        assert_eq!(to_record.len(), 4);
        assert_eq!(
            to_record[0].percept.addressees,
            vec![ActorId::new("sekretaris")]
        );
        assert_eq!(
            to_record[1].percept.addressees,
            vec![ActorId::new("sekretaris")]
        );
        assert!(to_record[2].percept.addressees.is_empty());
        assert!(to_record[3].percept.addressees.is_empty());
    }

    #[test]
    fn mixed_batch_holds_for_anyone_while_answering_urgent_immediately() {
        use monoharness_reason::channel_routing::GroupAnswer;
        let batch = vec![held(Need::Soon, 2, false), held(Need::Soon, 1, false)];
        let verdict = GroupVerdict {
            answers: vec![
                GroupAnswer {
                    message: 0,
                    is_for_anyone: true,
                    is_urgent: false,
                },
                GroupAnswer {
                    message: 1,
                    is_for_anyone: false,
                    is_urgent: true,
                },
            ],
            lesson: None,
        };
        let (to_record, to_hold, to_pass) = partition_verdict(batch, &verdict, "sekretaris", |h| {
            h.need == Some(Need::Never)
        });
        assert_eq!(to_hold.len(), 1);
        assert!(to_hold[0].has_waited);
        assert_eq!(to_pass.len(), 0);
        assert_eq!(to_record.len(), 1);
        assert_eq!(
            to_record[0].percept.addressees,
            vec![ActorId::new("sekretaris")]
        );
    }

    #[test]
    fn record_weigh_unavailable_fires_once_per_failed_round_and_resets_after_success() {
        let mut habits = Habits::default();
        let store = std::sync::Arc::new(std::sync::Mutex::new(
            crate::channels::ChannelStore::default(),
        ));
        let place = PlaceId::new("app:group:1");
        habits.note(false);
        note_weigh_failure(&store, &place, "soul", habits.failed, 1_000);
        // Retry of the same failed round must not add another quiet record.
        habits.note(false);
        note_weigh_failure(&store, &place, "soul", habits.failed, 2_000);
        assert_eq!(
            store.lock().unwrap().quiet_for_place(place.as_str()).len(),
            1
        );
        assert_eq!(
            store.lock().unwrap().quiet_for_place(place.as_str())[0].reason,
            "weigh_unavailable"
        );
        // Recovery resets; a later failed round records once again.
        habits.note(true);
        habits.note(false);
        note_weigh_failure(&store, &place, "soul", habits.failed, 3_000);
        assert_eq!(
            store.lock().unwrap().quiet_for_place(place.as_str()).len(),
            2
        );
    }
}
