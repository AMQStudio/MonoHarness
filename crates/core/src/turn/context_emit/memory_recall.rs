//! The `memory.recall` act: parsing its payload and running the recall.
use super::*;

#[derive(Debug, Default)]
struct ParsedRecallActPayload {
    query: Option<String>,
    after_ms: Option<u64>,
    before_ms: Option<u64>,
    place: Option<PlaceId>,
    limit: Option<usize>,
}

/// The text after `"key":` at the first occurrence of `key` followed by a colon.
fn json_field_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let mut rest = json;
    while let Some(pos) = rest.find(&needle) {
        let after_key = rest[pos + needle.len()..].trim_start();
        if let Some(after_colon) = after_key.strip_prefix(':') {
            return Some(after_colon.trim_start());
        }
        rest = &rest[pos + needle.len()..];
    }
    None
}

fn extract_json_str_field(json: &str, key: &str) -> Option<String> {
    let mut chars = json_field_value(json, key)?
        .strip_prefix('"')
        .map(str::chars)?;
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
    None
}

fn extract_json_u64_field(json: &str, key: &str) -> Option<u64> {
    let digits: String = json_field_value(json, key)?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()
}

fn parse_memory_recall_payload(payload: &[u8]) -> ParsedRecallActPayload {
    let Some(trimmed) = trimmed_payload(payload) else {
        return ParsedRecallActPayload::default();
    };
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

#[allow(clippy::too_many_arguments)]
pub(in crate::turn) fn execute_memory_recall_act<S: Store>(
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
