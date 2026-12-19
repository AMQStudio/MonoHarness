//! Sans-IO cognitive loop turn execution, record-first enforcement, and crash recovery.

use std::collections::BTreeSet;

use monoharness_protocol::{
    Action, ActorId, Audience, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags,
    CapabilityId, CapabilitySchemaHash, ChannelId, EventId, ExpectKind, ModalitySlot,
    OpaquePayload, OriginActor, PlaceId, ReceiptOutcome, TaggedEmbedding, Taint, TerminationReason,
    Time, VisibleScope, sort_capabilities,
};

use crate::activation::{DEFAULT_PETROV_D, closeness_from_trace};
use crate::consolidation::{DEFAULT_PROC_UCB_C, EpisodeBook};
use crate::context::{
    AutoRecallTriggerState, CapabilityCatalogEntry, CommitmentSlotItem, ContextSections,
    ContextSegment, ContextSlotKind, CoreSelfSnapshot, ModelTask, ProcedureEntry, SelectedToolSet,
    SimLessonContextItem, ToolSelectionBudget, enforce_context_budget, segment_from_event,
    segment_from_recalled, select_tools_for_context_with_ucb,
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

const ANCHOR_CHECK_INTERVAL_WAKES: u64 = 32;
const AUTO_RECALL_MAX_ATTEMPTS: u8 = 2;
const WORKING_SET_FULL_OBS_LIMIT: usize = 12;
const PLACE_TAIL_LIMIT: usize = 16;
const DEFAULT_PATIENCE_MS: u64 = 2_000;
const DEFAULT_RESPONSE_EXPIRY_QUANTILE: f64 = 0.90;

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
    let effective_recall_limit = core.config().max_recalled_memories.max(1);

    let mut query = RecallQuery::new(scope.clone());
    query.query_event_id = Some(trigger.id);
    query.partition_tag = query_embeddings.first().map(|e| e.tag.clone());
    query.query_embeddings = query_embeddings;
    query.wake_place = Some(trigger.place.clone());
    query.wake_people = wake_people;
    query.limit = effective_recall_limit;
    query.record_uses = true;
    query.time_mode = RecallTimeMode::CurrentOnly;

    let recall = if effective_recall_limit == 0 {
        crate::recall::RecallResult::default()
    } else {
        run_recall(core.store(), core.state(), &query, now, core.config())?
    };

    let mut plan = assemble_full_context_plan(
        core,
        trigger,
        trigger.id,
        &trigger.place,
        scope,
        &query.query_embeddings,
        &recall.items,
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
    let tool_budget = ToolSelectionBudget::from_config(core.config(), catalog.len());
    let mut selected_tools: SelectedToolSet = select_tools_for_context_with_ucb(
        &query_terms,
        query_embeddings,
        &catalog,
        &procs,
        &proc_ucb_scores,
        &scope,
        now,
        tool_budget,
    );
    ensure_memory_recall_in_static_core(&mut selected_tools.static_core);
    maybe_disclose_working_memory_update(&catalog, &mut selected_tools);
    maybe_disclose_artifact_read(core.state(), &scope, now, &mut selected_tools.dynamic_caps);
    maybe_disclose_attachment_caps(&catalog, trigger, &mut selected_tools.dynamic_caps);
    maybe_disclose_concierge_caps(&catalog, &mut selected_tools.dynamic_caps);
    maybe_disclose_workspace_and_media_caps(
        &catalog,
        &scope,
        now,
        &mut selected_tools.dynamic_caps,
    );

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
    let auto_recall_state = core
        .state()
        .auto_recall_states
        .get(&trigger_event_id)
        .or_else(|| {
            trigger
                .caused_by
                .iter()
                .find_map(|cid| core.state().auto_recall_states.get(cid))
        })
        .cloned()
        .unwrap_or(AutoRecallTriggerState {
            active: false,
            attempt: 0,
            max_attempts: AUTO_RECALL_MAX_ATTEMPTS,
            coarser_grain_allowed: false,
            last_reason: None,
        });
    let self_guide_snapshot = if core.config().self_guide_enabled {
        Some(CoreSelfSnapshot::build(
            CURRENT_PROTOCOL_VERSION,
            &scope,
            auto_recall_state,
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

    // 5. Working set & Place tail from visible non-erased log records.
    let all_records = core.store().read_after_seq(None, usize::MAX)?;
    let recalled_set: BTreeSet<EventId> = recalled_items.iter().map(|r| r.event_id).collect();
    let trigger_causes: BTreeSet<EventId> = trigger.caused_by.iter().copied().collect();

    let mut chain_thoughts_actions: Vec<ContextSegment> = Vec::new();
    let mut obs_candidates: Vec<&EventRecord> = Vec::new();
    let mut place_tail_candidates: Vec<&EventRecord> = Vec::new();

    for rec in &all_records {
        if rec.id == trigger.id || rec.id == trigger_event_id {
            continue;
        }
        let erased = core
            .state()
            .memory_entries
            .get(&rec.id)
            .is_some_and(|m| m.erased);
        if erased || !scope.allows(&rec.audience, Some(rec.id), now) {
            continue;
        }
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
                rec,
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
                rec,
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

        // The place tail is what was said and done at the place: percepts and the soul's own
        // actions. Core bookkeeping (decisions, withholds, expectation records, model calls,
        // receipts) is never conversation and must not displace it or leak gate internals.
        if &rec.place == place
            && !recalled_set.contains(&rec.id)
            && matches!(rec.kind, EventKind::Percept | EventKind::Action)
            && !rec.payload.is_empty()
        {
            place_tail_candidates.push(rec);
        }
    }

    let full_obs_limit = WORKING_SET_FULL_OBS_LIMIT;
    let total_obs = obs_candidates.len();
    let mut working_set = chain_thoughts_actions;
    for (idx, rec) in obs_candidates.into_iter().enumerate() {
        let is_recent = total_obs.saturating_sub(idx) <= full_obs_limit;
        working_set.push(segment_from_event(
            ContextSlotKind::WorkingSet,
            rec,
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

    let tail_limit = PLACE_TAIL_LIMIT;
    let trigger_thread = core
        .state()
        .episode_book
        .thread_for_event(trigger.id)
        .or_else(|| {
            trigger
                .caused_by
                .iter()
                .find_map(|cid| core.state().episode_book.thread_for_event(*cid))
        });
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

    // 6. Recalled & Trigger segments.
    let recalled: Vec<ContextSegment> = recalled_items
        .iter()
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
    disclosed_capabilities.insert(CapabilityId::new("memory.recall"));
    disclosed_capabilities.insert(CapabilityId::new("working_memory.update"));
    disclosed_capabilities.insert(CapabilityId::new("artifact.read"));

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
    };
    plan.refresh_static_prefix_digest();
    Ok(plan)
}

#[derive(Debug, Default)]
struct ParsedRecallActPayload {
    query: Option<String>,
    after_ms: Option<u64>,
    before_ms: Option<u64>,
    place: Option<PlaceId>,
    limit: Option<usize>,
}

fn extract_json_str_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut rest = json;
    while let Some(pos) = rest.find(&needle) {
        let after_key = rest[pos + needle.len()..].trim_start();
        let Some(after_colon) = after_key.strip_prefix(':') else {
            rest = &rest[pos + needle.len()..];
            continue;
        };
        let after_colon = after_colon.trim_start();
        let mut chars = after_colon.strip_prefix('"').map(str::chars)?;
        let mut out = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    if let Some(esc) = chars.next() {
                        match esc {
                            '"' => out.push('"'),
                            '\\' => out.push('\\'),
                            'n' => out.push('\n'),
                            'r' => out.push('\r'),
                            't' => out.push('\t'),
                            other => out.push(other),
                        }
                    }
                }
                '"' => {
                    let trimmed = out.trim();
                    return (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                other => out.push(other),
            }
        }
        return None;
    }
    None
}

fn extract_json_u64_field(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let mut rest = json;
    while let Some(pos) = rest.find(&needle) {
        let after_key = rest[pos + needle.len()..].trim_start();
        let Some(after_colon) = after_key.strip_prefix(':') else {
            rest = &rest[pos + needle.len()..];
            continue;
        };
        let digits: String = after_colon
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if !digits.is_empty() {
            return digits.parse::<u64>().ok();
        }
        return None;
    }
    None
}

fn parse_memory_recall_payload(payload: &[u8]) -> ParsedRecallActPayload {
    let Ok(raw) = std::str::from_utf8(payload) else {
        return ParsedRecallActPayload::default();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedRecallActPayload::default();
    }
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        let query = extract_json_str_field(trimmed, "query");
        let after_ms = extract_json_u64_field(trimmed, "after_ms");
        let before_ms = extract_json_u64_field(trimmed, "before_ms");
        let place = extract_json_str_field(trimmed, "place").map(PlaceId::new);
        let limit = extract_json_u64_field(trimmed, "limit").and_then(|v| usize::try_from(v).ok());
        if query.is_some()
            || after_ms.is_some()
            || before_ms.is_some()
            || place.is_some()
            || limit.is_some()
        {
            return ParsedRecallActPayload {
                query,
                after_ms,
                before_ms,
                place,
                limit,
            };
        }
    }
    ParsedRecallActPayload {
        query: Some(trimmed.to_owned()),
        ..ParsedRecallActPayload::default()
    }
}

/// Ensures built-in `memory.recall` is exposed in `[STATIC_CORE_CAPABILITIES]` with empty
/// `places` so `static_prefix` remains cache-identical across place switches.
fn ensure_memory_recall_in_static_core(static_core: &mut Vec<CapabilityDescriptor>) {
    if static_core.iter().any(|c| c.id.as_str() == "memory.recall") {
        return;
    }
    let recall_cap = CapabilityDescriptor {
        id: CapabilityId::new("memory.recall"),
        description: "Search visible long-term memory with keywords or JSON {\"query\":\"...\",\"place\":\"...\",\"after_ms\":...,\"before_ms\":...,\"limit\":...} using places=[trigger place] when initial recall lacks details.".to_owned(),
        places: Vec::new(),
        flags: CapabilityFlags {
            communicative: false,
            identity_changing: false,
            irreversible: false,
            pin_static_core: true,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 5,
        capability_schema_hash: CapabilitySchemaHash::new("core:memory.recall:v1"),
        sensed_effect: None,
    };
    if static_core.len() < 4 {
        static_core.push(recall_cap);
        sort_capabilities(static_core);
    } else if let Some(pos) = static_core.iter().rposition(|c| !c.flags.pin_static_core) {
        static_core[pos] = recall_cap;
        sort_capabilities(static_core);
    }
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
        description: "Persist structured working memory JSON {\"active_goal\":\"...\",\"constraints\":[...],\"plan_steps\":[{\"step\":\"...\",\"status\":\"pending|in_progress|done|blocked\"}],\"touched_artifacts\":[{\"path\":\"...\",\"symbols\":[...],\"note\":\"...\"}],\"verification_state\":[{\"command\":\"...\",\"status\":\"passed|failed\",\"summary\":\"...\",\"error_trace\":\"...\"}],\"decisions\":[...]} using places=[trigger place].".to_owned(),
        places: Vec::new(),
        flags: CapabilityFlags {
            communicative: false,
            identity_changing: false,
            irreversible: false,
            pin_static_core: false,
            ..CapabilityFlags::default()
        },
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

/// Discloses attachment-handling capabilities whenever a `SensorBlob`
/// attachment or staged workspace file arrives on the trigger percept:
/// - PDF attachments disclose `pdf.*` (avoiding nondeterministic BM25 misses).
/// - Staged/non-PDF attachments (`.pptx`, `.docx`, `.xlsx`, `.csv`, `.zip`, etc.)
///   disclose `workspace.*` (`workspace.run`, `workspace.read`, `workspace.glob`,
///   `workspace.grep`, `workspace.stage_blob`) so the agent inspects them in
///   the isolated workspace via Python/scripts rather than failing in `pdf.index`.
fn maybe_disclose_attachment_caps(
    catalog: &[CapabilityCatalogEntry],
    trigger: &EventRecord,
    dynamic_caps: &mut Vec<CapabilityDescriptor>,
) {
    let raw_text = String::from_utf8_lossy(trigger.payload.as_bytes());
    let lower = raw_text.to_ascii_lowercase();
    let has_staged_ws = lower.contains("[staged_workspace_file:");
    let has_non_pdf_ext = [
        ".pptx", ".ppt", ".docx", ".doc", ".xlsx", ".xls", ".csv", ".tsv", ".zip", ".tar", ".gz",
        ".json", ".xml", ".md", ".txt", ".py", ".js", ".ts", ".rs", ".html", ".yaml", ".yml",
    ]
    .iter()
    .any(|ext| lower.contains(ext));
    let has_sensor_blob = trigger
        .attachments
        .iter()
        .any(|a| a.modality_slot == ModalitySlot::SensorBlob);
    if !has_sensor_blob && !has_staged_ws {
        return;
    }

    let mentions_pdf = lower.contains(".pdf") || lower.contains("application/pdf");
    let disclose_pdf = has_sensor_blob && (mentions_pdf || (!has_staged_ws && !has_non_pdf_ext));
    let disclose_workspace = has_staged_ws || has_non_pdf_ext;

    let mut push_if_missing = |desc: &CapabilityDescriptor| {
        if !dynamic_caps.iter().any(|c| c.id == desc.id) {
            dynamic_caps.push(desc.clone());
        }
    };

    if disclose_pdf {
        for cap in catalog {
            if cap.active && cap.descriptor.id.as_str().starts_with("pdf.") {
                push_if_missing(&cap.descriptor);
            }
        }
    }
    if disclose_workspace {
        for cap in catalog {
            if cap.active
                && matches!(
                    cap.descriptor.id.as_str(),
                    "workspace.run"
                        | "workspace.read"
                        | "workspace.glob"
                        | "workspace.grep"
                        | "workspace.stage_blob"
                )
            {
                push_if_missing(&cap.descriptor);
            }
        }
    }
}

/// Discloses built-in `artifact.read` in `[DYNAMIC_CAPABILITIES]` whenever at least one
/// receipt spillover artifact is visible in `scope`.
fn maybe_disclose_artifact_read(
    state: &CoreState,
    scope: &VisibleScope,
    now: Time,
    dynamic_caps: &mut Vec<CapabilityDescriptor>,
) {
    let has_visible_artifact = state
        .receipt_artifacts
        .values()
        .any(|art| scope.allows(&art.audience, None, now));
    if !has_visible_artifact
        || dynamic_caps
            .iter()
            .any(|c| c.id.as_str() == "artifact.read")
    {
        return;
    }
    dynamic_caps.push(CapabilityDescriptor {
        id: CapabilityId::new("artifact.read"),
        description: "Read a spilled tool receipt artifact like cat/grep using JSON {\"hash\":\"<16-hex>\"} plus offset_bytes/limit_bytes or offset_line/limit_lines to page, query/pattern to grep matching lines, or head/tail; the output includes a next_cursor when more remains. Use places=[trigger place].".to_owned(),
        places: Vec::new(),
        flags: CapabilityFlags {
            communicative: false,
            identity_changing: false,
            irreversible: false,
            pin_static_core: false,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 2,
        capability_schema_hash: CapabilitySchemaHash::new("core:artifact.read:v1"),
        sensed_effect: None,
    });
}

/// Discloses active `system.*` concierge capabilities in `[DYNAMIC_CAPABILITIES]` so
/// owner-authenticated places (including `web:*` App Mono chats) can invoke Mono
/// self-awareness and management tools directly. Valve's Line 1 context door strips
/// all `system.*` capabilities for non-owner callers.
fn maybe_disclose_concierge_caps(
    catalog: &[CapabilityCatalogEntry],
    dynamic_caps: &mut Vec<CapabilityDescriptor>,
) {
    for cap in catalog {
        if cap.active
            && (cap.descriptor.id.as_str().starts_with("system.")
                || cap.descriptor.id.as_str() == "skill.read")
            && !cap.descriptor.flags.gateway_internal
            && !dynamic_caps.iter().any(|c| c.id == cap.descriptor.id)
        {
            dynamic_caps.push(cap.descriptor.clone());
        }
    }
}

/// Ensures active, scope-visible `workspace.*`, `artifact.write`, and `chat.send_media`
/// capabilities remain disclosed in `dynamic_caps` even when `ToolSelectionBudget::k_cap`
/// (`<= 8`) fills with other tools, so native tool calling always exposes them.
fn maybe_disclose_workspace_and_media_caps(
    catalog: &[CapabilityCatalogEntry],
    scope: &VisibleScope,
    now: Time,
    dynamic_caps: &mut Vec<CapabilityDescriptor>,
) {
    for cap in catalog {
        if !cap.active || cap.descriptor.flags.gateway_internal {
            continue;
        }
        if !cap.audience.is_empty() && !scope.allows(&cap.audience, None, now) {
            continue;
        }
        let id = cap.descriptor.id.as_str();
        let keep =
            id.starts_with("workspace.") || id == "artifact.write" || id == "chat.send_media";
        if keep && !dynamic_caps.iter().any(|c| c.id == cap.descriptor.id) {
            dynamic_caps.push(cap.descriptor.clone());
        }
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
        if !scope.allows(&mem.audience, Some(mem.event_id), now) {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_memory_recall_act<S: Store>(
    core: &mut Core<S>,
    action_rec: &EventRecord,
    action: &Action,
    query_event_id: Option<EventId>,
    primary_place: &PlaceId,
    people: &[ActorId],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Option<Effect>, CoreError> {
    let scope =
        core.state()
            .visible_scope_for(action.audience.clone(), Some(primary_place.clone()), now);
    let parsed = parse_memory_recall_payload(action.payload.as_bytes());
    let time_range = match (parsed.after_ms, parsed.before_ms) {
        (None, None) => None,
        (a, b) => Some((
            Time::from_millis(a.unwrap_or(0)),
            Time::from_millis(b.unwrap_or(u64::MAX)),
        )),
    };
    let has_explicit = parsed.query.is_some() || parsed.place.is_some() || time_range.is_some();

    let query_embeddings = if has_explicit {
        Vec::new()
    } else if let Some(qid) = query_event_id {
        core.state()
            .memory_entries
            .get(&qid)
            .map(|m| m.embeddings.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let max_cap = core.config().max_recalled_memories.max(1);
    let mut query = RecallQuery::current_only(scope.clone());
    query.query_event_id = if has_explicit { None } else { query_event_id };
    query.query_text = parsed.query;
    query.place_filter = parsed.place.clone();
    query.time_range_filter = time_range;
    if has_explicit {
        query.recollection_constraint = Some(crate::recall::RecollectionConstraint {
            people: people.to_vec(),
            place: parsed.place,
            time_range,
        });
    }
    query.partition_tag = query_embeddings.first().map(|e| e.tag.clone());
    query.query_embeddings = query_embeddings;
    query.wake_place = Some(primary_place.clone());
    query.wake_people = people.to_vec();
    query.limit = parsed.limit.unwrap_or(max_cap).clamp(1, max_cap);
    query.record_uses = true;

    let recall = run_recall(core.store(), core.state(), &query, now, core.config())?;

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
            delivered_units: Some(recall.items.len() as u64),
            h_act: action.h_act.clone(),
        }),
    );
    let stored_receipt = append_and_apply(core, done_receipt)?;

    let query_embs = query.query_embeddings.clone();
    let mut plan = assemble_full_context_plan(
        core,
        &stored_receipt,
        stored_receipt.id,
        primary_place,
        scope,
        &query_embs,
        &recall.items,
        &[],
        now,
    )?;

    let mut effects = run_context_door_and_emit(core, &stored_receipt, &mut plan, now, doors)?;
    Ok(effects.pop())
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
        updated.insert(CapabilityId::new("memory.recall"));
        updated.insert(CapabilityId::new("working_memory.update"));
        updated.insert(CapabilityId::new("artifact.read"));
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
    used_ids: &[EventId],
    people: &[ActorId],
    linked_exp_id: Option<EventId>,
    act_embeddings: &[TaggedEmbedding],
    expected_reply_embeddings: &[TaggedEmbedding],
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut effects = Vec::new();
    let capability_id = action.capability_id.clone();
    let action_id = action.action_id.clone();

    match doors.action(&mut action) {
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

            if action.capability_id.as_str() == "memory.recall" {
                let query_ev = used_ids
                    .first()
                    .copied()
                    .or_else(|| causing_thought.caused_by.first().copied());
                if let Some(eff) = execute_memory_recall_act(
                    core,
                    &stored_action,
                    &action,
                    query_ev,
                    &primary_place,
                    people,
                    now,
                    doors,
                )? {
                    effects.push(eff);
                }
            } else if action.capability_id.as_str() == "working_memory.update" {
                execute_working_memory_update_act(
                    core,
                    &stored_action,
                    &action,
                    &primary_place,
                    now,
                )?;
            } else if action.capability_id.as_str() == "artifact.read" {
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
                    let resp_window_ms = core
                        .state()
                        .expectation_book
                        .response_latency
                        .estimate_window_ms(
                            &primary_place,
                            &medium,
                            body_declared_ms,
                            DEFAULT_RESPONSE_EXPIRY_QUANTILE,
                        );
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
                    verdict: format!("refuse: {reason}"),
                    removed_ids: Vec::new(),
                }),
            );
            append_and_apply(core, dv)?;
            let refused_receipt = EventRecord::derived_from(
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
                    action_id,
                    capability_id,
                    outcome: ReceiptOutcome::Refused,
                    reason_code: None,
                    detail: None,
                    termination_reason: Some(TerminationReason::Normal),
                    progress: None,
                    delivered_units: None,
                    h_act: action.h_act,
                }),
            );
            append_and_apply(core, refused_receipt)?;
        }
    }
    Ok(effects)
}

fn select_caps_for_scope<S: Store>(
    core: &Core<S>,
    scope: &VisibleScope,
    now: Time,
) -> SelectedToolSet {
    let catalog = core.state().effective_capability_catalog();
    let procs: Vec<ProcedureEntry> = core.state().procedures.values().cloned().collect();
    let proc_ucb_scores = core
        .state()
        .skill_book
        .procedure_ucb_scores(DEFAULT_PROC_UCB_C);
    let tool_budget = ToolSelectionBudget::from_config(core.config(), catalog.len());
    select_tools_for_context_with_ucb(
        &[],
        &[],
        &catalog,
        &procs,
        &proc_ucb_scores,
        scope,
        now,
        tool_budget,
    )
}

/// Segment for task material (an earlier message, a gist source, an episode event), or `None`
/// when the record is not conversation (bookkeeping, empty payload) or is outside `scope`.
pub(super) fn task_segment_for<S: Store>(
    core: &Core<S>,
    id: EventId,
    scope: &VisibleScope,
    now: Time,
) -> Result<Option<ContextSegment>, String> {
    let rec = core
        .store()
        .get(id)
        .map_err(|e| format!("task material {id} unreadable: {e}"))?;
    let Some(rec) = rec else {
        return Ok(None);
    };
    let erased = core
        .state()
        .memory_entries
        .get(&rec.id)
        .is_some_and(|m| m.erased);
    if erased
        || rec.payload.is_empty()
        || !matches!(
            rec.kind,
            EventKind::Percept | EventKind::Action | EventKind::Thought
        )
        || !scope.allows(&rec.audience, Some(rec.id), now)
    {
        return Ok(None);
    }
    let soul_id = core.state().soul_actor_id.clone();
    let basis = core.state().memory_entries.get(&rec.id).map(|m| m.basis);
    Ok(Some(segment_from_event(
        ContextSlotKind::Task,
        &rec,
        &soul_id,
        basis,
        false,
        "task_material",
    )))
}

/// Builds the classify task for an expectation and its triggering event.
fn classify_task_for<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    exp: &ExpectationRecord,
    now: Time,
) -> Result<ModelTask, String> {
    let is_silence = exp
        .response_spec
        .as_ref()
        .is_some_and(|s| s.is_judged_silence);
    if is_silence {
        let scope = core.state().visible_scope_for(
            trigger.audience.clone(),
            Some(trigger.place.clone()),
            now,
        );
        return match task_segment_for(core, exp.target_event_id, &scope, now)? {
            Some(earlier) => Ok(ModelTask::SilenceReask { earlier }),
            None => Err("the message the soul stayed silent on is not available".to_owned()),
        };
    }
    if exp.condition.trim().is_empty() {
        return Err("classification condition text is empty".to_owned());
    }
    if exp.kind == ExpectKind::Goal {
        Ok(ModelTask::GoalProgress {
            condition: exp.condition.clone(),
        })
    } else {
        Ok(ModelTask::ConditionMet {
            condition: exp.condition.clone(),
        })
    }
}

pub(super) fn build_classify_plan<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    exp: &ExpectationRecord,
    now: Time,
    items: Vec<EventId>,
) -> Result<ContextPlan, String> {
    let task = classify_task_for(core, trigger, exp, now)?;
    let commitment = (!matches!(task, ModelTask::SilenceReask { .. })).then_some(exp);
    build_task_plan(core, trigger, task, commitment, now, items)
}

/// Builds a non-reasoning plan carrying `task`, the trigger and (optionally) one commitment.
pub(super) fn build_task_plan<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    task: ModelTask,
    commitment: Option<&ExpectationRecord>,
    now: Time,
    items: Vec<EventId>,
) -> Result<ContextPlan, String> {
    if trigger.payload.as_bytes().is_empty() {
        return Err("classification trigger event has empty content".to_owned());
    }
    let scope =
        core.state()
            .visible_scope_for(trigger.audience.clone(), Some(trigger.place.clone()), now);
    if !scope.allows(&trigger.audience, Some(trigger.id), now) {
        return Err("classification trigger event is not visible in scope".to_owned());
    }
    let soul_id = core.state().soul_actor_id.clone();
    let selected_tools = select_caps_for_scope(core, &scope, now);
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
    let commitments = commitment
        .map(|exp| CommitmentSlotItem {
            expectation_id: exp.expectation_id,
            kind: exp.kind,
            due_ms: exp.due_ms,
            expiry_ms: exp.expiry_ms,
            places: exp.places.clone(),
            people: exp.people.clone(),
            is_fired_or_overdue: exp.due_ms <= now || exp.is_overdue || exp.due_woken,
            condition: exp.condition.clone(),
            estimated_bytes: 96 + exp.condition.len(),
        })
        .into_iter()
        .collect();
    let sections = ContextSections {
        slot_0_anchor: core.state().identity_anchor.clone(),
        slot_0_principles: core.state().principles.clone(),
        static_core_caps: selected_tools.static_core,
        dynamic_caps: selected_tools.dynamic_caps,
        commitments,
        now_ms: now,
        knowledge_cutoff: core.state().knowledge_cutoff.clone(),
        trigger: trigger_seg,
        task: Some(task),
        budget_bytes: core.config().max_context_bytes,
        ..ContextSections::default()
    };
    Ok(ContextPlan {
        trigger_event_id: Some(trigger.id),
        place: Some(trigger.place.clone()),
        visible_scope: Some(scope),
        items,
        sections,
        ..ContextPlan::default()
    })
}

pub(super) fn record_classify_refusal<S: Store>(
    core: &mut Core<S>,
    trigger: &EventRecord,
    now: Time,
    reason: &str,
) -> Result<(), CoreError> {
    let dv = EventRecord::derived_from(
        trigger,
        EventKind::DoorVerdict,
        now,
        ActorId::new("core"),
        trigger.place.clone(),
        trigger.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(EventDetail::DoorVerdict {
            door: DoorKind::Context,
            target_event_id: Some(trigger.id),
            rule: "classify_missing_inputs".to_owned(),
            verdict: format!("refused: {reason}"),
            removed_ids: Vec::new(),
        }),
    );
    append_and_apply(core, dv)?;
    Ok(())
}

pub(super) fn build_consolidate_plan<S: Store>(
    core: &Core<S>,
    trigger: &EventRecord,
    place: PlaceId,
    scope: VisibleScope,
    now: Time,
    items: Vec<EventId>,
) -> ContextPlan {
    let soul_id = core.state().soul_actor_id.clone();
    let selected_tools = select_caps_for_scope(core, &scope, now);
    let working_memory = visible_working_memory(core.state(), &scope, now);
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
    let sections = ContextSections {
        slot_0_anchor: core.state().identity_anchor.clone(),
        slot_0_principles: core.state().principles.clone(),
        static_core_caps: selected_tools.static_core,
        dynamic_caps: selected_tools.dynamic_caps,
        working_memory,
        now_ms: now,
        knowledge_cutoff: core.state().knowledge_cutoff.clone(),
        trigger: trigger_seg,
        budget_bytes: core.config().max_context_bytes,
        ..ContextSections::default()
    };
    ContextPlan {
        trigger_event_id: Some(trigger.id),
        place: Some(place),
        visible_scope: Some(scope),
        items,
        sections,
        ..ContextPlan::default()
    }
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

#[derive(Debug, Default)]
struct ParsedArtifactReadPayload {
    hash: Option<String>,
    offset_line: Option<usize>,
    limit_lines: Option<usize>,
    offset_bytes: Option<usize>,
    limit_bytes: Option<usize>,
    query: Option<String>,
    head: Option<usize>,
    tail: Option<usize>,
}

fn parse_artifact_read_payload(payload: &[u8]) -> ParsedArtifactReadPayload {
    let Ok(raw) = std::str::from_utf8(payload) else {
        return ParsedArtifactReadPayload::default();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedArtifactReadPayload::default();
    }
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        let Some(value) = crate::mini_json::parse(trimmed) else {
            return ParsedArtifactReadPayload::default();
        };
        let Some(obj) = value.as_object() else {
            return ParsedArtifactReadPayload::default();
        };
        let get_str = |keys: &[&str]| {
            crate::mini_json::get_key(obj, keys)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let get_usize = |keys: &[&str]| {
            crate::mini_json::get_key(obj, keys)
                .and_then(|v| v.as_u64())
                .and_then(|n| usize::try_from(n).ok())
        };
        return ParsedArtifactReadPayload {
            hash: get_str(&["hash", "artifact", "id"]),
            offset_line: get_usize(&["offset_line", "start_line"]),
            limit_lines: get_usize(&["limit_lines", "lines"]),
            offset_bytes: get_usize(&["offset_bytes", "start_bytes"]),
            limit_bytes: get_usize(&["limit_bytes", "bytes"]),
            query: get_str(&["query", "pattern", "grep", "search"]),
            head: get_usize(&["head"]),
            tail: get_usize(&["tail"]),
        };
    }
    ParsedArtifactReadPayload {
        hash: Some(trimmed.to_owned()),
        ..Default::default()
    }
}

fn artifact_floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Slices a spilled receipt artifact like cat/grep: supports line ranges, byte ranges,
/// grep queries, head/tail, and emits a next cursor whenever more content remains.
fn slice_artifact(
    artifact: &crate::state::ReceiptArtifact,
    parsed: &ParsedArtifactReadPayload,
) -> (String, u64) {
    let max_bytes = crate::state::ARTIFACT_READ_MAX_BYTES;
    let header_reserve = 260_usize;
    let body_budget = max_bytes.saturating_sub(header_reserve).max(256);
    let short_hash = &artifact.hash_hex[..16.min(artifact.hash_hex.len())];
    let content = artifact.content.as_str();
    let finish = |header: String, body: &str, next: Option<String>| -> String {
        let mut out = format!("{header}\n{body}");
        if let Some(next) = next {
            out.push_str(&format!("\n[next_cursor: {next}]"));
        }
        if out.len() > max_bytes {
            let end = artifact_floor_char_boundary(&out, max_bytes);
            out.truncate(end);
        }
        out
    };

    // Grep mode: case-insensitive substring match with line numbers.
    if let Some(query) = parsed.query.as_deref() {
        let needle = query.to_lowercase();
        let start_line = parsed.offset_line.unwrap_or(1).max(1);
        let limit = parsed.limit_lines.unwrap_or(40).clamp(1, 200);
        let mut body = String::new();
        let mut shown = 0usize;
        let mut last_line = start_line.saturating_sub(1);
        let mut next_line: Option<usize> = None;
        for (idx, line) in content.lines().enumerate() {
            let line_no = idx + 1;
            if line_no < start_line || !line.to_lowercase().contains(&needle) {
                continue;
            }
            if shown >= limit {
                next_line = Some(line_no);
                break;
            }
            let formatted = format!("{line_no}: {line}\n");
            if body.len() + formatted.len() > body_budget {
                if body.is_empty() {
                    let end = artifact_floor_char_boundary(&formatted, body_budget);
                    body.push_str(&formatted[..end]);
                    shown += 1;
                    last_line = line_no;
                }
                next_line = Some(line_no);
                break;
            }
            body.push_str(&formatted);
            shown += 1;
            last_line = line_no;
        }
        let safe_query = query.replace('"', "'");
        let header = format!(
            "[artifact_grep hash={short_hash} query=\"{safe_query}\" shown={shown} total_lines={} lines={}..={}]",
            artifact.total_lines, start_line, last_line
        );
        let next = next_line.map(|n| format!("{{\"offset_line\":{n}}}"));
        return (finish(header, &body, next), shown.max(1) as u64);
    }

    // Byte-range mode (cat-style): essential for single-line JSON artifacts.
    if parsed.offset_bytes.is_some() || parsed.limit_bytes.is_some() {
        let total_bytes = content.len();
        let offset = artifact_floor_char_boundary(
            content,
            parsed.offset_bytes.unwrap_or(0).min(total_bytes),
        );
        let limit = parsed
            .limit_bytes
            .unwrap_or(body_budget)
            .clamp(1, body_budget);
        let end =
            artifact_floor_char_boundary(content, offset.saturating_add(limit).min(total_bytes));
        let body = &content[offset..end];
        let next = (end < total_bytes).then(|| format!("{{\"offset_bytes\":{end}}}"));
        let header = format!(
            "[artifact_slice hash={short_hash} bytes={offset}..={end} total_bytes={total_bytes} total_lines={}]",
            artifact.total_lines
        );
        let units = body.lines().count().max(1) as u64;
        return (finish(header, body, next), units);
    }

    // Line-range mode (default, head, tail).
    let (offset_line, limit_lines) = if let Some(head) = parsed.head {
        (1usize, head.clamp(1, 500))
    } else if let Some(tail) = parsed.tail {
        let n = tail.clamp(1, 500);
        (artifact.total_lines.saturating_sub(n) + 1, n)
    } else {
        (
            parsed.offset_line.unwrap_or(1).max(1),
            parsed.limit_lines.unwrap_or(120).clamp(1, 500),
        )
    };
    let mut body = String::new();
    let mut first_line: Option<usize> = None;
    let mut last_line: Option<usize> = None;
    let mut count: u64 = 0;
    let mut next_cursor: Option<String> = None;
    let mut line_start = 0usize;
    let mut line_no = 0usize;
    for raw_line in content.split_inclusive('\n') {
        line_no += 1;
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line_len = raw_line.len();
        if line_no < offset_line {
            line_start += line_len;
            continue;
        }
        if (count as usize) >= limit_lines {
            next_cursor = Some(format!("{{\"offset_line\":{line_no}}}"));
            break;
        }
        let formatted = format!("{line_no}: {line}\n");
        if body.len() + formatted.len() > body_budget {
            if body.is_empty() {
                // Single long line: slice by bytes and advance with a byte cursor.
                let prefix = format!("{line_no}: ");
                let available = body_budget.saturating_sub(prefix.len()).max(1);
                let content_end = artifact_floor_char_boundary(line, available.min(line.len()));
                body.push_str(&prefix);
                body.push_str(&line[..content_end]);
                first_line = Some(line_no);
                last_line = Some(line_no);
                count = 1;
                let next_byte = line_start + content_end;
                if next_byte < content.len() {
                    next_cursor = Some(format!("{{\"offset_bytes\":{next_byte}}}"));
                }
            } else {
                next_cursor = Some(format!("{{\"offset_line\":{line_no}}}"));
            }
            break;
        }
        body.push_str(&formatted);
        if first_line.is_none() {
            first_line = Some(line_no);
        }
        last_line = Some(line_no);
        count += 1;
        line_start += line_len;
    }
    let range_str = match (first_line, last_line) {
        (Some(s), Some(e)) => format!("{s}..={e}"),
        _ => "empty".to_owned(),
    };
    let header = format!(
        "[artifact_slice hash={short_hash} lines={range_str} total_lines={} total_bytes={}]",
        artifact.total_lines,
        content.len()
    );
    (finish(header, &body, next_cursor), count)
}

fn execute_artifact_read_act<S: Store>(
    core: &mut Core<S>,
    action_rec: &EventRecord,
    action: &Action,
    primary_place: &PlaceId,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Option<Effect>, CoreError> {
    let scope =
        core.state()
            .visible_scope_for(action.audience.clone(), Some(primary_place.clone()), now);
    let parsed = parse_artifact_read_payload(action.payload.as_bytes());
    let found = parsed
        .hash
        .as_deref()
        .and_then(|h| core.state().find_visible_receipt_artifact(h, &scope, now));

    let receipt_rec = match found {
        Some(artifact) => {
            let (slice_text, lines_count) = slice_artifact(artifact, &parsed);
            EventRecord::derived_from(
                action_rec,
                EventKind::Receipt,
                now,
                ActorId::new("core"),
                primary_place.clone(),
                action.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(slice_text.as_bytes()),
                Vec::new(),
                Some(EventDetail::Receipt {
                    action_id: action.action_id.clone(),
                    capability_id: action.capability_id.clone(),
                    outcome: ReceiptOutcome::Done,
                    reason_code: None,
                    detail: Some(slice_text),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: Some(1.0),
                    delivered_units: Some(lines_count),
                    h_act: action.h_act.clone(),
                }),
            )
        }
        None => {
            let msg = "artifact not found or outside visible scope".to_owned();
            EventRecord::derived_from(
                action_rec,
                EventKind::Receipt,
                now,
                ActorId::new("core"),
                primary_place.clone(),
                action.audience.clone(),
                None,
                NumericFeatures::default(),
                OpaquePayload::from_bytes(msg.as_bytes()),
                Vec::new(),
                Some(EventDetail::Receipt {
                    action_id: action.action_id.clone(),
                    capability_id: action.capability_id.clone(),
                    outcome: ReceiptOutcome::Refused,
                    reason_code: Some("artifact_not_found".to_owned()),
                    detail: Some(msg),
                    termination_reason: Some(TerminationReason::Normal),
                    progress: None,
                    delivered_units: None,
                    h_act: action.h_act.clone(),
                }),
            )
        }
    };
    let stored_receipt = append_and_apply(core, receipt_rec)?;
    let extra_ids = [stored_receipt.id, action_rec.id];
    let mut effects =
        wake_reasoning_for_event_with_extra(core, &stored_receipt, &extra_ids, now, doors)?;
    Ok(effects.pop())
}

pub(super) fn handle_classify_result<S: Store>(
    core: &mut Core<S>,
    request_id: EventId,
    label: &str,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let Some(pending) = core
        .state_mut()
        .expectation_book
        .pending_classify
        .remove(&request_id)
    else {
        return Ok(Vec::new());
    };
    let positive = is_positive_verdict_label(label);
    let mut effects = Vec::new();
    let trigger_ev = core.store().get(request_id)?;

    match pending {
        PendingClassifyKind::Condition {
            expectation_id,
            similarity,
        } => {
            let verdict_rec = match &trigger_ev {
                Some(ev) => EventRecord::derived_from(
                    ev,
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    ev.place.clone(),
                    ev.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
                None => EventRecord::new_root(
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    PlaceId::new("core:verdict"),
                    Audience::new([core.state().soul_actor_id.clone()]),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
            };
            append_and_apply(core, verdict_rec)?;

            if positive
                && let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                && exp.is_active()
            {
                let to_state = if exp.kind == ExpectKind::Goal {
                    ExpectationLifecycleState::Reached
                } else if exp.kind == ExpectKind::Promise && now > exp.due_ms {
                    ExpectationLifecycleState::KeptLate
                } else {
                    ExpectationLifecycleState::Kept
                };
                let tr = EventRecord::new_root(
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    exp.places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PlaceId::new("core:expectation")),
                    exp.audience.clone(),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationTransition {
                        expectation_id,
                        action_id: None,
                        h_act: None,
                        from_state: Some(exp.state),
                        to_state,
                    }),
                );
                append_and_apply(core, tr)?;
                if to_state == ExpectationLifecycleState::Reached {
                    maybe_extract_procedure_from_goal(core, &exp, &tr_cause_fallback(&exp), now)?;
                }
                if let Some(ev) = &trigger_ev {
                    let mut wake_effects = wake_reasoning_for_event_with_extra(
                        core,
                        ev,
                        &[expectation_id],
                        now,
                        doors,
                    )?;
                    effects.append(&mut wake_effects);
                } else {
                    let mut wake_effects = wake_reasoning_for_expectation(core, &exp, now, doors)?;
                    effects.append(&mut wake_effects);
                }
            }
        }
        PendingClassifyKind::SilenceReask { expectation_id } => {
            if let Some(exp) = core
                .state_mut()
                .expectation_book
                .expectations
                .get_mut(&expectation_id)
                && let Some(rs) = &mut exp.response_spec
            {
                rs.awaiting_reask_classify = false;
                rs.pending_reask_event_id = None;
            }
            if positive
                && let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                && exp.is_active()
            {
                let prop = exp
                    .response_spec
                    .as_ref()
                    .and_then(|s| s.silence_sample_propensity)
                    .unwrap_or(1.0);
                let place = exp
                    .places
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PlaceId::new("core:silence"));
                let sj = EventRecord::new_root(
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
                    Some(EventDetail::SilenceJudged {
                        expectation_id,
                        target_event_id: exp.target_event_id,
                        missed: true,
                        reason: "reask_confirmed".to_owned(),
                        propensity: prop,
                    }),
                );
                append_and_apply(core, sj)?;
                let tr = EventRecord::new_root(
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
                    Some(EventDetail::ExpectationTransition {
                        expectation_id,
                        action_id: None,
                        h_act: None,
                        from_state: Some(exp.state),
                        to_state: ExpectationLifecycleState::Failed,
                    }),
                );
                append_and_apply(core, tr)?;
            }
        }
        PendingClassifyKind::GoalAttribution {
            expectation_id,
            similarity,
        } => {
            let verdict_rec = match &trigger_ev {
                Some(ev) => EventRecord::derived_from(
                    ev,
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    ev.place.clone(),
                    ev.audience.clone(),
                    None,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
                None => EventRecord::new_root(
                    EventKind::Verdict,
                    now,
                    ActorId::new("core"),
                    PlaceId::new("core:verdict"),
                    Audience::new([core.state().soul_actor_id.clone()]),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ConditionVerdict {
                        expectation_id,
                        target_event_id: request_id,
                        similarity,
                        met: positive,
                        label: label.to_owned(),
                    }),
                ),
            };
            append_and_apply(core, verdict_rec)?;

            if positive
                && let Some(exp) = core
                    .state()
                    .expectation_book
                    .expectations
                    .get(&expectation_id)
                    .cloned()
                && exp.is_active()
            {
                let link_rec = EventRecord::new_root(
                    EventKind::ExpectationChanged,
                    now,
                    ActorId::new("core"),
                    exp.places
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PlaceId::new("core:goal")),
                    exp.audience.clone(),
                    OriginActor::new(core.state().soul_actor_id.clone()),
                    Taint::Trusted,
                    NumericFeatures::default(),
                    OpaquePayload::default(),
                    Vec::new(),
                    Some(EventDetail::ExpectationLinked {
                        expectation_id,
                        linked_event_id: request_id,
                        action_id: None,
                    }),
                );
                append_and_apply(core, link_rec)?;

                // Appraise through the gate WITHOUT bypassing it (R-07 Step 3).
                if let Some(ev) = &trigger_ev {
                    let gate = core.state().appraise_percept_record(ev);
                    if gate.outcome == DecisionOutcome::Go {
                        let mut wake_effects = wake_reasoning_for_event_with_extra(
                            core,
                            ev,
                            &[expectation_id],
                            now,
                            doors,
                        )?;
                        effects.append(&mut wake_effects);
                    }
                }
            }
        }
        PendingClassifyKind::GistVerification {
            gist_id,
            source_ids,
        } => {
            let norm = label.trim().to_ascii_lowercase();
            let faithful = matches!(
                norm.as_str(),
                "faithful"
                    | "verified"
                    | "supported"
                    | "consistent"
                    | "valid"
                    | "ok"
                    | "true"
                    | "yes"
                    | "confirmed"
            );
            let verdict_rec = EventRecord::new_root(
                EventKind::Verdict,
                now,
                ActorId::new("core"),
                PlaceId::new("core:sleep"),
                Audience::new([core.state().soul_actor_id.clone()]),
                OriginActor::new(core.state().soul_actor_id.clone()),
                Taint::Trusted,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(EventDetail::Verdict {
                    target_event_id: gist_id,
                    label: if faithful {
                        format!("gist_faithful:{norm}")
                    } else {
                        format!("gist_conflict:{norm}")
                    },
                }),
            );
            let stored_verdict = append_and_apply(core, verdict_rec)?;
            if !faithful {
                let replacement = source_ids.first().copied().unwrap_or(stored_verdict.id);
                core.state_mut().supersede_memory(gist_id, replacement);
            }
        }
    }

    Ok(effects)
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
        Taint::Provisional => 1,
        Taint::Trusted => 2,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CoreConfig;
    use crate::consolidation::EpisodeAdmitParams;
    use monoharness_protocol::EmbeddingTag;

    fn test_cap_entry(id: &str) -> CapabilityCatalogEntry {
        CapabilityCatalogEntry {
            descriptor: CapabilityDescriptor {
                id: CapabilityId::new(id),
                description: String::new(),
                places: Vec::new(),
                flags: CapabilityFlags::default(),
                typical_latency_ms: 1,
                capability_schema_hash: CapabilitySchemaHash::new("test:v1"),
                sensed_effect: None,
            },
            is_static_core: false,
            owner_signed: false,
            active: true,
            audience: Audience::empty(),
            embedding: None,
        }
    }

    #[test]
    fn attachment_pdf_caps_disclosed_for_sensor_blob_trigger_only() {
        use monoharness_protocol::AttachmentHandle;
        let catalog = vec![
            test_cap_entry("pdf.index"),
            test_cap_entry("pdf.search"),
            test_cap_entry("workspace.read"),
        ];

        // No attachment: nothing pinned.
        let plain = dummy_rec(1, 1000, "alice");
        let mut caps: Vec<CapabilityDescriptor> = Vec::new();
        maybe_disclose_attachment_caps(&catalog, &plain, &mut caps);
        assert!(caps.is_empty());

        // SensorBlob attachment: pdf.* pinned, other caps untouched.
        let mut with_pdf = dummy_rec(2, 1000, "alice");
        with_pdf.attachments.push(AttachmentHandle {
            handle_id: "att:per_owner:abc".to_owned(),
            modality_slot: ModalitySlot::SensorBlob,
            byte_len: 10,
            expires_at_ms: Time::from_millis(9_999_999),
            embed_model_ver: "test".to_owned(),
            filename: None,
        });
        maybe_disclose_attachment_caps(&catalog, &with_pdf, &mut caps);
        let ids: Vec<&str> = caps.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["pdf.index", "pdf.search"]);

        // Idempotent: a second pass does not duplicate.
        maybe_disclose_attachment_caps(&catalog, &with_pdf, &mut caps);
        assert_eq!(caps.len(), 2);
    }

    #[test]
    fn non_pdf_staged_attachment_discloses_workspace_tools_instead_of_pdf() {
        use monoharness_protocol::AttachmentHandle;
        let catalog = vec![
            test_cap_entry("pdf.index"),
            test_cap_entry("pdf.search"),
            test_cap_entry("workspace.read"),
            test_cap_entry("workspace.run"),
            test_cap_entry("workspace.glob"),
        ];
        let mut pptx_trigger = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(120),
            ActorId::new("per_owner"),
            PlaceId::new("web:soul"),
            Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
            OriginActor::new(ActorId::new("per_owner")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(
                b"Tolong bacakan\n[staged_workspace_file: path=\".uploads/deck.pptx\" filename=\"deck.pptx\"]",
            ),
            vec![AttachmentHandle {
                handle_id: "att:soul:pptx1".to_owned(),
                modality_slot: ModalitySlot::SensorBlob,
                byte_len: 1024,
                expires_at_ms: Time::from_millis(99_999),
                embed_model_ver: "test".to_owned(),
                filename: None,
            }],
            None,
        );
        let mut dyn_caps = Vec::new();
        maybe_disclose_attachment_caps(&catalog, &pptx_trigger, &mut dyn_caps);
        let ids: Vec<&str> = dyn_caps.iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains(&"workspace.run"));
        assert!(ids.contains(&"workspace.read"));
        assert!(ids.contains(&"workspace.glob"));
        assert!(!ids.contains(&"pdf.index"));

        pptx_trigger.attachments.clear();
        dyn_caps.clear();
        maybe_disclose_attachment_caps(&catalog, &pptx_trigger, &mut dyn_caps);
        assert!(dyn_caps.iter().any(|c| c.id.as_str() == "workspace.run"));
    }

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
