//! Detecting a speak-only reply that left work undone, and asking the model to continue.
use super::*;

/// `true` when a Reason step executed only `chat.speak` acts (private
/// `think` acts allowed): no tool/other act ran, so the step alone must not
/// be treated as turn completion when untouched work remains (the speak-only
/// continuation guard).
pub(super) fn output_is_speak_only(output: &ModelOutput) -> bool {
    let ModelOutput::ThoughtActs(parsed) = output else {
        return false;
    };
    if parsed.fallback_plain_text || parsed.acts.is_empty() {
        return false;
    }
    let mut saw_speak = false;
    for act in &parsed.acts {
        match act {
            monoharness_protocol::ThoughtAct::Think { .. } => {}
            monoharness_protocol::ThoughtAct::Act { capability_id, .. }
                if capability_id.as_str() == "chat.speak" =>
            {
                saw_speak = true;
            }
            _ => return false,
        }
    }
    saw_speak
}

/// Untouched-work signals visible in the current user turn: unresolved
/// `[attachment:` markers or staged `.uploads/` file references in the active
/// `[TRIGGER]` (ignoring system instructions and older conversation history).
pub(super) fn request_has_untouched_work(req: &monoharness_reason::ModelRequest) -> bool {
    req.messages
        .iter()
        .filter(|m| m.role == monoharness_reason::MessageRole::User)
        .flat_map(|m| &m.parts)
        .any(|part| match part {
            // Native multimodal bytes are already inline in the model's context;
            // only staged/unresolved file pointers require a tool read.
            MessagePart::Attachment(_) => false,
            MessagePart::Text(t) => {
                let scope = match t.find("[TRIGGER]") {
                    Some(idx) => &t[idx..],
                    None => t.as_str(),
                };
                scope.contains("[staged_workspace_file:")
                    || scope.contains(".uploads/")
                    || scope.contains("[attachment:")
            }
        })
}

/// Returns true when the wake offers at least one executable non-chat tool
/// AND the `[TRIGGER]` in the request is a fresh user input (not a tool receipt
/// or background completion wakeup) whose speak-only response appears to be an
/// unfinished holding preamble ("sebentar ya, sedang kubuatkan...") or an
/// unbacked completion claim ("berhasil disimpan") despite zero tools running.
pub(super) fn speak_only_requires_action_continuation(
    req: &monoharness_reason::ModelRequest,
    speak_texts: &[String],
) -> bool {
    if request_has_untouched_work(req) {
        return true;
    }
    let has_action_tools = req
        .native_tools
        .iter()
        .any(|d| d.capability_id != "chat.speak");
    let has_prompt_caps = !has_action_tools
        && req.messages.iter().flat_map(|m| &m.parts).any(|p| match p {
            MessagePart::Text(t) => {
                t.contains("artifact.write")
                    || t.contains("workspace.run")
                    || t.contains("system.schedule_manage")
                    || t.contains("system.config_set")
                    || t.contains("system.soul_manage")
                    || t.contains("skill.read")
            }
            MessagePart::Attachment(_) => false,
        });
    if !has_action_tools && !has_prompt_caps {
        return false;
    }
    // Only check fresh user turns — tool receipt / bg completion wakes carry
    // tool_receipt / bg_job_completed / schedule_fired markers in [TRIGGER].
    let is_fresh_user_wake = req.messages.iter().flat_map(|m| &m.parts).any(|p| match p {
        MessagePart::Text(t) => {
            if let Some(trig_start) = t.find("[TRIGGER]") {
                let trig = &t[trig_start..];
                !trig.contains("tool_receipt")
                    && !trig.contains("bg_job_completed")
                    && !trig.contains("schedule_fired")
                    && !trig.contains("capability_receipt")
            } else {
                false
            }
        }
        MessagePart::Attachment(_) => false,
    });
    if !is_fresh_user_wake {
        return false;
    }
    let combined = speak_texts.join(" ");
    let trimmed = combined.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let ends_ellipsis = trimmed.ends_with("...") || trimmed.ends_with('…');
    let holding_markers = [
        "sebentar",
        "tunggu sebentar",
        "mohon tunggu",
        "sedang saya",
        "sedang ku",
        "sedang kusiapkan",
        "kubuatkan",
        "saya cek",
        "saya baca",
        "saya jalankan",
        "saya simpan",
        "saya buatkan",
        "akan saya",
        "mari saya",
        "one moment",
        "just a moment",
        "hang on",
        "hold on",
        "let me ",
        "i'll ",
        "i will ",
        "checking ",
        "reading ",
        "working on",
    ];
    let unbacked_claim_markers = [
        "berhasil disimpan",
        "sudah saya simpan",
        "sudah disimpan",
        "sudah dijadwalkan",
        "berhasil dijadwalkan",
        "berhasil dibuat",
        "artifact saved",
        "saved as an artifact",
        "successfully scheduled",
    ];
    let looks_holding = trimmed.len() <= 320
        && (ends_ellipsis || holding_markers.iter().any(|m| lower.contains(m)));
    let looks_unbacked_claim =
        trimmed.len() <= 480 && unbacked_claim_markers.iter().any(|m| lower.contains(m));
    looks_holding || looks_unbacked_claim
}

/// Visible `chat.speak` payload texts of a model output (lossy UTF-8).
pub(super) fn output_speak_texts(output: &ModelOutput) -> Vec<String> {
    let ModelOutput::ThoughtActs(parsed) = output else {
        return Vec::new();
    };
    parsed
        .acts
        .iter()
        .filter_map(|act| match act {
            monoharness_protocol::ThoughtAct::Act {
                capability_id,
                payload,
                ..
            } if capability_id.as_str() == "chat.speak" => {
                Some(String::from_utf8_lossy(payload.as_bytes()).into_owned())
            }
            _ => None,
        })
        .collect()
}

/// Builds a speak-only continuation reprompt (mirrors the repair
/// pattern): replay the preamble as assistant text, then order tool calls
/// now. Applied at most twice per wake by `invoke_target_with_repair`.
pub(super) fn build_speak_only_continuation_request(
    req: &monoharness_reason::ModelRequest,
    first_ok: &ModelCallSuccess,
    remaining_ms: u64,
) -> monoharness_reason::ModelRequest {
    let mut continuation = req.clone();
    continuation.timeout_ms = remaining_ms;
    let speak_text = output_speak_texts(&first_ok.output)
        .into_iter()
        .next()
        .unwrap_or_default();
    let assistant_text = if speak_text.trim().is_empty() {
        truncate_utf8(&first_ok.raw_text, 4096).to_owned()
    } else {
        truncate_utf8(&speak_text, 4096).to_owned()
    };
    continuation
        .messages
        .push(monoharness_reason::ModelMessage::text(
            monoharness_reason::MessageRole::Assistant,
            assistant_text,
        ));
    continuation.messages.push(monoharness_reason::ModelMessage::text(
        monoharness_reason::MessageRole::User,
        "Your previous reply only spoke to the user and called no tools, but this turn still has untouched work: the task you just promised has not been started with any tool call yet (this includes attached or staged files no tool has read). Do not end the turn on a preamble. Call tools as tools NOW to start that work, then continue the turn until the work is actually done.",
    ));
    continuation
}
