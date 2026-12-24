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
const MAX_SUMMARY_WORDS: u64 = 1_500;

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

/// Splits `transcript` into `(older, kept, recent)` using the single shared rule in
/// `monoharness_core::context::split_indices_for_compaction`: a turn starts only at its root
/// event, no tool call is ever separated from its result, and every person message of the
/// running turn (root + joined) stays verbatim in `kept`.
pub(super) fn split_transcript_for_compaction(
    transcript: &[ModelMessage],
    keep_recent_tokens: usize,
) -> TranscriptSplit {
    let safe = safe_cut_positions(transcript);
    let items: Vec<monoharness_core::context::CompactionItem> = transcript
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let meta = m.meta.as_ref();
            monoharness_core::context::CompactionItem {
                is_turn_root: meta.is_some_and(|x| x.is_turn_start),
                safe_before: safe[i],
                is_turn_message: meta.is_some_and(|x| x.is_turn_message),
                cost: msg_tokens(m),
            }
        })
        .collect();
    match monoharness_core::context::split_indices_for_compaction(&items, keep_recent_tokens) {
        Some(split) => TranscriptSplit {
            older: split
                .older
                .into_iter()
                .map(|i| transcript[i].clone())
                .collect(),
            kept: split
                .kept
                .into_iter()
                .map(|i| transcript[i].clone())
                .collect(),
            recent: transcript[split.recent_start..].to_vec(),
        },
        None => TranscriptSplit {
            older: Vec::new(),
            kept: Vec::new(),
            recent: transcript.to_vec(),
        },
    }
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

/// The most words a summary should have: it is read again with every step.
fn summary_words(context_window: Option<u64>) -> u64 {
    context_window
        .filter(|&w| w > 0)
        .map_or(MAX_SUMMARY_WORDS, |w| {
            (w / 40).clamp(200, MAX_SUMMARY_WORDS)
        })
}

/// True when the older part holds enough that no summary covers yet. Without that, every step of a
/// long turn would only write the summary of the summary again.
fn worth_a_summary(older: &[ModelMessage], context_window: Option<u64>) -> bool {
    let fresh: usize = older
        .iter()
        .filter(|m| {
            m.meta
                .as_ref()
                .is_none_or(|meta| meta.prior_source_ids.is_empty())
        })
        .map(msg_tokens)
        .sum();
    fresh > 0 && fresh as u64 >= context_window.unwrap_or(0) / 10
}

fn build_summary_request(base: &ModelRequest, source_text: String, max_words: u64) -> ModelRequest {
    let instructions = format!(
        "{SUMMARY_INSTRUCTIONS} Use at most {max_words} words: open work and decisions first, and only the outcome of what is finished."
    );
    ModelRequest {
        request_id: base.request_id,
        purpose: ModelPurpose::Consolidate,
        model: base.model.clone(),
        messages: vec![
            ModelMessage::text(MessageRole::System, instructions),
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
    context_window: Option<u64>,
    depth: usize,
    summarize: &mut dyn FnMut(&ModelRequest) -> Option<String>,
) -> Option<String> {
    if pieces.is_empty() || depth > MAX_SUMMARY_DEPTH {
        return None;
    }
    let words = summary_words(context_window);
    let joined = pieces.join("\n");
    let Some(budget) = summary_input_budget(context_window) else {
        return summarize(&build_summary_request(base, joined, words));
    };
    if estimate_prompt_tokens(&joined) <= budget || pieces.len() == 1 {
        return summarize(&build_summary_request(base, joined, words));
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
        return summarize(&build_summary_request(base, chunks.remove(0), words));
    }

    let mut partials: Vec<String> = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let partial = summarize(&build_summary_request(base, chunk, words))?;
        partials.push(partial);
    }
    summarize_text_in_pieces(base, partials, context_window, depth + 1, summarize)
}

/// Builds a compacted version of `req` by summarising older complete turns (or older finished
/// steps of a single long running turn) through `summarize`.
///
/// When `summarize` fails:
/// - If `!allow_cut_without_summary` and the uncompacted prompt still fits `context_window`,
///   returns `None` so the prompt is sent uncut and summarisation retries on the next step.
/// - Otherwise (prompt exceeds `context_window`, or provider rejected its length), drops the
///   older slice and appends the truncation note to the final "now" message.
pub(super) fn compact_request(
    req: &ModelRequest,
    keep_recent_tokens: usize,
    context_window: Option<u64>,
    allow_cut_without_summary: bool,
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

    let total_tokens: usize = req.messages.iter().map(msg_tokens).sum();
    let may_wait = !allow_cut_without_summary
        && context_window.is_some_and(|win| total_tokens <= win as usize);
    if may_wait && !worth_a_summary(&split.older, context_window) {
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
    let summary_text = summarize_text_in_pieces(req, pieces, context_window, 0, summarize);
    if summary_text.is_none() && may_wait {
        return None;
    }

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

/// Scales the recent-message keep budget down to at most 25% of `context_window` on small
/// windows so compaction can actually run (instead of refusing to cut because `20_000` exceeds
/// the whole window).
#[must_use]
pub(super) fn keep_recent_tokens_for_window(context_window: Option<u64>) -> usize {
    match context_window.filter(|&w| w > 0) {
        Some(win) => COMPACTION_KEEP_RECENT_TOKENS
            .min((win / 4) as usize)
            .max(256),
        None => COMPACTION_KEEP_RECENT_TOKENS,
    }
}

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
            is_turn_message: false,
            is_tool_call: false,
            is_tool_result: false,
            call_ref: None,
            prior_source_ids: Vec::new(),
        }
    }

    fn joined_meta(event_id: u64) -> TranscriptMessageMeta {
        TranscriptMessageMeta {
            event_ids: vec![EventId::new(event_id)],
            is_turn_start: false,
            is_turn_message: true,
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
            is_turn_message: false,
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
            is_turn_message: false,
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
    fn a_summary_is_not_written_again_without_news() {
        let summary = TranscriptMessageMeta {
            prior_source_ids: vec![EventId::new(1), EventId::new(2)],
            ..meta(3, false)
        };
        let older_step = |words: usize| {
            let text = "news ".repeat(words);
            vec![
                ModelMessage::with_meta(MessageRole::User, "old ".repeat(300), summary.clone()),
                ModelMessage::with_meta(MessageRole::User, "ask", meta(4, true)),
                ModelMessage::with_meta(MessageRole::Assistant, text, meta(5, false)),
                ModelMessage::with_meta(MessageRole::User, "next", meta(6, true)),
            ]
        };
        for (words, forced, expected) in [(5, false, 0), (400, false, 1), (5, true, 1)] {
            let mut calls = 0;
            let done = compact_request(
                &make_req(older_step(words)),
                4,
                Some(3_000),
                forced,
                &mut |request| {
                    calls += 1;
                    assert!(message_text(&request.messages[0]).contains("at most 200 words"));
                    Some("notes".to_owned())
                },
            );
            assert_eq!(
                (calls, done.is_some()),
                (expected, expected == 1),
                "{words} {forced}"
            );
        }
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
        let outcome = compact_request(&req, 4, Some(220), false, &mut |sreq| {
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
        let outcome = compact_request(&req, 4, None, true, &mut |_| None).expect("fallback ran");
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
        // A window that is not known counts as a common one; a huge one is not filled up.
        assert!(!needs_proactive_compaction(Some(100_000), None));
        assert!(needs_proactive_compaction(Some(103_000), None));
        assert!(needs_proactive_compaction(Some(160_001), Some(1_048_576)));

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
        let outcome = compact_request(&req, 2_000, Some(8_000), false, &mut |_| {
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

    #[test]
    fn joined_message_stays_with_root_across_compactions() {
        let mut msgs = vec![ModelMessage::with_meta(
            MessageRole::User,
            "FIRST REQUEST: write CHANGES.md",
            meta(1, true),
        )];
        let mut next = 2u64;
        for i in 0..20u64 {
            let r = format!("a{i}");
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                "call",
                call_meta(next, &r),
            ));
            next += 1;
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                "output ".repeat(50),
                result_meta(next, &r),
            ));
            next += 1;
        }
        let joined_id = next;
        msgs.push(ModelMessage::with_meta(
            MessageRole::User,
            "SECOND MESSAGE: also include module index",
            joined_meta(joined_id),
        ));
        next += 1;
        for i in 0..30u64 {
            let r = format!("b{i}");
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                "call",
                call_meta(next, &r),
            ));
            next += 1;
            msgs.push(ModelMessage::with_meta(
                MessageRole::User,
                "output ".repeat(50),
                result_meta(next, &r),
            ));
            next += 1;
        }
        let req1 = make_req(msgs);
        let c1 = compact_request(&req1, 800, Some(24_000), false, &mut |_| {
            Some("## Goal\nmodules\n## Decisions\n-\n## Facts (with event ids)\n-\n## Files and artifacts\n-\n## Open work\n-".to_owned())
        })
        .expect("first compaction");
        assert!(c1.kept_event_ids.contains(&EventId::new(1)));
        assert!(c1.kept_event_ids.contains(&EventId::new(joined_id)));
        assert!(
            c1.request
                .messages
                .iter()
                .any(|m| message_text(m).contains("write CHANGES.md"))
        );
        assert!(
            c1.request
                .messages
                .iter()
                .any(|m| message_text(m).contains("also include module index"))
        );
    }

    #[test]
    fn summary_failure_when_prompt_fits_returns_none_and_sends_uncut() {
        let req = make_req(vec![
            ModelMessage::with_meta(MessageRole::User, "oldest turn", meta(1, true)),
            ModelMessage::with_meta(MessageRole::Assistant, "oldest reply", meta(2, false)),
            ModelMessage::with_meta(MessageRole::User, "newest turn stays", meta(3, true)),
        ]);
        // Window is large enough that the uncompacted prompt fits; a failed summary must NOT cut.
        let outcome = compact_request(&req, 4, Some(24_000), false, &mut |_| None);
        assert!(
            outcome.is_none(),
            "when summary fails and prompt still fits context_window, must send uncut"
        );
    }
}
