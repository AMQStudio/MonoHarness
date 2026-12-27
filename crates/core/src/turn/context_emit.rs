//! Sans-IO cognitive loop turn execution, record-first enforcement, and crash recovery.

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    Action, ActorId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags,
    CapabilityId, CapabilityKind, CapabilitySchemaHash, ChannelId, EventId, ExpectKind,
    OpaquePayload, OriginActor, PlaceId, ReceiptOutcome, TaggedEmbedding, Taint, TerminationReason,
    Time, VisibleScope, sort_capabilities,
};

use crate::activation::{DEFAULT_PETROV_D, closeness_from_trace};
use crate::consolidation::DEFAULT_PROC_UCB_C;
use crate::context::{
    CapabilityCatalogEntry, CommitmentSlotItem, ContextSections, ContextSegment, ContextSlotKind,
    CoreSelfSnapshot, ModelTask, ProcedureEntry, SelectedToolSet, SimLessonContextItem,
    ToolSelectionBudget, enforce_context_budget, segment_from_event, segment_from_recalled,
    select_tools_for_context_with_ucb,
};
use crate::event::{
    DecisionOutcome, DoorKind, EventDetail, EventKind, EventRecord, ExpectationLifecycleState,
    LogSeq, NumericFeatures,
};
use crate::expectations::{ExpectationRecord, PendingClassifyKind, is_positive_verdict_label};
use crate::ports::{ContextPlan, DoorDecision, Doors, ModelPurpose, Store};
use crate::recall::{
    MemoryBasis, RecallQuery, RecallTimeMode, RecalledItem, VerbatimFrom, run_recall,
};
use crate::state::{CoreState, WakeSnapshotRecord};
use crate::working_memory::{
    WorkingMemoryState, parse_working_memory_update_json, reads_the_web, runs_commands,
};
use crate::{Core, CoreError, Effect};

use super::sleep_and_beliefs::{maybe_extract_procedure_from_goal, tr_cause_fallback};
mod artifact_read;
pub(in crate::turn) use self::artifact_read::finish_core_read;
use self::artifact_read::*;
mod tool_describe;
use self::tool_describe::execute_tool_describe_act;
mod tasks;
pub(in crate::turn) use self::tasks::*;

const ANCHOR_CHECK_INTERVAL_WAKES: u64 = 32;
const AUTO_RECALL_MIN_SCORE: f64 = 0.05;
const TRANSCRIPT_READ_CHUNK: usize = 64;
const DEFAULT_PATIENCE_MS: u64 = 2_000;

/// Scales the auto-recall item limit monotonically with the active model's context window.
#[must_use]
fn adaptive_recall_limit(context_window: Option<u64>, base_max: usize) -> usize {
    if base_max == 0 {
        return 0;
    }
    let Some(win) = context_window else {
        return base_max;
    };
    let scaled = match win {
        0..=16_384 => 4,
        16_385..=32_768 => 8,
        32_769..=65_536 => 12,
        65_537..=131_072 => 16,
        _ => 24,
    };
    scaled.min(base_max).max(1)
}

pub(super) fn wake_reasoning_for_event<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    wake_reasoning_for_event_with_extra(core, trigger, &[], now, doors)
}

pub(super) fn wake_reasoning_for_event_with_extra<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    extra_items: &[EventId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    wake_reasoning_about(core, &[trigger], trigger, extra_items, now, doors)
}

fn build_auto_recall_query_text(
    trigger: &EventRecord,
    state: &CoreState,
    scope: &VisibleScope,
    now: Time,
) -> Option<String> {
    let body = String::from_utf8_lossy(trigger.payload.as_bytes());
    let body = body.trim();
    let title = visible_working_memory(state, &trigger.place, scope, now)
        .and_then(|wm| wm.active_goal)
        .map(|g| g.trim().to_owned())
        .filter(|g| !g.is_empty());
    match (title.as_deref(), !body.is_empty()) {
        (Some(t), true) if !body.contains(t) => Some(format!("{t}\n{body}")),
        (Some(t), _) => Some(t.to_owned()),
        (None, true) => Some(body.to_owned()),
        (None, false) => None,
    }
}

/// Asks the model about `triggers`, oldest first and never empty. The answer comes back under
/// the id of `request`, an event that belongs to the turn.
pub(super) fn wake_reasoning_about<S: Store>(
    core: &mut Core<S>,
    triggers: &[&EventRecord],
    request: &EventRecord,
    extra_items: &[EventId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let [earlier @ .., trigger] = triggers else {
        return Ok(Vec::new());
    };
    let trigger = *trigger;
    let scope =
        core.state()
            .visible_scope_for(trigger.audience.clone(), Some(trigger.place.clone()), now);
    let mut query_embeddings = match &trigger.detail {
        Some(EventDetail::PerceptMeta { embeddings, .. }) => embeddings.clone(),
        _ => Vec::new(),
    };
    blend_short_trigger_thread_embeddings(
        core.state(),
        trigger,
        &scope,
        now,
        &mut query_embeddings,
    );
    let mut wake_people: Vec<ActorId> = vec![trigger.actor.clone()];
    for m in &trigger.audience.members {
        if m != &core.state().soul_actor_id && !wake_people.contains(m) {
            wake_people.push(m.clone());
        }
    }
    let effective_recall_limit = adaptive_recall_limit(
        core.model_context_window(),
        core.config().max_recalled_memories,
    );

    let recall = if !core.config().auto_recall_enabled || effective_recall_limit == 0 {
        crate::recall::RecallResult::default()
    } else {
        let mut query = RecallQuery::new(scope.clone());
        query.query_event_id = Some(trigger.id);
        query.query_text = build_auto_recall_query_text(trigger, core.state(), &scope, now);
        query.partition_tag = query_embeddings.first().map(|e| e.tag.clone());
        query.query_embeddings = query_embeddings.clone();
        query.wake_place = Some(trigger.place.clone());
        query.wake_people = wake_people;
        query.limit = effective_recall_limit;
        query.record_uses = true;
        query.time_mode = RecallTimeMode::CurrentOnly;
        query.verbatim = Some(VerbatimFrom::talk_at(
            trigger.place.clone(),
            &trigger.audience,
            core.group_prefixes(),
        ));
        run_recall(core.store(), core.state(), &query, now, core.config())?
    };

    let filtered_items: Vec<RecalledItem> = recall
        .items
        .into_iter()
        .filter(|item| item.total_score >= AUTO_RECALL_MIN_SCORE)
        .collect();

    let (mut plan, known_audiences) = assemble_full_context_plan(
        core,
        trigger,
        earlier,
        request,
        &trigger.place,
        scope,
        &query_embeddings,
        &filtered_items,
        extra_items,
        now,
    )?;

    run_context_door_and_emit(core, trigger, &mut plan, &known_audiences, now, doors)
}

#[allow(clippy::too_many_arguments)]
fn assemble_full_context_plan<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    earlier_triggers: &[&EventRecord],
    request: &EventRecord,
    place: &PlaceId,
    scope: VisibleScope,
    query_embeddings: &[TaggedEmbedding],
    recalled_items: &[RecalledItem],
    extra_items: &[EventId],
    now: Time,
) -> Result<(ContextPlan, BTreeMap<EventId, Audience>), CoreError> {
    let soul_id = core.state().soul_actor_id.clone();
    let trigger_event_id = request.id;
    let logical_turn = super::logical::for_event(core, request)?;
    let turn_progress = match &logical_turn {
        Some(turn) => turn.read(core)?,
        None => super::logical::Progress::default(),
    };
    let receipt_cues = if logical_turn.is_some() {
        Vec::new()
    } else {
        core.state().recent_receipt_cues.clone()
    };

    // 1. Progressive Tool RAG disclosure (Slot 2 & 3).
    let mut query_terms: Vec<String> =
        vec![place.as_str().to_owned(), trigger.actor.as_str().to_owned()];
    let raw_text = String::from_utf8_lossy(trigger.payload.as_bytes());
    for word in raw_text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.') {
        let w = word.trim();
        if w.len() >= 2 {
            query_terms.push(w.to_owned());
        }
    }
    let mut catalog = core.state().effective_capability_catalog();
    if turn_progress.task_tools.is_some() {
        catalog.retain(|c| super::workers::allows(&turn_progress, c.descriptor.id.as_str()));
    }
    let procs: Vec<ProcedureEntry> = core.state().procedures.values().cloned().collect();
    let proc_ucb_scores = core
        .state()
        .skill_book
        .procedure_ucb_scores(DEFAULT_PROC_UCB_C);
    let mut selected_tools: SelectedToolSet = select_tools_for_context_with_ucb(
        &query_terms,
        query_embeddings,
        &catalog,
        &procs,
        &proc_ucb_scores,
        &scope,
        now,
        ToolSelectionBudget::default(),
    );
    maybe_disclose_working_memory_update(&catalog, &mut selected_tools);
    maybe_disclose_artifact_read(&catalog, &mut selected_tools.dynamic_caps);
    if logical_turn.is_some()
        && let Some(tool) = super::workers::task_tool(&turn_progress, &catalog, core.state())
    {
        disclose_core_tool(&mut selected_tools, tool);
    }

    // 2. Anchor-check cadence & optional [SELF_GUIDE] CoreSelfSnapshot.
    let interval = ANCHOR_CHECK_INTERVAL_WAKES;
    let anchor_check_due = core.state().anchor_check_pending_post_sleep
        || (interval > 0
            && core.state().wake_count_since_anchor_check.saturating_add(1) >= interval);
    {
        let st = core.state_mut();
        st.wake_count_since_anchor_check = st.wake_count_since_anchor_check.saturating_add(1);
        if anchor_check_due {
            st.wake_count_since_anchor_check = 0;
            st.anchor_check_pending_post_sleep = false;
        }
    }
    let self_guide_snapshot = if core.config().self_guide_enabled {
        Some(CoreSelfSnapshot::build(
            CURRENT_PROTOCOL_VERSION,
            &scope,
            receipt_cues.clone(),
        ))
    } else {
        None
    };

    // 3. Derived 4-pillar self_card & promisee-aware participant source_cards (`15.1`, `15.2`).
    let self_card = core.state().build_self_card();
    let mut participants: Vec<ActorId> = vec![trigger.actor.clone()];
    participants.extend(scope.audience.members.iter().cloned());
    let source_cards = core.state().ledger.build_source_cards_in_scope(
        &participants,
        &core.state().expectation_book,
        &soul_id,
        Some((&scope, now)),
        extra_items,
        |actor| {
            core.state()
                .actor_exchanges
                .get(actor)
                .map(|tr| closeness_from_trace(tr, now, DEFAULT_PETROV_D, 4.0))
                .unwrap_or(0.0)
        },
    );

    // 4. Active commitments (promises & goals) visible to everyone in this context, sorted
    // deterministically. A promise made in a DM must not surface in a group conversation.
    let mut commitments: Vec<CommitmentSlotItem> = core
        .state()
        .expectation_book
        .expectations
        .values()
        .filter(|e| e.is_active() && matches!(e.kind, ExpectKind::Promise | ExpectKind::Goal))
        .filter(|e| {
            e.audience.is_empty() || scope.allows(&e.audience, Some(e.origin_event_id), now)
        })
        .map(|e| CommitmentSlotItem {
            expectation_id: e.expectation_id,
            kind: e.kind,
            due_ms: e.due_ms,
            expiry_ms: e.expiry_ms,
            places: e.places.clone(),
            people: e.people.clone(),
            is_fired_or_overdue: e.due_ms <= now || e.is_overdue || e.due_woken,
            condition: e.condition.clone(),
            estimated_bytes: 96 + e.condition.len(),
        })
        .collect();
    commitments.sort_by_key(|c| (c.due_ms.as_millis(), c.expectation_id.as_u64()));

    // 5. Append-only visible transcript for this place (optional summary + messages, tool calls,
    //    and tool results strictly in ascending LogSeq order).
    let mut exclude_transcript: BTreeSet<EventId> = BTreeSet::new();
    exclude_transcript.insert(trigger.id);
    exclude_transcript.insert(trigger_event_id);
    exclude_transcript.extend(earlier_triggers.iter().map(|event| event.id));
    let (transcript, mut known_audiences, mut notes, turn_root_ids, running_turn_message_ids) =
        collect_transcript(
            core,
            place,
            &scope,
            &exclude_transcript,
            extra_items,
            &soul_id,
            now,
        )?;
    known_audiences
        .entry(trigger.id)
        .or_insert_with(|| trigger.audience.clone());
    for event in earlier_triggers {
        known_audiences
            .entry(event.id)
            .or_insert_with(|| event.audience.clone());
    }
    notes.dedup();

    // 6. Recalled & Trigger segments (deduplicate against items already in transcript).
    let mut already_in_context: BTreeSet<EventId> = BTreeSet::new();
    already_in_context.insert(trigger.id);
    already_in_context.insert(trigger_event_id);
    already_in_context.extend(extra_items.iter().copied());
    for seg in &transcript {
        if let Some(eid) = seg.event_id {
            already_in_context.insert(eid);
        }
    }
    let recalled: Vec<ContextSegment> = recalled_items
        .iter()
        .filter(|item| !already_in_context.contains(&item.event_id))
        .map(|item| segment_from_recalled(item, &soul_id))
        .collect();
    let trigger_seg = Some(trigger_segment(core, trigger));
    let coalesced_triggers = earlier_triggers
        .iter()
        .map(|event| trigger_segment(core, event))
        .collect();

    let working_memory = visible_working_memory(core.state(), place, &scope, now);
    let mut sim_query_parts = query_terms;
    if let Some(goal) = working_memory
        .as_ref()
        .and_then(|wm| wm.active_goal.as_deref())
    {
        sim_query_parts.push(goal.to_owned());
    }
    let sim_query_text = sim_query_parts.join(" ");
    let sim_lessons: Vec<SimLessonContextItem> = core
        .state()
        .skill_book
        .retrieve_relevant_sim_entries(&sim_query_text, query_embeddings, &scope, now, 4)
        .into_iter()
        .map(|(entry, _)| SimLessonContextItem::from_problem(entry))
        .collect();

    let mut turn_note = turn_progress.note();
    if turn_progress.task_tools.is_none() {
        let running_tasks = super::workers::running_tasks(core, place)?;
        if !running_tasks.is_empty() {
            turn_note.get_or_insert_default().running_tasks = running_tasks;
        }
    }

    let mut sections = ContextSections {
        slot_0_anchor: core.state().identity_anchor.clone(),
        slot_0_principles: core.state().principles.clone(),
        static_core_caps: selected_tools.static_core,
        self_guide_snapshot,
        dynamic_caps: selected_tools.dynamic_caps,
        procedures: selected_tools.procedures,
        excluded_stale_procedures: selected_tools.excluded_stale_procedures,
        sim_lessons,
        self_card,
        source_cards,
        commitments,
        working_memory,
        transcript,
        working_set_cues: receipt_cues,
        recalled,
        notes,
        turn_root_ids,
        running_turn_message_ids,
        now_ms: now,
        knowledge_cutoff: core.state().knowledge_cutoff.clone(),
        anchor_check_due,
        turn_restarted: turn_progress.restarted,
        turn_note,
        trigger: trigger_seg,
        coalesced_triggers,
        task: None,
        budget_bytes: core.config().max_context_bytes,
        total_estimated_bytes: 0,
    };

    let dropped_items = enforce_context_budget(&mut sections);

    // Preserve recalled item IDs minus any dropped from recalled, plus explicit extra items.
    let surviving_recalled: BTreeSet<EventId> = sections
        .recalled
        .iter()
        .filter_map(|s| s.event_id)
        .collect();
    let mut items: Vec<EventId> = recalled_items
        .iter()
        .map(|r| r.event_id)
        .filter(|id| surviving_recalled.contains(id))
        .collect();
    for &id in extra_items {
        if !items.contains(&id) {
            items.push(id);
        }
    }

    let mut visible_ids: BTreeSet<EventId> = items.iter().copied().collect();
    visible_ids.insert(trigger_event_id);
    if trigger.id.as_u64() != 0 {
        visible_ids.insert(trigger.id);
    }
    visible_ids.extend(earlier_triggers.iter().map(|event| event.id));
    for &cid in &trigger.caused_by {
        visible_ids.insert(cid);
    }
    for seg in sections.transcript.iter().chain(sections.recalled.iter()) {
        if let Some(eid) = seg.event_id {
            visible_ids.insert(eid);
        }
    }
    for c in &sections.commitments {
        visible_ids.insert(c.expectation_id);
    }

    let mut disclosed_capabilities: BTreeSet<CapabilityId> = sections
        .static_core_caps
        .iter()
        .chain(sections.dynamic_caps.iter())
        .map(|c| c.id.clone())
        .collect();
    disclosed_capabilities.insert(CapabilityId::new("working_memory.update"));
    disclosed_capabilities.insert(CapabilityId::new("receipt.read"));

    let turn_allocated = core.state().lookup_turn_allocated(trigger);
    core.state_mut().active_wake_snapshots.insert(
        trigger_event_id,
        WakeSnapshotRecord {
            visible_ids,
            visible_scope: scope.clone(),
            disclosed_capabilities,
            turn_allocated,
            wake_place: place.clone(),
            anchor_check_due,
        },
    );

    let mut plan = ContextPlan {
        trigger_event_id: Some(trigger_event_id),
        place: Some(place.clone()),
        visible_scope: Some(scope),
        items,
        sections,
        dropped_items,
        static_prefix_digest: [0u8; 32],
        valve_self_snapshot: None,
        turn_allocated,
    };
    plan.refresh_static_prefix_digest();
    Ok((plan, known_audiences))
}

fn trigger_segment<S: Store>(core: &Core<S>, event: &EventRecord) -> ContextSegment {
    let state = core.state();
    segment_from_event(
        ContextSlotKind::Trigger,
        event,
        &state.soul_actor_id,
        state.memory_entries.get(&event.id).map(|m| m.basis),
        false,
        "trigger",
    )
}

/// Brings a plan up to date that had to wait before it is sent: it shows the messages that
/// joined its turn since, and the newest events of its place. Returns the audiences of the
/// events it shows, or `None` when the turn has ended and nothing is to be sent.
pub(crate) fn refresh_waiting_plan<S: Store>(
    core: &mut Core<S>,
    plan: &mut ContextPlan,
    now: Time,
) -> Result<Option<Vec<(EventId, Audience)>>, CoreError> {
    if let Some(request_id) = plan.trigger_event_id
        && let Some(request) = core.store().get(request_id)?
        && let Some(turn) = super::logical::for_event(core, &request)?
    {
        if turn.read(core)?.terminal {
            return Ok(None);
        }
        for message in turn.take_input(core, &request, now)? {
            if let Some(snapshot) = core.state_mut().active_wake_snapshots.get_mut(&request_id) {
                snapshot.visible_ids.insert(message.id);
            }
            let earlier = plan
                .sections
                .trigger
                .replace(trigger_segment(core, &message));
            plan.sections.coalesced_triggers.extend(earlier);
        }
    }
    refresh_transcript(core, plan, now).map(Some)
}

fn visible_working_memory(
    state: &CoreState,
    place: &PlaceId,
    scope: &VisibleScope,
    now: Time,
) -> Option<WorkingMemoryState> {
    let wm = state.working_memory.get(place)?;
    if wm.is_empty() || wm.is_finished() {
        return None;
    }
    if wm.audience.is_empty() || scope.allows(&wm.audience, wm.last_event_id, now) {
        Some(wm.clone())
    } else {
        None
    }
}

/// Declared flags of the tools the core runs itself; `None` for every other capability. No body
/// advertises these tools, so Guardrails read their flags here.
#[must_use]
pub fn core_tool_flags(capability_id: &str) -> Option<CapabilityFlags> {
    let kind = match capability_id {
        "working_memory.update" => CapabilityKind::Write,
        id if is_core_run_read(id) || super::workers::is_task_capability(id) => {
            CapabilityKind::Read
        }
        _ => return None,
    };
    Some(CapabilityFlags {
        kind: Some(kind),
        ..CapabilityFlags::default()
    })
}

/// Reads the core answers itself in the same step: no body runs them and they are not work the
/// soul did on its own.
#[must_use]
pub(crate) fn is_core_run_read(capability_id: &str) -> bool {
    matches!(capability_id, "receipt.read" | "tool.describe")
}

/// Discloses built-in `working_memory.update` whenever there is a tool that works, keeping
/// contexts of plain conversation identical.
fn maybe_disclose_working_memory_update(
    catalog: &[crate::context::CapabilityCatalogEntry],
    selected: &mut SelectedToolSet,
) {
    let has_tool_workflow = catalog
        .iter()
        .any(|c| c.active && (runs_commands(&c.descriptor) || reads_the_web(&c.descriptor)));
    if !has_tool_workflow {
        return;
    }
    if selected
        .static_core
        .iter()
        .chain(selected.dynamic_caps.iter())
        .any(|c| c.id.as_str() == "working_memory.update")
    {
        return;
    }
    let wm_cap = CapabilityDescriptor {
        id: CapabilityId::new("working_memory.update"),
        description: "Persist the plan of work with several steps; a question or a single note needs none. Send it in the same answer as the next tool call or the reply, never alone: a step for the plan alone makes the person wait. What waits for the person is blocked. JSON {\"active_goal\":\"...\",\"constraints\":[...],\"plan_steps\":[{\"step\":\"...\",\"status\":\"pending|in_progress|done|blocked\"}],\"touched_artifacts\":[{\"path\":\"...\",\"symbols\":[...],\"note\":\"...\"}],\"verification_state\":[{\"command\":\"...\",\"status\":\"passed|failed\",\"summary\":\"...\",\"error_trace\":\"...\"}],\"decisions\":[...]}".to_owned(),
        places: Vec::new(),
        flags: core_tool_flags("working_memory.update").unwrap_or_default(),
        typical_latency_ms: 2,
        capability_schema_hash: CapabilitySchemaHash::new("core:working_memory.update:v1"),
        sensed_effect: None, parameters: None };
    disclose_core_tool(selected, wm_cap);
}

fn disclose_core_tool(selected: &mut SelectedToolSet, tool: CapabilityDescriptor) {
    if selected.static_core.len() < 4 {
        selected.static_core.push(tool);
        sort_capabilities(&mut selected.static_core);
    } else {
        selected.dynamic_caps.push(tool);
    }
}

/// Discloses built-in `receipt.read` once some capability can return output worth reading back.
/// It follows the enabled capabilities alone, so the tool list does not move when a receipt
/// spills; it is listed directly when a capability declares long output, by name otherwise.
fn maybe_disclose_artifact_read(
    catalog: &[CapabilityCatalogEntry],
    dynamic_caps: &mut Vec<CapabilityDescriptor>,
) {
    let tools = || {
        catalog.iter().filter(|c| {
            c.active && !c.descriptor.flags.gateway_internal && !c.descriptor.flags.communicative
        })
    };
    if tools().next().is_none() || dynamic_caps.iter().any(|c| c.id.as_str() == "receipt.read") {
        return;
    }
    let mut descriptor = receipt_read_descriptor();
    descriptor.flags.on_demand = !tools().any(|c| c.descriptor.flags.spill);
    dynamic_caps.push(descriptor);
}

fn receipt_read_descriptor() -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new("receipt.read"),
        description: "Read a spilled tool receipt like cat/grep. JSON {\"hash\":\"<16-hex>\"} returns up to 32 KB by default; pass offset_bytes/limit_bytes (larger on request) or offset_line/limit_lines to page, query/pattern to grep matching lines, or head/tail. The output includes a next_cursor when more remains.".to_owned(),
        places: Vec::new(),
        flags: core_tool_flags("receipt.read").unwrap_or_default(),
        typical_latency_ms: 2,
        capability_schema_hash: CapabilitySchemaHash::new("core:receipt.read:v1"),
        sensed_effect: None, parameters: None }
}

/// Language-agnostic structural embedding blend for short triggers (`<= 64` bytes): incorporates
/// decayed embeddings from up to 2 recent visible `place_history` turns within a 1-hour gap
/// strictly post-`VisibleScope`.
fn blend_short_trigger_thread_embeddings(
    state: &CoreState,
    trigger: &EventRecord,
    scope: &VisibleScope,
    now: Time,
    query_embeddings: &mut Vec<TaggedEmbedding>,
) {
    const SHORT_TRIGGER_MAX_BYTES: usize = 64;
    const MAX_THREAD_BLEND_GAP_MS: u64 = 3_600_000;
    const DECAY_WEIGHTS: [f32; 2] = [0.60, 0.35];

    if trigger.payload.len() > SHORT_TRIGGER_MAX_BYTES {
        return;
    }
    let Some(history) = state.place_history.get(&trigger.place) else {
        return;
    };

    let base_embs = query_embeddings.clone();
    let mut blended_count = 0_usize;
    for hist_entry in history.iter().rev() {
        if hist_entry.event_id == trigger.id {
            continue;
        }
        if trigger
            .timestamp_ms
            .saturating_sub_ms(hist_entry.timestamp_ms)
            > MAX_THREAD_BLEND_GAP_MS
        {
            continue;
        }
        let Some(mem) = state.memory_entries.get(&hist_entry.event_id) else {
            continue;
        };
        if mem.erased || mem.embeddings.is_empty() {
            continue;
        }
        if !scope.allows_in(Some(&mem.place), &mem.audience, Some(mem.event_id), now) {
            continue;
        }
        let weight = DECAY_WEIGHTS[blended_count];
        for prev_emb in &mem.embeddings {
            if let Some(base) = base_embs
                .iter()
                .find(|b| b.tag == prev_emb.tag && b.values.len() == prev_emb.values.len())
            {
                let mut combined: Vec<f32> = base
                    .values
                    .iter()
                    .zip(prev_emb.values.iter())
                    .map(|(&a, &b)| a + weight * b)
                    .collect();
                let norm_sq: f64 = combined.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
                if norm_sq > 0.0 && norm_sq.is_finite() {
                    let inv = (1.0 / norm_sq.sqrt()) as f32;
                    for v in &mut combined {
                        *v *= inv;
                    }
                    query_embeddings.push(TaggedEmbedding {
                        tag: base.tag.clone(),
                        values: combined,
                    });
                }
            } else if base_embs.is_empty() {
                query_embeddings.push(prev_emb.clone());
            }
        }
        blended_count += 1;
        if blended_count >= DECAY_WEIGHTS.len() {
            break;
        }
    }
}

fn run_context_door_and_emit<S: Store>(
    core: &mut Core<S>,
    cause: &EventRecord,
    plan: &mut ContextPlan,
    known_audiences: &BTreeMap<EventId, Audience>,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    // Give the context door the logged audiences of every plan item before it judges scope;
    // items appended earlier in this same step (e.g. the tool receipt that triggered this
    // follow-up wake) are otherwise unknown to it and would be stripped as out of scope.
    let mut item_ids: BTreeSet<EventId> = plan.items.iter().copied().collect();
    for seg in plan
        .sections
        .recalled
        .iter()
        .chain(plan.sections.transcript.iter())
    {
        if let Some(id) = seg.event_id {
            item_ids.insert(id);
        }
    }
    let mut item_audiences = Vec::with_capacity(item_ids.len());
    for id in item_ids {
        if let Some(aud) = known_audiences.get(&id) {
            item_audiences.push((id, aud.clone()));
        } else if let Some(ev) = core.store().get(id)? {
            item_audiences.push((id, ev.audience));
        }
    }
    doors.observe_item_audiences(&item_audiences);

    let door_decision = doors.context(plan);
    // The door may add tools a person is allowed to use; a task still gets only its own.
    let request = plan.trigger_event_id.map(|id| core.store().get(id));
    if let Some(request) = request.transpose()?.flatten()
        && let Some(turn) = super::logical::for_event(core, &request)?
    {
        let progress = turn.read(core)?;
        let allowed = |c: &CapabilityDescriptor| super::workers::allows(&progress, c.id.as_str());
        plan.sections.static_core_caps.retain(allowed);
        plan.sections.dynamic_caps.retain(allowed);
    }
    plan.refresh_static_prefix_digest();
    // Synchronize the active wake snapshot's disclosed capabilities with any capability
    // filtering or backfilling performed by the context door (e.g. Valve RBAC / Line-1).
    if let Some(tid) = plan.trigger_event_id
        && let Some(snap) = core.state_mut().active_wake_snapshots.get_mut(&tid)
    {
        let mut updated: BTreeSet<CapabilityId> = plan
            .sections
            .static_core_caps
            .iter()
            .chain(plan.sections.dynamic_caps.iter())
            .map(|c| c.id.clone())
            .collect();
        updated.insert(CapabilityId::new("working_memory.update"));
        updated.insert(CapabilityId::new("receipt.read"));
        snap.disclosed_capabilities = updated;
    }
    let blocked_reason = match door_decision {
        DoorDecision::Allow => None,
        DoorDecision::Strip {
            mut removed_ids,
            rule,
        } => {
            removed_ids.sort_unstable();
            removed_ids.dedup();
            plan.items.retain(|id| !removed_ids.contains(id));
            plan.sections
                .recalled
                .retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            plan.sections
                .transcript
                .retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            if let Some(tid) = plan.trigger_event_id
                && let Some(snap) = core.state_mut().active_wake_snapshots.get_mut(&tid)
            {
                for rid in &removed_ids {
                    snap.visible_ids.remove(rid);
                }
            }
            let dv = EventRecord::derived_from(
                cause,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                cause.place.clone(),
                cause.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Context,
                    target_event_id: Some(cause.id),
                    rule,
                    verdict: "strip".to_owned(),
                    removed_ids,
                }),
            );
            append_and_apply(core, dv)?;
            None
        }
        DoorDecision::Hold { rule, reason } => {
            let preserved = normalize_door_reason(&rule, &reason);
            let dv = EventRecord::derived_from(
                cause,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                cause.place.clone(),
                cause.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Context,
                    target_event_id: Some(cause.id),
                    rule,
                    verdict: format!("hold: {reason}"),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, dv)?;
            Some(preserved)
        }
        DoorDecision::Refuse { rule, reason } => {
            let preserved = normalize_door_reason(&rule, &reason);
            let dv = EventRecord::derived_from(
                cause,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                cause.place.clone(),
                cause.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Context,
                    target_event_id: Some(cause.id),
                    rule,
                    verdict: format!("refuse: {reason}"),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, dv)?;
            Some(preserved)
        }
    };

    if let Some(reason) = blocked_reason {
        let withheld = EventRecord::derived_from(
            cause,
            EventKind::Withheld,
            now,
            ActorId::new("core"),
            cause.place.clone(),
            cause.audience.clone(),
            None,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::Withheld {
                target_event_id: cause.id,
                raw_confidence_0_20: 0,
                calibrated_confidence: 0.0,
                report_threshold: 0.0,
                reason,
            }),
        );
        append_and_apply(core, withheld)?;
        return Ok(Vec::new());
    }

    if !plan.items.is_empty() {
        let mut mem_used = EventRecord::derived_from(
            cause,
            EventKind::MemoryUsed,
            now,
            ActorId::new("core"),
            cause.place.clone(),
            cause.audience.clone(),
            None,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::MemoryUsed {
                used_ids: plan.items.clone(),
            }),
        );
        for &id in &plan.items {
            if !mem_used.caused_by.contains(&id) {
                mem_used.caused_by.push(id);
            }
        }
        append_and_apply(core, mem_used)?;
    }

    let wake_rec = EventRecord::derived_from(
        cause,
        EventKind::WakeStarted,
        now,
        ActorId::new("core"),
        cause.place.clone(),
        cause.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        None,
    );
    append_and_apply(core, wake_rec)?;

    Ok(vec![Effect::Model {
        purpose: ModelPurpose::Reason,
        plan: plan.clone(),
    }])
}

fn normalize_door_reason(rule: &str, reason: &str) -> String {
    let trimmed = reason.trim();
    if trimmed == "budget_exhausted" {
        return "daily_token_budget_exhausted".to_owned();
    }
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    let rule_trimmed = rule.trim();
    if !rule_trimmed.is_empty() {
        return rule_trimmed.to_owned();
    }
    "context_door_blocked".to_owned()
}

pub(super) fn append_and_apply<S: Store>(
    core: &mut Core<S>,
    mut record: EventRecord,
) -> Result<EventRecord, CoreError> {
    let id = core.store_mut().append(record.clone())?;
    if let Some(persisted) = core.store().get(id)? {
        core.state_mut().apply_event(&persisted);
        Ok(persisted)
    } else {
        record.id = id;
        record.seq = LogSeq::new(core.state().last_seq.as_u64().saturating_add(1));
        core.state_mut().apply_event(&record);
        Ok(record)
    }
}

pub(super) fn find_linked_expectation_for_act(
    state: &CoreState,
    request_id: EventId,
    used_ids: &[EventId],
    thought: &EventRecord,
) -> Option<EventId> {
    for &uid in used_ids {
        if let Some(exp) = state.expectation_book.expectations.get(&uid)
            && exp.is_active()
            && matches!(
                exp.kind,
                ExpectKind::Promise | ExpectKind::Goal | ExpectKind::PendingApproval
            )
        {
            return Some(uid);
        }
    }
    if let Some(exp) = state.expectation_book.expectations.get(&request_id)
        && exp.is_active()
        && matches!(
            exp.kind,
            ExpectKind::Promise | ExpectKind::Goal | ExpectKind::PendingApproval
        )
    {
        return Some(request_id);
    }
    for &cid in &thought.caused_by {
        if let Some(exp) = state.expectation_book.expectations.get(&cid)
            && exp.is_active()
            && matches!(
                exp.kind,
                ExpectKind::Promise | ExpectKind::Goal | ExpectKind::PendingApproval
            )
        {
            return Some(cid);
        }
    }
    for exp in state.expectation_book.expectations.values() {
        if exp.is_active()
            && matches!(exp.kind, ExpectKind::Promise | ExpectKind::Goal)
            && (exp.target_event_id == request_id
                || exp.target_event_id == thought.id
                || exp.origin_event_id == request_id
                || exp.goal_chain_ids.contains(&request_id)
                || used_ids.iter().any(|u| exp.goal_chain_ids.contains(u)))
        {
            return Some(exp.expectation_id);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_action_and_open_predictions<S: Store>(
    core: &mut Core<S>,
    causing_thought: &EventRecord,
    mut action: Action,
    _used_ids: &[EventId],
    people: &[ActorId],
    linked_exp_id: Option<EventId>,
    act_embeddings: &[TaggedEmbedding],
    expected_reply_embeddings: &[TaggedEmbedding],
    audience_source: &EventRecord,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut effects = Vec::new();
    let capability_id = action.capability_id.clone();
    let action_id = action.action_id.clone();

    match super::destination::ask_action_door(core, &mut action, audience_source, doors)? {
        DoorDecision::Allow | DoorDecision::Strip { .. } => {
            // A message belongs to the place it is sent to, a tool call to the conversation that
            // made it: a tool's own place is only where it runs.
            let primary_place = action
                .places
                .first()
                .filter(|_| {
                    super::actions::is_communicative_capability(core.state(), &capability_id)
                })
                .unwrap_or(&causing_thought.place)
                .clone();
            let action_rec = EventRecord::derived_from(
                causing_thought,
                EventKind::Action,
                now,
                ActorId::new("soul"),
                primary_place.clone(),
                action.audience.clone(),
                None,
                NumericFeatures::default(),
                action.payload.clone(),
                Vec::new(),
                Some(EventDetail::Action {
                    action_id: action.action_id.clone(),
                    capability_id: action.capability_id.clone(),
                    h_act: action.h_act.clone(),
                    correlation_id: action.correlation_id.clone(),
                }),
            );
            let stored_action = append_and_apply(core, action_rec)?;

            if let Some(eid) = linked_exp_id {
                let link_rec = EventRecord::derived_from(
                    &stored_action,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    primary_place.clone(),
                    action.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationLinked {
                        expectation_id: eid,
                        linked_event_id: stored_action.id,
                        action_id: Some(action.action_id.clone()),
                    }),
                );
                append_and_apply(core, link_rec)?;
                if let Some(exp) = core.state_mut().expectation_book.expectations.get_mut(&eid) {
                    exp.last_action_id = Some(action.action_id.clone());
                    exp.last_capability_id = Some(action.capability_id.clone());
                    exp.retry_action = Some(action.clone());
                }
            }

            if action.capability_id.as_str() == "working_memory.update" {
                execute_working_memory_update_act(
                    core,
                    &stored_action,
                    &action,
                    &primary_place,
                    now,
                )?;
            } else if action.capability_id.as_str() == "receipt.read" {
                execute_artifact_read_act(core, &stored_action, &action, &primary_place, now)?;
            } else if action.capability_id.as_str() == super::workers::TASK_START {
                super::workers::queue(
                    core,
                    causing_thought,
                    &stored_action,
                    &action,
                    &primary_place,
                    now,
                )?;
            } else if action.capability_id.as_str() == super::workers::TASK_REPORT {
                super::workers::accept_report(core, &stored_action, &action, &primary_place, now)?;
            } else if action.capability_id.as_str() == "tool.describe" {
                execute_tool_describe_act(
                    core,
                    causing_thought,
                    &stored_action,
                    &action,
                    &primary_place,
                    now,
                )?;
            } else {
                let cap_desc = core
                    .state()
                    .capability_descriptors
                    .get(&action.capability_id)
                    .cloned();
                let body_declared_ms = cap_desc
                    .as_ref()
                    .map_or(DEFAULT_PATIENCE_MS, |d| d.typical_latency_ms.max(1));

                // Open Effect prediction (declared sensor effect or echo tracker).
                // Only honor LLM-supplied `expected_effect` when the body capability actually
                // declares a physical `sensed_effect` (or when no catalog entry exists in unit tests).
                let body_allows_sensed =
                    cap_desc.as_ref().is_none_or(|d| d.sensed_effect.is_some());
                let sensed = if body_allows_sensed {
                    action
                        .expected_effect
                        .clone()
                        .or_else(|| cap_desc.as_ref().and_then(|d| d.sensed_effect.clone()))
                } else {
                    None
                };
                let (declared_sensor, eff_channel, eff_window_ms, delta_pred, sigma_ch) =
                    if let Some(se) = sensed {
                        (
                            true,
                            se.channel,
                            se.window_ms.max(1),
                            Some(se.delta_pred),
                            Some(se.noise),
                        )
                    } else {
                        (
                            false,
                            ChannelId::new(action.capability_id.as_str()),
                            body_declared_ms.max(5_000),
                            None,
                            None,
                        )
                    };
                let eff_exp_id =
                    EventId::new(core.state().last_seq.as_u64().saturating_add(1).max(1));
                let eff_open = EventRecord::derived_from(
                    &stored_action,
                    EventKind::ExpectationOpened,
                    now,
                    ActorId::new("core"),
                    primary_place.clone(),
                    action.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationRecordOpened {
                        expectation_id: eff_exp_id,
                        origin_event_id: stored_action.id,
                        target_event_id: stored_action.id,
                        kind: ExpectKind::Effect,
                        places: action.places.clone(),
                        people: people.to_vec(),
                        domain: None,
                        condition: "effect".to_owned(),
                        condition_embeddings: Vec::new(),
                        due_ms: now.saturating_add_ms(eff_window_ms),
                        expiry_ms: now.saturating_add_ms(eff_window_ms),
                        recurrence: None,
                        promise_meta: None,
                        urgency_weight: 0.0,
                        action_id: Some(action.action_id.clone()),
                        capability_id: Some(action.capability_id.clone()),
                        channel: Some(eff_channel),
                        lat_min_ms: 0,
                        lat_max_ms: eff_window_ms,
                        delta_pred,
                        sigma_channel: sigma_ch,
                        correlation_id: action.correlation_id.clone(),
                        declared_sensor,
                        act_embeddings: Vec::new(),
                        expected_reply_embeddings: Vec::new(),
                        is_judged_silence: false,
                        silence_propensity: None,
                        silence_sender: None,
                        stakes: 0.5,
                        medium: None,
                        about_ids: vec![stored_action.id],
                        accept_done_receipt: false,
                        expected_latency_ms: eff_window_ms,
                    }),
                );
                append_and_apply(core, eff_open)?;
                if let Some(eff_rec) = core
                    .state_mut()
                    .expectation_book
                    .expectations
                    .get_mut(&eff_exp_id)
                {
                    eff_rec.linked_expectation_id = linked_exp_id;
                }

                // Open Response prediction.
                {
                    let medium = ChannelId::new(action.capability_id.as_str());
                    let resp_window_ms = body_declared_ms.max(1);
                    let accept_done_receipt = cap_desc
                        .as_ref()
                        .map_or(people.is_empty(), |d| !d.flags.communicative);
                    let resp_exp_id =
                        EventId::new(core.state().last_seq.as_u64().saturating_add(1).max(1));
                    let resp_open = EventRecord::derived_from(
                        &stored_action,
                        EventKind::ExpectationOpened,
                        now,
                        ActorId::new("core"),
                        primary_place.clone(),
                        action.audience.clone(),
                        None,
                        NumericFeatures::default(),
                        OpaquePayload::default(),
                        Vec::new(),
                        Some(EventDetail::ExpectationRecordOpened {
                            expectation_id: resp_exp_id,
                            origin_event_id: stored_action.id,
                            target_event_id: stored_action.id,
                            kind: ExpectKind::Response,
                            places: action.places.clone(),
                            people: people.to_vec(),
                            domain: None,
                            condition: "response".to_owned(),
                            condition_embeddings: Vec::new(),
                            due_ms: now.saturating_add_ms(resp_window_ms),
                            expiry_ms: now.saturating_add_ms(resp_window_ms),
                            recurrence: None,
                            promise_meta: None,
                            urgency_weight: 0.0,
                            action_id: Some(action.action_id.clone()),
                            capability_id: Some(action.capability_id.clone()),
                            channel: None,
                            lat_min_ms: 0,
                            lat_max_ms: 0,
                            delta_pred: None,
                            sigma_channel: None,
                            correlation_id: action.correlation_id.clone(),
                            declared_sensor: false,
                            act_embeddings: act_embeddings.to_vec(),
                            expected_reply_embeddings: expected_reply_embeddings.to_vec(),
                            is_judged_silence: false,
                            silence_propensity: None,
                            silence_sender: None,
                            stakes: if linked_exp_id.is_some() { 1.0 } else { 0.5 },
                            medium: Some(medium),
                            about_ids: vec![stored_action.id],
                            accept_done_receipt,
                            expected_latency_ms: body_declared_ms,
                        }),
                    );
                    append_and_apply(core, resp_open)?;
                    if let Some(resp_rec) = core
                        .state_mut()
                        .expectation_book
                        .expectations
                        .get_mut(&resp_exp_id)
                    {
                        resp_rec.linked_expectation_id = linked_exp_id;
                    }
                }

                effects.push(Effect::Dispatch(action));
            }
        }
        DoorDecision::Hold { rule, reason } => {
            let dv = EventRecord::derived_from(
                causing_thought,
                EventKind::DoorVerdict,
                now,
                ActorId::new("core"),
                causing_thought.place.clone(),
                causing_thought.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Action,
                    target_event_id: Some(causing_thought.id),
                    rule,
                    verdict: format!("hold: {reason}"),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, dv)?;
            let held_receipt = EventRecord::derived_from(
                causing_thought,
                EventKind::Receipt,
                now,
                ActorId::new("core"),
                causing_thought.place.clone(),
                causing_thought.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::Receipt {
                    action_id: action_id.clone(),
                    capability_id,
                    outcome: ReceiptOutcome::Held,
                    reason_code: Some(reason),
                    detail: None,
                    termination_reason: None,
                    progress: None,
                    delivered_units: None,
                    h_act: action.h_act.clone(),
                }),
            );
            append_and_apply(core, held_receipt)?;
            if let Some(eid) = linked_exp_id {
                let pa_rec = EventRecord::derived_from(
                    causing_thought,
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    causing_thought.place.clone(),
                    causing_thought.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id: eid,
                        action_id: Some(action_id),
                        h_act: action.h_act,
                        from_state: Some(ExpectationLifecycleState::Open),
                        to_state: ExpectationLifecycleState::PendingApproval,
                    }),
                );
                append_and_apply(core, pa_rec)?;
            }
        }
        DoorDecision::Refuse { rule, reason } => {
            let detail = door_refusal_detail(&rule, &reason);
            record_act_refused_with_reason(
                core,
                causing_thought,
                &action,
                &rule,
                format!("refuse: {reason}"),
                Some(rule.clone()),
                Some(detail),
                now,
            )?;
        }
    }
    Ok(effects)
}

fn execute_working_memory_update_act<S: Store>(
    core: &mut Core<S>,
    action_rec: &EventRecord,
    action: &Action,
    primary_place: &PlaceId,
    now: Time,
) -> Result<(), CoreError> {
    match parse_working_memory_update_json(action.payload.as_bytes()) {
        Ok(update) => {
            let mut preview = core
                .state()
                .working_memory
                .get(primary_place)
                .cloned()
                .unwrap_or_default();
            preview.apply_update(
                &update,
                action_rec.id,
                &action.audience,
                action_rec.taint,
                now,
            );
            let summary = preview.summary_text();
            let wm_rec = EventRecord::derived_from(
                action_rec,
                EventKind::LearningChange,
                now,
                ActorId::new("core"),
                primary_place.clone(),
                action.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(summary.as_bytes()),
                Vec::new(),
                Some(EventDetail::WorkingMemoryUpdated {
                    update,
                    trigger_event_id: Some(action_rec.id),
                }),
            );
            append_and_apply(core, wm_rec)?;

            let done_receipt = EventRecord::derived_from(
                action_rec,
                EventKind::Receipt,
                now,
                ActorId::new("core"),
                primary_place.clone(),
                action.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::Receipt {
                    action_id: action.action_id.clone(),
                    capability_id: action.capability_id.clone(),
                    outcome: ReceiptOutcome::Done,
                    reason_code: None,
                    detail: None,
                    termination_reason: Some(TerminationReason::Normal),
                    progress: Some(1.0),
                    delivered_units: Some(1),
                    h_act: action.h_act.clone(),
                }),
            );
            append_and_apply(core, done_receipt)?;
        }
        Err(reason) => {
            let refused_receipt = EventRecord::derived_from(
                action_rec,
                EventKind::Receipt,
                now,
                ActorId::new("core"),
                primary_place.clone(),
                action.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(reason.as_bytes()),
                Vec::new(),
                Some(EventDetail::Receipt {
                    action_id: action.action_id.clone(),
                    capability_id: action.capability_id.clone(),
                    outcome: ReceiptOutcome::Refused,
                    reason_code: Some("invalid_working_memory_payload".to_owned()),
                    detail: Some(reason),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: None,
                    delivered_units: None,
                    h_act: action.h_act.clone(),
                }),
            );
            append_and_apply(core, refused_receipt)?;
        }
    }
    Ok(())
}

pub(super) fn wake_reasoning_for_expectation<S: Store>(
    core: &mut Core<S>,
    exp: &ExpectationRecord,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    wake_reasoning_for_expectations(core, exp, &[exp.expectation_id], now, doors)
}

pub(super) fn wake_reasoning_for_expectations<S: Store>(
    core: &mut Core<S>,
    exp: &ExpectationRecord,
    related: &[EventId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let subject = match core.store().get(exp.target_event_id)? {
        Some(target) => target,
        None => {
            let place = exp
                .places
                .first()
                .cloned()
                .unwrap_or_else(|| PlaceId::new("core:expectation"));
            let about = EventRecord::new_root(
                EventKind::ExpectationChanged,
                now,
                ActorId::new("core"),
                place,
                exp.audience.clone(),
                OriginActor::new(core.state().soul_actor_id.clone()),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                None,
            );
            append_and_apply(core, about)?
        }
    };
    let cause = exp.turn_cause();
    let digest_ids = if cause == crate::state::TurnCause::Digest {
        related
    } else {
        &[]
    };
    super::logical::start_proactive(core, &subject, cause, digest_ids, related, now, doors)
}

const fn taint_rank(t: Taint) -> u8 {
    match t {
        Taint::Untrusted => 0,
        Taint::Trusted => 1,
    }
}

pub(super) const fn join_min_taint(a: Taint, b: Taint) -> Taint {
    if taint_rank(a) <= taint_rank(b) { a } else { b }
}

pub(super) fn check_citation_lock<S: Store>(
    core: &Core<S>,
    wake_snapshot: Option<&WakeSnapshotRecord>,
    turn_created_ids: &BTreeSet<EventId>,
    used_ids: &[EventId],
) -> Result<Option<EventId>, CoreError> {
    for &uid in used_ids {
        if turn_created_ids.contains(&uid) {
            continue;
        }
        if let Some(snap) = wake_snapshot {
            if !snap.visible_ids.contains(&uid) {
                return Ok(Some(uid));
            }
        } else {
            let exists = core.store().get(uid)?.is_some()
                || core.state().memory_entries.contains_key(&uid)
                || core
                    .state()
                    .expectation_book
                    .expectations
                    .contains_key(&uid);
            if !exists {
                return Ok(Some(uid));
            }
        }
    }
    Ok(None)
}

pub(super) fn record_withheld<S: Store>(
    core: &mut Core<S>,
    stored_thought: &EventRecord,
    raw_confidence_0_20: u8,
    calibrated_confidence: f64,
    report_threshold: f64,
    reason: &str,
    now: Time,
) -> Result<(), CoreError> {
    let rec = EventRecord::derived_from(
        stored_thought,
        EventKind::Withheld,
        now,
        ActorId::new("core"),
        stored_thought.place.clone(),
        stored_thought.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::Withheld {
            target_event_id: stored_thought.id,
            raw_confidence_0_20,
            calibrated_confidence,
            report_threshold,
            reason: reason.to_owned(),
        }),
    );
    append_and_apply(core, rec)?;
    Ok(())
}

pub(super) fn record_act_refused<S: Store>(
    core: &mut Core<S>,
    stored_thought: &EventRecord,
    action: &Action,
    rule: &str,
    verdict: String,
    now: Time,
) -> Result<(), CoreError> {
    record_act_refused_with_reason(core, stored_thought, action, rule, verdict, None, None, now)
}

/// Explanation fed back to the model when a door refuses an action: the rule, a
/// plain-language reason, and what to do instead of retrying.
#[must_use]
pub fn door_refusal_detail(rule: &str, reason: &str) -> String {
    if rule == super::logical::UNREAD_MESSAGE {
        return "Not done, and nobody was asked: somebody wrote while you made this call, and you read those words only now. Go by them first. Make the call again only if it still fits what they say."
            .to_owned();
    }
    let why = match reason {
        "taint_blocked" => {
            "this turn contains content from outside the owner (other people, web, files or plugin output), so privileged actions are restricted"
                .to_owned()
        }
        other => other.replace('_', " "),
    };
    if rule == crate::ports::CALL_ARGUMENTS {
        return format!("Nothing was done: {reason}. Put that right and call again.");
    }
    format!(
        "Refused by rule {rule}: {why}. Do not retry the same action. Explain this to the user, or ask them for approval."
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_act_refused_with_reason<S: Store>(
    core: &mut Core<S>,
    stored_thought: &EventRecord,
    action: &Action,
    rule: &str,
    verdict: String,
    reason_code: Option<String>,
    detail: Option<String>,
    now: Time,
) -> Result<(), CoreError> {
    let dv = EventRecord::derived_from(
        stored_thought,
        EventKind::DoorVerdict,
        now,
        ActorId::new("core"),
        stored_thought.place.clone(),
        stored_thought.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::DoorVerdict {
            door: DoorKind::Action,
            target_event_id: Some(stored_thought.id),
            rule: rule.to_owned(),
            verdict,
            removed_ids: Vec::new(),
        }),
    );
    append_and_apply(core, dv)?;

    let refused = EventRecord::derived_from(
        stored_thought,
        EventKind::Receipt,
        now,
        ActorId::new("core"),
        stored_thought.place.clone(),
        stored_thought.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(detail.as_deref().unwrap_or(rule).as_bytes()),
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id: action.action_id.clone(),
            capability_id: action.capability_id.clone(),
            outcome: ReceiptOutcome::Refused,
            reason_code,
            detail,
            termination_reason: Some(TerminationReason::Normal),
            progress: None,
            delivered_units: None,
            h_act: action.h_act.clone(),
        }),
    );
    append_and_apply(core, refused)?;
    Ok(())
}

fn is_visible_live<S: Store>(
    core: &Core<S>,
    rec: &EventRecord,
    scope: &VisibleScope,
    now: Time,
) -> bool {
    let state = core.state();
    if state.erased_event_ids.contains(&rec.id) {
        return false;
    }
    let erased = state.memory_entries.get(&rec.id).is_some_and(|m| m.erased);
    !erased && scope.allows_in(Some(&rec.place), &rec.audience, Some(rec.id), now)
}

fn is_bookkeeping_capability(state: &CoreState, capability_id: &CapabilityId) -> bool {
    capability_id.as_str() == "working_memory.update"
        || state
            .capability_catalog
            .get(capability_id)
            .is_some_and(|entry| entry.descriptor.flags.gateway_internal)
}

fn transcript_event_label(
    state: &CoreState,
    rec: &EventRecord,
) -> Option<(&'static str, Option<MemoryBasis>)> {
    match rec.kind {
        EventKind::Percept => Some((
            "transcript_user",
            state.memory_entries.get(&rec.id).map(|m| m.basis),
        )),
        EventKind::Action => {
            if let Some(EventDetail::Action { capability_id, .. }) = &rec.detail {
                if super::actions::is_communicative_capability(state, capability_id) {
                    return Some(("transcript_assistant", Some(MemoryBasis::SelfCaused)));
                }
                if is_bookkeeping_capability(state, capability_id) {
                    return None;
                }
                return Some(("transcript_tool_call", Some(MemoryBasis::SelfCaused)));
            }
            Some(("transcript_assistant", Some(MemoryBasis::SelfCaused)))
        }
        EventKind::Receipt => {
            if let Some(EventDetail::Receipt {
                capability_id,
                outcome,
                h_act,
                ..
            }) = &rec.detail
            {
                // The assistant read that these words were held, so it also reads that they went out.
                let was_held = h_act.is_some();
                if *outcome == ReceiptOutcome::Done
                    && !was_held
                    && (super::actions::is_communicative_capability(state, capability_id)
                        || is_bookkeeping_capability(state, capability_id))
                {
                    return None;
                }
                return Some(("transcript_tool_result", Some(MemoryBasis::Observed)));
            }
            Some(("transcript_tool_result", Some(MemoryBasis::Observed)))
        }
        _ => None,
    }
}

/// Computes `safe[i] == true` iff no non-communicative, non-bookkeeping tool call is open
/// immediately before `ordered[i]`.
fn safe_cut_positions(state: &CoreState, ordered: &[EventRecord]) -> Vec<bool> {
    let mut open_actions: BTreeSet<String> = BTreeSet::new();
    let mut safe = Vec::with_capacity(ordered.len());
    for rec in ordered {
        safe.push(open_actions.is_empty());
        match &rec.detail {
            Some(EventDetail::Action {
                action_id,
                capability_id,
                ..
            }) if !super::actions::is_communicative_capability(state, capability_id)
                && !is_bookkeeping_capability(state, capability_id) =>
            {
                open_actions.insert(action_id.as_str().to_owned());
            }
            Some(EventDetail::Receipt { action_id, .. }) => {
                open_actions.remove(action_id.as_str());
            }
            _ => {}
        }
    }
    safe
}

/// Estimates one event's contribution to the transcript byte budget.
fn estimate_record_bytes(rec: &EventRecord) -> usize {
    rec.payload.as_bytes().len().saturating_add(96)
}

type CollectedTranscript = (
    Vec<ContextSegment>,
    BTreeMap<EventId, Audience>,
    Vec<String>,
    BTreeSet<EventId>,
    BTreeSet<EventId>,
);

#[allow(clippy::too_many_arguments)]
fn collect_transcript<S: Store>(
    core: &mut Core<S>,
    place: &PlaceId,
    scope: &VisibleScope,
    exclude_ids: &BTreeSet<EventId>,
    extra_items: &[EventId],
    soul_id: &ActorId,
    now: Time,
) -> Result<CollectedTranscript, CoreError> {
    let budget_bytes = crate::context::transcript_budget_bytes(
        core.model_context_window(),
        core.config().max_context_bytes,
    );

    // 1. Pick the latest visible, non-erased compacted summary or cut marker for this place.
    //    A marker is visible only if every reader in `scope` may read both the marker itself
    //    and all source events it was derived from (no pre-link leak).
    let mut best_summary: Option<(LogSeq, bool, Vec<EventId>, EventRecord)> = None;
    let summary_candidates: Vec<_> = core
        .state()
        .compacted_summaries
        .values()
        .filter(|e| !e.erased && &e.place == place)
        .cloned()
        .collect();
    for entry in summary_candidates {
        let pre_link_source = entry
            .source_event_ids
            .iter()
            .any(|src| scope.predates_link(*src, None));
        if pre_link_source {
            continue;
        }
        if !scope.allows_in(
            Some(&entry.place),
            &entry.audience,
            Some(entry.event_id),
            now,
        ) {
            continue;
        }
        let Some(rec) = core.store().get(entry.event_id)? else {
            continue;
        };
        if !is_visible_live(core, &rec, scope, now) {
            continue;
        }
        let replace = best_summary
            .as_ref()
            .is_none_or(|(prev_through, prev_truncated, _, _)| {
                entry.through_seq > *prev_through
                    || (*prev_truncated && !entry.truncated && entry.through_seq == *prev_through)
            });
        if replace {
            best_summary = Some((
                entry.through_seq,
                entry.truncated,
                entry.kept_event_ids,
                rec,
            ));
        }
    }
    let summary_through = best_summary.as_ref().map(|(seq, _, _, _)| *seq);
    let summary_truncated = best_summary.as_ref().is_some_and(|(_, t, _, _)| *t);

    // 2. Read ALL conversation events strictly after `summary_through` in chunks backwards
    //    using the `(place, seq)` index, stopping as soon as we reach `summary_through`.
    const KINDS: [EventKind; 3] = [EventKind::Percept, EventKind::Action, EventKind::Receipt];
    let mut records: BTreeMap<LogSeq, EventRecord> = BTreeMap::new();
    let mut seen_ids: BTreeSet<EventId> = BTreeSet::new();
    let mut before: Option<LogSeq> = None;
    let mut running_bytes: usize = 0;
    let mut seen_turn_start = false;
    loop {
        let batch = core
            .store()
            .read_place_tail(place, &KINDS, before, TRANSCRIPT_READ_CHUNK)?;
        if batch.is_empty() {
            break;
        }
        let batch_len = batch.len();
        let Some(batch_min_seq) = batch.iter().map(|r| r.seq).min() else {
            break;
        };
        let mut hit_summary_floor = false;
        let mut hit_budget_ceiling = false;
        for rec in batch {
            seen_ids.insert(rec.id);
            if summary_through.is_some_and(|t| rec.seq <= t) {
                hit_summary_floor = true;
                continue;
            }
            if exclude_ids.contains(&rec.id) {
                continue;
            }
            if matches!(rec.kind, EventKind::Percept | EventKind::Action) && rec.payload.is_empty()
            {
                continue;
            }
            if !is_visible_live(core, &rec, scope, now) {
                continue;
            }
            if transcript_event_label(core.state(), &rec).is_none() {
                continue;
            }
            if rec.kind == EventKind::Percept {
                seen_turn_start = true;
            }
            running_bytes = running_bytes.saturating_add(estimate_record_bytes(&rec));
            records.insert(rec.seq, rec);
            // Stop scanning backwards once we have exceeded the transcript byte budget and
            // seen at least one turn start so the read count never scales with total log length.
            if best_summary.is_none() && seen_turn_start && running_bytes > budget_bytes {
                hit_budget_ceiling = true;
            }
        }
        if hit_summary_floor
            || hit_budget_ceiling
            || batch_len < TRANSCRIPT_READ_CHUNK
            || batch_min_seq == LogSeq::ZERO
        {
            break;
        }
        before = Some(batch_min_seq);
    }

    // 3. Ensure the current turn's own events (receipts/root) are present.
    for &eid in extra_items {
        if exclude_ids.contains(&eid) || seen_ids.contains(&eid) {
            continue;
        }
        let Some(rec) = core.store().get(eid)? else {
            continue;
        };
        if !matches!(
            rec.kind,
            EventKind::Percept | EventKind::Action | EventKind::Receipt
        ) {
            continue;
        }
        if summary_through.is_some_and(|t| rec.seq <= t) {
            continue;
        }
        if !is_visible_live(core, &rec, scope, now) {
            continue;
        }
        if transcript_event_label(core.state(), &rec).is_none() {
            continue;
        }
        records.insert(rec.seq, rec);
    }

    let mut notes: Vec<String> = Vec::new();
    let mut ordered: Vec<EventRecord> = records.into_values().collect();
    let mut total_bytes: usize = ordered.iter().map(estimate_record_bytes).sum();
    if let Some((_, false, _, ref sum_rec)) = best_summary {
        total_bytes = total_bytes.saturating_add(estimate_record_bytes(sum_rec));
    }
    if summary_truncated {
        notes.push(crate::context::NOTE_TRANSCRIPT_TRUNCATED.to_owned());
    }

    // Load any events explicitly kept visible despite lying at or before `summary_through`
    // (for example, the running turn's request during in-turn compaction).
    let mut kept_records: Vec<EventRecord> = Vec::new();
    if let Some((through, _, ref kept_ids, _)) = best_summary {
        let mut by_seq: BTreeMap<LogSeq, EventRecord> = BTreeMap::new();
        for &eid in kept_ids {
            if exclude_ids.contains(&eid) {
                continue;
            }
            let Some(rec) = core.store().get(eid)? else {
                continue;
            };
            if rec.seq > through {
                continue;
            }
            if !is_visible_live(core, &rec, scope, now) {
                continue;
            }
            if transcript_event_label(core.state(), &rec).is_none() {
                continue;
            }
            by_seq.insert(rec.seq, rec);
        }
        kept_records = by_seq.into_values().collect();
    }

    // Collect turn roots for this place and all person messages belonging to the running turn
    // (the root event plus every message that joined it).
    let turn_root_ids: BTreeSet<EventId> = core
        .state()
        .turns
        .values()
        .filter(|t| &t.place == place)
        .map(|t| t.root)
        .filter(|root| {
            exclude_ids.contains(root) || ordered.iter().chain(&kept_records).any(|r| r.id == *root)
        })
        .collect();
    let mut running_turn_message_ids: BTreeSet<EventId> = BTreeSet::new();
    if let Some(entry) = core
        .state()
        .turns
        .values()
        .filter(|t| &t.place == place && t.open)
        .max_by_key(|t| t.started)
    {
        running_turn_message_ids.insert(entry.root);
        for &mid in entry
            .progress
            .messages
            .iter()
            .chain(entry.progress.pending_input.iter())
        {
            if let Ok(Some(rec)) = core.store().get(mid)
                && rec.kind == EventKind::Percept
            {
                running_turn_message_ids.insert(mid);
            }
        }
    }

    // 4. Last-resort cut when there is no summary and the transcript exceeds Core's byte budget.
    //    Uses the exact same `split_indices_for_compaction` rule as Gateway's summary compaction:
    //    only a turn's root starts a turn, and every message of the running turn stays verbatim.
    if best_summary.is_none() && total_bytes > budget_bytes && ordered.len() > 1 {
        let safe = safe_cut_positions(core.state(), &ordered);
        let items: Vec<crate::context::CompactionItem> = ordered
            .iter()
            .enumerate()
            .map(|(i, r)| crate::context::CompactionItem {
                is_turn_root: r.kind == EventKind::Percept && turn_root_ids.contains(&r.id),
                safe_before: safe[i],
                is_turn_message: r.kind == EventKind::Percept
                    && running_turn_message_ids.contains(&r.id),
                cost: estimate_record_bytes(r),
            })
            .collect();
        if let Some(split) = crate::context::split_indices_for_compaction(&items, budget_bytes) {
            let cut_ids: Vec<EventId> = split.older.iter().map(|&i| ordered[i].id).collect();
            let kept_ids: Vec<EventId> = split.kept.iter().map(|&i| ordered[i].id).collect();
            if let Ok(Some(_)) =
                core.record_context_compaction(place.clone(), cut_ids, kept_ids, None, now)
            {
                let mut new_kept: Vec<EventRecord> =
                    split.kept.iter().map(|&i| ordered[i].clone()).collect();
                kept_records.append(&mut new_kept);
                ordered = ordered.split_off(split.recent_start);
                notes.push(crate::context::NOTE_TRANSCRIPT_TRUNCATED.to_owned());
            }
        }
    }

    let mut audiences: BTreeMap<EventId, Audience> = BTreeMap::new();
    let mut transcript: Vec<ContextSegment> = Vec::with_capacity(
        ordered.len()
            + kept_records.len()
            + usize::from(best_summary.is_some() && !summary_truncated),
    );
    if let Some((_, false, _, sum_rec)) = best_summary {
        audiences.insert(sum_rec.id, sum_rec.audience.clone());
        transcript.push(segment_from_event(
            ContextSlotKind::Transcript,
            &sum_rec,
            soul_id,
            Some(MemoryBasis::Inferred),
            false,
            "transcript_summary",
        ));
    }
    for rec in kept_records.into_iter().chain(ordered) {
        let Some((label, basis)) = transcript_event_label(core.state(), &rec) else {
            continue;
        };
        audiences.insert(rec.id, rec.audience.clone());
        transcript.push(segment_from_event(
            ContextSlotKind::Transcript,
            &rec,
            soul_id,
            basis,
            false,
            label,
        ));
    }
    Ok((
        transcript,
        audiences,
        notes,
        turn_root_ids,
        running_turn_message_ids,
    ))
}

/// Rebuilds `plan.sections.transcript` from events after the latest visible compaction marker,
/// records a cut-only marker when over budget without a summary, reapplies the context budget,
/// and returns the audiences of all events remaining in `plan`.
fn refresh_transcript<S: Store>(
    core: &mut Core<S>,
    plan: &mut ContextPlan,
    now: Time,
) -> Result<Vec<(EventId, Audience)>, CoreError> {
    let Some(place) = plan
        .place
        .as_ref()
        .or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        })
        .cloned()
    else {
        return Ok(Vec::new());
    };
    let Some(scope) = plan.visible_scope.clone() else {
        return Ok(Vec::new());
    };
    let Some(trigger_id) = plan.trigger_event_id else {
        return Ok(Vec::new());
    };

    let soul_id = core.state().soul_actor_id.clone();
    let mut trigger_ids: BTreeSet<EventId> = plan
        .sections
        .coalesced_triggers
        .iter()
        .chain(plan.sections.trigger.iter())
        .filter_map(|s| s.event_id)
        .collect();
    trigger_ids.insert(trigger_id);

    plan.sections
        .recalled
        .retain(|s| s.event_id.is_none_or(|id| !trigger_ids.contains(&id)));

    let (transcript, known_audiences, notes, turn_root_ids, running_turn_message_ids) =
        collect_transcript(core, &place, &scope, &trigger_ids, &[], &soul_id, now)?;
    plan.sections.transcript = transcript;
    plan.sections.turn_root_ids = turn_root_ids;
    plan.sections.running_turn_message_ids = running_turn_message_ids;
    plan.sections
        .notes
        .retain(|n| n != crate::context::NOTE_TRANSCRIPT_TRUNCATED);
    for note in notes {
        if !plan.sections.notes.contains(&note) {
            plan.sections.notes.push(note);
        }
    }
    let transcript_ids: BTreeSet<EventId> = plan
        .sections
        .transcript
        .iter()
        .filter_map(|s| s.event_id)
        .collect();
    plan.sections
        .recalled
        .retain(|s| s.event_id.is_none_or(|id| !transcript_ids.contains(&id)));
    plan.sections.now_ms = now;
    plan.dropped_items = enforce_context_budget(&mut plan.sections);

    let mut item_ids: BTreeSet<EventId> = plan.items.iter().copied().collect();
    for seg in plan
        .sections
        .recalled
        .iter()
        .chain(plan.sections.transcript.iter())
        .chain(plan.sections.coalesced_triggers.iter())
        .chain(plan.sections.trigger.iter())
    {
        if let Some(eid) = seg.event_id {
            item_ids.insert(eid);
        }
    }
    let mut item_audiences = Vec::with_capacity(item_ids.len());
    for id in item_ids {
        if let Some(aud) = known_audiences.get(&id) {
            item_audiences.push((id, aud.clone()));
        } else if let Some(rec) = core.store().get(id)? {
            item_audiences.push((id, rec.audience));
        }
    }
    Ok(item_audiences)
}

/// The act payload as trimmed UTF-8 text, or `None` when it is not UTF-8 or blank.
fn trimmed_payload(payload: &[u8]) -> Option<&str> {
    let trimmed = std::str::from_utf8(payload).ok()?.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}
