//! Sans-IO cognitive loop turn execution, record-first enforcement, and crash recovery.

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    Action, ActorId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags,
    CapabilityId, CapabilityKind, CapabilitySchemaHash, ChannelId, EventId, ExpectKind,
    OpaquePayload, OriginActor, PlaceId, ReceiptOutcome, TaggedEmbedding, Taint, TerminationReason,
    Time, VisibleScope, sort_capabilities,
};

use crate::activation::{DEFAULT_PETROV_D, closeness_from_trace};
use crate::consolidation::{DEFAULT_PROC_UCB_C, EpisodeBook};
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
use crate::recall::{MemoryBasis, RecallQuery, RecallTimeMode, RecalledItem, run_recall};
use crate::state::{CoreState, WakeSnapshotRecord};
use crate::working_memory::{
    WorkingMemoryState, is_web_or_mcp_capability, is_workspace_or_shell_capability,
    parse_working_memory_update_json,
};
use crate::{Core, CoreError, Effect};

use super::sleep_and_beliefs::{maybe_extract_procedure_from_goal, tr_cause_fallback};
mod artifact_read;
use self::artifact_read::*;
mod tool_describe;
use self::tool_describe::execute_tool_describe_act;
mod tasks;
pub(in crate::turn) use self::tasks::*;

const ANCHOR_CHECK_INTERVAL_WAKES: u64 = 32;
const AUTO_RECALL_MIN_SCORE: f64 = 0.05;
const WORKING_SET_FULL_OBS_LIMIT: usize = 12;
const WORKING_SET_ACTIVE_CHAIN_LIMIT: usize = 32;
const PLACE_TAIL_LIMIT: usize = 16;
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
    wake_reasoning_for_event_inner(core, trigger, extra_items, true, now, doors)
}

/// Wakes reasoning for a continuation step after a tool receipt / background job result
/// without re-running automatic memory recall within the same turn.
pub(super) fn wake_reasoning_without_recall<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    extra_items: &[EventId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    wake_reasoning_for_event_inner(core, trigger, extra_items, false, now, doors)
}

fn build_auto_recall_query_text(
    trigger: &EventRecord,
    state: &CoreState,
    scope: &VisibleScope,
    now: Time,
) -> Option<String> {
    let body = String::from_utf8_lossy(trigger.payload.as_bytes());
    let body = body.trim();
    let title = visible_working_memory(state, scope, now)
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

fn wake_reasoning_for_event_inner<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    extra_items: &[EventId],
    run_auto_recall: bool,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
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
    let effective_recall_limit = adaptive_recall_limit(None, core.config().max_recalled_memories);

    let recall =
        if !run_auto_recall || !core.config().auto_recall_enabled || effective_recall_limit == 0 {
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
            run_recall(core.store(), core.state(), &query, now, core.config())?
        };

    let filtered_items: Vec<RecalledItem> = recall
        .items
        .into_iter()
        .filter(|item| item.total_score >= AUTO_RECALL_MIN_SCORE)
        .collect();

    let mut plan = assemble_full_context_plan(
        core,
        trigger,
        trigger.id,
        &trigger.place,
        scope,
        &query_embeddings,
        &filtered_items,
        extra_items,
        now,
    )?;

    run_context_door_and_emit(core, trigger, &mut plan, now, doors)
}

#[allow(clippy::too_many_arguments)]
fn assemble_full_context_plan<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    trigger_event_id: EventId,
    place: &PlaceId,
    scope: VisibleScope,
    query_embeddings: &[TaggedEmbedding],
    recalled_items: &[RecalledItem],
    extra_items: &[EventId],
    now: Time,
) -> Result<ContextPlan, CoreError> {
    let soul_id = core.state().soul_actor_id.clone();
    let logical_turn = super::logical::for_event(core, trigger)?;
    let turn_restarted = match &logical_turn {
        Some(turn) => turn.read(core)?.restarted,
        None => false,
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
    let catalog = core.state().effective_capability_catalog();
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

    // 5. Working set & Place tail from bounded store lookups.
    let recalled_set: BTreeSet<EventId> = recalled_items.iter().map(|r| r.event_id).collect();
    let trigger_causes: BTreeSet<EventId> = trigger.caused_by.iter().copied().collect();

    let mut exclude_tail = recalled_set;
    exclude_tail.insert(trigger.id);
    exclude_tail.insert(trigger_event_id);
    let tail_limit = PLACE_TAIL_LIMIT;
    let trigger_thread = trigger_thread_for(core, trigger.id, &trigger.caused_by);
    let recent_place_records = collect_place_tail_and_soul_steps(
        core,
        place,
        &scope,
        &exclude_tail,
        trigger_thread,
        tail_limit,
        now,
    )?;
    let mut working_candidates: BTreeMap<LogSeq, EventRecord> = BTreeMap::new();
    let mut candidate_ids: BTreeSet<EventId> = BTreeSet::new();
    candidate_ids.extend(extra_items.iter().copied());
    if logical_turn.is_none() {
        candidate_ids.extend(trigger_causes.iter().copied());
        candidate_ids.extend(
            core.state()
                .active_chains
                .iter()
                .rev()
                .take(WORKING_SET_ACTIVE_CHAIN_LIMIT)
                .copied(),
        );
    }
    candidate_ids.remove(&trigger.id);
    candidate_ids.remove(&trigger_event_id);
    let mut recent_ids: BTreeSet<EventId> = BTreeSet::new();
    for rec in &recent_place_records {
        recent_ids.insert(rec.id);
        if rec.id == trigger.id || rec.id == trigger_event_id {
            continue;
        }
        if (rec.actor == soul_id && matches!(rec.kind, EventKind::Thought | EventKind::Action))
            || candidate_ids.contains(&rec.id)
        {
            working_candidates
                .entry(rec.seq)
                .or_insert_with(|| rec.clone());
        }
    }
    for eid in candidate_ids {
        if recent_ids.contains(&eid) {
            continue;
        }
        if let Some(rec) = core.store().get(eid)?
            && is_visible_live(core, &rec, &scope, now)
        {
            working_candidates.insert(rec.seq, rec);
        }
    }
    let place_tail_records: Vec<&EventRecord> = recent_place_records
        .iter()
        .filter(|rec| {
            !exclude_tail.contains(&rec.id)
                && matches!(rec.kind, EventKind::Percept | EventKind::Action)
                && !rec.payload.is_empty()
        })
        .collect();

    let mut chain_thoughts_actions: Vec<ContextSegment> = Vec::new();
    let mut obs_candidates: Vec<EventRecord> = Vec::new();
    for rec in working_candidates.into_values() {
        let in_chain = core.state().active_chains.contains(&rec.id)
            || trigger_causes.contains(&rec.id)
            || extra_items.contains(&rec.id);
        let is_soul_step =
            rec.actor == soul_id && matches!(rec.kind, EventKind::Thought | EventKind::Action);
        let is_continuation_item = logical_turn.is_some() && extra_items.contains(&rec.id);
        if is_continuation_item
            && matches!(rec.kind, EventKind::Receipt | EventKind::ActionFeedback)
        {
            chain_thoughts_actions.push(segment_from_event(
                ContextSlotKind::WorkingSet,
                &rec,
                &soul_id,
                Some(MemoryBasis::Observed),
                false,
                "turn_result",
            ));
        } else if ((logical_turn.is_none() && in_chain)
            || is_continuation_item
            || (is_soul_step && &rec.place == place))
            && matches!(rec.kind, EventKind::Thought | EventKind::Action)
        {
            chain_thoughts_actions.push(segment_from_event(
                ContextSlotKind::WorkingSet,
                &rec,
                &soul_id,
                Some(MemoryBasis::SelfCaused),
                false,
                "working_set_soul",
            ));
        } else if (is_continuation_item || (logical_turn.is_none() && in_chain))
            && rec.kind == EventKind::Percept
        {
            obs_candidates.push(rec);
        }
    }

    let place_tail_candidates = place_tail_records;

    let full_obs_limit = WORKING_SET_FULL_OBS_LIMIT;
    let total_obs = obs_candidates.len();
    let mut working_set = chain_thoughts_actions;
    for (idx, rec) in obs_candidates.into_iter().enumerate() {
        let is_recent = total_obs.saturating_sub(idx) <= full_obs_limit;
        working_set.push(segment_from_event(
            ContextSlotKind::WorkingSet,
            &rec,
            &soul_id,
            Some(MemoryBasis::Observed),
            !is_recent,
            if is_recent {
                "working_set_obs_full"
            } else {
                "working_set_obs_ref"
            },
        ));
    }

    let selected_tail = select_thread_aware_place_tail(
        &place_tail_candidates,
        trigger_thread,
        &core.state().episode_book,
        tail_limit,
    );
    let place_tail: Vec<ContextSegment> = selected_tail
        .into_iter()
        .map(|rec| {
            let basis = core.state().memory_entries.get(&rec.id).map(|m| m.basis);
            let is_same_thread = trigger_thread.is_some()
                && core.state().episode_book.thread_for_event(rec.id) == trigger_thread;
            segment_from_event(
                ContextSlotKind::PlaceTail,
                rec,
                &soul_id,
                basis,
                false,
                if is_same_thread {
                    "place_tail_thread"
                } else {
                    "place_tail"
                },
            )
        })
        .collect();

    // 6. Recalled & Trigger segments (deduplicate against items already in active context).
    let mut already_in_context: BTreeSet<EventId> = BTreeSet::new();
    already_in_context.insert(trigger.id);
    already_in_context.insert(trigger_event_id);
    already_in_context.extend(extra_items.iter().copied());
    for seg in working_set.iter().chain(place_tail.iter()) {
        if let Some(eid) = seg.event_id {
            already_in_context.insert(eid);
        }
    }
    let recalled: Vec<ContextSegment> = recalled_items
        .iter()
        .filter(|item| !already_in_context.contains(&item.event_id))
        .map(|item| segment_from_recalled(item, &soul_id))
        .collect();
    let trigger_seg = Some(segment_from_event(
        ContextSlotKind::Trigger,
        trigger,
        &soul_id,
        core.state()
            .memory_entries
            .get(&trigger.id)
            .map(|m| m.basis),
        false,
        "trigger",
    ));

    let working_memory = visible_working_memory(core.state(), &scope, now);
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
        working_set,
        working_set_cues: receipt_cues,
        recalled,
        place_tail,
        now_ms: now,
        knowledge_cutoff: core.state().knowledge_cutoff.clone(),
        anchor_check_due,
        turn_restarted,
        trigger: trigger_seg,
        coalesced_triggers: Vec::new(),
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
    for &cid in &trigger.caused_by {
        visible_ids.insert(cid);
    }
    for seg in sections
        .working_set
        .iter()
        .chain(sections.recalled.iter())
        .chain(sections.place_tail.iter())
    {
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
    Ok(plan)
}

fn visible_working_memory(
    state: &CoreState,
    scope: &VisibleScope,
    now: Time,
) -> Option<WorkingMemoryState> {
    let wm = &state.working_memory;
    if wm.is_empty() {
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
        id if is_core_run_read(id) => CapabilityKind::Read,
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

/// Discloses built-in `working_memory.update` whenever workspace/file/shell/web/search/MCP
/// capabilities are active in `catalog`, keeping non-tool chat contexts identical.
fn maybe_disclose_working_memory_update(
    catalog: &[crate::context::CapabilityCatalogEntry],
    selected: &mut SelectedToolSet,
) {
    let has_tool_workflow = catalog.iter().any(|c| {
        c.active
            && (is_workspace_or_shell_capability(c.descriptor.id.as_str())
                || is_web_or_mcp_capability(c.descriptor.id.as_str()))
    });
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
        description: "Persist structured working memory JSON {\"active_goal\":\"...\",\"constraints\":[...],\"plan_steps\":[{\"step\":\"...\",\"status\":\"pending|in_progress|done|blocked\"}],\"touched_artifacts\":[{\"path\":\"...\",\"symbols\":[...],\"note\":\"...\"}],\"verification_state\":[{\"command\":\"...\",\"status\":\"passed|failed\",\"summary\":\"...\",\"error_trace\":\"...\"}],\"decisions\":[...]}".to_owned(),
        places: Vec::new(),
        flags: core_tool_flags("working_memory.update").unwrap_or_default(),
        typical_latency_ms: 2,
        capability_schema_hash: CapabilitySchemaHash::new("core:working_memory.update:v1"),
        sensed_effect: None,
    };
    if selected.static_core.len() < 4 {
        selected.static_core.push(wm_cap);
        sort_capabilities(&mut selected.static_core);
    } else {
        selected.dynamic_caps.push(wm_cap);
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
        description: "Read a spilled tool receipt like cat/grep. JSON {\"hash\":\"<16-hex>\"} plus offset_bytes/limit_bytes or offset_line/limit_lines to page, query/pattern to grep matching lines, or head/tail; the output includes a next_cursor when more remains.".to_owned(),
        places: Vec::new(),
        flags: core_tool_flags("receipt.read").unwrap_or_default(),
        typical_latency_ms: 2,
        capability_schema_hash: CapabilitySchemaHash::new("core:receipt.read:v1"),
        sensed_effect: None,
    }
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
        .chain(plan.sections.working_set.iter())
        .chain(plan.sections.place_tail.iter())
    {
        if let Some(id) = seg.event_id {
            item_ids.insert(id);
        }
    }
    let mut item_audiences = Vec::with_capacity(item_ids.len());
    for id in item_ids {
        if let Some(ev) = core.store().get(id)? {
            item_audiences.push((id, ev.audience));
        }
    }
    doors.observe_item_audiences(&item_audiences);

    let door_decision = doors.context(plan);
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
                .working_set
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
            let primary_place = action
                .places
                .first()
                .cloned()
                .unwrap_or_else(|| causing_thought.place.clone());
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
                if let Some(eff) = execute_artifact_read_act(
                    core,
                    &stored_action,
                    &action,
                    &primary_place,
                    now,
                    doors,
                )? {
                    effects.push(eff);
                }
            } else if action.capability_id.as_str() == "tool.describe" {
                if let Some(eff) = execute_tool_describe_act(
                    core,
                    causing_thought,
                    &stored_action,
                    &action,
                    &primary_place,
                    now,
                    doors,
                )? {
                    effects.push(eff);
                }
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
                        .map_or_else(|| people.is_empty(), |d| !d.flags.communicative);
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
                    reason_code: None,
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
            let mut preview = core.state().working_memory.clone();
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
    if let Some(target_rec) = core.store().get(exp.target_event_id)? {
        return wake_reasoning_for_event_with_extra(
            core,
            &target_rec,
            &[exp.expectation_id],
            now,
            doors,
        );
    }
    let place = exp
        .places
        .first()
        .cloned()
        .unwrap_or_else(|| PlaceId::new("core:expectation"));
    let scope = core
        .state()
        .visible_scope_for(exp.audience.clone(), Some(place.clone()), now);
    let synth = EventRecord::new_root(
        EventKind::ExpectationChanged,
        now,
        ActorId::new("core"),
        place.clone(),
        exp.audience.clone(),
        OriginActor::new(core.state().soul_actor_id.clone()),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        None,
    );
    let mut plan = assemble_full_context_plan(
        core,
        &synth,
        exp.expectation_id,
        &place,
        scope,
        &exp.condition_embeddings,
        &[],
        &[exp.expectation_id],
        now,
    )?;
    run_context_door_and_emit(core, &synth, &mut plan, now, doors)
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
    let why = match reason {
        "taint_blocked" => {
            "this turn contains content from outside the owner (other people, web, files or plugin output), so privileged actions are restricted"
                .to_owned()
        }
        other => other.replace('_', " "),
    };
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
    let erased = core
        .state()
        .memory_entries
        .get(&rec.id)
        .is_some_and(|m| m.erased);
    !erased && scope.allows_in(Some(&rec.place), &rec.audience, Some(rec.id), now)
}

fn trigger_thread_for<S: Store>(
    core: &Core<S>,
    trigger_id: EventId,
    caused_by: &[EventId],
) -> Option<EventId> {
    core.state()
        .episode_book
        .thread_for_event(trigger_id)
        .or_else(|| {
            caused_by
                .iter()
                .find_map(|cid| core.state().episode_book.thread_for_event(*cid))
        })
}

fn collect_place_tail_candidates<S: Store>(
    core: &Core<S>,
    place: &PlaceId,
    scope: &VisibleScope,
    exclude_ids: &BTreeSet<EventId>,
    trigger_thread: Option<EventId>,
    limit: usize,
    now: Time,
) -> Result<Vec<EventRecord>, CoreError> {
    collect_place_tail_with_kinds(
        core,
        place,
        &[EventKind::Percept, EventKind::Action],
        scope,
        exclude_ids,
        trigger_thread,
        limit,
        now,
    )
}

fn collect_place_tail_and_soul_steps<S: Store>(
    core: &Core<S>,
    place: &PlaceId,
    scope: &VisibleScope,
    exclude_ids: &BTreeSet<EventId>,
    trigger_thread: Option<EventId>,
    limit: usize,
    now: Time,
) -> Result<Vec<EventRecord>, CoreError> {
    collect_place_tail_with_kinds(
        core,
        place,
        &[EventKind::Percept, EventKind::Thought, EventKind::Action],
        scope,
        exclude_ids,
        trigger_thread,
        limit,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_place_tail_with_kinds<S: Store>(
    core: &Core<S>,
    place: &PlaceId,
    kinds: &[EventKind],
    scope: &VisibleScope,
    exclude_ids: &BTreeSet<EventId>,
    trigger_thread: Option<EventId>,
    limit: usize,
    now: Time,
) -> Result<Vec<EventRecord>, CoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    const MAX_TAIL_PAGES: usize = 3;
    let fetch_limit = (limit * 2).max(32);
    let mut before: Option<LogSeq> = None;
    let mut kept: BTreeMap<LogSeq, EventRecord> = BTreeMap::new();
    let mut tail_count = 0usize;
    let mut same_thread_count = 0usize;
    let mut pages = 0usize;

    while pages < MAX_TAIL_PAGES {
        pages += 1;
        let batch = core
            .store()
            .read_place_tail(place, kinds, before, fetch_limit)?;
        if batch.is_empty() {
            break;
        }
        let exhausted = batch.len() < fetch_limit;
        let oldest = batch[0].seq;
        for rec in batch.into_iter().rev() {
            if !is_visible_live(core, &rec, scope, now) {
                continue;
            }
            let counts_for_tail = !exclude_ids.contains(&rec.id)
                && matches!(rec.kind, EventKind::Percept | EventKind::Action)
                && !rec.payload.is_empty();
            if counts_for_tail {
                tail_count += 1;
                if trigger_thread.is_some()
                    && core.state().episode_book.thread_for_event(rec.id) == trigger_thread
                {
                    same_thread_count += 1;
                }
            }
            kept.insert(rec.seq, rec);
        }
        let enough = tail_count >= limit;
        if exhausted || enough || before == Some(oldest) {
            break;
        }
        before = Some(oldest);
    }

    if let Some(tid) = trigger_thread
        && same_thread_count < limit
        && let Some(ep) = core.state().episode_book.episodes.get(&tid)
    {
        let kept_ids: BTreeSet<EventId> = kept.values().map(|r| r.id).collect();
        for &eid in ep.event_ids.iter().rev().take(limit) {
            if exclude_ids.contains(&eid) || kept_ids.contains(&eid) {
                continue;
            }
            if let Some(rec) = core.store().get(eid)?
                && &rec.place == place
                && matches!(rec.kind, EventKind::Percept | EventKind::Action)
                && !rec.payload.is_empty()
                && !kept.contains_key(&rec.seq)
                && is_visible_live(core, &rec, scope, now)
            {
                kept.insert(rec.seq, rec);
            }
        }
    }

    Ok(kept.into_values().collect())
}

/// Rebuilds `plan.sections.place_tail` using bounded `read_place_tail` queries, reapplies
/// the context budget, and returns the audiences of all events remaining in `plan`.
pub fn refresh_place_tail<S: Store>(
    core: &Core<S>,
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

    let mut exclude_ids: BTreeSet<EventId> = plan
        .sections
        .recalled
        .iter()
        .filter_map(|s| s.event_id)
        .collect();
    exclude_ids.extend(trigger_ids.iter().copied());

    let trigger_caused_by = core
        .store()
        .get(trigger_id)?
        .map_or_else(Vec::new, |t| t.caused_by);
    let trigger_thread = trigger_thread_for(core, trigger_id, &trigger_caused_by);
    let candidates = collect_place_tail_candidates(
        core,
        &place,
        &scope,
        &exclude_ids,
        trigger_thread,
        PLACE_TAIL_LIMIT,
        now,
    )?;
    let refs: Vec<&EventRecord> = candidates.iter().collect();
    let selected = select_thread_aware_place_tail(
        &refs,
        trigger_thread,
        &core.state().episode_book,
        PLACE_TAIL_LIMIT,
    );
    let mut audiences_by_id: BTreeMap<EventId, Audience> = BTreeMap::new();
    for rec in &candidates {
        audiences_by_id.insert(rec.id, rec.audience.clone());
    }

    plan.sections.place_tail = selected
        .into_iter()
        .map(|rec| {
            let basis = core.state().memory_entries.get(&rec.id).map(|m| m.basis);
            let is_same_thread = trigger_thread.is_some()
                && core.state().episode_book.thread_for_event(rec.id) == trigger_thread;
            segment_from_event(
                ContextSlotKind::PlaceTail,
                rec,
                &soul_id,
                basis,
                false,
                if is_same_thread {
                    "place_tail_thread"
                } else {
                    "place_tail"
                },
            )
        })
        .collect();
    plan.sections.now_ms = now;
    plan.dropped_items = enforce_context_budget(&mut plan.sections);

    let mut item_ids: BTreeSet<EventId> = plan.items.iter().copied().collect();
    for seg in plan
        .sections
        .recalled
        .iter()
        .chain(plan.sections.working_set.iter())
        .chain(plan.sections.place_tail.iter())
        .chain(plan.sections.coalesced_triggers.iter())
        .chain(plan.sections.trigger.iter())
    {
        if let Some(eid) = seg.event_id {
            item_ids.insert(eid);
        }
    }
    let mut item_audiences = Vec::with_capacity(item_ids.len());
    for id in item_ids {
        if let Some(aud) = audiences_by_id.get(&id) {
            item_audiences.push((id, aud.clone()));
        } else if let Some(rec) = core.store().get(id)? {
            item_audiences.push((id, rec.audience));
        }
    }
    Ok(item_audiences)
}

/// Prioritizes `[PLACE_TAIL]` records sharing `trigger_thread` ahead of interleaved off-thread
/// chatter while preserving chronological order within the selected `<= limit` slice.
fn select_thread_aware_place_tail<'a>(
    candidates: &[&'a EventRecord],
    trigger_thread: Option<EventId>,
    episode_book: &EpisodeBook,
    limit: usize,
) -> Vec<&'a EventRecord> {
    if limit == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let Some(tid) = trigger_thread else {
        let start = candidates.len().saturating_sub(limit);
        return candidates[start..].to_vec();
    };
    if candidates.len() <= limit {
        return candidates.to_vec();
    }

    let mut same_thread: Vec<&'a EventRecord> = Vec::new();
    let mut off_thread: Vec<&'a EventRecord> = Vec::new();
    for &rec in candidates {
        if episode_book.thread_for_event(rec.id) == Some(tid) {
            same_thread.push(rec);
        } else {
            off_thread.push(rec);
        }
    }

    let same_start = same_thread.len().saturating_sub(limit);
    let mut selected: Vec<&'a EventRecord> = same_thread[same_start..].to_vec();
    let remaining = limit.saturating_sub(selected.len());
    if remaining > 0 {
        let off_start = off_thread.len().saturating_sub(remaining);
        selected.extend_from_slice(&off_thread[off_start..]);
    }
    selected.sort_by_key(|r| (r.timestamp_ms, r.seq, r.id));
    selected
}

/// The act payload as trimmed UTF-8 text, or `None` when it is not UTF-8 or blank.
fn trimmed_payload(payload: &[u8]) -> Option<&str> {
    let trimmed = std::str::from_utf8(payload).ok()?.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CoreConfig;
    use crate::consolidation::EpisodeAdmitParams;
    use monoharness_protocol::EmbeddingTag;

    fn dummy_rec(id: u64, ts_ms: u64, actor: &str) -> EventRecord {
        let mut r = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(ts_ms),
            ActorId::new(actor),
            PlaceId::new("room:group"),
            Audience::new([
                ActorId::new("alice"),
                ActorId::new("bob"),
                ActorId::new("soul"),
            ]),
            OriginActor::new(ActorId::new(actor)),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(b"hello".as_slice()),
            Vec::new(),
            None,
        );
        r.id = EventId::new(id);
        r.seq = LogSeq::new(id);
        r
    }

    #[test]
    fn thread_aware_place_tail_prioritizes_trigger_thread_siblings_in_chronological_order() {
        let cfg = CoreConfig::default();
        let mut book = EpisodeBook::new();
        let place = PlaceId::new("room:group");
        let aud = Audience::new([
            ActorId::new("alice"),
            ActorId::new("bob"),
            ActorId::new("carol"),
            ActorId::new("soul"),
        ]);
        let tag = EmbeddingTag {
            embed_model_ver: "egemma2-256".to_owned(),
            dim_d: 4,
            prompt_regime_id: "t_d".to_owned(),
        };
        let emb_a = TaggedEmbedding {
            tag: tag.clone(),
            values: vec![1.0, 0.0, 0.0, 0.0],
        };
        let emb_b = TaggedEmbedding {
            tag,
            values: vec![0.0, 1.0, 0.0, 0.0],
        };

        // 2 early Thread A messages (ids 1, 2), followed by 5 interleaved Thread B messages (ids 3..=7).
        let mut records = Vec::new();
        for (id, ts, actor, emb) in [
            (1u64, 1_000u64, "alice", &emb_a),
            (2, 2_000, "alice", &emb_a),
            (3, 3_000, "bob", &emb_b),
            (4, 4_000, "bob", &emb_b),
            (5, 5_000, "bob", &emb_b),
            (6, 6_000, "bob", &emb_b),
            (7, 7_000, "bob", &emb_b),
        ] {
            book.admit_event_with_thread(
                EpisodeAdmitParams {
                    event_id: EventId::new(id),
                    place: &place,
                    timestamp_ms: Time::from_millis(ts),
                    participants: BTreeSet::from([ActorId::new(actor)]),
                    taint: Taint::Trusted,
                    embeddings: std::slice::from_ref(emb),
                    missed_expectation: false,
                },
                Some(&aud),
                None,
                &cfg,
            );
            records.push(dummy_rec(id, ts, actor));
        }

        let trigger_thread = book.thread_for_event(EventId::new(1));
        assert_eq!(trigger_thread, Some(EventId::new(1)));
        let refs: Vec<&EventRecord> = records.iter().collect();

        // With limit = 3, naive tail would take [5, 6, 7] (losing Thread A completely!).
        // Thread-aware tail keeps both Thread A siblings [1, 2] plus most recent off-thread [7],
        // in strictly chronological order [1, 2, 7].
        let selected = select_thread_aware_place_tail(&refs, trigger_thread, &book, 3);
        let ids: Vec<u64> = selected.iter().map(|r| r.id.as_u64()).collect();
        assert_eq!(ids, vec![1, 2, 7]);
    }
}
