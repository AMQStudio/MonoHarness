//! Append-only transcript prefix and natural-role dialect tests.

use monoharness_core::{
    ContextPlan, ContextSegment, ContextSlotKind, MemoryBasis, ModelPurpose, TrustSegmentKind,
};
use monoharness_protocol::{ActorId, EventId, OriginActor, PlaceId, Taint, Time};
use monoharness_reason::{MessageRole, RenderExtras, render_context_plan_for_purpose};

fn seg(id: u64, label: &str, actor: &str, taint: Taint, ms: u64) -> ContextSegment {
    let seg_kind = if taint == Taint::Trusted {
        TrustSegmentKind::Trusted
    } else {
        TrustSegmentKind::UntrustedQuoted
    };
    ContextSegment {
        slot: ContextSlotKind::Transcript,
        segment_kind: seg_kind,
        event_id: Some(EventId::new(id)),
        place: Some(PlaceId::new("web:soul")),
        origin_actor: OriginActor::new(ActorId::new(actor)),
        taint,
        timestamp_ms: Some(Time::from_millis(ms)),
        basis: Some(MemoryBasis::Observed),
        recollection: None,
        is_gist: false,
        superseded_by: None,
        attachments: Vec::new(),
        estimated_bytes: 128,
        is_reference_only: false,
        label: label.to_owned(),
    }
}

fn base_plan(now_ms: u64, trigger_id: u64, transcript: Vec<ContextSegment>) -> ContextPlan {
    let mut plan = ContextPlan {
        place: Some(PlaceId::new("web:soul")),
        trigger_event_id: Some(EventId::new(trigger_id)),
        ..ContextPlan::default()
    };
    plan.sections.now_ms = Time::from_millis(now_ms);
    plan.sections.transcript = transcript;
    plan.sections.trigger = Some(seg(trigger_id, "trigger", "owner", Taint::Trusted, now_ms));
    plan
}

fn extras_with(items: &[(u64, &str)]) -> RenderExtras {
    let mut extras = RenderExtras {
        native_tool_calling: true,
        timezone: Some("Asia/Jakarta".to_owned()),
        ..RenderExtras::default()
    };
    for &(id, text) in items {
        extras
            .event_payloads
            .insert(EventId::new(id), text.to_owned());
    }
    extras
}

fn request_prefix_bytes(req: &monoharness_reason::ModelRequest) -> Vec<(MessageRole, String)> {
    // Everything before the final volatile "now" message.
    assert!(req.messages.len() >= 2, "must have system + now");
    req.messages[..req.messages.len() - 1]
        .iter()
        .map(|m| {
            let text = m
                .parts
                .iter()
                .filter_map(|p| match p {
                    monoharness_reason::MessagePart::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<String>();
            (m.role, text)
        })
        .collect()
}

#[test]
fn transcript_is_append_only() {
    // Simulate three user messages and two tool steps in one conversation.
    let all_payloads = [
        (1, "first user message"),
        (2, "Let me check that file."),
        (3, r#"{"path":"a.txt"}"#),
        (4, "file contents alpha"),
        (5, "second user message"),
        (6, r#"{"path":"b.txt"}"#),
        (7, "file contents beta"),
        (8, "Done — both files read."),
        (9, "third user message"),
    ];
    let extras = extras_with(&all_payloads);

    let steps = [
        // Request 1: msg 1 as trigger, empty transcript.
        base_plan(1_000, 1, vec![]),
        // Request 2 (tool step 1): msg 1 + assistant preamble/tool call + receipt 1.
        base_plan(
            2_000,
            4,
            vec![
                seg(1, "transcript_user", "owner", Taint::Trusted, 1_000),
                seg(2, "transcript_assistant", "soul", Taint::Trusted, 1_200),
                seg(3, "transcript_assistant", "soul", Taint::Trusted, 1_300),
                seg(4, "transcript_tool_result", "body", Taint::Untrusted, 1_500),
            ],
        ),
        // Request 3: msg 2 arrives.
        base_plan(
            3_000,
            5,
            vec![
                seg(1, "transcript_user", "owner", Taint::Trusted, 1_000),
                seg(2, "transcript_assistant", "soul", Taint::Trusted, 1_200),
                seg(3, "transcript_assistant", "soul", Taint::Trusted, 1_300),
                seg(4, "transcript_tool_result", "body", Taint::Untrusted, 1_500),
            ],
        ),
        // Request 4 (tool step 2): msg 2 + tool call 2 + receipt 2.
        base_plan(
            4_000,
            7,
            vec![
                seg(1, "transcript_user", "owner", Taint::Trusted, 1_000),
                seg(2, "transcript_assistant", "soul", Taint::Trusted, 1_200),
                seg(3, "transcript_assistant", "soul", Taint::Trusted, 1_300),
                seg(4, "transcript_tool_result", "body", Taint::Untrusted, 1_500),
                seg(5, "transcript_user", "owner", Taint::Trusted, 3_000),
                seg(6, "transcript_assistant", "soul", Taint::Trusted, 3_200),
                seg(7, "transcript_tool_result", "body", Taint::Untrusted, 3_500),
            ],
        ),
        // Request 5: msg 3 arrives after final reply.
        base_plan(
            5_000,
            9,
            vec![
                seg(1, "transcript_user", "owner", Taint::Trusted, 1_000),
                seg(2, "transcript_assistant", "soul", Taint::Trusted, 1_200),
                seg(3, "transcript_assistant", "soul", Taint::Trusted, 1_300),
                seg(4, "transcript_tool_result", "body", Taint::Untrusted, 1_500),
                seg(5, "transcript_user", "owner", Taint::Trusted, 3_000),
                seg(6, "transcript_assistant", "soul", Taint::Trusted, 3_200),
                seg(7, "transcript_tool_result", "body", Taint::Untrusted, 3_500),
                seg(8, "transcript_assistant", "soul", Taint::Trusted, 4_200),
            ],
        ),
    ];

    let requests: Vec<_> = steps
        .iter()
        .enumerate()
        .map(|(i, plan)| {
            render_context_plan_for_purpose(plan, &extras, ModelPurpose::Reason).into_model_request(
                EventId::new(i as u64 + 1),
                ModelPurpose::Reason,
                "m",
                vec![],
            )
        })
        .collect();

    for pair in requests.windows(2) {
        let p0 = request_prefix_bytes(&pair[0]);
        let p1 = request_prefix_bytes(&pair[1]);
        assert!(
            p1.len() >= p0.len(),
            "prefix shrank from {} to {} messages",
            p0.len(),
            p1.len()
        );
        assert_eq!(
            &p1[..p0.len()],
            p0.as_slice(),
            "request N prefix (stable + transcript) must be a byte-identical prefix of request N+1"
        );
    }

    // Verify natural role order in the final request:
    // System, User, Assistant, Assistant, User(tool result), User, Assistant, User(tool result), Assistant, User(now).
    let roles: Vec<MessageRole> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .map(|m| m.role)
        .collect();
    assert_eq!(
        roles,
        vec![
            MessageRole::System,
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::Assistant,
            MessageRole::User,
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::User,
        ]
    );

    // Verify no legacy [WORKING_SET] or [PLACE_TAIL] headers remain.
    let rendered =
        render_context_plan_for_purpose(steps.last().unwrap(), &extras, ModelPurpose::Reason);
    assert!(!rendered.full_prompt.contains("[WORKING_SET]"));
    assert!(!rendered.full_prompt.contains("[PLACE_TAIL]"));
}

#[test]
fn dialect_preserves_transcript_roles_and_now_last() {
    let extras = extras_with(&[
        (1, "hello"),
        (2, "hi there!"),
        (3, "summary of earlier turn"),
        (4, "what next?"),
    ]);
    let mut plan = base_plan(
        2_000,
        4,
        vec![
            seg(3, "transcript_summary", "soul", Taint::Trusted, 500),
            seg(1, "transcript_user", "owner", Taint::Trusted, 1_000),
            seg(2, "transcript_assistant", "soul", Taint::Trusted, 1_500),
        ],
    );
    plan.sections.turn_restarted = true;
    let rendered = render_context_plan_for_purpose(&plan, &extras, ModelPurpose::Reason);
    let req = rendered.into_model_request(EventId::new(4), ModelPurpose::Reason, "m", vec![]);

    // Stable -> summary(User) -> user(User) -> assistant(Assistant) -> now(User).
    assert_eq!(req.messages.len(), 5);
    assert_eq!(req.messages[0].role, MessageRole::System);
    assert_eq!(req.messages[1].role, MessageRole::User);
    assert_eq!(req.messages[2].role, MessageRole::User);
    assert_eq!(req.messages[3].role, MessageRole::Assistant);
    assert_eq!(req.messages[4].role, MessageRole::User);

    let now_text = match &req.messages[4].parts[0] {
        monoharness_reason::MessagePart::Text(t) => t.as_str(),
        _ => "",
    };
    assert!(
        now_text.contains("[NOTES]"),
        "restart note belongs in [NOTES] inside Now"
    );
    assert!(
        now_text.contains("restart:"),
        "restart note missing from [NOTES]"
    );
    assert!(
        rendered.transcript[0]
            .content
            .contains("[TRANSCRIPT_SUMMARY]")
    );
    assert!(
        rendered.transcript[0]
            .content
            .contains("summary of earlier turn")
    );
    assert_eq!(rendered.transcript[2].content, "hi there!");
}

#[test]
fn tool_calls_are_runtime_records_and_speech_is_plain_assistant_text() {
    let mut extras = extras_with(&[
        (1, "Check a.rs and b.rs."),
        (2, r#"{"text":"I will read both files now."}"#),
        (3, r#"{"path":"a.rs"}"#),
        (4, r#"{"path":"b.rs"}"#),
        (5, "fn a() {}"),
        (6, "fn b() {}"),
        (7, "Now summarize."),
    ]);
    for (id, action_id, cap, outcome) in [
        (3, "call-1", "workspace.read", None),
        (4, "call-2", "workspace.read", None),
        (5, "call-1", "workspace.read", Some("done")),
        (6, "call-2", "workspace.read", Some("done")),
    ] {
        extras.event_meta.insert(
            EventId::new(id),
            monoharness_reason::EventTranscriptMeta {
                action_id: Some(action_id.to_owned()),
                capability_id: Some(cap.to_owned()),
                outcome: outcome.map(ToOwned::to_owned),
                reason_code: None,
                prior_source_ids: Vec::new(),
            },
        );
    }
    let plan = base_plan(
        2_000,
        7,
        vec![
            seg(1, "transcript_user", "owner", Taint::Trusted, 1_000),
            seg(2, "transcript_assistant", "soul", Taint::Trusted, 1_100),
            seg(3, "transcript_tool_call", "soul", Taint::Trusted, 1_200),
            seg(4, "transcript_tool_call", "soul", Taint::Trusted, 1_210),
            seg(5, "transcript_tool_result", "body", Taint::Untrusted, 1_300),
            seg(6, "transcript_tool_result", "body", Taint::Untrusted, 1_310),
        ],
    );
    let rendered = render_context_plan_for_purpose(&plan, &extras, ModelPurpose::Reason);
    let req = rendered.into_model_request(EventId::new(7), ModelPurpose::Reason, "m", vec![]);
    // Speech is plain assistant text (no JSON envelope).
    assert_eq!(req.messages[2].role, MessageRole::Assistant);
    assert_eq!(
        rendered.transcript[1].content,
        "I will read both files now."
    );
    // Tool calls and results are runtime records (MessageRole::User), sharing the same ref.
    assert_eq!(req.messages[3].role, MessageRole::User);
    assert_eq!(req.messages[4].role, MessageRole::User);
    assert!(
        rendered.transcript[2]
            .content
            .contains("[TOOL_CALL ref=call-1 capability=workspace.read]"),
        "got: {}",
        rendered.transcript[2].content
    );
    assert!(
        rendered.transcript[0].content.contains("by=owner"),
        "user message must keep by= attribution: {}",
        rendered.transcript[0].content
    );
    assert!(
        rendered.transcript[4].content.contains(
            "[TOOL_RESULT ref=call-1 capability=workspace.read outcome=done taint=untrusted]"
        ),
        "got: {}",
        rendered.transcript[4].content
    );
    // Print sample for review example (visible under --nocapture).
    for (i, msg) in rendered.transcript.iter().enumerate() {
        println!("--- [{i}] role={:?} ---\n{}", msg.role, msg.content);
    }
}
