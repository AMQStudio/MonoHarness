//! Transcript compaction: 80% window check, safe turn/in-turn split, chunked summary generation,
//! and retry on typed context-length errors.

use std::collections::BTreeSet;

use monoharness_core::ModelPurpose;
use monoharness_core::context::{
    COMPACTION_KEEP_RECENT_TOKENS, COMPACTION_THRESHOLD_DEN, COMPACTION_THRESHOLD_NUM,
    is_context_too_long_error, should_compact,
};
use monoharness_protocol::{EventId, PlaceId};
use monoharness_reason::model::{MessagePart, MessageRole, ModelMessage, ModelRequest};
use monoharness_reason::{
    ModelCallFailure, ProviderFailureClass, ResponseSchemaMode, estimate_prompt_tokens,
};

const SUMMARY_INSTRUCTIONS: &str = concat!(
    "Summarize the older part of this conversation into concise notes using these exact headings:\n",
    "## Goal\n",
    "## Decisions\n",
    "## Facts (with event ids)\n",
    "## Files and artifacts\n",
    "## Open work\n",
    "Preserve exact entities, dates, event ids, file paths, decisions, and unfinished items. ",
    "Do not invent facts or drop unresolved work."
);

const MAX_SUMMARY_DEPTH: usize = 4;

/// Compaction record produced during a model execution and persisted by the owner loop before
/// handling the model result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactedTranscript {
    pub place: PlaceId,
    pub source_event_ids: Vec<EventId>,
    pub kept_event_ids: Vec<EventId>,
    pub summary: Option<String>,
}

/// Output of [`compact_request`].
#[derive(Debug, Clone)]
pub(super) struct CompactionOutcome {
    pub request: ModelRequest,
    pub source_event_ids: Vec<EventId>,
    pub kept_event_ids: Vec<EventId>,
    pub summary: Option<String>,
}

/// Result of splitting a transcript into summarised `older`, verbatim `kept` (e.g. the running
/// turn's request when compacting inside a single long turn), and verbatim `recent` slices.
#[derive(Debug, Clone)]
pub(super) struct TranscriptSplit {
    pub older: Vec<ModelMessage>,
    pub kept: Vec<ModelMessage>,
    pub recent: Vec<ModelMessage>,
}

/// Returns `true` when the last measured prompt exceeds 80% of the route's `context_window`.
#[must_use]
pub(super) fn needs_proactive_compaction(
    last_prompt_tokens: Option<u64>,
    context_window: Option<u64>,
) -> bool {
    last_prompt_tokens.is_some_and(|tok| should_compact(tok as usize, context_window))
}

/// Returns `true` when a typed provider failure indicates the request exceeded context length.
#[must_use]
pub(super) fn is_length_rejection(failure: &ModelCallFailure) -> bool {
    is_context_too_long_error(
        failure.status_code,
        failure.class == ProviderFailureClass::InvalidRequest,
        &failure.detail,
    )
}

fn message_text(msg: &ModelMessage) -> String {
    msg.parts
        .iter()
        .filter_map(|p| match p {
            MessagePart::Text(t) => Some(t.as_str()),
            MessagePart::Attachment(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn msg_tokens(msg: &ModelMessage) -> usize {
    estimate_prompt_tokens(&message_text(msg))
}

/// Computes `safe[i] == true` iff no tool call is open immediately before `transcript[i]`.
fn safe_cut_positions(transcript: &[ModelMessage]) -> Vec<bool> {
    let mut open_refs: BTreeSet<String> = BTreeSet::new();
    let mut open_anon: usize = 0;
    let mut safe = Vec::with_capacity(transcript.len());
    for msg in transcript {
        safe.push(open_refs.is_empty() && open_anon == 0);
        if let Some(meta) = &msg.meta {
            if meta.is_tool_call {
                if let Some(ref r) = meta.call_ref {
                    open_refs.insert(r.clone());
                } else {
                    open_anon += 1;
                }
            } else if meta.is_tool_result {
                if let Some(ref r) = meta.call_ref {
                    open_refs.remove(r);
                } else {
                    open_anon = open_anon.saturating_sub(1);
                }
            }
        }
    }
    safe
}

/// Splits `transcript` into `(older, kept, recent)` strictly at safe boundaries (never
/// separating a tool call from its result, even if a user message arrived while a tool ran).
///
/// Earlier turns go first, keeping the running turn whole and as many turns before it as fit in
/// `keep_recent_tokens`. When the running turn is most of the prompt, or nothing precedes it,
/// its own older finished steps go too and its request stays word for word in `kept`.
pub(super) fn split_transcript_for_compaction(
    transcript: &[ModelMessage],
    keep_recent_tokens: usize,
) -> TranscriptSplit {
    let safe = safe_cut_positions(transcript);
    let turn_starts: Vec<usize> = transcript
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            (safe[i] && m.meta.as_ref().is_some_and(|meta| meta.is_turn_start)).then_some(i)
        })
        .collect();
    let split = turn_starts.last().and_then(|&running| {
        let before = || split_before_running_turn(transcript, &turn_starts, keep_recent_tokens);
        let inside = || split_inside_running_turn(transcript, &safe, running, keep_recent_tokens);
        let running_tokens = tokens_of(&transcript[running..]);
        // Dropping the earlier turns would then free too little.
        if running_tokens > keep_recent_tokens && running_tokens * 2 > tokens_of(transcript) {
            inside().or_else(before)
        } else {
            before().or_else(inside)
        }
    });
    split.unwrap_or_else(|| TranscriptSplit {
        older: Vec::new(),
        kept: Vec::new(),
        recent: transcript.to_vec(),
    })
}

fn tokens_of(messages: &[ModelMessage]) -> usize {
    messages.iter().map(msg_tokens).sum()
}

fn split_before_running_turn(
    transcript: &[ModelMessage],
    turn_starts: &[usize],
    keep_recent_tokens: usize,
) -> Option<TranscriptSplit> {
    let (&running, earlier) = turn_starts.split_last()?;
    let cut = earlier
        .iter()
        .rev()
        .copied()
        .take_while(|&start| tokens_of(&transcript[start..]) <= keep_recent_tokens)
        .last()
        .unwrap_or(running);
    (cut > 0).then(|| TranscriptSplit {
        older: transcript[..cut].to_vec(),
        kept: Vec::new(),
        recent: transcript[cut..].to_vec(),
    })
}

fn split_inside_running_turn(
    transcript: &[ModelMessage],
    safe: &[bool],
    request: usize,
    keep_recent_tokens: usize,
) -> Option<TranscriptSplit> {
    if tokens_of(transcript) <= keep_recent_tokens {
        return None;
    }
    let request_tokens = msg_tokens(&transcript[request]);
    let fits = |cut: usize| request_tokens + tokens_of(&transcript[cut..]) <= keep_recent_tokens;
    let cuts = || (request + 2..transcript.len()).filter(|&i| safe[i]);
    let cut = cuts().find(|&i| fits(i)).or_else(|| cuts().next_back())?;
    Some(TranscriptSplit {
        older: [&transcript[..request], &transcript[request + 1..cut]].concat(),
        kept: vec![transcript[request].clone()],
        recent: transcript[cut..].to_vec(),
    })
}

fn collect_event_ids(msgs: &[ModelMessage], include_prior_sources: bool) -> Vec<EventId> {
    let mut ids: Vec<EventId> = Vec::new();
    for msg in msgs {
        if let Some(meta) = &msg.meta {
            if include_prior_sources {
                ids.extend(meta.prior_source_ids.iter().copied());
            }
            ids.extend(meta.event_ids.iter().copied());
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn summary_input_budget(context_window: Option<u64>) -> Option<usize> {
    let win = context_window.filter(|&w| w > 0)?;
    let budget = u128::from(win) * u128::from(COMPACTION_THRESHOLD_NUM)
        / u128::from(COMPACTION_THRESHOLD_DEN);
    let inst_overhead = estimate_prompt_tokens(SUMMARY_INSTRUCTIONS);
    Some(
        usize::try_from(budget)
            .unwrap_or(usize::MAX)
            .saturating_sub(inst_overhead)
            .max(64),
    )
}

fn build_summary_request(base: &ModelRequest, source_text: String) -> ModelRequest {
    ModelRequest {
        request_id: base.request_id,
        purpose: ModelPurpose::Consolidate,
        model: base.model.clone(),
        messages: vec![
            ModelMessage::text(MessageRole::System, SUMMARY_INSTRUCTIONS),
            ModelMessage::text(MessageRole::User, source_text),
        ],
        response_schema: ResponseSchemaMode::None,
        parse_options: base.parse_options,
        timeout_ms: base.timeout_ms,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        conversation_id: base.conversation_id.clone(),
        extra_headers: base.extra_headers.clone(),
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    }
}

fn summarize_text_in_pieces(
    base: &ModelRequest,
    pieces: Vec<String>,
    input_budget_tokens: Option<usize>,
    depth: usize,
    summarize: &mut dyn FnMut(&ModelRequest) -> Option<String>,
) -> Option<String> {
    if pieces.is_empty() || depth > MAX_SUMMARY_DEPTH {
        return None;
    }
    let joined = pieces.join("\n");
    let Some(budget) = input_budget_tokens else {
        return summarize(&build_summary_request(base, joined));
    };
    if estimate_prompt_tokens(&joined) <= budget || pieces.len() == 1 {
        return summarize(&build_summary_request(base, joined));
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_tok = 0usize;
    for piece in pieces {
        let tok = estimate_prompt_tokens(&piece);
        if !current.is_empty() && current_tok.saturating_add(tok) > budget {
            chunks.push(std::mem::take(&mut current));
            current_tok = 0;
        }
        current.push_str(&piece);
        current.push('\n');
        current_tok = current_tok.saturating_add(tok);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.len() == 1 {
        return summarize(&build_summary_request(base, chunks.remove(0)));
    }

    let mut partials: Vec<String> = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let partial = summarize(&build_summary_request(base, chunk))?;
        partials.push(partial);
    }
    summarize_text_in_pieces(base, partials, input_budget_tokens, depth + 1, summarize)
}

/// Builds a compacted version of `req` by summarising older complete turns (or older finished
/// steps of a single long running turn) through `summarize`. On summary failure, drops the
/// oldest slice and appends the truncation note to the final "now" message.
pub(super) fn compact_request(
    req: &ModelRequest,
    keep_recent_tokens: usize,
    context_window: Option<u64>,
    summarize: &mut dyn FnMut(&ModelRequest) -> Option<String>,
) -> Option<CompactionOutcome> {
    if req.messages.len() <= 2 {
        return None;
    }
    let system = req.messages[0].clone();
    let now_msg = req.messages[req.messages.len() - 1].clone();
    let transcript = &req.messages[1..req.messages.len() - 1];
    let split = split_transcript_for_compaction(transcript, keep_recent_tokens);
    if split.older.is_empty() {
        return None;
    }

    let kept_event_ids = collect_event_ids(&split.kept, false);
    let mut source_event_ids = collect_event_ids(&split.older, true);
    source_event_ids.retain(|id| !kept_event_ids.contains(id));

    let pieces: Vec<String> = split
        .older
        .iter()
        .map(|msg| format!("{}: {}", msg.role.as_str(), message_text(msg)))
        .collect();
    let summary_text = summarize_text_in_pieces(
        req,
        pieces,
        summary_input_budget(context_window),
        0,
        summarize,
    );

    let mut messages = Vec::with_capacity(
        2 + split.kept.len() + split.recent.len() + usize::from(summary_text.is_some()),
    );
    messages.push(system);
    if let Some(ref summary) = summary_text {
        messages.push(ModelMessage::text(
            MessageRole::User,
            monoharness_reason::render_transcript_summary_block(summary),
        ));
    }
    messages.extend(split.kept);
    messages.extend(split.recent);

    let mut final_now = now_msg;
    if summary_text.is_none() {
        final_now.parts.push(MessagePart::Text(format!(
            "\n[NOTES]\n{}\n[/NOTES]",
            monoharness_core::context::NOTE_TRANSCRIPT_TRUNCATED
        )));
    }
    messages.push(final_now);

    let mut out = req.clone();
    out.messages = messages;
    Some(CompactionOutcome {
        request: out,
        source_event_ids,
        kept_event_ids,
        summary: summary_text,
    })
}

/// Default recent-message token budget kept verbatim during compaction.
pub(super) const DEFAULT_KEEP_RECENT_TOKENS: usize = COMPACTION_KEEP_RECENT_TOKENS;

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::EventId;
    use monoharness_reason::model::TranscriptMessageMeta;
    use monoharness_reason::{CallOutcome, ModelCallRecord, ParseOptions};

    fn meta(event_id: u64, is_turn_start: bool) -> TranscriptMessageMeta {
        TranscriptMessageMeta {
            event_ids: vec![EventId::new(event_id)],
            is_turn_start,
            is_tool_call: false,
            is_tool_result: false,
            call_ref: None,
            prior_source_ids: Vec::new(),
        }
    }

    fn call_meta(event_id: u64, call_ref: &str) -> TranscriptMessageMeta {
        TranscriptMessageMeta {
            event_ids: vec![EventId::new(event_id)],
            is_turn_start: false,
            is_tool_call: true,
            is_tool_result: false,
            call_ref: Some(call_ref.to_owned()),
            prior_source_ids: Vec::new(),
        }
    }

    fn result_meta(event_id: u64, call_ref: &str) -> TranscriptMessageMeta {
        TranscriptMessageMeta {
            event_ids: vec![EventId::new(event_id)],
            is_turn_start: false,
            is_tool_call: false,
            is_tool_result: true,
            call_ref: Some(call_ref.to_owned()),
            prior_source_ids: Vec::new(),
        }
    }

    fn make_req(transcript_msgs: Vec<ModelMessage>) -> ModelRequest {
        let mut messages = vec![ModelMessage::text(
            MessageRole::System,
            "[ANCHOR]\nMono\n[/ANCHOR]",
        )];
        messages.extend(transcript_msgs);
        messages.push(ModelMessage::text(
            MessageRole::User,
            "[TRIGGER]\nlatest question\n[/TRIGGER]",
        ));
        ModelRequest {
            request_id: EventId::new(1),
            purpose: ModelPurpose::Reason,
            model: "test-model".to_owned(),
            messages,
            response_schema: ResponseSchemaMode::None,
            parse_options: ParseOptions::default(),
            timeout_ms: 5_000,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            conversation_id: Some("web:test".to_owned()),
            extra_headers: Vec::new(),
            native_tools: Vec::new(),
            on_demand_tools: Vec::new(),
        }
    }

    fn failure(class: ProviderFailureClass, status: Option<u16>, detail: &str) -> ModelCallFailure {
        ModelCallFailure {
            class,
            record: Box::new(ModelCallRecord {
                request_id: EventId::new(1),
                purpose: ModelPurpose::Reason,
                provider: "scripted".to_owned(),
                model: "test-model".to_owned(),
                usage: None,
                latency_ms: 1,
                outcome: CallOutcome::Failed(class),
                strict_schema: false,
            }),
            status_code: status,
            failed_wake: None,
            detail: detail.to_owned(),
            raw_text: None,
        }
    }

    #[test]
    fn compaction_cuts_only_at_turn_start_and_keeps_running_turn_whole() {
        let transcript = vec![
            ModelMessage::with_meta(MessageRole::User, "turn 1 user request", meta(1, true)),
            ModelMessage::with_meta(MessageRole::Assistant, "turn 1 reply", meta(2, false)),
            ModelMessage::with_meta(MessageRole::User, "turn 2 user request", meta(3, true)),
            ModelMessage::with_meta(
                MessageRole::User,
                "[TOOL_CALL ref=c1 capability=workspace.read]\n{}\n[/TOOL_CALL]",
                call_meta(4, "c1"),
            ),
            ModelMessage::with_meta(
                MessageRole::User,
                "[TOOL_RESULT ref=c1 capability=workspace.read outcome=done]\nok\n[/TOOL_RESULT]",
                result_meta(5, "c1"),
            ),
        ];
        // Even with a tiny keep budget, the entire running turn (3, 4, 5) stays together.
        let split = split_transcript_for_compaction(&transcript, 1);
        assert_eq!(split.older.len(), 2);
        assert!(split.kept.is_empty());
        assert_eq!(split.recent.len(), 3);
        assert!(
            split.recent[0]
                .meta
                .as_ref()
                .is_some_and(|m| m.is_turn_start)
        );
        assert_eq!(
            split.recent[0].meta.as_ref().unwrap().event_ids,
            vec![EventId::new(3)]
        );
        assert_eq!(
            split.recent[1].meta.as_ref().unwrap().event_ids,
            vec![EventId::new(4)]
        );
        assert_eq!(
            split.recent[2].meta.as_ref().unwrap().event_ids,
            vec![EventId::new(5)]
        );
    }

    #[test]
    fn summary_call_has_no_output_cap_no_temperature_and_chunks_oversized_older() {
        let big = "detail ".repeat(80);
        let req = make_req(vec![
            ModelMessage::with_meta(MessageRole::User, format!("turn1 {big}"), meta(1, true)),
            ModelMessage::with_meta(
                MessageRole::Assistant,
                format!("reply1 {big}"),
                meta(2, false),
            ),
            ModelMessage::with_meta(MessageRole::User, "turn2 stays", meta(3, true)),
        ]);

        let mut seen = Vec::new();
        let outcome = compact_request(&req, 4, Some(220), &mut |sreq| {
            assert!(sreq.max_output_tokens.is_none());
            assert!(sreq.temperature.is_none());
            seen.push(sreq.clone());
            Some("## Goal\nchunked summary\n## Decisions\n-\n## Facts (with event ids)\n- ev1\n## Files and artifacts\n-\n## Open work\n-".to_owned())
        })
        .expect("compaction ran");

        assert!(
            seen.len() >= 3,
            "expected chunk calls + merge call, got {}",
            seen.len()
        );
        assert_eq!(
            outcome.source_event_ids,
            vec![EventId::new(1), EventId::new(2)]
        );
        assert!(
            outcome
                .summary
                .as_deref()
                .is_some_and(|s| s.contains("## Goal"))
        );
        assert!(
            outcome
                .request
                .messages
                .iter()
                .any(|m| message_text(m).contains("turn2 stays"))
        );
    }

    #[test]
    fn compaction_summary_failure_drops_oldest_and_marks_truncated() {
        let req = make_req(vec![
            ModelMessage::with_meta(MessageRole::User, "oldest turn", meta(1, true)),
            ModelMessage::with_meta(MessageRole::Assistant, "oldest reply", meta(2, false)),
            ModelMessage::with_meta(MessageRole::User, "newest turn stays", meta(3, true)),
        ]);
        let outcome = compact_request(&req, 4, None, &mut |_| None).expect("fallback ran");
        assert!(outcome.summary.is_none());
        assert_eq!(
            outcome.source_event_ids,
            vec![EventId::new(1), EventId::new(2)]
        );
        assert!(
            !outcome
                .request
                .messages
                .iter()
                .any(|m| message_text(m).contains("oldest turn"))
        );
        assert!(
            outcome
                .request
                .messages
                .iter()
                .any(|m| message_text(m).contains("newest turn stays"))
        );
        let now_text = message_text(outcome.request.messages.last().expect("now msg"));
        assert!(now_text.contains("transcript_truncated:"));
    }

    #[test]
    fn length_rejection_requires_typed_failure_and_known_code() {
        assert!(!needs_proactive_compaction(Some(80), Some(100)));
        assert!(needs_proactive_compaction(Some(81), Some(100)));
        assert!(!needs_proactive_compaction(Some(999_999), None));

        // Typed 400/413/InvalidRequest with known code -> true.
        assert!(is_length_rejection(&failure(
            ProviderFailureClass::InvalidRequest,
            Some(400),
            "context_length_exceeded: prompt is too long"
        )));
        assert!(is_length_rejection(&failure(
            ProviderFailureClass::Server,
            Some(413),
            "prompt_too_long"
        )));
        // Rate limits and bare phrases -> false.
        assert!(!is_length_rejection(&failure(
            ProviderFailureClass::RateLimit,
            Some(429),
            "rate limit exceeded: too many tokens per minute"
        )));
        assert!(!is_length_rejection(&failure(
            ProviderFailureClass::InvalidRequest,
            Some(400),
            "exceeds the maximum output tokens (max_tokens=1024)"
        )));
        assert!(!is_length_rejection(&failure(
            ProviderFailureClass::InvalidRequest,
            Some(400),
            "context window status check failed"
        )));
    }

    #[test]
    fn running_turn_with_200_tool_calls_compacts_keeping_request() {
        let mut msgs = vec![ModelMessage::with_meta(
            MessageRole::User,
            "original coding request: refactor auth",
            meta(1, true),
        )];
        let mut next_id = 2u64;
        for i in 0..200u64 {
            let r = format!("c{i}");
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                format!("[TOOL_CALL ref={r} capability=workspace.read]\n{{\"path\":\"f{i}.rs\"}}\n[/TOOL_CALL]"),
                call_meta(next_id, &r),
            ));
            next_id += 1;
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                format!(
                    "[TOOL_RESULT ref={r} capability=workspace.read outcome=done taint=untrusted]\n{}\n[/TOOL_RESULT]",
                    "code ".repeat(80)
                ),
                result_meta(next_id, &r),
            ));
            next_id += 1;
        }
        let req = make_req(msgs);
        let outcome = compact_request(&req, 2_000, Some(8_000), &mut |_| {
            Some("## Goal\nRefactor auth\n## Decisions\n-\n## Facts (with event ids)\n-\n## Files and artifacts\n-\n## Open work\n-".to_owned())
        })
        .expect("single long running turn must compact");
        assert!(outcome.summary.is_some());
        assert_eq!(outcome.kept_event_ids, vec![EventId::new(1)]);
        assert!(!outcome.source_event_ids.contains(&EventId::new(1)));
        let has_request = outcome
            .request
            .messages
            .iter()
            .any(|m| message_text(m).contains("original coding request: refactor auth"));
        assert!(has_request, "original request must stay verbatim");
        assert!(
            outcome.request.messages.len() < req.messages.len(),
            "compacted running turn must shrink"
        );
    }

    #[test]
    fn a_small_talk_before_a_long_running_turn_does_not_keep_it_whole() {
        let mut msgs = vec![
            ModelMessage::with_meta(MessageRole::User, "hi", meta(1, true)),
            ModelMessage::with_meta(MessageRole::Assistant, "hello", meta(2, false)),
            ModelMessage::with_meta(MessageRole::User, "refactor auth", meta(3, true)),
        ];
        for i in 0..60u64 {
            let r = format!("c{i}");
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                "call",
                call_meta(10 + 2 * i, &r),
            ));
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                "code ".repeat(80),
                result_meta(11 + 2 * i, &r),
            ));
        }
        let split = split_transcript_for_compaction(&msgs, 1_000);
        assert_eq!(collect_event_ids(&split.kept, false), vec![EventId::new(3)]);
        assert!(split.recent.iter().map(msg_tokens).sum::<usize>() <= 1_000);
    }

    #[test]
    fn cut_never_separates_call_percept_result() {
        let req = make_req(vec![
            ModelMessage::with_meta(MessageRole::User, "first task", meta(1, true)),
            ModelMessage::with_meta(
                MessageRole::User,
                "[TOOL_CALL ref=c1 capability=shell.exec]\n{\"cmd\":\"test\"}\n[/TOOL_CALL]",
                call_meta(2, "c1"),
            ),
            ModelMessage::with_meta(MessageRole::User, "btw keep this note", meta(3, true)),
            ModelMessage::with_meta(
                MessageRole::User,
                "[TOOL_RESULT ref=c1 capability=shell.exec outcome=done]\npassed\n[/TOOL_RESULT]",
                result_meta(4, "c1"),
            ),
        ]);
        let split = split_transcript_for_compaction(&req.messages[1..req.messages.len() - 1], 1);
        let recent_ids: Vec<u64> = split
            .recent
            .iter()
            .flat_map(|m| {
                m.meta
                    .as_ref()
                    .map(|x| x.event_ids.as_slice())
                    .unwrap_or(&[])
            })
            .map(|id| id.as_u64())
            .collect();
        assert!(
            !(recent_ids.contains(&4) && !recent_ids.contains(&2)),
            "cut separated tool call 2 from result 4: older={} recent_ids={recent_ids:?}",
            split.older.len()
        );
    }
}
