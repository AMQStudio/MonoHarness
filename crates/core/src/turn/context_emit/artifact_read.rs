//! The `receipt.read` act: paging, grepping and slicing a spilled receipt.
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

fn artifact_ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

const GREP_LONG_LINE_BYTES: usize = 400;
const GREP_CONTEXT_BYTES: usize = 200;

/// Finds all non-overlapping case-insensitive matches of `needle_lower` in `line`, returning
/// `(start, end)` byte offsets in the ORIGINAL `line` even when lowercasing changes byte length
/// (e.g. Turkish `İ` -> `i\u{307}`, German `ß`).
fn find_ci_ranges(line: &str, needle_lower: &str) -> Vec<(usize, usize)> {
    if needle_lower.is_empty() {
        return Vec::new();
    }
    let mut lower = String::with_capacity(line.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(line.len());
    for (orig_start, ch) in line.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let encoded = lc.encode_utf8(&mut buf);
            for _ in 0..encoded.len() {
                byte_map.push((orig_start, orig_end));
            }
            lower.push_str(encoded);
        }
    }
    let mut ranges = Vec::new();
    let mut from = 0usize;
    let nlen = needle_lower.len();
    while from + nlen <= lower.len() {
        let Some(rel) = lower[from..].find(needle_lower) else {
            break;
        };
        let pos = from + rel;
        let orig_start = byte_map[pos].0;
        let orig_end = byte_map[pos + nlen - 1].1;
        ranges.push((orig_start, orig_end));
        from = pos + nlen;
    }
    ranges
}

/// Expands match ranges by [`GREP_CONTEXT_BYTES`] on each side on char boundaries and merges overlaps.
fn merge_excerpt_ranges(line: &str, matches: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for &(m_start, m_end) in matches {
        let start = artifact_floor_char_boundary(line, m_start.saturating_sub(GREP_CONTEXT_BYTES));
        let end = artifact_ceil_char_boundary(line, m_end.saturating_add(GREP_CONTEXT_BYTES));
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

/// Slices a spilled receipt artifact like cat/grep: supports line ranges, byte ranges,
/// grep queries, head/tail, and emits a next cursor whenever more content remains.
fn slice_artifact(
    artifact: &crate::state::ReceiptArtifact,
    parsed: &ParsedArtifactReadPayload,
) -> (String, u64) {
    let max_bytes = crate::state::ARTIFACT_READ_MAX_BYTES;
    let hard_cap = crate::state::MAX_RECEIPT_ARTIFACT_BYTES;
    let header_reserve = 260_usize;
    let body_budget = max_bytes.saturating_sub(header_reserve).max(256);
    let short_hash = &artifact.hash_hex[..16.min(artifact.hash_hex.len())];
    let content = artifact.content.as_str();
    let finish_capped = |header: String, body: &str, next: Option<String>, cap: usize| -> String {
        let mut out = format!("{header}\n{body}");
        if let Some(next) = next {
            out.push_str(&format!("\n[next_cursor: {next}]"));
        }
        if out.len() > cap {
            let end = artifact_floor_char_boundary(&out, cap);
            out.truncate(end);
        }
        out
    };
    let finish = |header: String, body: &str, next: Option<String>| -> String {
        finish_capped(header, body, next, max_bytes)
    };

    // Grep mode: case-insensitive substring match with line numbers.
    // Lines longer than GREP_LONG_LINE_BYTES emit merged byte-offset excerpts around each match.
    if let Some(query) = parsed.query.as_deref() {
        let needle = query.to_lowercase();
        let start_line = parsed.offset_line.unwrap_or(1).max(1);
        let limit = parsed.limit_lines.unwrap_or(40).clamp(1, 200);
        let mut body = String::new();
        let mut shown = 0usize;
        let mut last_line = start_line.saturating_sub(1);
        let mut next_line: Option<usize> = None;
        let mut line_start = 0usize;
        let mut line_no = 0usize;
        for raw_line in content.split_inclusive('\n') {
            line_no += 1;
            let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
            let cur_line_start = line_start;
            line_start += raw_line.len();
            if line_no < start_line {
                continue;
            }
            let matches = find_ci_ranges(line, &needle);
            if matches.is_empty() {
                continue;
            }
            if shown >= limit {
                next_line = Some(line_no);
                break;
            }
            let formatted = if line.len() > GREP_LONG_LINE_BYTES {
                let mut block = String::new();
                for (start, end) in merge_excerpt_ranges(line, &matches) {
                    let prefix = if start > 0 { "…" } else { "" };
                    let suffix = if end < line.len() { "…" } else { "" };
                    let abs_offset = cur_line_start + start;
                    block.push_str(&format!(
                        "{line_no}@{abs_offset}: {prefix}{}{suffix}\n",
                        &line[start..end]
                    ));
                }
                block
            } else {
                format!("{line_no}: {line}\n")
            };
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
        let limit = parsed.limit_bytes.unwrap_or(body_budget).clamp(1, hard_cap);
        let end =
            artifact_floor_char_boundary(content, offset.saturating_add(limit).min(total_bytes));
        let body = &content[offset..end];
        let next = (end < total_bytes).then(|| format!("{{\"offset_bytes\":{end}}}"));
        let header = format!(
            "[artifact_slice hash={short_hash} bytes={offset}..={end} total_bytes={total_bytes} total_lines={}]",
            artifact.total_lines
        );
        let units = body.lines().count().max(1) as u64;
        return (
            finish_capped(header, body, next, limit.saturating_add(header_reserve)),
            units,
        );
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
            parsed.limit_lines.map_or(usize::MAX, |n| n.clamp(1, 5_000)),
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
) -> Result<(), CoreError> {
    let scope =
        core.state()
            .visible_scope_for(action.audience.clone(), Some(primary_place.clone()), now);
    let parsed = parse_artifact_read_payload(action.payload.as_bytes());
    let found = parsed
        .hash
        .as_deref()
        .and_then(|h| core.state().find_visible_receipt_artifact(h, &scope, now));

    let result = found
        .map(|artifact| slice_artifact(artifact, &parsed))
        .ok_or_else(|| {
            (
                "artifact_not_found",
                "artifact not found or outside visible scope".to_owned(),
            )
        });
    finish_core_read(core, action_rec, action, primary_place, result, now)
}

/// Records the receipt of a read the core ran itself: the text and its line count, or the
/// refusal code and message.
pub(in crate::turn) fn finish_core_read<S: Store>(
    core: &mut Core<S>,
    action_rec: &EventRecord,
    action: &Action,
    primary_place: &PlaceId,
    result: Result<(String, u64), (&str, String)>,
    now: Time,
) -> Result<(), CoreError> {
    let (outcome, reason_code, text, lines) = match result {
        Ok((text, lines)) => (ReceiptOutcome::Done, None, text, Some(lines)),
        Err((code, message)) => (
            ReceiptOutcome::Refused,
            Some(code.to_owned()),
            message,
            None,
        ),
    };
    let receipt_rec = EventRecord::derived_from(
        action_rec,
        EventKind::Receipt,
        now,
        ActorId::new("core"),
        primary_place.clone(),
        action.audience.clone(),
        None,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(text.as_bytes()),
        Vec::new(),
        Some(EventDetail::Receipt {
            action_id: action.action_id.clone(),
            capability_id: action.capability_id.clone(),
            outcome,
            reason_code,
            detail: Some(text),
            termination_reason: Some(TerminationReason::Normal),
            progress: lines.map(|_| 1.0),
            delivered_units: lines,
            h_act: action.h_act.clone(),
        }),
    );
    append_and_apply(core, receipt_rec)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(content: &str) -> crate::state::ReceiptArtifact {
        crate::state::ReceiptArtifact {
            hash_hex: "0123456789abcdef0123456789abcdef".to_owned(),
            capability_id: CapabilityId::new("workspace.read"),
            action_id: monoharness_protocol::ActionId::new("act-1"),
            taint: Taint::Untrusted,
            content: content.to_owned(),
            total_lines: content.lines().count().max(1),
            total_bytes: content.len(),
            audience: Audience::new([ActorId::new("per_owner")]),
            source_event_ids: Vec::new(),
            created_at_ms: Time::from_millis(1),
        }
    }

    #[test]
    fn grep_long_line_emits_merged_excerpts_with_exact_byte_offsets() {
        let mut s = "x".repeat(600);
        s.push_str("NEEDLE_ONE");
        s.push_str(&"y".repeat(600));
        s.push_str("needle_two");
        s.push_str(&"z".repeat(600));
        let art = artifact(&s);
        let parsed = ParsedArtifactReadPayload {
            query: Some("needle_".to_owned()),
            ..Default::default()
        };
        let (out, _) = slice_artifact(&art, &parsed);
        assert!(
            out.len() < 1200,
            "expected short excerpts, got {} bytes",
            out.len()
        );
        assert!(out.contains("NEEDLE_ONE"), "{out}");
        assert!(out.contains("needle_two"), "{out}");
        // Offset 1@400 starts 200 bytes before byte 600.
        assert!(out.contains("1@400:"), "{out}");

        // Overlapping matches merge into one excerpt.
        let mut close = "a".repeat(500);
        close.push_str("NEEDLE1");
        close.push_str(&"b".repeat(50));
        close.push_str("NEEDLE2");
        close.push_str(&"c".repeat(500));
        let ranges = find_ci_ranges(&close, "needle");
        assert_eq!(merge_excerpt_ranges(&close, &ranges).len(), 1);
    }

    #[test]
    fn grep_offsets_stay_exact_after_turkish_i_and_eszett() {
        let mut s = "İ".repeat(250); // 2 bytes each in UTF-8, 3 bytes each when lowercased!
        s.push_str(&"ß".repeat(100));
        let expected_offset = s.len();
        s.push_str("PLUGIN.PUBLISH");
        s.push_str(&"é".repeat(250));
        let ranges = find_ci_ranges(&s, "plugin.publish");
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].0, expected_offset);
        assert_eq!(&s[ranges[0].0..ranges[0].1], "PLUGIN.PUBLISH");
        let art = artifact(&s);
        let (out, _) = slice_artifact(
            &art,
            &ParsedArtifactReadPayload {
                query: Some("plugin.publish".to_owned()),
                ..Default::default()
            },
        );
        assert!(out.contains("PLUGIN.PUBLISH"), "{out}");
        assert!(out.len() <= crate::state::ARTIFACT_READ_MAX_BYTES);
    }
}
