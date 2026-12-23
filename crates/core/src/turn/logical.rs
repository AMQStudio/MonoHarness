//! Turn continuity derived from the initiating percept and its durable events.

use std::collections::{BTreeMap, BTreeSet};

use crate::mini_json::{Value, b, obj, opt_s, opt_string, s, u};
use monoharness_protocol::{
    ActionId, ActorId, EventId, OpaquePayload, ReceiptOutcome, Taint, TerminationReason, Time,
};

use crate::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
use crate::ports::{Doors, Store};
use crate::state::TurnEntry;
use crate::{Core, CoreError, Effect};

use super::context_emit::{
    append_and_apply, wake_reasoning_for_event_with_extra, wake_reasoning_without_recall,
};

pub(super) const STARTED: &str = "turn.started";
pub(super) const SPEECH: &str = "turn.speech";
pub(super) const WAIT_APPROVAL: &str = "turn.waiting_approval";
pub(super) const WAIT_BACKGROUND: &str = "turn.waiting_background";
pub(super) const BACKGROUND_COMPLETED: &str = "turn.background_completed";
pub(super) const WAIT_QUESTION: &str = "turn.waiting_question";
pub(super) const QUESTION_RESOLVED: &str = "turn.question_resolved";
pub(super) const COMPLETED: &str = "turn.completed";
pub(super) const FAILED: &str = "turn.failed";
pub(super) const CANCELLED: &str = "turn.cancelled";
const VIEW: &str = "turn.view";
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

pub(super) fn label(record: &EventRecord) -> Option<&str> {
    match &record.detail {
        Some(EventDetail::Verdict { label, .. }) if record.kind == EventKind::Verdict => {
            label.starts_with("turn.").then_some(label.as_str())
        }
        _ => None,
    }
}

fn metadata(record: &EventRecord) -> Value {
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
        .filter(|root| root.kind == EventKind::Percept)
        .map(|root| LogicalTurn {
            id: id.to_owned(),
            root,
        }))
}

pub(super) fn start<S: Store>(
    core: &mut Core<S>,
    root: &EventRecord,
    now: Time,
) -> Result<LogicalTurn, CoreError> {
    let turn = LogicalTurn {
        id: requested_id(root)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("turn-ev-{}", root.id.as_u64())),
        root: root.clone(),
    };
    turn.record(core, root, STARTED, obj(Vec::new()), now)?;
    Ok(turn)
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
            return find_requested(core, &current);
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

pub(super) fn find_requested<S: Store>(
    core: &Core<S>,
    event: &EventRecord,
) -> Result<Option<LogicalTurn>, CoreError> {
    let Some(id) = requested_id(event) else {
        return Ok(None);
    };
    for marker in core
        .store()
        .read_in_order(None, usize::MAX)?
        .into_iter()
        .rev()
    {
        if marker.place == event.place
            && marker.audience == event.audience
            && marker.origin_actor == event.origin_actor
            && label(&marker) == Some(STARTED)
            && metadata(&marker).get("turn_id").and_then(Value::as_str) == Some(id)
        {
            return root_of_marker(core, &marker);
        }
    }
    Ok(None)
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
        let mut progress = Progress::default();
        for event in core.store().read_in_order(Some(self.root.id), usize::MAX)? {
            if event.caused_by.contains(&self.root.id)
                && let Some(label) = label(&event)
            {
                let data = metadata(&event);
                if data.get("turn_id").and_then(Value::as_str) == Some(&self.id) {
                    progress.apply(label, &data, event.id);
                }
            }
        }
        Ok(progress)
    }

    pub(super) fn wake<S: Store>(
        &self,
        core: &mut Core<S>,
        trigger: &EventRecord,
        now: Time,
        doors: &mut dyn Doors,
    ) -> Result<Vec<Effect>, CoreError> {
        core.state_mut()
            .turn_allocated_by_trigger
            .insert(trigger.id, true);
        let progress = self.read(core)?;
        let mut evidence = progress.evidence;
        evidence.push(self.root.id);
        wake_reasoning_for_event_with_extra(core, trigger, &evidence, now, doors)
    }

    pub(super) fn recover<S: Store>(
        &self,
        core: &mut Core<S>,
        cause: &EventRecord,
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
                obj(vec![(
                    "reason".into(),
                    s(&format!("repeated_refusal: {why}")),
                )]),
                now,
            )?;
            return Ok(Vec::new());
        }
        if progress.stalled >= 2 && progress.recoveries >= 2 {
            self.record(
                core,
                cause,
                FAILED,
                obj(vec![("reason".into(), s("no_progress"))]),
                now,
            )?;
            return Ok(Vec::new());
        }
        let phase = if progress.stalled >= 2 {
            RECOVERY
        } else {
            STALLED
        };
        let reason = obj(vec![("reason".into(), s("no_progress"))]);
        let marker = self.record(core, cause, phase, reason, now)?;
        self.wake(core, &marker, now, doors)
    }
}

pub(super) const DISPATCHED: &str = "turn.dispatched";
pub(super) const SETTLED: &str = "turn.settled";

#[derive(Default)]
pub(super) struct Progress {
    pub terminal: bool,
    pub question: Option<String>,
    pub opening: bool,
    pub speech: BTreeSet<String>,
    pub plan_pending: bool,
    pub final_action: Option<String>,
    pub actions: BTreeMap<String, EventId>,
    /// Non-tool speech actions (opening/progress/final), tracked so a speech-only
    /// receipt can wake the turn to continue instead of stalling.
    pub speech_actions: BTreeSet<String>,
    pub settled: BTreeSet<String>,
    pub jobs: BTreeMap<String, String>,
    pub completed_jobs: BTreeSet<String>,
    pub evidence: Vec<EventId>,
    pub stalled: usize,
    pub recoveries: usize,
    /// Restarts since the turn last got something done.
    pub restarts: usize,
    /// The process stopped at least once during this turn.
    pub restarted: bool,
    /// Door refusals in this turn as `(capability|rule, explanation)`.
    pub refusals: Vec<(String, String)>,
}

impl Progress {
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
                    Some("opening") => self.opening = true,
                    Some("final") => self.final_action = action.map(ToOwned::to_owned),
                    _ => {}
                }
            }
            "turn.plan" => self.plan_pending = data["pending"].as_bool().unwrap_or(false),
            DISPATCHED | WAIT_APPROVAL => {
                if let Some(action) = action {
                    self.actions.insert(action.to_owned(), event);
                }
            }
            WAIT_BACKGROUND => {
                if let (Some(action), Some(job)) = (action, job) {
                    self.jobs.insert(job.to_owned(), action.to_owned());
                }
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
                if data.get("outcome").and_then(Value::as_str) == Some("done") {
                    self.stalled = 0;
                    self.restarts = 0;
                } else {
                    self.stalled += 1;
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
            STALLED => self.stalled += 1,
            RECOVERY if data.get("reason").and_then(Value::as_str) == Some(RESTART) => {
                self.restarts += 1;
                self.restarted = true;
                // Background jobs stop with the plugin that ran them.
                self.completed_jobs.extend(self.jobs.keys().cloned());
            }
            RECOVERY => {
                self.recoveries += 1;
                self.stalled = 0;
            }
            _ => {}
        }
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
            .filter(|action| !self.settled.contains(*action))
            .map(String::as_str)
    }

    /// All actions the turn has no result for, its opening and progress lines included.
    pub(super) fn unsettled(&self) -> impl Iterator<Item = &str> {
        self.actions
            .keys()
            .chain(&self.speech_actions)
            .filter(|action| !self.settled.contains(*action))
            .map(String::as_str)
    }

    pub(super) fn waits_for_job(&self) -> bool {
        self.jobs
            .keys()
            .any(|job| !self.completed_jobs.contains(job))
    }

    pub(super) fn pending(&self) -> bool {
        self.question.is_some() || self.waits_for_job() || self.awaited().next().is_some()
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
    let role = match explicit {
        Some("opening") if batch_has_work && !state.opening => "opening",
        Some("progress") if batch_has_work && !state.speech.contains(text) => "progress",
        Some("question") if !batch_has_work && !state.pending() => "question",
        Some("final") if !batch_has_work && !state.pending() && !state.plan_pending => "final",
        None if batch_has_work && !state.opening => "opening",
        None if !batch_has_work && !state.pending() && !state.plan_pending => "final",
        _ => return None,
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

#[allow(clippy::too_many_arguments)]
pub(super) fn record_step_action<S: Store>(
    turn: &LogicalTurn,
    core: &mut Core<S>,
    thought: &EventRecord,
    before: crate::event::LogSeq,
    action_id: &ActionId,
    capability: &str,
    speech_role: Option<&str>,
    now: Time,
) -> Result<(), CoreError> {
    for event in core.store().read_after_seq(Some(before), 128)? {
        match &event.detail {
            Some(EventDetail::Action { action_id: id, .. }) if id == action_id => {
                match capability {
                    "chat.speak" => {
                        if let Some(role) = speech_role {
                            let text = String::from_utf8_lossy(event.payload.as_bytes());
                            turn.record(
                                core,
                                &event,
                                SPEECH,
                                obj(vec![
                                    ("action_id".into(), s(action_id.as_str())),
                                    ("speech_role".into(), s(role)),
                                    ("text".into(), s(&text)),
                                ]),
                                now,
                            )?;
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
                    // These actions execute synchronously and supply their own evidence.
                    "receipt.read" | "tool.describe" => {}
                    _ => {
                        turn.record(
                            core,
                            &event,
                            DISPATCHED,
                            obj(vec![("action_id".into(), s(action_id.as_str()))]),
                            now,
                        )?;
                    }
                }
            }
            Some(EventDetail::Receipt {
                action_id: id,
                outcome: ReceiptOutcome::Held,
                ..
            }) if id == action_id => {
                turn.record(
                    core,
                    &event,
                    WAIT_APPROVAL,
                    obj(vec![("action_id".into(), s(action_id.as_str()))]),
                    now,
                )?;
            }
            Some(EventDetail::Receipt {
                action_id: id,
                capability_id,
                outcome: ReceiptOutcome::Refused,
                reason_code,
                detail,
                ..
            }) if id == action_id => {
                let mut marker = vec![
                    ("action_id".into(), s(action_id.as_str())),
                    ("receipt_event_id".into(), u(event.id.as_u64())),
                    ("outcome".into(), s("refused")),
                ];
                if let (Some(code), Some(why)) = (reason_code, detail) {
                    marker.push((
                        "refusal".into(),
                        s(&format!("{}|{code}", capability_id.as_str())),
                    ));
                    marker.push(("explanation".into(), s(why)));
                }
                turn.record(core, thought, SETTLED, obj(marker), now)?;
            }
            _ => {}
        }
    }
    Ok(())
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
    if progress.final_action.as_deref() == Some(action) {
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
            if progress.pending() {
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
                return turn.recover(core, &marker, now, doors);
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
            ]),
            now,
        )?;
        return Ok(Vec::new());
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
    let marker = turn.record(
        core,
        event,
        SETTLED,
        obj(vec![
            ("action_id".into(), s(action)),
            ("receipt_event_id".into(), u(event.id.as_u64())),
            ("outcome".into(), s(outcome)),
        ]),
        now,
    )?;
    let progress = turn.read(core)?;
    if progress.pending() {
        Ok(Vec::new())
    } else if progress.stalled >= 3 {
        turn.recover(core, &marker, now, doors)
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
        // Non-web channels (Telegram/WhatsApp/CLI/schedules) have no logical turn
        // markers. Correlate the completion to the same action and wake the model
        // at the originating conversation place instead of dropping it.
        return background_without_logical_turn(
            core,
            &action_record,
            percept,
            &data,
            action,
            job,
            &result_tail,
            now,
            doors,
        );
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
    if turn.read(core)?.pending() {
        Ok(Vec::new())
    } else {
        turn.wake(core, &marker, now, doors)
    }
}

fn task_report_to_json(report: &monoharness_protocol::TaskReport) -> Value {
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
        ("decisions".into(), Value::Arr(Vec::new())),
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

/// Background completion for a turn without logical-turn markers (non-web channels).
#[allow(clippy::too_many_arguments)]
fn background_without_logical_turn<S: Store>(
    core: &mut Core<S>,
    action_record: &EventRecord,
    percept: &monoharness_protocol::Percept,
    data: &Value,
    action: &str,
    job: &str,
    result_tail: &dyn Fn(&str) -> Option<String>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let thought = action_record
        .caused_by
        .first()
        .and_then(|id| core.store().get(*id).ok().flatten());
    let place = thought
        .as_ref()
        .map_or_else(|| percept.place.clone(), |t| t.place.clone());
    let audience = thought
        .as_ref()
        .map_or_else(|| percept.audience.clone(), |t| t.audience.clone());
    // Duplicate completions for the same action/job must not wake twice.
    let already_recorded = core
        .store()
        .read_in_order(Some(action_record.id), usize::MAX)?
        .into_iter()
        .any(|ev| {
            matches!(
                &ev.detail,
                Some(EventDetail::ActionFeedback { action_id, .. })
                    if action_id.as_str() == action
            ) && metadata(&ev).get("job_id").and_then(Value::as_str) == Some(job)
        });
    if already_recorded {
        return Ok(Vec::new());
    }
    let evidence = EventRecord::derived_from(
        action_record,
        EventKind::ActionFeedback,
        now,
        ActorId::new("body"),
        place,
        audience,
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
    let evidence = append_and_apply(core, evidence)?;
    core.state_mut()
        .turn_allocated_by_trigger
        .insert(evidence.id, true);
    let mut extra = vec![action_record.id];
    if let Some(thought) = thought {
        extra.push(thought.id);
    }
    wake_reasoning_without_recall(core, &evidence, &extra, now, doors)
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
        STARTED => {
            let entry = TurnEntry {
                started: marker.id,
                open: true,
            };
            turns.insert(id.to_owned(), entry);
        }
        COMPLETED | FAILED | CANCELLED => {
            if let Some(turn) = turns.get_mut(id) {
                turn.open = false;
            }
        }
        _ => {}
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
