//! Side tasks: `task.start` runs an ordinary turn of the same soul in a place of its own, and its
//! report is the receipt of that action.
//!
//! The log alone says where a task stands: its action is in flight until the report is delivered,
//! and its turn is queued, open or closed. [`advance`] moves every task on after each input.

use std::collections::BTreeSet;

use monoharness_protocol::{
    Action, ActionId, CapabilityDescriptor, CapabilityId, CapabilitySchemaHash, CorrelationId,
    OpaquePayload, PlaceId, Receipt, ReceiptOutcome, Taint, TaskArtifact, TaskReport,
    TaskReportStatus, TerminationReason, ThoughtAct, Time,
};

use crate::context::{RunningTask, TaskActivity};
use crate::event::{EventDetail, EventKind, EventRecord, NumericFeatures};
use crate::mini_json::{Value, get_key, obj, parse, s};
use crate::ports::{Doors, Store};
use crate::state::{CoreState, TurnCause, TurnEntry, TurnProgress};
use crate::{Core, CoreError, Effect};

use super::actions::is_communicative_capability;
use super::context_emit::{
    append_and_apply, core_tool_flags, finish_core_read, is_core_run_read, join_min_taint,
    wake_reasoning_about,
};
use super::logical::{
    self, CANCELLED, COMPLETED, LogicalTurn, QUEUED, REPORT_NOW, STARTED, close_unasked, label,
    metadata,
};

pub(super) const TASK_START: &str = "task.start";
pub(super) const TASK_REPORT: &str = "task.report";

/// Tasks of one soul that run at the same time; further ones wait.
const MAX_RUNNING: usize = 3;
const TITLE_CHARS: usize = 80;
/// Events of a task that a report made by the core looks at.
const REPORT_EVENTS: usize = 64;
/// Asks the owner a question and waits for the answer, which a task must not do.
const ASKS_THE_OWNER: &str = "system.interaction_request";

pub(super) fn is_task_capability(id: &str) -> bool {
    matches!(id, TASK_START | TASK_REPORT)
}

/// Whether the turn may use `id` at all. A task has a fixed set of tools and always its report;
/// everything else is refused, whatever its prompt or the doors say.
pub(super) fn allows(progress: &TurnProgress, id: &str) -> bool {
    match &progress.task_tools {
        None => id != TASK_REPORT,
        Some(_) if progress.report_now.is_some() => id == TASK_REPORT,
        Some(tools) => {
            id == TASK_REPORT
                || id == "working_memory.update"
                || is_core_run_read(id)
                || tools.contains(&CapabilityId::new(id))
        }
    }
}

fn descriptor(id: &str, description: &str) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: description.to_owned(),
        places: Vec::new(),
        flags: core_tool_flags(id).unwrap_or_default(),
        typical_latency_ms: 2,
        capability_schema_hash: CapabilitySchemaHash::new(format!("core:{id}")),
        sensed_effect: None,
        parameters: None,
    }
}

/// The task tool of a turn: a task reports, every other turn may start tasks when it has a tool
/// that a task could use.
pub(super) fn task_tool(
    progress: &TurnProgress,
    catalog: &[crate::context::CapabilityCatalogEntry],
    state: &CoreState,
) -> Option<CapabilityDescriptor> {
    if progress.task_tools.is_some() {
        return Some(descriptor(
            TASK_REPORT,
            "End this task and hand its result to the conversation that started it. JSON {\"status\":\"completed|incomplete|failed\",\"result\":\"...\",\"artifacts\":[{\"id\":\"...\",\"kind\":\"...\",\"path\":\"...\"}],\"decisions\":[...],\"remaining_work_or_risks\":[...]}",
        ));
    }
    catalog
        .iter()
        .any(|c| {
            let d = &c.descriptor;
            c.active && !d.flags.gateway_internal && usable_in_task(state, &d.id)
        })
        .then(|| {
            descriptor(
                TASK_START,
                "Hand a self-contained part of the work to a side task. Several in one step run at the same time. Only its report comes back, so use it for work that reads a lot. JSON {\"title\":\"...\",\"goal\":\"...\",\"context\":\"what it must know; it does not see this conversation\",\"tools\":[\"optional: only these\"]}",
            )
        })
}

fn usable_in_task(state: &CoreState, id: &CapabilityId) -> bool {
    !is_task_capability(id.as_str())
        && id.as_str() != ASKS_THE_OWNER
        && !is_communicative_capability(state, id)
}

/// What the model said in a task, as something a task can do: its words alone are its report, and
/// a report next to other work waits until that work is done. Promises and reminders are left
/// out, because nothing but the report leaves a task.
pub(super) fn acts_of_task(acts: Vec<ThoughtAct>, report_now: bool) -> Vec<ThoughtAct> {
    let count = |wanted: fn(&str) -> bool| {
        acts.iter()
            .filter(|act| {
                matches!(act, ThoughtAct::Act { capability_id, .. } if wanted(capability_id.as_str()))
            })
            .count()
    };
    let tools = count(|id| !matches!(id, "chat.speak" | TASK_REPORT | "working_memory.update"));
    let plans = count(|id| id == "working_memory.update");
    let reports = count(|id| id == TASK_REPORT);
    let reports_now = reports > 0 && (tools == 0 || report_now);
    let words_are_report = reports == 0 && tools + plans == 0;
    let mut reported = false;
    acts.into_iter()
        .filter_map(|act| match act {
            ThoughtAct::Act {
                capability_id,
                places,
                people,
                payload,
                motivation,
                confidence_0_20,
                used_ids,
                expected,
                domain,
            } => {
                let is_report = capability_id.as_str() == TASK_REPORT;
                let speaks = capability_id.as_str() == "chat.speak";
                let kept = match (is_report, speaks) {
                    (true, _) => reports_now && !reported,
                    (_, true) => words_are_report && !reported,
                    _ => !reports_now,
                };
                if !kept {
                    return None;
                }
                reported |= is_report || speaks;
                let (capability_id, payload) = if speaks {
                    (CapabilityId::new(TASK_REPORT), words_as_report(&payload))
                } else {
                    (capability_id, payload)
                };
                Some(ThoughtAct::Act {
                    capability_id,
                    places,
                    people,
                    payload,
                    motivation,
                    confidence_0_20,
                    used_ids,
                    expected,
                    domain,
                })
            }
            ThoughtAct::Think { .. } => Some(act),
            _ => None,
        })
        .collect()
}

fn words_as_report(payload: &OpaquePayload) -> OpaquePayload {
    let raw = String::from_utf8_lossy(payload.as_bytes());
    let envelope = parse(&raw);
    let field = |key| envelope.as_ref().and_then(|v| v.get(key)?.as_str());
    let status = match field("speech_role") {
        Some("question") => "incomplete",
        _ => "completed",
    };
    let report = obj(vec![
        ("status".into(), s(status)),
        ("result".into(), s(field("text").unwrap_or(&raw).trim())),
    ]);
    OpaquePayload::from_bytes(report.to_string().as_bytes())
}

struct Brief {
    title: String,
    goal: String,
    context: String,
    tools: Option<Vec<String>>,
}

fn brief(payload: &OpaquePayload) -> Brief {
    let raw = String::from_utf8_lossy(payload.as_bytes());
    let data = parse(&raw).filter(|v| v.as_object().is_some());
    let text = |key: &str| {
        let value = data.as_ref().and_then(|v| v.get(key)?.as_str());
        value.unwrap_or("").trim().to_owned()
    };
    let goal = match &data {
        Some(_) => text("goal"),
        None => raw.trim().to_owned(),
    };
    let title = Some(text("title")).filter(|t| !t.is_empty());
    let title = title.unwrap_or_else(|| goal.lines().next().unwrap_or("").to_owned());
    Brief {
        title: title.chars().take(TITLE_CHARS).collect(),
        goal,
        context: text("context"),
        tools: data
            .as_ref()
            .and_then(|v| v.get("tools")?.as_array())
            .map(|ids| {
                let ids = ids.iter().filter_map(Value::as_str);
                ids.map(ToOwned::to_owned).collect::<Vec<_>>()
            })
            .filter(|ids| !ids.is_empty()),
    }
}

fn turn_name(action: &ActionId) -> String {
    format!("turn-task-{}", action.as_str())
}

fn turn_entry<'a>(state: &'a CoreState, action: &ActionId) -> Option<&'a TurnEntry> {
    state.turns.get(&turn_name(action))
}

/// Runs `task.start`: records the brief and the tools of the task, which starts as soon as fewer
/// than [`MAX_RUNNING`] others run.
pub(super) fn queue<S: Store>(
    core: &mut Core<S>,
    thought: &EventRecord,
    action_rec: &EventRecord,
    action: &Action,
    place: &PlaceId,
    now: Time,
) -> Result<(), CoreError> {
    let brief = brief(&action.payload);
    if brief.goal.is_empty() {
        let why = "a task needs a goal".to_owned();
        return finish_core_read(
            core,
            action_rec,
            action,
            place,
            Err(("invalid_task", why)),
            now,
        );
    }
    let offered = thought
        .caused_by
        .iter()
        .find_map(|id| core.state().active_wake_snapshots.get(id))
        .map(|snapshot| snapshot.disclosed_capabilities.clone())
        .unwrap_or_default();
    let tools: BTreeSet<CapabilityId> = offered
        .into_iter()
        .filter(|id| usable_in_task(core.state(), id))
        .filter(|id| {
            // Models also write an id the way its native tool is named.
            brief.tools.as_ref().is_none_or(|wanted| {
                wanted
                    .iter()
                    .any(|w| w == id.as_str() || *w == id.as_str().replace('.', "_"))
            })
        })
        .collect();
    if let (Some(wanted), true) = (&brief.tools, tools.is_empty()) {
        let why = format!("none of these tools is available: {}", wanted.join(", "));
        return finish_core_read(
            core,
            action_rec,
            action,
            place,
            Err(("invalid_task", why)),
            now,
        );
    }
    // The parent may have read something untrusted that its last answer does not cite.
    let parent = logical::for_event(core, action_rec)?;
    let parent_untrusted = match &parent {
        Some(turn) => turn.read(core)?.untrusted,
        None => false,
    };
    let taint = if parent_untrusted {
        Taint::Untrusted
    } else {
        action_rec.taint
    };
    let text = if brief.context.is_empty() {
        brief.goal
    } else {
        format!("{}\n\nContext:\n{}", brief.goal, brief.context)
    };
    // It stands for the person whose turn started it, so the same permissions apply.
    let root = EventRecord::derived_from(
        action_rec,
        EventKind::Percept,
        now,
        action_rec.origin_actor.actor_id().clone(),
        PlaceId::of_task(&action.action_id),
        action.audience.clone(),
        Some(taint),
        NumericFeatures::default(),
        OpaquePayload::from_bytes(text.as_bytes()),
        Vec::new(),
        None,
    );
    let root = append_and_apply(core, root)?;
    let turn = LogicalTurn {
        id: turn_name(&action.action_id),
        root: root.clone(),
    };
    let tools = Value::Arr(tools.iter().map(|id| s(id.as_str())).collect());
    turn.record(core, &root, QUEUED, obj(vec![("tools".into(), tools)]), now)?;
    Ok(())
}

/// Runs `task.report`. The turn ends with the report in its last marker.
pub(super) fn accept_report<S: Store>(
    core: &mut Core<S>,
    action_rec: &EventRecord,
    action: &Action,
    place: &PlaceId,
    now: Time,
) -> Result<(), CoreError> {
    let result = match report_from(&action.payload) {
        Some(_) => Ok(("reported".to_owned(), 1)),
        None => Err(("invalid_report", "a report needs a result".to_owned())),
    };
    finish_core_read(core, action_rec, action, place, result, now)
}

/// The report the model wrote; `None` when it says nothing.
pub(super) fn report_from(payload: &OpaquePayload) -> Option<TaskReport> {
    let raw = String::from_utf8_lossy(payload.as_bytes());
    let data = parse(&raw).filter(|v| v.as_object().is_some());
    let get = |keys: &[&str]| data.as_ref().and_then(|v| get_key(v.as_object()?, keys));
    let texts = |keys: &[&str]| -> Vec<String> {
        let items = get(keys).and_then(Value::as_array).into_iter().flatten();
        items
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect()
    };
    let result = match &data {
        Some(_) => get(&["result", "text", "summary"]).and_then(Value::as_str)?,
        None => &raw,
    };
    if result.trim().is_empty() {
        return None;
    }
    let artifacts = get(&["artifacts"]).and_then(Value::as_array);
    Some(TaskReport {
        status: match get(&["status"]).and_then(Value::as_str) {
            Some("incomplete") => TaskReportStatus::Incomplete,
            Some("failed") => TaskReportStatus::Failed,
            _ => TaskReportStatus::Completed,
        },
        result: result.trim().to_owned(),
        artifacts: artifacts
            .into_iter()
            .flatten()
            .filter_map(|a| {
                let text = |key: &str| a.get(key)?.as_str().map(ToOwned::to_owned);
                Some(TaskArtifact {
                    id: text("id").or_else(|| text("path"))?,
                    kind: text("kind").unwrap_or_default(),
                    path: text("path"),
                })
            })
            .collect(),
        decisions: texts(&["decisions"]),
        remaining_work_or_risks: texts(&["remaining_work_or_risks"]),
        lessons: Vec::new(),
        event_refs: Vec::new(),
    })
}

/// The task that `action` started can only report from its next step on.
pub(super) fn ask_for_report<S: Store>(
    core: &mut Core<S>,
    action: &ActionId,
    now: Time,
) -> Result<Vec<Effect>, CoreError> {
    if let Some((turn, started)) = logical::started_turn(core, &turn_name(action))? {
        let progress = turn.read(core)?;
        if !progress.terminal && progress.report_now.is_none() && progress.task_tools.is_some() {
            turn.record(core, &started, REPORT_NOW, obj(Vec::new()), now)?;
        }
    }
    Ok(Vec::new())
}

enum Next {
    /// Its action was cancelled, with the parent turn or alone.
    Stop(String),
    Deliver(ActionId),
    Start(String),
}

fn next(state: &CoreState) -> Option<Next> {
    let mut running = 0;
    let mut waiting = None;
    for (id, turn) in state.turns.iter().filter(|(_, turn)| turn.open) {
        let Some(action) = turn.place.task() else {
            continue;
        };
        if !state.in_flight_actions.contains_key(&action) {
            return Some(Next::Stop(id.clone()));
        }
        if !turn.progress.queued {
            running += 1;
        } else if waiting.is_none_or(|(oldest, _)| turn.started < oldest) {
            waiting = Some((turn.started, id));
        }
    }
    let ended = state.in_flight_actions.values().find(|flight| {
        flight.capability_id.as_str() == TASK_START
            && turn_entry(state, &flight.action_id).is_none_or(|turn| !turn.open)
    });
    if let Some(flight) = ended {
        return Some(Next::Deliver(flight.action_id.clone()));
    }
    let (_, id) = waiting.filter(|_| running < MAX_RUNNING)?;
    Some(Next::Start(id.clone()))
}

/// Stops, reports and starts tasks until nothing is left to do.
pub(super) fn advance<S: Store>(
    core: &mut Core<S>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut effects = Vec::new();
    while let Some(next) = next(core.state()) {
        effects.extend(match next {
            Next::Stop(id) => logical::cancel_turn(core, &CorrelationId::new(id), now, doors)?,
            Next::Deliver(action) => deliver(core, &action, now, doors)?,
            Next::Start(id) => start(core, &id, now, doors)?,
        });
    }
    Ok(effects)
}

fn start<S: Store>(
    core: &mut Core<S>,
    id: &str,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let Some((turn, _)) = logical::started_turn(core, id)? else {
        return Ok(Vec::new());
    };
    let root = &turn.root;
    let started = turn.record(core, root, STARTED, obj(Vec::new()), now)?;
    let effects = wake_reasoning_about(core, &[root], &started, &[], now, doors)?;
    close_unasked(core, &turn, &started, &effects, now)?;
    Ok(effects)
}

/// Hands the report of an ended task to the turn that started it, or to a turn of its own in the
/// same conversation when that turn has ended.
fn deliver<S: Store>(
    core: &mut Core<S>,
    action: &ActionId,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let parent = match logical::action_event(core, action)? {
        Some(event) => logical::for_event(core, &event)?,
        None => None,
    };
    let parent_runs = match &parent {
        Some(turn) => !turn.read(core)?.terminal,
        None => false,
    };
    // A late report counts as asked for, unless Mono had started the parent turn by itself.
    let cause = match parent
        .as_ref()
        .and_then(|turn| core.state().turns.get(&turn.id))
        .map(|entry| entry.cause)
    {
        Some(TurnCause::Proactive | TurnCause::Digest) => TurnCause::Proactive,
        _ => TurnCause::Requested,
    };
    let Some(report) = turn_report(core, &turn_name(action))? else {
        return Ok(Vec::new());
    };
    let failed = report.status == TaskReportStatus::Failed;
    let before = core.state().last_seq;
    let receipt = Receipt {
        action_id: action.clone(),
        capability_id: CapabilityId::new(TASK_START),
        outcome: if failed {
            ReceiptOutcome::Failed
        } else {
            ReceiptOutcome::Done
        },
        reason_code: failed.then(|| "task_failed".to_owned()),
        detail: Some(logical::task_report_to_json(&report).to_string()),
        termination_reason: Some(TerminationReason::Normal),
        progress: None,
        delivered_units: None,
        h_act: None,
        timestamp_ms: now,
    };
    let mut effects = super::receipts::handle_receipt_input(core, receipt, now, doors)?;
    if !parent_runs {
        let events = core.store().read_after_seq(Some(before), 8)?;
        if let Some(event) = events.iter().find(|e| e.kind == EventKind::Receipt) {
            effects.extend(logical::start_proactive(
                core,
                event,
                cause,
                &[],
                &[],
                now,
                doors,
            )?);
        }
    }
    Ok(effects)
}

/// What the turn `id` reports, or what the log says about one that ended without a report.
/// `None` while it is open. An unknown turn has failed.
pub(crate) fn turn_report<S: Store>(
    core: &Core<S>,
    id: &str,
) -> Result<Option<TaskReport>, CoreError> {
    let turn = core.state().turns.get(id);
    if turn.is_some_and(|turn| turn.open) {
        return Ok(None);
    }
    let marker = match turn.and_then(|turn| turn.progress.ended) {
        Some(id) => core.store().get(id)?,
        None => None,
    };
    let data = marker.as_ref().map(metadata).unwrap_or_default();
    if let Some(report) = data.get("report") {
        let payload = OpaquePayload::from_bytes(report.to_string().as_bytes());
        if let Some(report) = report_from(&payload) {
            return Ok(Some(report));
        }
    }
    let events = match (turn, &marker) {
        (Some(turn), Some(marker)) => core.store().read_place_tail(
            &turn.place,
            &[EventKind::Action, EventKind::Receipt],
            Some(marker.seq),
            REPORT_EVENTS,
        )?,
        _ => Vec::new(),
    };
    let events: Vec<EventRecord> = events
        .into_iter()
        .filter(|event| turn.is_some_and(|turn| event.id > turn.root))
        .collect();
    let said = |event: &&EventRecord| {
        matches!(&event.detail, Some(EventDetail::Action { action_id, .. })
            if data.get("action_id").and_then(Value::as_str) == Some(action_id.as_str()))
    };
    let (status, name) = match marker.as_ref().and_then(label) {
        Some(CANCELLED) => (TaskReportStatus::Cancelled, "cancelled"),
        Some(COMPLETED) => match events.iter().find(said) {
            Some(reply) => {
                return Ok(Some(TaskReport {
                    status: TaskReportStatus::Completed,
                    result: String::from_utf8_lossy(reply.payload.as_bytes()).into_owned(),
                    artifacts: Vec::new(),
                    decisions: Vec::new(),
                    remaining_work_or_risks: Vec::new(),
                    lessons: Vec::new(),
                    event_refs: Vec::new(),
                }));
            }
            None => (TaskReportStatus::Incomplete, "incomplete"),
        },
        _ => (TaskReportStatus::Failed, "failed"),
    };
    let reason = data.get("reason").and_then(Value::as_str);
    let reason = reason.unwrap_or("no_report");
    Ok(Some(TaskReport {
        status,
        result: format!("{name} ({reason})"),
        event_refs: Vec::new(),
        ..logical::build_fallback_task_report(&events, reason)
    }))
}

/// The lowest trust of anything the task worked with.
pub(super) fn taint_of_task<S: Store>(core: &Core<S>, action: &ActionId) -> Taint {
    match turn_entry(core.state(), action) {
        Some(turn) if !turn.progress.untrusted => Taint::Trusted,
        _ => Taint::Untrusted,
    }
}

/// Tasks started in `place` that have not reported yet, oldest first.
pub(super) fn running_tasks<S: Store>(
    core: &Core<S>,
    place: &PlaceId,
) -> Result<Vec<RunningTask>, CoreError> {
    let state = core.state();
    let mut tasks: Vec<_> = state
        .in_flight_actions
        .values()
        .filter(|f| f.capability_id.as_str() == TASK_START && f.places.contains(place))
        .collect();
    tasks.sort_by_key(|flight| flight.event_id);
    let mut running = Vec::with_capacity(tasks.len());
    for flight in tasks {
        let Some(event) = core.store().get(flight.event_id)? else {
            continue;
        };
        running.push(RunningTask {
            title: brief(&event.payload).title,
            activity: turn_entry(state, &flight.action_id)
                .map_or(TaskActivity::Queued, |turn| activity(state, &turn.progress)),
        });
    }
    Ok(running)
}

fn activity(state: &CoreState, progress: &TurnProgress) -> TaskActivity {
    if progress.queued {
        return TaskActivity::Queued;
    }
    let mut using = None;
    for action in progress.awaited().map(ActionId::new) {
        if state.pending_approvals.contains_key(&action) {
            return TaskActivity::WaitingForApproval;
        }
        using = state.in_flight_actions.get(&action).or(using);
    }
    using.map_or(TaskActivity::Thinking, |flight| {
        TaskActivity::Using(flight.capability_id.clone())
    })
}

/// Trust of a report's receipt: never more than that of the call or of the task.
pub(super) fn taint_of_report<S: Store>(core: &Core<S>, call: Taint, action: &ActionId) -> Taint {
    join_min_taint(call, taint_of_task(core, action))
}
