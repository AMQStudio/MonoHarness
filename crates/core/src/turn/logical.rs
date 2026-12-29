//! Turn continuity derived from the initiating percept and its durable events.

use std::collections::{BTreeMap, BTreeSet};

use crate::mini_json::{Value, b, obj, opt_s, opt_string, s, u};
use monoharness_protocol::{
    ActionId, ActorId, CapabilityId, EventId, OpaquePayload, ReceiptOutcome, Taint,
    TerminationReason, Time,
};

use crate::context::{BeforeEnd, FailingCapability, TurnNote};
use crate::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
use crate::ports::{Doors, Store};
use crate::state::{TurnCause, TurnEntry, TurnProgress};
use crate::{Core, CoreError, Effect};

pub(super) use crate::state::TurnProgress as Progress;

use super::context_emit::{
    append_and_apply, is_core_run_read, wake_reasoning_about, wake_reasoning_for_event_with_extra,
};

pub(super) const STARTED: &str = "turn.started";
pub(super) const SPEECH: &str = "turn.speech";
/// The rule that refuses to ask the owner while words written in the turn are not read yet.
pub const UNREAD_MESSAGE: &str = "valve.approval.unread_message";
pub(super) const WAIT_APPROVAL: &str = "turn.waiting_approval";
pub(super) const WAIT_BACKGROUND: &str = "turn.waiting_background";
pub(super) const BACKGROUND_COMPLETED: &str = "turn.background_completed";
pub(super) const WAIT_QUESTION: &str = "turn.waiting_question";
pub(super) const QUESTION_RESOLVED: &str = "turn.question_resolved";
pub(super) const COMPLETED: &str = "turn.completed";
pub(super) const FAILED: &str = "turn.failed";
/// Something arrived that the next step has to show: a message or a job result.
const INPUT: &str = "turn.input";
/// The prompt that is being built shows everything that waited.
const INPUT_TAKEN: &str = "turn.input_taken";
pub(super) const CANCELLED: &str = "turn.cancelled";
/// The model wants to end, but something is unresolved: it gets one more step with the facts.
const CHECK: &str = "turn.check";
/// Failures of one capability in a turn from which on the model is told about them.
const FAILURES_WORTH_A_NOTE: u32 = 3;
/// Identical consecutive successful `(call, result)` receipts from which a step counts as no progress.
const REPEATS_WITHOUT_PROGRESS: u32 = 3;
const VIEW: &str = "turn.view";
/// The turn of a task exists but has not started.
pub(super) const QUEUED: &str = "turn.queued";
/// The task has used its share of the budget.
pub(super) const REPORT_NOW: &str = "turn.report_now";
const STALLED: &str = "turn.non_progress";
/// The turn goes on after an interruption; `reason` says which one.
pub(super) const RECOVERY: &str = "turn.recovery";
/// `reason` of a [`RECOVERY`] after the process stopped during the turn.
pub(super) const RESTART: &str = "restart";

#[derive(Debug)]
pub(super) struct LogicalTurn {
    pub id: String,
    pub root: EventRecord,
}

pub(super) fn requested_id(event: &EventRecord) -> Option<&str> {
    match &event.detail {
        Some(EventDetail::PerceptMeta {
            correlation_id: Some(id),
            ..
        }) => id
            .as_str()
            .strip_prefix("turn-")
            .filter(|suffix| !suffix.is_empty())
            .map(|_| id.as_str()),
        _ => None,
    }
}

/// The id of the turn that `root` starts: the one the channel asked for, or one of our own.
fn turn_id(root: &EventRecord) -> String {
    requested_id(root)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("turn-ev-{}", root.id.as_u64()))
}

/// Whether `record` stands for the first model call of a proactive turn.
pub(super) fn is_start(record: &EventRecord) -> bool {
    label(record) == Some(STARTED)
}

pub(super) fn label(record: &EventRecord) -> Option<&str> {
    match &record.detail {
        Some(EventDetail::Verdict { label, .. }) if record.kind == EventKind::Verdict => {
            label.starts_with("turn.").then_some(label.as_str())
        }
        _ => None,
    }
}

pub(super) fn metadata(record: &EventRecord) -> Value {
    crate::mini_json::parse(&String::from_utf8_lossy(record.payload.as_bytes())).unwrap_or_default()
}

fn root_of_marker<S: Store>(
    core: &Core<S>,
    record: &EventRecord,
) -> Result<Option<LogicalTurn>, CoreError> {
    let value = metadata(record);
    let Some(id) = value.get("turn_id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(root_id) = value.get("root_event_id").and_then(Value::as_u64) else {
        return Ok(None);
    };
    Ok(core
        .store()
        .get(EventId::new(root_id))?
        .map(|root| LogicalTurn {
            id: id.to_owned(),
            root,
        }))
}

/// Starts the turn of the message `root` and asks the model.
pub(super) fn start<S: Store>(
    core: &mut Core<S>,
    root: &EventRecord,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let turn = LogicalTurn {
        id: turn_id(root),
        root: root.clone(),
    };
    let cause = if core.state().is_automated_actor(&root.actor) {
        TurnCause::AutomatedPeer
    } else {
        TurnCause::Person
    };
    turn.record(
        core,
        root,
        STARTED,
        obj(vec![("cause".into(), s(cause.as_str()))]),
        now,
    )?;
    let effects = wake_reasoning_for_event_with_extra(core, root, &[], now, doors)?;
    close_unasked(core, &turn, root, &effects, now)?;
    Ok(effects)
}

/// Starts a turn that no message asked for, about `subject`: a reminder that is due, a promise
/// that failed, a monitor, or a scheduled digest. `related` are further events its first prompt shows.
pub(super) fn start_proactive<S: Store>(
    core: &mut Core<S>,
    subject: &EventRecord,
    cause: TurnCause,
    digest_ids: &[EventId],
    related: &[EventId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    // One subject can come up again and again, so its id alone does not name the turn.
    let turn = LogicalTurn {
        id: format!(
            "turn-ev-{}-{}",
            subject.id.as_u64(),
            core.state().last_seq.as_u64()
        ),
        root: subject.clone(),
    };
    let mut fields = vec![("cause".into(), s(cause.as_str()))];
    if !digest_ids.is_empty() {
        let joined = digest_ids
            .iter()
            .map(|id| id.as_u64().to_string())
            .collect::<Vec<_>>()
            .join(",");
        fields.push(("digest_ids".into(), s(&joined)));
    }
    let started = turn.record(core, subject, STARTED, obj(fields), now)?;
    // What the subject came from belongs to the prompt too, such as the request behind a promise.
    let mut related = related.to_vec();
    related.extend(&subject.caused_by);
    let effects = wake_reasoning_about(core, &[subject], &started, &related, now, doors)?;
    close_unasked(core, &turn, &started, &effects, now)?;
    Ok(effects)
}

/// Returns the folded [`TurnCause`] and place of the turn that issued `request_id`.
pub(crate) fn turn_cause_and_place_for_request<S: Store>(
    core: &Core<S>,
    request_id: EventId,
) -> Option<(TurnCause, monoharness_protocol::PlaceId)> {
    if request_id.as_u64() == 0 {
        return None;
    }
    let ev = core.store().get(request_id).ok()??;
    let turn = for_event(core, &ev).ok()??;
    let entry = core.state().turns.get(&turn.id)?;
    Some((entry.cause, entry.place.clone()))
}

/// The turn whose model asked for an action.
#[derive(Debug, Clone)]
pub struct ActionTurn {
    pub id: String,
    /// The message that started it.
    pub root: EventId,
    pub cause: TurnCause,
    pub place: monoharness_protocol::PlaceId,
    /// Who reads the chat the turn answers in.
    pub audience: monoharness_protocol::Audience,
    /// What started it came from the owner or in the owner's name, not from words of others.
    pub is_trusted: bool,
}

/// The turn whose model asked for `action_id`, while the action is held or running.
pub(crate) fn turn_of_action<S: Store>(
    core: &Core<S>,
    action_id: &monoharness_protocol::ActionId,
) -> Option<ActionTurn> {
    let asked = super::receipts::find_action_or_held_event_by_id(core, action_id).ok()??;
    let id = for_event(core, &asked).ok()??.id;
    let entry = core.state().turns.get(&id)?;
    let root = core.store().get(entry.root).ok().flatten();
    Some(ActionTurn {
        is_trusted: root.is_some_and(|root| root.taint == monoharness_protocol::Taint::Trusted),
        cause: entry.cause,
        place: entry.place.clone(),
        audience: entry.audience.clone(),
        root: entry.root,
        id,
    })
}

/// Closes a turn whose prompt the context door refused, so that it takes no more messages.
pub(super) fn close_unasked<S: Store>(
    core: &mut Core<S>,
    turn: &LogicalTurn,
    cause: &EventRecord,
    effects: &[Effect],
    now: Time,
) -> Result<(), CoreError> {
    if !effects.iter().any(|e| matches!(e, Effect::Model { .. })) && !turn.read(core)?.terminal {
        let door_reason = core
            .store()
            .read_after_seq(Some(cause.seq), 64)?
            .into_iter()
            .rev()
            .find_map(|ev| match ev.detail {
                Some(EventDetail::DoorVerdict {
                    door: crate::DoorKind::Context,
                    verdict,
                    ..
                }) => {
                    let r = verdict
                        .strip_prefix("refuse: ")
                        .or_else(|| verdict.strip_prefix("hold: "))
                        .unwrap_or(&verdict)
                        .trim();
                    (!r.is_empty()).then(|| r.to_owned())
                }
                _ => None,
            })
            .unwrap_or_else(|| "context_refused".to_owned());
        let reason = obj(vec![("reason".into(), s(&door_reason))]);
        turn.record(core, cause, FAILED, reason, now)?;
    }
    Ok(())
}

/// The running turn that `message` belongs to: the newest one of the same person in the same
/// conversation. A turn that waits for an approval takes no messages but the one that answers its
/// request in words, by quoting it.
pub(super) fn running_for<S: Store>(
    core: &Core<S>,
    message: &EventRecord,
) -> Result<Option<LogicalTurn>, CoreError> {
    let state = core.state();
    let mut quoted = None;
    for id in &message.caused_by {
        if let Some(
            EventDetail::Action { action_id, .. } | EventDetail::Receipt { action_id, .. },
        ) = core.store().get(*id)?.and_then(|event| event.detail)
        {
            quoted = Some(action_id);
        }
    }
    let answers = |turn: &TurnEntry| {
        (turn.progress.awaited()).any(|id| quoted.as_ref().is_some_and(|q| q.as_str() == id))
    };
    let newest = state
        .turns
        .iter()
        .filter(|(_, turn)| {
            turn.open
                && turn.place == message.place
                && turn.audience == message.audience
                && turn.origin_actor == message.origin_actor
                && (answers(turn)
                    || !turn
                        .progress
                        .awaited()
                        .any(|id| state.pending_approvals.contains_key(&ActionId::new(id))))
        })
        .max_by_key(|(_, turn)| (answers(turn), turn.started));
    let Some((id, entry)) = newest else {
        return Ok(None);
    };
    Ok(core.store().get(entry.root)?.map(|root| LogicalTurn {
        id: id.clone(),
        root,
    }))
}

pub(super) fn for_event<S: Store>(
    core: &Core<S>,
    event: &EventRecord,
) -> Result<Option<LogicalTurn>, CoreError> {
    let mut current = event.clone();
    for _ in 0..32 {
        if label(&current).is_some() {
            return root_of_marker(core, &current);
        }
        if current.kind == EventKind::Percept {
            return started_by(core, &current);
        }
        let Some(parent) = current.caused_by.first() else {
            return Ok(None);
        };
        let Some(event) = core.store().get(*parent)? else {
            return Ok(None);
        };
        current = event;
    }
    Ok(None)
}

/// The turn that `event` started or, when its channel named a turn, asks for.
pub(super) fn started_by<S: Store>(
    core: &Core<S>,
    event: &EventRecord,
) -> Result<Option<LogicalTurn>, CoreError> {
    let id = turn_id(event);
    let Some(entry) = core.state().turns.get(&id) else {
        return Ok(None);
    };
    if entry.place != event.place
        || entry.audience != event.audience
        || entry.origin_actor != event.origin_actor
    {
        return Ok(None);
    }
    Ok(core
        .store()
        .get(entry.root)?
        .map(|root| LogicalTurn { id, root }))
}

/// What came of a model answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// At least one action goes out.
    Acts,
    /// The model asked for an action, but none goes out.
    NothingGoesOut,
    /// The model asked for nothing.
    Silence,
}

impl LogicalTurn {
    pub(super) fn record<S: Store>(
        &self,
        core: &mut Core<S>,
        cause: &EventRecord,
        phase: &str,
        mut data: Value,
        now: Time,
    ) -> Result<EventRecord, CoreError> {
        data.set("turn_id", s(&self.id));
        data.set("root_event_id", u(self.root.id.as_u64()));
        let mut event = EventRecord::derived_from(
            cause,
            EventKind::Verdict,
            now,
            ActorId::new("core"),
            self.root.place.clone(),
            self.root.audience.clone(),
            None,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(data.to_string().as_bytes()),
            Vec::new(),
            Some(EventDetail::Verdict {
                target_event_id: cause.id,
                label: phase.to_owned(),
            }),
        );
        if !event.caused_by.contains(&self.root.id) {
            event.caused_by.push(self.root.id);
        }
        append_and_apply(core, event)
    }

    pub(super) fn read<S: Store>(&self, core: &Core<S>) -> Result<Progress, CoreError> {
        Ok(core
            .state()
            .turns
            .get(&self.id)
            .filter(|entry| entry.root == self.root.id)
            .map(|entry| entry.progress.clone())
            .unwrap_or_default())
    }

    pub(super) fn wake<S: Store>(
        &self,
        core: &mut Core<S>,
        trigger: &EventRecord,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let allocated = core.state().lookup_turn_allocated(&self.root);
        core.state_mut()
            .turn_allocated_by_trigger
            .insert(trigger.id, allocated);
        let input = self.take_input(core, trigger, now)?;
        let progress = self.read(core)?;
        let mut evidence = progress.evidence;
        evidence.extend(progress.messages);
        evidence.push(self.root.id);
        let triggers: Vec<&EventRecord> = if input.is_empty() {
            vec![trigger]
        } else {
            input.iter().collect()
        };
        let effects = wake_reasoning_about(core, &triggers, trigger, &evidence, now, doors)?;
        close_unasked(core, self, trigger, &effects, now)?;
        Ok(effects)
    }

    /// Returns the messages and job results that waited, oldest first, and marks them as shown in
    /// the prompt of `request`.
    pub(super) fn take_input<S: Store>(
        &self,
        core: &mut Core<S>,
        request: &EventRecord,
        now: Time,
    ) -> Result<Vec<EventRecord>, CoreError> {
        let waiting = self.read(core)?.pending_input;
        if waiting.is_empty() {
            return Ok(Vec::new());
        }
        self.record(core, request, INPUT_TAKEN, obj(Vec::new()), now)?;
        let mut input = Vec::new();
        for id in waiting {
            input.extend(core.store().get(id)?);
        }
        Ok(input)
    }

    /// Whoever named the turn waits for a reply in words. Elsewhere silence or a reaction is an
    /// answer too.
    fn may_be_silent(&self) -> bool {
        requested_id(&self.root).is_none()
    }

    /// True when this turn was started by a person's message (not a schedule or automated peer).
    fn is_person_turn<S: Store>(&self, core: &Core<S>) -> bool {
        let cause = core.state().turns.get(&self.id).map(|entry| entry.cause);
        let scheduled = String::from_utf8_lossy(self.root.payload.as_bytes())
            .trim_start()
            .starts_with(monoharness_protocol::SCHEDULED_FIRED_PREFIX);
        cause == Some(TurnCause::Person) && !scheduled
    }

    /// Takes `message` as the answer to the open question, and goes on.
    pub(super) fn answer_question<S: Store>(
        &self,
        core: &mut Core<S>,
        question_id: &str,
        message: &EventRecord,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let answer = obj(vec![
            ("question_id".into(), s(question_id)),
            ("answer_event_id".into(), u(message.id.as_u64())),
        ]);
        let marker = self.record(core, message, QUESTION_RESOLVED, answer, now)?;
        self.wake(core, &marker, now, doors)
    }

    /// Adds `message` to the turn. It is shown in the next step, which starts at once when the
    /// turn only waits for a background job.
    pub(super) fn join<S: Store>(
        &self,
        core: &mut Core<S>,
        message: &EventRecord,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let parked = self.read(core)?.parked();
        let input = obj(vec![("event_id".into(), u(message.id.as_u64()))]);
        let marker = self.record(core, message, INPUT, input, now)?;
        if parked {
            self.wake(core, &marker, now, doors)
        } else {
            Ok(Vec::new())
        }
    }

    /// Continues, parks or ends the turn after a model answer, unless its tools, its reply or a
    /// question decide that later. `before` is the progress before the answer.
    pub(super) fn after_answer<S: Store>(
        &self,
        core: &mut Core<S>,
        thought: &EventRecord,
        before: &Progress,
        answer: Answer,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let idle = answer != Answer::Acts;
        let progress = self.read(core)?;
        if idle && before.report_now.is_some() && !progress.terminal {
            // It was asked to report and did not.
            let reason = obj(vec![("reason".into(), s("budget_used"))]);
            self.record(core, thought, COMPLETED, reason, now)?;
        }
        let progress = self.read(core)?;
        if progress.terminal || progress.awaits_result() {
            return Ok(Vec::new());
        }
        if progress.waits_for_job() && progress.pending_input.is_empty() {
            self.record(core, thought, WAIT_BACKGROUND, obj(Vec::new()), now)?;
            return Ok(Vec::new());
        }
        // The reply was held back in this step.
        if idle
            && before.before_end.is_none()
            && let Some((check, _)) = progress.before_end
            && let Some(check) = core.store().get(check)?
        {
            return self.wake(core, &check, now, doors);
        }
        // The receipt of a reply or an announcement continues the turn.
        if !idle && !progress.waits_for_job() {
            return Ok(Vec::new());
        }
        if !progress.pending_input.is_empty() {
            return self.wake(core, thought, now, doors);
        }
        // The core ran a read itself: its result is there already.
        if progress.stalled == 0
            && let Some(read) = progress
                .evidence
                .last()
                .filter(|id| !before.evidence.contains(id))
            && let Some(result) = core.store().get(*read)?
        {
            return self.wake(core, &result, now, doors);
        }
        if answer == Answer::Silence && self.may_be_silent() {
            return self.end_quietly(core, thought, now, doors);
        }
        self.recover(core, thought, answer == Answer::Silence, now, doors)
    }

    /// Ends the turn without a reply, after one more step when something is unresolved or a
    /// state change has not been reported to the person who started this turn.
    fn end_quietly<S: Store>(
        &self,
        core: &mut Core<S>,
        cause: &EventRecord,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let progress = self.read(core)?;
        let unreported_change =
            self.is_person_turn(core) && !progress.changed_since_reply.is_empty();
        // A task tells in its report what is not done.
        if !progress.checked
            && progress.task_tools.is_none()
            && (progress.needs_check() || unreported_change)
        {
            let data = obj(vec![("changed_without_reply".into(), b(unreported_change))]);
            let check = self.record(core, cause, CHECK, data, now)?;
            return self.wake(core, &check, now, doors);
        }
        self.record(core, cause, COMPLETED, obj(Vec::new()), now)?;
        Ok(Vec::new())
    }

    /// Holds the final reply back when something is unresolved. Returns whether it did. An open plan
    /// holds back no question: the next step waits for the person.
    pub(super) fn hold_back_reply<S: Store>(
        &self,
        core: &mut Core<S>,
        thought: &EventRecord,
        reply: &str,
        now: Time,
    ) -> Result<bool, CoreError> {
        let progress = self.read(core)?;
        let asks = (reply.rfind(['?', '？', '؟']))
            .is_some_and(|at| !reply[at..].contains(char::is_alphanumeric));
        if !progress.needs_check() || (asks && progress.unresolved.is_empty()) {
            return Ok(false);
        }
        let data = obj(vec![("reply_held_back".into(), b(true))]);
        self.record(core, thought, CHECK, data, now)?;
        Ok(true)
    }

    pub(super) fn recover<S: Store>(
        &self,
        core: &mut Core<S>,
        cause: &EventRecord,
        empty_answer: bool,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        let progress = self.read(core)?;
        if progress.pending() || progress.terminal {
            return Ok(Vec::new());
        }
        if let Some(why) = progress.repeated_refusal() {
            self.record(
                core,
                cause,
                FAILED,
                progress.trouble(&format!("repeated_refusal: {why}")),
                now,
            )?;
            return Ok(Vec::new());
        }
        if progress.stalled >= 2 && progress.recoveries >= 2 {
            self.record(core, cause, FAILED, progress.trouble("no_progress"), now)?;
            return Ok(Vec::new());
        }
        let phase = if progress.stalled >= 2 {
            RECOVERY
        } else {
            STALLED
        };
        let mut data = progress.trouble("no_progress");
        data.set("empty_answer", b(empty_answer));
        let marker = self.record(core, cause, phase, data, now)?;
        self.wake(core, &marker, now, doors)
    }
}

pub(super) const DISPATCHED: &str = "turn.dispatched";
pub(super) const SETTLED: &str = "turn.settled";

/// Whether `capability_id` explicitly declares a state-changing kind (`Write` or `Exec`) and
/// is not communicative, a core-internal read, or a task control call. Capabilities without a
/// declared `kind` (e.g. internal/legacy helpers) do not trigger the extra silent-end check.
fn changes_state(state: &crate::state::CoreState, capability_id: &CapabilityId) -> bool {
    if is_core_run_read(capability_id.as_str())
        || super::workers::is_task_capability(capability_id.as_str())
    {
        return false;
    }
    let Some(desc) = state.capability_descriptors.get(capability_id) else {
        return false;
    };
    if desc.flags.communicative {
        return false;
    }
    matches!(
        desc.flags.kind,
        Some(
            monoharness_protocol::CapabilityKind::Write
                | monoharness_protocol::CapabilityKind::Exec
        )
    )
}

/// Whether a completed communicative action answered in the same conversation that started `turn`.
fn replies_to_turn<S: Store>(
    core: &Core<S>,
    turn: &LogicalTurn,
    receipt_event: &EventRecord,
    capability_id: &CapabilityId,
) -> bool {
    if !super::actions::is_communicative_capability(core.state(), capability_id) {
        return false;
    }
    if receipt_event.place == turn.root.place {
        return true;
    }
    receipt_event.caused_by.iter().any(|cause_id| {
        core.store()
            .get(*cause_id)
            .ok()
            .flatten()
            .is_some_and(|ev| {
                matches!(&ev.detail, Some(EventDetail::Action { .. }))
                    && ev.place == turn.root.place
            })
    })
}

/// The newest message of a person that `turn` answers: the one that started it, or one that
/// joined. Also for a turn that has ended.
pub(crate) fn newest_words<S: Store>(
    core: &Core<S>,
    turn: &str,
) -> Result<Option<EventRecord>, CoreError> {
    let Some(entry) = core.state().turns.get(turn) else {
        return Ok(None);
    };
    let joined = (entry.progress.messages.iter()).chain(&entry.progress.pending_input);
    for id in std::iter::once(&entry.root).chain(joined).rev() {
        let event = (core.store().get(*id)?)
            .filter(|event| super::known_address::is_of_a_person(core.state(), event));
        if event.is_some() {
            return Ok(event);
        }
    }
    Ok(None)
}

/// True when most words of `text` stand in one thing the turn has said before.
/// The last message of a person in the turn that arrived after the model was asked.
pub(super) fn unread_words<S: Store>(
    core: &Core<S>,
    turn: &str,
) -> Result<Option<EventRecord>, CoreError> {
    let Some(entry) = core.state().turns.get(turn) else {
        return Ok(None);
    };
    for id in entry.progress.pending_input.iter().rev() {
        let event = (core.store().get(*id)?)
            .filter(|event| super::known_address::is_of_a_person(core.state(), event));
        if event.is_some() {
            return Ok(event);
        }
    }
    Ok(None)
}

fn says_again(said: &BTreeSet<String>, text: &str) -> bool {
    fn words(text: &str) -> BTreeSet<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    }
    let new = words(text);
    said.iter()
        .any(|earlier| words(earlier).intersection(&new).count() * 5 >= new.len() * 3)
}

impl TurnProgress {
    fn apply(&mut self, phase: &str, data: &Value, event: EventId) {
        let action = data.get("action_id").and_then(Value::as_str);
        let job = data.get("job_id").and_then(Value::as_str);
        match phase {
            COMPLETED | FAILED | CANCELLED => self.terminal = true,
            SPEECH => {
                if let Some(text) = data.get("text").and_then(Value::as_str) {
                    self.speech.insert(text.to_owned());
                }
                if let Some(action) = action {
                    self.speech_actions.insert(action.to_owned());
                }
                match data.get("speech_role").and_then(Value::as_str) {
                    Some("opening") => {
                        self.opening = true;
                        if let Some(action) = action {
                            self.preliminary_speech.insert(action.to_owned());
                        }
                    }
                    Some("progress") => {
                        if let Some(action) = action {
                            self.preliminary_speech.insert(action.to_owned());
                        }
                    }
                    Some("final") => self.final_action = action.map(ToOwned::to_owned),
                    _ => {}
                }
            }
            "turn.plan" => self.plan_pending = data["pending"].as_bool().unwrap_or(false),
            DISPATCHED | WAIT_APPROVAL => {
                if let Some(action) = action {
                    self.actions.insert(action.to_owned(), event);
                }
                let step = data.get("step").and_then(Value::as_u64).map(EventId::new);
                let speaks = data.get("speaks").and_then(Value::as_bool) == Some(true);
                self.step_only_spoke = speaks && (self.step != step || self.step_only_spoke);
                self.step = step;
                self.before_end = None;
                if data.get("task").and_then(Value::as_bool) == Some(true) {
                    self.tasks.extend(action.map(ToOwned::to_owned));
                }
            }
            REPORT_NOW => self.report_now = Some(event),
            CHECK => {
                let is = |key| data.get(key).and_then(Value::as_bool) == Some(true);
                self.checked = true;
                let facts = BeforeEnd {
                    failed: self.unresolved.values().cloned().collect(),
                    plan_open: self.plan_pending,
                    announced: is("announced"),
                    reply_held_back: is("reply_held_back"),
                    changed_without_reply: if is("changed_without_reply") {
                        self.changed_since_reply.clone()
                    } else {
                        Vec::new()
                    },
                };
                self.before_end = Some((event, facts));
            }
            WAIT_BACKGROUND => {
                if let (Some(action), Some(job)) = (action, job) {
                    self.jobs.insert(job.to_owned(), action.to_owned());
                }
                self.attending = false;
            }
            INPUT => {
                if let Some(id) = data.get("event_id").and_then(Value::as_u64) {
                    self.pending_input.push(EventId::new(id));
                }
            }
            INPUT_TAKEN => {
                self.messages.append(&mut self.pending_input);
                self.final_action = None;
                self.stalled = 0;
                self.results.clear();
                self.checked = false;
                self.before_end = None;
                self.attending = self.waits_for_job();
            }
            BACKGROUND_COMPLETED => {
                if let Some(job) = job {
                    self.completed_jobs.insert(job.to_owned());
                }
                self.restarts = 0;
                if let Some(id) = data.get("result_event_id").and_then(Value::as_u64) {
                    self.evidence.push(EventId::new(id));
                    if self.evidence.len() > 12 {
                        self.evidence.remove(0);
                    }
                }
            }
            SETTLED => {
                if let Some(action) = action {
                    self.settled.insert(action.to_owned());
                }
                if let Some(id) = data.get("receipt_event_id").and_then(Value::as_u64) {
                    self.evidence.push(EventId::new(id));
                    if self.evidence.len() > 12 {
                        self.evidence.remove(0);
                    }
                }
                if let (Some(key), Some(why)) = (
                    data.get("refusal").and_then(Value::as_str),
                    data.get("explanation").and_then(Value::as_str),
                ) {
                    self.refusals.push((key.to_owned(), why.to_owned()));
                }
                let repeated = self.note_result(data);
                if data.get("outcome").and_then(Value::as_str) == Some("done") {
                    if data.get("replies_here").and_then(Value::as_bool) == Some(true) {
                        self.changed_since_reply.clear();
                    } else if data.get("changes_state").and_then(Value::as_bool) == Some(true)
                        && let Some(cap) = data.get("capability").and_then(Value::as_str)
                    {
                        let cap_id = CapabilityId::new(cap);
                        if !self.changed_since_reply.contains(&cap_id) {
                            self.changed_since_reply.push(cap_id);
                        }
                    }
                }
                if data.get("outcome").and_then(Value::as_str) == Some("done") && !repeated {
                    self.stalled = 0;
                    self.restarts = 0;
                    self.empty_answers = 0;
                } else {
                    self.stalled += 1;
                    self.step_only_spoke = false;
                }
            }
            WAIT_QUESTION => {
                self.question = data
                    .get("question_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
            }
            QUESTION_RESOLVED => {
                self.question = None;
                self.stalled = 0;
                self.restarts = 0;
                if let Some(id) = data.get("answer_event_id").and_then(Value::as_u64) {
                    self.evidence.push(EventId::new(id));
                }
            }
            STALLED => {
                self.stalled += 1;
                self.note_empty_answer(data);
            }
            RECOVERY if data.get("reason").and_then(Value::as_str) == Some(RESTART) => {
                self.restarts += 1;
                self.restarted = true;
                // Background jobs stop with the plugin that ran them.
                self.completed_jobs.extend(self.jobs.keys().cloned());
            }
            RECOVERY => {
                self.recoveries += 1;
                self.stalled = 0;
                self.note_empty_answer(data);
            }
            _ => {}
        }
    }

    fn note_empty_answer(&mut self, data: &Value) {
        if data.get("empty_answer").and_then(Value::as_bool) == Some(true) {
            self.empty_answers += 1;
        }
    }

    /// Counts the result of a tool, from the marker that settled its action.
    /// Returns `true` when the same successful `(call, result)` repeated at least
    /// [`REPEATS_WITHOUT_PROGRESS`] times in a row (excluding running-job polls).
    fn note_result(&mut self, data: &Value) -> bool {
        let text = |key| data.get(key).and_then(Value::as_str);
        let (Some(capability), Some(target), Some(receipt)) = (
            text("capability"),
            text("target"),
            data.get("receipt_event_id").and_then(Value::as_u64),
        ) else {
            return false;
        };
        let key = format!("{capability}|{target}");
        match text("outcome") {
            Some("done") => {
                self.failing.remove(capability);
                self.unresolved.remove(&key);
                if data.get("polling").and_then(Value::as_bool) == Some(true) {
                    return false;
                }
                if let (Some(call), Some(result)) = (text("call"), text("result")) {
                    let last = self.results.entry(call.to_owned()).or_default();
                    let same = last.0 == result;
                    let count = if same { last.1 + 1 } else { 1 };
                    *last = (result.to_owned(), count);
                    return count >= REPEATS_WITHOUT_PROGRESS;
                }
                false
            }
            Some("failed" | "unknown") => {
                for (failures, key) in [
                    (&mut self.failing, capability.to_owned()),
                    (&mut self.unresolved, key),
                ] {
                    let entry = failures.entry(key).or_insert_with(|| FailingCapability {
                        capability: CapabilityId::new(capability),
                        failures: 0,
                        last_receipt: EventId::new(receipt),
                    });
                    entry.failures += 1;
                    entry.last_receipt = EventId::new(receipt);
                }
                false
            }
            _ => false,
        }
    }

    /// Whether the end of the turn waits for one more step with the facts.
    fn needs_check(&self) -> bool {
        !self.checked && (self.plan_pending || !self.unresolved.is_empty())
    }

    /// What the next prompt says about how the turn goes.
    pub(super) fn note(&self) -> Option<TurnNote> {
        let failing = self
            .failing
            .values()
            .filter(|f| self.last_failed() && f.failures >= FAILURES_WORTH_A_NOTE);
        let note = TurnNote {
            failing: failing.cloned().collect(),
            empty_answers: self.empty_answers,
            before_end: self.before_end.as_ref().map(|(_, facts)| facts.clone()),
            in_task: self.task_tools.is_some(),
            report_now: self.report_now.is_some(),
            running_tasks: Vec::new(),
        };
        (note != TurnNote::default()).then_some(note)
    }

    /// The newest result of the turn is a failure.
    fn last_failed(&self) -> bool {
        self.failing
            .values()
            .any(|f| self.evidence.last() == Some(&f.last_receipt))
    }

    /// The facts of a turn that does not get on, for its `turn.*` markers.
    fn trouble(&self, reason: &str) -> Value {
        let mut data = vec![("reason".into(), s(reason))];
        if let Some(worst) = self
            .failing
            .values()
            .max_by_key(|f| (f.failures, f.last_receipt))
        {
            data.push(("capability".into(), s(worst.capability.as_str())));
            data.push(("failures".into(), u(u64::from(worst.failures))));
            data.push(("last_receipt".into(), u(worst.last_receipt.as_u64())));
        }
        obj(data)
    }

    /// Explanation of the refusal that happened a second time in this turn, if any.
    fn repeated_refusal(&self) -> Option<&str> {
        let (key, why) = self.refusals.last()?;
        (self.refusals.iter().filter(|(k, _)| k == key).count() >= 2).then_some(why.as_str())
    }

    /// Actions the turn cannot go on without: its tools and its final answer.
    pub(super) fn awaited(&self) -> impl Iterator<Item = &str> {
        self.actions
            .keys()
            .chain(&self.final_action)
            .filter(|action| !self.settled.contains(*action) && !self.tasks.contains(*action))
            .map(String::as_str)
    }

    /// Tasks of the turn that have not reported yet.
    pub(super) fn running_tasks(&self) -> impl Iterator<Item = &str> {
        self.tasks.difference(&self.settled).map(String::as_str)
    }

    /// All actions the turn has no result for, its opening and progress lines included.
    pub(super) fn unsettled(&self) -> impl Iterator<Item = &str> {
        self.actions
            .keys()
            .chain(&self.speech_actions)
            .filter(|action| !self.settled.contains(*action))
            .map(String::as_str)
    }

    /// The turn waits for work in the background: a job of a plugin, or a task.
    pub(super) fn waits_for_job(&self) -> bool {
        self.waits_for_plugin_job() || self.running_tasks().next().is_some()
    }

    pub(super) fn waits_for_plugin_job(&self) -> bool {
        self.jobs
            .keys()
            .any(|job| !self.completed_jobs.contains(job))
    }

    /// The turn needs a result or an answer before the model can be asked again.
    pub(super) fn awaits_result(&self) -> bool {
        self.question.is_some() || self.awaited().next().is_some()
    }

    /// The turn waits for nothing but a background job.
    pub(super) fn parked(&self) -> bool {
        self.waits_for_job() && !self.attending && !self.awaits_result()
    }

    pub(super) fn pending(&self) -> bool {
        self.waits_for_job() || self.awaits_result()
    }

    /// Nothing is to be done until something the turn waits for arrives.
    pub(super) fn rests(&self) -> bool {
        self.awaits_result() || self.parked()
    }
}

pub(super) fn action_event<S: Store>(
    core: &Core<S>,
    action: &ActionId,
) -> Result<Option<EventRecord>, CoreError> {
    if let Some(flight) = core.state().in_flight_actions.get(action) {
        return Ok(core.store().get(flight.event_id)?);
    }
    Ok(core
        .store()
        .read_in_order(None, usize::MAX)?
        .into_iter()
        .rev()
        .find(|event| {
            matches!(&event.detail,
            Some(EventDetail::Action {action_id, ..})
            | Some(EventDetail::Receipt {action_id, outcome: ReceiptOutcome::Held, ..})
            if action_id == action)
        }))
}

pub(super) struct Speech {
    pub role: &'static str,
    pub text: String,
    pub question: Option<Value>,
    /// It promises work, but the answer calls no tool.
    pub announced: bool,
}

pub(super) fn classify_speech(
    payload: &OpaquePayload,
    state: &Progress,
    batch_has_work: bool,
) -> Option<Speech> {
    let raw = String::from_utf8_lossy(payload.as_bytes());
    let envelope = crate::mini_json::parse(&raw);
    let explicit = envelope
        .as_ref()
        .and_then(|value| value.get("speech_role"))
        .and_then(Value::as_str);
    // An explicit envelope must carry its own text; never fall back to speaking
    // the raw JSON envelope when the text field is missing.
    let text = if explicit.is_some() {
        envelope
            .as_ref()
            .and_then(|value| value.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
    } else {
        raw.trim()
    };
    if text.is_empty() || state.terminal || state.final_action.is_some() || state.question.is_some()
    {
        return None;
    }
    let mut announced = false;
    let role = match explicit {
        Some("opening") if batch_has_work && !state.opening => "opening",
        Some("progress") if batch_has_work && !state.speech.contains(text) => "progress",
        Some("question") if !batch_has_work && !state.pending() => "question",
        // Running tasks report later, in a turn of their own if need be.
        Some("final")
            if !batch_has_work && !state.awaits_result() && !state.waits_for_plugin_job() =>
        {
            "final"
        }
        None if batch_has_work && !state.opening => "opening",
        None if batch_has_work && !says_again(&state.speech, text) => "progress",
        None if !batch_has_work && !state.pending() => "final",
        // An answer while a job of the turn still runs.
        Some("final" | "opening" | "progress") | None
            if !batch_has_work && state.waits_for_job() && !state.awaits_result() =>
        {
            "progress"
        }
        // An announcement without a tool is followed by one more step, not by another.
        Some("opening" | "progress") if !batch_has_work && !state.pending() => {
            announced = !state.checked && state.pending_input.is_empty();
            if state.checked { "final" } else { "progress" }
        }
        _ => return None,
    };
    // The reply is sent, but the turn goes on: a message waits for the next step.
    let role = if role == "final" && !state.pending_input.is_empty() {
        "progress"
    } else {
        role
    };
    let question = if role == "question" {
        let data = envelope.as_ref()?;
        let options: Vec<Value> = data
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(8)
            .map(|option| {
                obj(vec![(
                    "label".into(),
                    Value::Str(option.chars().take(120).collect()),
                )])
            })
            .collect();
        Some(obj(vec![
            (
                "question".into(),
                Value::Str(text.chars().take(1000).collect()),
            ),
            ("options".into(), Value::Arr(options)),
            (
                "custom".into(),
                b(data.get("custom").and_then(Value::as_bool).unwrap_or(true)),
            ),
        ]))
    } else {
        None
    };
    Some(Speech {
        role,
        text: text.to_owned(),
        question,
        announced,
    })
}

/// Reads the plan-step array from a `working_memory.update` payload using the
/// same key aliases and status vocabulary as `parse_working_memory_update_json`.
/// Returns `Some(pending)` when the payload carries a plan at all.
pub(super) fn plan_pending_from_payload(data: &Value) -> Option<bool> {
    let obj = data.as_object()?;
    let steps = crate::mini_json::get_key(obj, &["plan_steps", "plan", "steps"])?.as_array()?;
    let pending = steps.iter().any(|step| {
        if let Some(step_obj) = step.as_object() {
            let status = crate::mini_json::get_key(step_obj, &["status", "state"])
                .and_then(Value::as_str)
                .and_then(crate::working_memory::PlanStepStatus::from_str_ci)
                .unwrap_or(crate::working_memory::PlanStepStatus::Pending);
            matches!(
                status,
                crate::working_memory::PlanStepStatus::Pending
                    | crate::working_memory::PlanStepStatus::InProgress
            )
        } else if let Some(text) = step.as_str() {
            let trimmed = text.trim();
            !(trimmed.starts_with("[x]") || trimmed.starts_with("[!]"))
        } else {
            true
        }
    });
    Some(pending)
}

/// Whether an earlier action of the step `thought` got the same refusal.
fn refused_in_step<S: Store>(
    core: &Core<S>,
    thought: &EventRecord,
    refusal: &str,
) -> Result<bool, CoreError> {
    let since = core.store().read_after_seq(Some(thought.seq), usize::MAX)?;
    Ok(since.iter().any(|event| {
        matches!(&event.detail, Some(EventDetail::Verdict { target_event_id, label })
            if *target_event_id == thought.id && label == SETTLED)
            && metadata(event).get("refusal").and_then(Value::as_str) == Some(refusal)
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_step_action<S: Store>(
    turn: &LogicalTurn,
    core: &mut Core<S>,
    thought: &EventRecord,
    before: crate::event::LogSeq,
    action_id: &ActionId,
    capability: &str,
    speech_role: Option<&str>,
    announced: bool,
    now: Time,
) -> Result<(), CoreError> {
    let speaks =
        super::actions::is_communicative_capability(core.state(), &CapabilityId::new(capability));
    for event in core.store().read_after_seq(Some(before), 128)? {
        match &event.detail {
            Some(EventDetail::Action { action_id: id, .. }) if id == action_id => {
                match capability {
                    "chat.speak" => {
                        if let Some(role) = speech_role {
                            let mut data = obj(vec![
                                ("action_id".into(), s(action_id.as_str())),
                                ("speech_role".into(), s(role)),
                            ]);
                            // Only a client that named the turn follows its markers.
                            if requested_id(&turn.root).is_some() {
                                let text = String::from_utf8_lossy(event.payload.as_bytes());
                                data.set("text", s(&text));
                            }
                            turn.record(core, &event, SPEECH, data, now)?;
                            if announced {
                                let data = obj(vec![("announced".into(), b(true))]);
                                turn.record(core, thought, CHECK, data, now)?;
                            }
                        }
                    }
                    "working_memory.update" => {
                        if let Some(pending) = plan_pending_from_payload(&metadata(&event)) {
                            turn.record(
                                core,
                                &event,
                                "turn.plan",
                                obj(vec![("pending".into(), b(pending))]),
                                now,
                            )?;
                        }
                    }
                    super::workers::TASK_REPORT => {
                        if let Some(report) = super::workers::report_from(&event.payload) {
                            let report = task_report_to_json(&report);
                            let data = obj(vec![("report".into(), report)]);
                            turn.record(core, &event, COMPLETED, data, now)?;
                        }
                    }
                    _ => {
                        turn.record(
                            core,
                            &event,
                            DISPATCHED,
                            obj(vec![
                                ("action_id".into(), s(action_id.as_str())),
                                ("step".into(), u(thought.id.as_u64())),
                                ("speaks".into(), b(speaks)),
                                ("task".into(), b(capability == super::workers::TASK_START)),
                            ]),
                            now,
                        )?;
                    }
                }
            }
            Some(EventDetail::Receipt {
                action_id: id,
                outcome: ReceiptOutcome::Held,
                reason_code,
                ..
            }) if id == action_id => {
                // Digest holds (quiet hours / daily cap) are stored in Core's commitment book,
                // not waiting on owner approval; complete the turn cleanly instead of sticking it
                // in `turn.waiting_approval`.
                if matches!(
                    reason_code.as_deref(),
                    Some("quiet_hours_digest" | "daily_cap_reached")
                ) {
                    turn.record(
                        core,
                        &event,
                        COMPLETED,
                        obj(vec![
                            ("action_id".into(), s(action_id.as_str())),
                            (
                                "reason".into(),
                                s(reason_code.as_deref().unwrap_or("digest_held")),
                            ),
                        ]),
                        now,
                    )?;
                } else {
                    turn.record(
                        core,
                        &event,
                        WAIT_APPROVAL,
                        obj(vec![
                            ("action_id".into(), s(action_id.as_str())),
                            ("step".into(), u(thought.id.as_u64())),
                        ]),
                        now,
                    )?;
                }
            }
            Some(EventDetail::Receipt {
                action_id: id,
                capability_id,
                outcome: ReceiptOutcome::Refused,
                reason_code,
                detail,
                ..
            }) if id == action_id => {
                // A read of the core that found nothing is not a refusal of a door.
                let core_runs_it = is_core_run_read(capability_id.as_str())
                    || super::workers::is_task_capability(capability_id.as_str());
                // A call with a fault in it may be put right.
                let refused_by_door = reason_code.as_deref() != Some(crate::ports::CALL_ARGUMENTS)
                    && (!core_runs_it || reason_code.as_deref() == Some("tool_loop_brake"));
                let mut marker = vec![
                    ("action_id".into(), s(action_id.as_str())),
                    ("receipt_event_id".into(), u(event.id.as_u64())),
                    ("outcome".into(), s("refused")),
                ];
                // Somebody wrote meanwhile: the model reads that first and may call again.
                let refused_by_door =
                    refused_by_door && reason_code.as_deref() != Some(UNREAD_MESSAGE);
                if refused_by_door && let (Some(code), Some(why)) = (reason_code, detail) {
                    let refusal = format!("{}|{code}", capability_id.as_str());
                    // Calls of one step were made before any answer: only a later step repeats.
                    if !refused_in_step(core, thought, &refusal)? {
                        marker.push(("refusal".into(), s(&refusal)));
                        marker.push(("explanation".into(), s(why)));
                    }
                }
                turn.record(core, thought, SETTLED, obj(marker), now)?;
            }
            // The core ran the action itself.
            Some(EventDetail::Receipt {
                action_id: id,
                capability_id,
                outcome: ReceiptOutcome::Done,
                ..
            }) if id == action_id && is_core_run_read(capability_id.as_str()) => {
                turn.record(
                    core,
                    thought,
                    SETTLED,
                    obj(vec![
                        ("action_id".into(), s(action_id.as_str())),
                        ("receipt_event_id".into(), u(event.id.as_u64())),
                        ("outcome".into(), s("done")),
                    ]),
                    now,
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// What a tool was called with: the thing it worked on, and a hash of the whole call.
struct ToolCall {
    target: String,
    id: String,
}

fn short_hash(bytes: &[u8]) -> String {
    let hash = crate::blake3::hash(bytes);
    hash[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

fn result_hash(receipt: &monoharness_protocol::Receipt) -> String {
    short_hash(receipt.detail.as_deref().unwrap_or_default().as_bytes())
}

/// The call that the action event or receipt `event` belongs to.
fn tool_call<S: Store>(
    core: &Core<S>,
    event: &EventRecord,
    capability: &CapabilityId,
) -> Result<ToolCall, CoreError> {
    let action = match event.kind {
        EventKind::Receipt => match event.caused_by.first() {
            Some(id) => core.store().get(*id)?,
            None => None,
        },
        _ => Some(event.clone()),
    };
    let payload = action.map(|action| action.payload).unwrap_or_default();
    let mut call = capability.as_str().as_bytes().to_vec();
    call.push(0);
    call.extend_from_slice(payload.as_bytes());
    Ok(ToolCall {
        target: super::actions::extract_tool_target_key(payload.as_bytes()),
        id: short_hash(&call),
    })
}

/// How often in a row the call of `action` has given the result in `receipt`, this one included.
pub(super) fn times_repeated<S: Store>(
    core: &Core<S>,
    action: &EventRecord,
    receipt: &monoharness_protocol::Receipt,
) -> Result<u32, CoreError> {
    let Some(turn) = for_event(core, action)? else {
        return Ok(1);
    };
    let call = tool_call(core, action, &receipt.capability_id)?;
    let progress = turn.read(core)?;
    Ok(progress
        .results
        .get(&call.id)
        .filter(|(result, _)| *result == result_hash(receipt))
        .map_or(1, |(_, times)| times + 1))
}

pub(super) fn settle<S: Store>(
    turn: &LogicalTurn,
    core: &mut Core<S>,
    event: &EventRecord,
    receipt: &monoharness_protocol::Receipt,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let progress = turn.read(core)?;
    let action = receipt.action_id.as_str();
    if progress.terminal
        || receipt.outcome == ReceiptOutcome::Held
        || progress.settled.contains(action)
    {
        return Ok(Vec::new());
    }
    if progress.final_action.as_deref() == Some(action) && progress.pending_input.is_empty() {
        let phase = if receipt.outcome == ReceiptOutcome::Done {
            COMPLETED
        } else {
            FAILED
        };
        turn.record(
            core,
            event,
            phase,
            obj(vec![
                ("action_id".into(), s(action)),
                (
                    "reason".into(),
                    opt_s(if phase == FAILED {
                        Some("final_delivery_failed")
                    } else {
                        None
                    }),
                ),
            ]),
            now,
        )?;
        return Ok(Vec::new());
    }
    if !progress.actions.contains_key(action) {
        // Opening/progress speech receipt: continue the turn when nothing else is
        // pending (e.g. chat.speak + working_memory.update with no tool act yet).
        if progress.speech_actions.contains(action) {
            let final_reply = progress.final_action.as_deref() == Some(action);
            if !final_reply && progress.pending() {
                return Ok(Vec::new());
            }
            let marker = turn.record(
                core,
                event,
                SETTLED,
                obj(vec![
                    ("action_id".into(), s(action)),
                    ("receipt_event_id".into(), u(event.id.as_u64())),
                    ("outcome".into(), s("done")),
                ]),
                now,
            )?;
            let progress = turn.read(core)?;
            if progress.stalled >= 3 {
                return turn.recover(core, &marker, false, now, doors);
            }
            return turn.wake(core, &marker, now, doors);
        }
        return Ok(Vec::new());
    }
    // A successful interactive prompt receipt parks the logical turn on the user's
    // answer; the continuation percept with this turn's correlation id resumes it.
    if receipt.outcome == ReceiptOutcome::Done
        && let Some(detail) = receipt.detail.as_deref()
        && let Some(data) = crate::mini_json::parse(detail)
        && data["status"].as_str() == Some("awaiting_user_interaction")
        && let Some(interaction_id) = data["interaction_id"].as_str()
    {
        turn.record(
            core,
            event,
            SETTLED,
            obj(vec![
                ("action_id".into(), s(action)),
                ("receipt_event_id".into(), u(event.id.as_u64())),
                ("outcome".into(), s("done")),
            ]),
            now,
        )?;
        let interaction = &data["interaction"];
        let title = interaction["title"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or("Interactive Input");
        let prompt = interaction["prompt"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(title);
        let options = interaction["kind"]["fields"]
            .as_array()
            .map(|fields| {
                fields
                    .iter()
                    .find(|f| f["options"].as_array().is_some_and(|opts| !opts.is_empty()))
                    .and_then(|f| f["options"].as_array())
                    .map(|opts| {
                        opts.iter()
                            .filter_map(|o| o.as_str())
                            .take(8)
                            .map(|o| obj(vec![("label".into(), s(o))]))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        turn.record(
            core,
            event,
            WAIT_QUESTION,
            obj(vec![
                ("question_id".into(), s(interaction_id)),
                ("header".into(), s(title)),
                ("question".into(), s(prompt)),
                ("options".into(), crate::mini_json::Value::Arr(options)),
                ("multiple".into(), b(false)),
                ("custom".into(), b(true)),
                (
                    "secret".into(),
                    b(interaction["kind"]["kind"].as_str() == Some("secret_input")),
                ),
            ]),
            now,
        )?;
        // What was written while the question was on its way would wait behind it.
        return match unread_words(core, &turn.id)? {
            Some(words) => turn.answer_question(core, interaction_id, &words, now, doors),
            None => Ok(Vec::new()),
        };
    }
    let job = receipt
        .detail
        .as_deref()
        .and_then(crate::mini_json::parse)
        .filter(|data| {
            data["origin_action_id"].as_str() == Some(action)
                && data["running"]
                    .as_bool()
                    .or_else(|| data["promoted_to_bg"].as_bool())
                    == Some(true)
        });
    if let Some(job) = job
        && let Some(job_id) = job["job_id"].as_str()
    {
        turn.record(
            core,
            event,
            WAIT_BACKGROUND,
            obj(vec![
                ("action_id".into(), s(action)),
                ("job_id".into(), s(job_id)),
            ]),
            now,
        )?;
    }
    let outcome = match receipt.outcome {
        ReceiptOutcome::Done => "done",
        ReceiptOutcome::Refused => "refused",
        ReceiptOutcome::Unknown => "unknown",
        _ => "failed",
    };
    let call = tool_call(core, event, &receipt.capability_id)?;
    let polling = super::receipts::is_running_job_receipt(receipt.detail.as_deref());
    let mut fields = vec![
        ("action_id".into(), s(action)),
        ("receipt_event_id".into(), u(event.id.as_u64())),
        ("outcome".into(), s(outcome)),
        ("capability".into(), s(receipt.capability_id.as_str())),
        ("target".into(), s(&call.target)),
        ("call".into(), s(&call.id)),
        ("result".into(), s(&result_hash(receipt))),
    ];
    if polling {
        fields.push(("polling".into(), b(true)));
    }
    if receipt.outcome == ReceiptOutcome::Done {
        let is_preliminary = progress.preliminary_speech.contains(action);
        if !is_preliminary && replies_to_turn(core, &turn, event, &receipt.capability_id) {
            fields.push(("replies_here".into(), b(true)));
        } else if changes_state(core.state(), &receipt.capability_id) {
            fields.push(("changes_state".into(), b(true)));
        }
    }
    let marker = turn.record(core, event, SETTLED, obj(fields), now)?;
    if progress.tasks.contains(action) && progress.attending && !progress.awaits_result() {
        // The model is answering a message right now: the report belongs in the step after it.
        return turn.join(core, event, now, doors);
    }
    let progress = turn.read(core)?;
    let parked = progress.parked() && progress.pending_input.is_empty();
    if parked || progress.awaits_result() {
        Ok(Vec::new())
    } else if progress.stalled >= 3 {
        turn.recover(core, &marker, false, now, doors)
    } else if progress.step_only_spoke && progress.pending_input.is_empty() && turn.may_be_silent()
    {
        // What it sent was the answer: a photo, a reaction.
        turn.end_quietly(core, &marker, now, doors)
    } else {
        turn.wake(core, &marker, now, doors)
    }
}

pub(super) fn background<S: Store>(
    core: &mut Core<S>,
    percept: &monoharness_protocol::Percept,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let Some(data) = crate::mini_json::parse(&String::from_utf8_lossy(percept.payload.as_bytes()))
    else {
        return Ok(Vec::new());
    };
    let (Some(action), Some(job)) = (data["origin_action_id"].as_str(), data["job_id"].as_str())
    else {
        return Ok(Vec::new());
    };
    let Some(action_record) = action_event(core, &ActionId::new(action))? else {
        return Ok(Vec::new());
    };
    let result_tail = |key: &str| {
        data[key]
            .as_str()
            .map(|text| text.chars().take(600).collect::<String>())
    };
    let Some(turn) = for_event(core, &action_record)? else {
        return Ok(Vec::new());
    };
    let progress = turn.read(core)?;
    if progress.terminal
        || !progress.actions.contains_key(action)
        || progress.completed_jobs.contains(job)
        || progress.jobs.get(job).is_some_and(|owner| owner != action)
        || (progress.settled.contains(action) && !progress.jobs.contains_key(job))
    {
        return Ok(Vec::new());
    }
    let mut evidence = EventRecord::derived_from(
        &action_record,
        EventKind::ActionFeedback,
        now,
        ActorId::new("body"),
        turn.root.place.clone(),
        turn.root.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(
            obj(vec![
                ("kind".into(), s("background_result")),
                ("job_id".into(), s(job)),
                ("status".into(), data["job_status"].clone()),
                ("exit_code".into(), data["exit_code"].clone()),
                ("stdout_tail".into(), opt_string(result_tail("stdout_tail"))),
                ("stderr_tail".into(), opt_string(result_tail("stderr_tail"))),
            ])
            .to_string()
            .as_bytes(),
        ),
        Vec::new(),
        Some(EventDetail::ActionFeedback {
            action_id: ActionId::new(action),
            correlation_id: None,
            progress: Some(1.0),
            delivered_units: None,
            note: None,
        }),
    );
    // The job's output came from outside; keep it out of the owner's Trusted chain.
    evidence.taint = Taint::Untrusted;
    let evidence = append_and_apply(core, evidence)?;
    let report = {
        let mut r = build_fallback_task_report(
            std::slice::from_ref(&evidence),
            data["job_status"].as_str().unwrap_or("completed"),
        );
        if data["job_status"].as_str() == Some("completed") || data["exit_code"].as_i64() == Some(0)
        {
            r.status = monoharness_protocol::TaskReportStatus::Completed;
        }
        r.event_refs.push(action_record.id);
        r
    };
    let marker = turn.record(
        core,
        &evidence,
        BACKGROUND_COMPLETED,
        obj(vec![
            ("action_id".into(), s(action)),
            ("job_id".into(), s(job)),
            ("job_status".into(), data["job_status"].clone()),
            ("exit_code".into(), data["exit_code"].clone()),
            ("stdout_tail".into(), opt_string(result_tail("stdout_tail"))),
            ("stderr_tail".into(), opt_string(result_tail("stderr_tail"))),
            ("result_event_id".into(), u(evidence.id.as_u64())),
            ("report".into(), task_report_to_json(&report)),
        ]),
        now,
    )?;
    if progress.attending && !progress.awaits_result() {
        // The model is answering a message right now: the result belongs in the step after it.
        return turn.join(core, &evidence, now, doors);
    }
    if turn.read(core)?.pending() {
        Ok(Vec::new())
    } else {
        turn.wake(core, &marker, now, doors)
    }
}

pub(super) fn task_report_to_json(report: &monoharness_protocol::TaskReport) -> Value {
    let status = match report.status {
        monoharness_protocol::TaskReportStatus::Completed => "completed",
        monoharness_protocol::TaskReportStatus::Incomplete => "incomplete",
        monoharness_protocol::TaskReportStatus::Failed => "failed",
        monoharness_protocol::TaskReportStatus::Cancelled => "cancelled",
    };
    let artifacts = Value::Arr(
        report
            .artifacts
            .iter()
            .map(|a| {
                obj(vec![
                    ("id".into(), s(&a.id)),
                    ("kind".into(), s(&a.kind)),
                    ("path".into(), opt_string(a.path.clone())),
                ])
            })
            .collect(),
    );
    let event_refs = Value::Arr(report.event_refs.iter().map(|id| u(id.as_u64())).collect());
    let risks = Value::Arr(
        report
            .remaining_work_or_risks
            .iter()
            .map(|r| s(r))
            .collect(),
    );
    obj(vec![
        ("status".into(), s(status)),
        ("result".into(), s(&report.result)),
        ("artifacts".into(), artifacts),
        (
            "decisions".into(),
            Value::Arr(report.decisions.iter().map(|d| s(d)).collect()),
        ),
        ("remaining_work_or_risks".into(), risks),
        ("lessons".into(), Value::Arr(Vec::new())),
        ("event_refs".into(), event_refs),
    ])
}

/// Builds a deterministic fallback [`monoharness_protocol::TaskReport`] from event records
/// without calling any model (`status = Incomplete`).
#[must_use]
pub fn build_fallback_task_report(
    events: &[EventRecord],
    reason: &str,
) -> monoharness_protocol::TaskReport {
    use monoharness_protocol::{TaskArtifact, TaskReport, TaskReportStatus};
    let (mut artifacts, mut last_tool, mut event_refs) = (Vec::new(), None, Vec::new());
    for ev in events {
        event_refs.push(ev.id);
        match &ev.detail {
            Some(EventDetail::Action { capability_id, .. }) => {
                last_tool = Some(capability_id.as_str().to_owned())
            }
            Some(EventDetail::Receipt { capability_id, .. }) => {
                last_tool.get_or_insert_with(|| capability_id.as_str().to_owned());
                if let Ok(text) = std::str::from_utf8(ev.payload.as_bytes())
                    && let Some(v) = crate::mini_json::parse(text)
                    && let Some(arr) = v.get("artifacts").and_then(Value::as_array)
                {
                    for a in arr {
                        let id = a
                            .get("id")
                            .or_else(|| a.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("artifact")
                            .to_owned();
                        let kind = a
                            .get("kind")
                            .or_else(|| a.get("mime"))
                            .and_then(Value::as_str)
                            .unwrap_or("file")
                            .to_owned();
                        artifacts.push(TaskArtifact {
                            id,
                            kind,
                            path: a.get("path").and_then(Value::as_str).map(ToOwned::to_owned),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    let mut remaining_work_or_risks = Vec::new();
    if let Some(tool) = last_tool {
        remaining_work_or_risks.push(format!("last_tool_call: {tool}"));
    }
    remaining_work_or_risks.push(format!("stopped_before_report: {reason}"));
    TaskReport {
        status: TaskReportStatus::Incomplete,
        result: format!("incomplete ({reason})"),
        artifacts,
        decisions: Vec::new(),
        remaining_work_or_risks,
        lessons: Vec::new(),
        event_refs,
    }
}

/// Keeps `turns` in step with a `turn.*` marker of the log.
pub(crate) fn index_marker(turns: &mut BTreeMap<String, TurnEntry>, marker: &EventRecord) {
    let (Some(phase), data) = (label(marker), metadata(marker)) else {
        return;
    };
    let Some(id) = data.get("turn_id").and_then(Value::as_str) else {
        return;
    };
    match phase {
        STARTED if turns.get(id).is_some_and(|turn| turn.progress.queued) => {
            if let Some(turn) = turns.get_mut(id) {
                turn.started = marker.id;
                turn.progress.queued = false;
            }
        }
        STARTED | QUEUED => {
            let root = data
                .get("root_event_id")
                .and_then(Value::as_u64)
                .map(EventId::new)
                .or_else(|| marker.caused_by.first().copied())
                .unwrap_or(marker.id);
            let cause = data
                .get("cause")
                .and_then(Value::as_str)
                .and_then(TurnCause::parse)
                .unwrap_or(TurnCause::Person);
            let digest_ids = data
                .get("digest_ids")
                .and_then(Value::as_str)
                .map(|raw| {
                    raw.split(',')
                        .filter_map(|part| part.trim().parse::<u64>().ok())
                        .map(EventId::new)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let entry = TurnEntry {
                started: marker.id,
                root,
                place: marker.place.clone(),
                audience: marker.audience.clone(),
                origin_actor: marker.origin_actor.clone(),
                cause,
                digest_ids,
                open: true,
                progress: TurnProgress {
                    task_tools: data.get("tools").and_then(Value::as_array).map(|tools| {
                        let ids = tools.iter().filter_map(Value::as_str);
                        ids.map(CapabilityId::new).collect()
                    }),
                    queued: phase == QUEUED,
                    untrusted: marker.taint == Taint::Untrusted,
                    ..TurnProgress::default()
                },
            };
            turns.insert(id.to_owned(), entry);
        }
        _ => {
            if let Some(turn) = turns.get_mut(id)
                && marker.caused_by.contains(&turn.root)
            {
                turn.progress.apply(phase, &data, marker.id);
                turn.progress.untrusted |= marker.taint == Taint::Untrusted;
                if turn.progress.terminal {
                    turn.open = false;
                    // Retain only fields read after close so finished turns do not keep
                    // growing `CoreState` and snapshots.
                    turn.progress = TurnProgress {
                        terminal: true,
                        messages: std::mem::take(&mut turn.progress.messages),
                        restarted: turn.progress.restarted,
                        untrusted: turn.progress.untrusted,
                        ended: Some(marker.id),
                        ..TurnProgress::default()
                    };
                }
            }
        }
    }
}

/// The turn with this id and the marker that started it.
pub(super) fn started_turn<S: Store>(
    core: &Core<S>,
    id: &str,
) -> Result<Option<(LogicalTurn, EventRecord)>, CoreError> {
    let Some(entry) = core.state().turns.get(id) else {
        return Ok(None);
    };
    let Some(marker) = core.store().get(entry.started)? else {
        return Ok(None);
    };
    Ok(root_of_marker(core, &marker)?.map(|turn| (turn, marker)))
}

/// Records the client view of a turn; an unknown turn produces no event.
pub(super) fn record_view<S: Store>(
    core: &mut Core<S>,
    correlation_id: &monoharness_protocol::CorrelationId,
    view: &OpaquePayload,
    now: Time,
) -> Result<Vec<Effect>, CoreError> {
    if let Some((turn, marker)) = started_turn(core, correlation_id.as_str())? {
        let text = String::from_utf8_lossy(view.as_bytes());
        turn.record(
            core,
            &marker,
            VIEW,
            obj(vec![("view".into(), s(&text))]),
            now,
        )?;
    }
    Ok(Vec::new())
}

/// Cancels the logical turn identified by `correlation_id` (user Stop / regenerate): settles
/// its unfinished actions as cancelled and tells whoever runs them to stop. The same goes for
/// an action whose background job the turn still waits for; its plugin decides whether the job
/// was meant to outlive the turn.
/// Idempotent: a terminal or unknown turn produces no events.
pub(super) fn cancel_turn<S: Store>(
    core: &mut Core<S>,
    correlation_id: &monoharness_protocol::CorrelationId,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let Some((turn, marker)) = started_turn(core, correlation_id.as_str())? else {
        return Ok(Vec::new());
    };
    let progress = turn.read(core)?;
    if progress.terminal {
        return Ok(Vec::new());
    }
    turn.record(
        core,
        &marker,
        CANCELLED,
        obj(vec![("reason".into(), s("turn_cancelled"))]),
        now,
    )?;
    let mut effects: Vec<Effect> = progress
        .jobs
        .iter()
        .filter(|(job, _)| !progress.completed_jobs.contains(*job))
        .map(|(_, action)| Effect::Cancel {
            action_id: ActionId::new(action),
        })
        .collect();
    for action in progress.actions.keys() {
        if !progress.settled.contains(action) {
            effects.extend(super::receipts::handle_cancel_action_input(
                core,
                ActionId::new(action),
                TerminationReason::CanceledByCore,
                Some("turn_cancelled".to_owned()),
                None,
                now,
                doors,
            )?);
        }
    }
    Ok(effects)
}

#[cfg(test)]
mod task_report_tests {
    use super::build_fallback_task_report;
    use crate::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
    use monoharness_protocol::{
        ActionId, ActorId, Audience, CapabilityId, EventId, OpaquePayload, OriginActor, PlaceId,
        ReceiptOutcome, Taint, TaskReportStatus, Time,
    };

    #[test]
    fn fallback_task_report_captures_last_tool_artifacts_and_event_refs() {
        let mut act = EventRecord::new_root(
            EventKind::Action,
            Time::from_millis(10),
            ActorId::new("soul"),
            PlaceId::new("web:soul"),
            Audience::new([ActorId::new("soul")]),
            OriginActor::new(ActorId::new("soul")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::Action {
                action_id: ActionId::new("a1"),
                capability_id: CapabilityId::new("ws.write"),
                h_act: None,
                correlation_id: None,
            }),
        );
        act.id = EventId::new(10);
        let mut rec = EventRecord::new_root(
            EventKind::Receipt,
            Time::from_millis(20),
            ActorId::new("body"),
            PlaceId::new("web:soul"),
            Audience::new([ActorId::new("soul")]),
            OriginActor::new(ActorId::new("body")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(
                br#"{"artifacts":[{"id":"art-1","kind":"html","path":"out.html"}]}"#,
            ),
            Vec::new(),
            Some(EventDetail::Receipt {
                action_id: ActionId::new("a1"),
                capability_id: CapabilityId::new("ws.write"),
                outcome: ReceiptOutcome::Done,
                reason_code: None,
                h_act: None,
                termination_reason: None,
                progress: Some(1.0),
                delivered_units: None,
                detail: None,
            }),
        );
        rec.id = EventId::new(20);
        let report = build_fallback_task_report(&[act, rec], "budget_exhausted");
        assert_eq!(report.status, TaskReportStatus::Incomplete);
        assert_eq!(report.event_refs, vec![EventId::new(10), EventId::new(20)]);
        assert_eq!(report.artifacts.len(), 1);
        assert_eq!(report.artifacts[0].id, "art-1");
        assert!(
            report
                .remaining_work_or_risks
                .iter()
                .any(|r| r.contains("ws.write"))
        );
    }
}
