//! Turn failures: classifying provider, admission and runtime errors into the error the web client shows.
use super::*;
use monoharness_gateway::http_status_in;

/// Structured turn failure surfaced to the web client (never a bare message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TurnError {
    pub(super) code: String,
    pub(super) message: String,
    pub(super) detail: String,
    pub(super) upstream_status: Option<u16>,
}

impl TurnError {
    pub(super) fn new(
        code: &str,
        message: impl Into<String>,
        detail: impl Into<String>,
        upstream_status: Option<u16>,
    ) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            detail: detail.into(),
            upstream_status,
        }
    }

    /// Names the last error of the tools in the message for the user.
    pub(super) fn with_last_error(mut self, error: &str) -> Self {
        let line = error.split_whitespace().collect::<Vec<_>>().join(" ");
        let line: String = line.chars().take(200).collect();
        if !line.is_empty() {
            self.message = format!("{} Last error: {line}", self.message);
            self.detail = format!("{}: {line}", self.detail);
        }
        self
    }

    pub(super) fn empty_reply(place: String) -> Self {
        Self::new(
            "empty_reply",
            "The assistant did not produce a reply. Check Settings \u{2192} Models for details.",
            format!(
                "no chat.speak action, failure, refusal, or withheld event was recorded for this turn at {place}"
            ),
            None,
        )
    }

    pub(super) fn payload(&self) -> Value {
        let mut obj = json!({
            "type": "error",
            "code": self.code,
            "message": self.message,
            "user_message": self.message,
            "detail": self.detail,
            "technical_detail": self.detail,
        });
        if let Some(status) = self.upstream_status {
            obj["upstream_status"] = json!(status);
        }
        obj
    }

    /// Enriches daily budget exhaustion errors with the owner's language and UTC reset time.
    pub(super) fn localize_for_owner(&mut self, owner: &GatewayOwner) {
        if !matches!(
            self.code.as_str(),
            "daily_token_budget_exhausted" | "budget_exhausted"
        ) {
            return;
        }
        let cfg = owner.config_snapshot();
        let now_ms = owner.handle().clock().now().as_millis();
        let (used, limit) = owner
            .handle()
            .budget()
            .snapshot(owner.handle().clock().now());
        let (reset_iso, reset_local) =
            monoharness_gateway::notices::format_budget_reset(now_ms, &cfg.soul.timezone);
        self.message = monoharness_gateway::notices::render_budget_exhausted_owner(
            &cfg.soul.language,
            used,
            limit.unwrap_or(used),
            &reset_local,
        );
        if !self.detail.contains("reset_at ") {
            self.detail = format!("{} reset_at {reset_iso}", self.detail);
        }
    }

    /// Records the failure in the runlog so System & Status mirrors it.
    pub(super) fn record(&self, owner: &GatewayOwner, place: &str) {
        owner.runlog().warn(
            "web.chat",
            &format!(
                "chat turn failed at {place} [{}]: {}",
                self.code, self.detail
            ),
        );
    }
}

/// Maps a gateway admin error from turn submission into a structured
/// turn error, preserving the exact underlying message as `detail`.
pub(super) fn turn_error_from_admin(e: &AdminError) -> TurnError {
    let detail = format!("admin error {}: {}", e.code, e.message);
    match e.code {
        -32602 => TurnError::new(
            "invalid_request",
            "The request was rejected as invalid.",
            detail,
            None,
        ),
        -32601 => TurnError::new(
            "not_found",
            "The requested soul or place was not found.",
            detail,
            None,
        ),
        _ => classify_turn_error(&detail),
    }
}

/// The guardrails stopped asking because earlier questions have no answer.
fn unanswered_questions(detail: impl Into<String>) -> TurnError {
    TurnError::new(
        "unanswered_questions",
        "Earlier requests for approval have no answer yet.",
        detail,
        None,
    )
}

/// Classifies a free-text failure detail into a structured turn error.
pub(super) fn classify_turn_error(detail: &str) -> TurnError {
    let lower = detail.to_ascii_lowercase();
    let status = http_status_in(detail);
    let has = |needle: &str| lower.contains(needle);
    // Checked first: some providers answer an empty balance with the status of a rate limit.
    if status == Some(402) || has("insufficient_quota") || has("insufficient balance") {
        TurnError::new(
            "provider_no_credit",
            "The AI provider account has no credit left.",
            detail,
            status.or(Some(402)),
        )
    } else if has("rate_limit")
        || has("rate limit")
        || status == Some(429)
        || has("too many requests")
    {
        TurnError::new(
            "rate_limited",
            "The AI provider rate-limited the request. Wait a moment and try again.",
            detail,
            status.or(Some(429)),
        )
    } else if has("authentication")
        || has("unauthorized")
        || has("invalid api key")
        || has("invalid_api_key")
        || status == Some(401)
    {
        TurnError::new(
            "provider_auth_failed",
            "The AI provider rejected the configured credentials. Check the API key in Settings \u{2192} Models.",
            detail,
            status.or(Some(401)),
        )
    } else if status == Some(403) || has("forbidden") || has("permission denied") {
        TurnError::new(
            "provider_forbidden",
            "The AI provider refused access (403). Check the API key and model permissions.",
            detail,
            status.or(Some(403)),
        )
    } else if status == Some(404)
        || has("model not found")
        || (has("model") && has("not found"))
        || has("unknown model")
    {
        TurnError::new(
            "model_not_found",
            "The configured model was not found at the provider. Pick another model in Settings \u{2192} Models.",
            detail,
            status.or(Some(404)),
        )
    } else if has("timeout") || has("timed out") || has("deadline") {
        TurnError::new(
            "provider_timeout",
            "The AI provider timed out before answering. Try again.",
            detail,
            status,
        )
    } else if has("invalid_output")
        || has("failed_wake")
        || has("unreadable")
        || has("invalid output")
    {
        TurnError::new(
            "invalid_model_output",
            "The AI provider returned an unreadable response, so nothing could be delivered.",
            detail,
            status,
        )
    } else if has("oversight") {
        unanswered_questions(detail)
    } else if has("budget") {
        TurnError::new(
            "budget_exhausted",
            "The daily model budget is exhausted. Raise it in Settings or wait for the reset.",
            detail,
            status,
        )
    } else if has("cancelled") || has("canceled") {
        TurnError::new(
            "turn_cancelled",
            "The turn was cancelled before a reply was produced.",
            detail,
            status,
        )
    } else if has("final_delivery_failed") || has("delivery_refused") || has("delivery refused") {
        TurnError::new(
            "delivery_refused",
            "The reply was produced but delivery was refused.",
            detail,
            status,
        )
    } else if has("error sending request")
        || has("connection refused")
        || has("connection reset")
        || has("connection closed")
        || has("unexpected eof")
    {
        TurnError::new(
            "provider_connection_failed",
            "The connection to the AI provider was interrupted. Retry to continue.",
            detail,
            status,
        )
    } else if has("repeated_refusal") {
        TurnError::new(
            "action_refused",
            "A safety rule blocked this action twice, so the assistant stopped instead of retrying. Approve it or rephrase the request.",
            detail,
            status,
        )
    } else if has("restart_loop") {
        TurnError::new(
            "restart_loop",
            "The app restarted twice during this turn without any progress, so the turn was stopped. Send the message again to retry.",
            detail,
            status,
        )
    } else if has("no_progress") {
        TurnError::new(
            "no_progress",
            "The assistant kept repeating the same step without making progress, so it stopped. Try again or explain it differently.",
            detail,
            status,
        )
    } else if has("no connected body") || has("unknown_place") || has("owns target place") {
        TurnError::new(
            "place_not_routed",
            "No body is connected for this conversation place, so the reply could not be delivered.",
            detail,
            status,
        )
    } else if has("capability_not_supported") || has("does not support") || has("not supported") {
        TurnError::new(
            "capability_not_supported",
            "No connected body supports delivering this reply at this place.",
            detail,
            status,
        )
    } else if matches!(status, Some(400 | 422)) {
        TurnError::new(
            "request_rejected",
            "The AI provider did not accept the request. Another model may.",
            detail,
            status,
        )
    } else if status.is_some_and(|s| s >= 500)
        || has("upstream")
        || has("server error")
        || has("model call failed (server")
    {
        TurnError::new(
            "upstream_error",
            "The AI provider failed with a server error. Try again shortly.",
            detail,
            status,
        )
    } else {
        TurnError::new(
            "turn_failed",
            "The assistant could not generate a response.",
            detail,
            status,
        )
    }
}

/// A string detail field of an event, or `""` when it is missing.
fn detail_str<'a>(ev: &'a Value, key: &str) -> &'a str {
    detail_field(ev, key).and_then(Value::as_str).unwrap_or("")
}

/// Extracts the structured cause of a silent turn from its event window:
/// model failure, refused/failed delivery receipt, door refusal, or a
/// withheld/silent decision. Place matching follows `caused_by` so
/// mis-addressed actions still attribute their receipts to this turn.
pub(super) fn extract_turn_error(events: &[Value], place: &str) -> Option<TurnError> {
    let triggers: std::collections::HashSet<u64> = events
        .iter()
        .filter(|ev| {
            event_place(ev) == place && matches!(event_kind(ev).as_str(), "percept" | "thought")
        })
        .map(event_id_value)
        .filter(|id| *id != 0)
        .collect();
    let mut action_caps: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for ev in events {
        if event_kind(ev).eq_ignore_ascii_case("action")
            && let Some(aid) = detail_field(ev, "action_id").and_then(Value::as_str)
            && let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
        {
            action_caps.insert(aid.to_owned(), cap.to_owned());
        }
    }
    let belongs = |ev: &Value| {
        event_place(ev) == place
            || event_place(ev).is_empty()
            || (!triggers.is_empty() && event_caused_by(ev).iter().any(|id| triggers.contains(id)))
    };
    for ev in events.iter().rev() {
        if !belongs(ev) {
            continue;
        }
        let kind = event_kind(ev).to_ascii_lowercase();
        match kind.as_str() {
            "failure" => {
                let Some(detail) = detail_field(ev, "detail")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        ev.get("payload").and_then(|p| {
                            let text = value_text(p);
                            (!text.trim().is_empty()).then_some(text)
                        })
                    })
                else {
                    continue;
                };
                let component = detail_str(ev, "component");
                let combined = if component.is_empty() {
                    detail.clone()
                } else {
                    format!("{component}: {detail}")
                };
                return Some(classify_turn_error(&combined));
            }
            "receipt" => {
                let outcome = detail_str(ev, "outcome");
                if !outcome.eq_ignore_ascii_case("refused")
                    && !outcome.eq_ignore_ascii_case("failed")
                {
                    continue;
                }
                let action_id = detail_str(ev, "action_id");
                let cap_id = action_caps
                    .get(action_id)
                    .map(String::as_str)
                    .or_else(|| detail_field(ev, "capability_id").and_then(Value::as_str))
                    .unwrap_or("");
                let reason_code = detail_str(ev, "reason_code");
                let reason_detail = detail_str(ev, "detail");
                let detail = match (reason_code.is_empty(), reason_detail.is_empty()) {
                    (true, true) => format!("delivery receipt outcome: {outcome}"),
                    (false, true) => reason_code.to_owned(),
                    (true, false) => reason_detail.to_owned(),
                    (false, false) => format!("{reason_code}: {reason_detail}"),
                };
                if !cap_id.is_empty() && cap_id != "chat.speak" {
                    let err = if reason_code == "tool_loop_brake" {
                        TurnError::new(
                            "doom_loop",
                            "Stopped repeating failing tool calls so you can review or adjust the approach.",
                            detail,
                            None,
                        )
                    } else {
                        TurnError::new(
                            "tool_failed",
                            format!("Tool '{cap_id}' failed during execution."),
                            detail,
                            None,
                        )
                    };
                    return Some(err);
                }
                let err = match reason_code {
                    "ERR_UNKNOWN_PLACE" => TurnError::new(
                        "place_not_routed",
                        "No body is connected for this conversation place, so the reply could not be delivered.",
                        detail,
                        None,
                    ),
                    "ERR_CAPABILITY_NOT_SUPPORTED" => TurnError::new(
                        "capability_not_supported",
                        "No connected body supports delivering this reply at this place.",
                        detail,
                        None,
                    ),
                    _ => TurnError::new(
                        "delivery_refused",
                        "The reply was produced but delivery was refused.",
                        detail,
                        None,
                    ),
                };
                return Some(err);
            }
            "doorverdict" | "door_verdict" => {
                let verdict = detail_str(ev, "verdict");
                if !verdict.to_ascii_lowercase().starts_with("refuse") {
                    continue;
                }
                let rule = detail_str(ev, "rule");
                let detail = if rule.is_empty() {
                    verdict.to_owned()
                } else {
                    format!("{rule}: {verdict}")
                };
                if verdict.contains("oversight") {
                    return Some(unanswered_questions(detail));
                }
                if verdict.contains("budget_exhausted") {
                    return Some(TurnError::new(
                        "daily_token_budget_exhausted",
                        "Daily token budget reached. Raise your daily budget in Settings or wait for the daily reset.",
                        detail,
                        None,
                    ));
                }
                return Some(TurnError::new(
                    "door_refused",
                    "Action blocked by safety policy.",
                    detail,
                    None,
                ));
            }
            "withheld" => {
                let reason = detail_field(ev, "reason")
                    .and_then(Value::as_str)
                    .unwrap_or("withheld");
                if reason == "premature_speak_with_pending_tool" {
                    continue;
                }
                if reason == "daily_token_budget_exhausted" || reason == "budget_exhausted" {
                    return Some(TurnError::new(
                        "daily_token_budget_exhausted",
                        "Daily token budget reached. Raise your daily budget in Settings or wait for the daily reset.",
                        "daily_token_budget_exhausted",
                        None,
                    ));
                }
                return Some(TurnError::new(
                    "reply_withheld",
                    format!("The assistant withheld its reply ({reason})."),
                    reason.to_owned(),
                    None,
                ));
            }
            "verdict" if detail_str(ev, "label") == "turn.failed" => {
                let reason = ev
                    .get("payload")
                    .and_then(|p| serde_json::from_str::<Value>(&value_text(p)).ok())
                    .and_then(|v| {
                        v.get("reason")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_default();
                if reason == "daily_token_budget_exhausted" || reason == "budget_exhausted" {
                    return Some(TurnError::new(
                        "daily_token_budget_exhausted",
                        "Daily token budget reached. Raise your daily budget in Settings or wait for the daily reset.",
                        reason,
                        None,
                    ));
                }
                continue;
            }
            "decision" => {
                let outcome = detail_str(ev, "outcome");
                if outcome.eq_ignore_ascii_case("silent") {
                    return Some(TurnError::new(
                        "empty_reply",
                        "The assistant chose not to reply to this message.",
                        "decision outcome: silent",
                        None,
                    ));
                }
                if outcome.eq_ignore_ascii_case("door_blocked") {
                    return Some(TurnError::new(
                        "door_refused",
                        "Action blocked by safety policy.",
                        "decision outcome: door_blocked",
                        None,
                    ));
                }
            }
            _ => {}
        }
    }
    None
}
