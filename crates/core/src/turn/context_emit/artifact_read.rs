//! The `artifact.read` act: paging, grepping and slicing a spilled artifact.
use super::*;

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
    let Some(trimmed) = trimmed_payload(payload) else {
        return ParsedArtifactReadPayload::default();
    };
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

pub(super) fn execute_artifact_read_act<S: Store>(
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
