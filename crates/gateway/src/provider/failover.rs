//! One model call end to end: preview streaming, timeouts, structured-output repair and failover across routes.
use super::*;
use crate::owner::{ConnectReason, completed, completion_reason};

/// Publishes the per-call usage event to the place-scoped preview hub (no-op without a listener).
pub(super) fn publish_model_call(
    hub: Option<&crate::preview::PreviewHub>,
    used: &UsedRoute,
    effort: Option<&str>,
    record: &ModelCallRecord,
    ok: bool,
) {
    let Some(hub) = hub else {
        return;
    };
    hub.publish(&crate::preview::PreviewEvent::ModelCall {
        request_id: record.request_id.as_u64(),
        provider_route: used.provider.clone(),
        model: used.alias.clone(),
        upstream_model: used.upstream_model.clone(),
        effort: effort.map(ToOwned::to_owned),
        latency_ms: record.latency_ms,
        ok,
        usage: record.usage.map(|u| crate::preview::PreviewUsage {
            input_tokens: u.input_tokens,
            cached_tokens: u.cached_tokens,
            output_tokens: u.output_tokens,
            reasoning_tokens: u.reasoning_tokens,
        }),
    });
}

/// Publishes a `retry` phase for the in-flight call to the preview hub, when there is one.
fn publish_retry_phase(
    phase_hub: Option<&crate::preview::PreviewHub>,
    call: &InFlightCall,
    attempt: u32,
    detail: String,
) {
    if let Some(hub) = phase_hub {
        hub.publish(&crate::preview::PreviewEvent::Phase {
            request_id: call.request_id.as_u64(),
            phase: "retry".to_owned(),
            tool_name: None,
            attempt: Some(attempt),
            detail: Some(detail),
        });
    }
}

/// How often a call to a busy account or a failing server is made again when there is no other account; with the
/// growing pauses that is about two and a half minutes.
const BUSY_RETRIES: u32 = 8;

/// Waits, and says whether the call is still wanted. Waiting counts as activity of the stream.
fn wait_unless_claimed(
    delay: std::time::Duration,
    call: &InFlightCall,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
) -> bool {
    let end = std::time::Instant::now() + delay;
    while !call.is_claimed() {
        if let Some(activity) = stream_activity {
            activity.notify_one();
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(250)));
    }
    false
}

/// Which deadline actually fired for a model call, so the failure reason is accurate.
#[derive(Debug, Clone, Copy)]
pub(super) enum TimeoutReason {
    /// No stream activity within `idle_ms` after the last activity.
    Idle { idle_ms: u64 },
    /// The total streaming cap (`timeout_ms * 3`) was reached.
    Hard { cap_ms: u64 },
    /// Non-preview call hit the single model timeout deadline.
    Deadline { timeout_ms: u64 },
}

/// Idle deadline for a preview-streaming call. Reasoning calls may think for minutes
/// between visible chunks, so they get at least the model timeout (>= 120s) instead of
/// the 45s non-reasoning idle window.
pub(super) fn preview_idle_timeout_ms(
    timeout_ms: u64,
    total_cap_ms: u64,
    reasoning_active: bool,
) -> u64 {
    if reasoning_active {
        timeout_ms.max(120_000).min(total_cap_ms)
    } else {
        45_000_u64.min(total_cap_ms)
    }
}

pub(super) fn format_timeout_message(
    reason: TimeoutReason,
    elapsed_ms: u64,
    model: &str,
    purpose: ModelPurpose,
) -> String {
    match reason {
        TimeoutReason::Idle { idle_ms } => format!(
            "model call timed out after {elapsed_ms}ms (idle timeout {idle_ms}ms without stream activity; model '{model}', purpose {purpose:?})"
        ),
        TimeoutReason::Hard { cap_ms } => format!(
            "model call timed out after {elapsed_ms}ms (hard deadline {cap_ms}ms; model '{model}', purpose {purpose:?})"
        ),
        TimeoutReason::Deadline { timeout_ms } => format!(
            "model call timed out after {timeout_ms}ms (model '{model}', purpose {purpose:?})"
        ),
    }
}

fn meter_failed_repair_attempt(
    meter: &AttemptMeterCtx<'_>,
    used: &UsedRoute,
    first_err: &ModelCallFailure,
) -> String {
    let attempt1_now = meter.clock.now();
    meter.record_call(attempt1_now, meter.purpose, used, first_err.record.usage);
    emit_persisted_usage(
        meter.usage_tx,
        meter.soul_id,
        attempt1_now,
        meter.purpose,
        used,
        &CallSummary::from_record(&first_err.record),
    );
    let mut record = *first_err.record.clone();
    record.model = meter.diagnostics.redact(&record.model);
    meter.diagnostics.record_model_call(record);
    meter.diagnostics.redact(&first_err.to_string())
}

#[allow(clippy::too_many_arguments)]
fn invoke_once_with_preview(
    provider: &Arc<dyn ModelProvider>,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    stream_draft: bool,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    match (preview, stream_activity) {
        (None, None) => provider.invoke(req),
        (preview, stream_activity) => {
            let id = call_for_worker.request_id.as_u64();
            let mut extractor = preview.map(|hub| {
                let draft_place = if preview_place.is_empty() {
                    hub.place()
                } else {
                    preview_place
                };
                crate::preview::DraftExtractor::new(draft_place, !req.native_tools.is_empty())
            });
            let call = Arc::clone(call_for_worker);
            let activity_text = stream_activity.cloned();
            let mut sink = |delta: &str| {
                if call.is_claimed() {
                    return;
                }
                call.note_token();
                if let Some(n) = &activity_text {
                    n.notify_one();
                }
                if !stream_draft {
                    return;
                }
                if let (Some(hub), Some(ext)) = (preview, extractor.as_mut())
                    && let Some(text) = ext.push(delta)
                {
                    hub.publish(&crate::preview::PreviewEvent::Draft {
                        request_id: id,
                        text,
                    });
                }
            };
            let reasoning_call = Arc::clone(call_for_worker);
            let activity_reasoning = stream_activity.cloned();
            let mut emitted_reasoning_phase = false;
            let mut reasoning_sink = |chunk: &str| {
                if reasoning_call.is_claimed() {
                    return;
                }
                reasoning_call.note_reasoning(chunk.len());
                if let Some(n) = &activity_reasoning {
                    n.notify_one();
                }
                if let Some(hub) = preview {
                    if !emitted_reasoning_phase
                        && !chunk.is_empty()
                        && let Some(ph) = phase_hub
                    {
                        emitted_reasoning_phase = true;
                        ph.publish(&crate::preview::PreviewEvent::Phase {
                            request_id: id,
                            phase: "reasoning".to_owned(),
                            tool_name: None,
                            attempt: None,
                            detail: None,
                        });
                    }
                    hub.publish(&crate::preview::PreviewEvent::Reasoning {
                        request_id: id,
                        text: chunk.to_owned(),
                    });
                }
            };
            let activity_call = Arc::clone(call_for_worker);
            let activity_notify = stream_activity.cloned();
            let mut activity_sink = |tool: Option<&str>| {
                if activity_call.is_claimed() {
                    return;
                }
                if let Some(n) = &activity_notify {
                    n.notify_one();
                }
                let known = tool.and_then(|name| req.native_tools.iter().find(|t| t.name == name));
                if preview.is_some()
                    && let (Some(tool), Some(hub)) = (known, phase_hub)
                {
                    hub.publish(&crate::preview::PreviewEvent::Phase {
                        request_id: id,
                        phase: "writing_call".to_owned(),
                        tool_name: Some(tool.capability_id.clone()),
                        attempt: None,
                        detail: None,
                    });
                }
            };
            provider.invoke_streaming_with_activity(
                req,
                &mut sink,
                &mut reasoning_sink,
                &mut activity_sink,
            )
        }
    }
}

/// Calls the model, and once more without the pictures when it refuses the request with them.
/// Models of one account differ in this, and few say so beforehand.
#[allow(clippy::too_many_arguments)]
fn invoke_as_the_model_sees(
    circuit_breakers: &CircuitBreakerRegistry,
    provider: &Arc<dyn ModelProvider>,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
    used: &UsedRoute,
) -> (Option<String>, Result<ModelCallSuccess, ModelCallFailure>) {
    let call = |req: &monoharness_reason::ModelRequest| {
        invoke_target_with_repair(
            provider,
            req,
            preview,
            phase_hub,
            stream_activity,
            preview_place,
            call_for_worker,
            wall_start,
            timeout_ms,
            meter,
            used,
        )
    };
    let known = circuit_breakers.refused_pictures(&used.provider, &used.upstream_model);
    let mut req = req.clone();
    replace_pictures(&mut req, |handle| known.contains(handle));
    let first = call(&req);
    let refused = matches!(&first.1, Err(f) if f.class == ProviderFailureClass::InvalidRequest);
    if !refused || call_for_worker.is_claimed() {
        return first;
    }
    let pictures = replace_pictures(&mut req, |_| true);
    if pictures.is_empty() {
        return first;
    }
    let second = call(&req);
    if second.1.is_ok() {
        circuit_breakers.note_refused_pictures(&used.provider, &used.upstream_model, pictures);
    }
    second
}

#[allow(clippy::too_many_arguments)]
pub(super) fn invoke_target_with_repair(
    provider: &Arc<dyn ModelProvider>,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
    used: &UsedRoute,
) -> (Option<String>, Result<ModelCallSuccess, ModelCallFailure>) {
    let attempt1 = invoke_once_with_preview(
        provider,
        req,
        preview,
        phase_hub,
        stream_activity,
        preview_place,
        call_for_worker,
        true,
    );

    let purpose = meter.purpose;
    let (first_err, detail) = match attempt1 {
        Err(first_err)
            if matches!(purpose, ModelPurpose::Reason | ModelPurpose::Consolidate)
                && first_err.class == ProviderFailureClass::InvalidOutput
                && first_err.failed_wake.is_some()
                && !call_for_worker.is_claimed() =>
        {
            (first_err, "repairing structured output")
        }
        Ok(first_ok)
            if matches!(purpose, ModelPurpose::Reason | ModelPurpose::Consolidate)
                && matches!(&first_ok.output, ModelOutput::ThoughtActs(p) if p.fallback_plain_text)
                && !call_for_worker.is_claimed() =>
        {
            (
                plain_text_fallback_failure(first_ok),
                "retrying structured output format",
            )
        }
        other => return (None, other),
    };
    let elapsed_ms = wall_start.elapsed().as_millis() as u64;
    let remaining_ms = timeout_ms.saturating_sub(elapsed_ms);
    if remaining_ms > 500
        && let Some(fw) = first_err.failed_wake.as_deref()
    {
        publish_retry_phase(phase_hub, call_for_worker, 2, detail.to_owned());
        let redacted_reason = meter_failed_repair_attempt(meter, used, &first_err);
        let repair_req = build_repair_request(req, &first_err, fw, remaining_ms);
        let attempt2 = reject_plain_text_fallback(
            invoke_once_with_preview(
                provider,
                &repair_req,
                preview,
                phase_hub,
                stream_activity,
                preview_place,
                call_for_worker,
                false,
            ),
            purpose,
        );
        (Some(redacted_reason), attempt2)
    } else {
        (None, Err(first_err))
    }
}

/// Stands in a request for a picture that the model cannot look at.
const UNSEEN_PICTURE: &str = "[a picture is here, but the model you run on could not look at it. When the person asks about it now, say so in one sentence and ask them to write what is on it, or to choose a model that sees pictures in your profile. Never guess what it shows.]";

/// Puts words in place of the pictures that `unseen` names and gives the handles it replaced.
fn replace_pictures(
    req: &mut monoharness_reason::ModelRequest,
    unseen: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut replaced = Vec::new();
    for part in req.messages.iter_mut().flat_map(|m| m.parts.iter_mut()) {
        if let MessagePart::Attachment(picture) = part
            && unseen(picture.handle_id())
        {
            replaced.push(picture.handle_id().to_owned());
            *part = MessagePart::Text(UNSEEN_PICTURE.to_owned());
        }
    }
    replaced
}

/// What a call says about the account. A refused request or a missing model is no account problem.
pub(super) fn account_problem(
    outcome: &Result<monoharness_reason::ModelCallSuccess, ModelCallFailure>,
) -> Option<ConnectReason> {
    match outcome {
        Err(failure) if !completed(outcome) => match completion_reason(failure).0 {
            ConnectReason::NoModels => None,
            reason => Some(reason),
        },
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_with_failover(
    candidates: &[(Route, bool)],
    policy: &crate::config::ModelFallbackConfig,
    circuit_breakers: &CircuitBreakerRegistry,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
) -> WorkerOutcome {
    // Without a fallback there is nothing to switch to: the provider's own retries apply, and an
    // open circuit would only lock the user out.
    if let [(route, _)] = candidates {
        let provider = route.provider.0.0.as_ref();
        let mut attempt = 0;
        loop {
            let (first_failure_reason, result) = invoke_as_the_model_sees(
                circuit_breakers,
                provider.expect("provider present before drop"),
                req,
                preview,
                phase_hub,
                stream_activity,
                preview_place,
                call_for_worker,
                wall_start,
                timeout_ms,
                meter,
                &route.used(),
            );
            let problem = account_problem(&result);
            circuit_breakers.record_call(&route.label, problem);
            // A busy account or a server in trouble answers a little later; giving up would lose the
            // work of the turn. An address that does not answer at all is reported at once.
            let passing = problem == Some(ConnectReason::RateLimited)
                || matches!(&result, Err(f) if f.status_code.is_some_and(|code| code >= 500));
            let delay =
                std::time::Duration::from_millis(CircuitBreakerRegistry::deterministic_backoff_ms(
                    policy.backoff_base_ms,
                    attempt + 2,
                    req.request_id,
                    0,
                ));
            let in_time =
                wall_start.elapsed() + delay < std::time::Duration::from_millis(timeout_ms);
            if !passing
                || policy.max_retries == 0
                || attempt == BUSY_RETRIES
                || !in_time
                || !wait_unless_claimed(delay, call_for_worker, stream_activity)
            {
                return WorkerOutcome {
                    used: route.used(),
                    first_failure_reason,
                    result,
                    compaction: None,
                };
            }
            attempt += 1;
            let detail = format!("{} / {}", route.label, route.model);
            publish_retry_phase(phase_hub, call_for_worker, attempt + 1, detail);
        }
    }

    let mut last_failure: Option<WorkerOutcome> = None;

    for (target_idx, (cand_route, is_primary)) in candidates.iter().enumerate() {
        if call_for_worker.is_claimed() {
            break;
        }
        match circuit_breakers.before_call(
            &cand_route.label,
            &cand_route.model,
            meter.clock.now(),
            policy.cooldown_secs,
        ) {
            CircuitCheck::OpenBlocked => {
                meter.diagnostics.log(
                    meter.clock.now(),
                    LogLevel::Warn,
                    "gateway.circuit_breaker",
                    &format!(
                        "skipping open circuit provider={} model={} request={}",
                        cand_route.label, cand_route.model, req.request_id
                    ),
                );
                continue;
            }
            CircuitCheck::HalfOpenProbe { transitioned } => {
                if transitioned {
                    meter.diagnostics.log(
                        meter.clock.now(),
                        LogLevel::Info,
                        "gateway.circuit_breaker",
                        &format!(
                            "probing half-open circuit provider={} model={} request={}",
                            cand_route.label, cand_route.model, req.request_id
                        ),
                    );
                }
            }
            CircuitCheck::Allowed => {}
        }

        if !is_primary {
            meter.diagnostics.log(
                meter.clock.now(),
                LogLevel::Warn,
                "gateway.circuit_breaker",
                &format!(
                    "failing over request {} to fallback provider={} model={}",
                    req.request_id, cand_route.label, cand_route.model
                ),
            );
            if let Some(activity) = stream_activity {
                activity.notify_one();
            }
        }

        let provider = Arc::clone(
            cand_route
                .provider
                .0
                .0
                .as_ref()
                .expect("provider present before drop"),
        );

        for attempt in 0..=policy.max_retries {
            if call_for_worker.is_claimed() {
                break;
            }
            let elapsed_ms = wall_start.elapsed().as_millis() as u64;
            let remaining_ms = timeout_ms.saturating_sub(elapsed_ms).max(1);
            let mut cand_req = req.clone();
            cand_req.model = cand_route.model.clone();
            cand_req.timeout_ms = remaining_ms;
            let use_preview = if *is_primary && attempt == 0 {
                preview
            } else {
                None
            };
            if attempt > 0 || !is_primary {
                let detail = format!("{} / {}", cand_route.label, cand_route.model);
                publish_retry_phase(phase_hub, call_for_worker, attempt + 1, detail);
            }

            let (repair_reason, outcome) = invoke_as_the_model_sees(
                circuit_breakers,
                &provider,
                &cand_req,
                use_preview,
                phase_hub,
                stream_activity,
                preview_place,
                call_for_worker,
                wall_start,
                timeout_ms,
                meter,
                &cand_route.used(),
            );

            circuit_breakers.record_call(&cand_route.label, account_problem(&outcome));
            match outcome {
                Ok(success) => {
                    if circuit_breakers.record_success(&cand_route.label, &cand_route.model) {
                        meter.diagnostics.log(
                            meter.clock.now(),
                            LogLevel::Info,
                            "gateway.circuit_breaker",
                            &format!(
                                "circuit closed after probe success provider={} model={}",
                                cand_route.label, cand_route.model
                            ),
                        );
                    }
                    return WorkerOutcome {
                        used: cand_route.used(),
                        first_failure_reason: repair_reason,
                        result: Ok(success),
                        compaction: None,
                    };
                }
                Err(failure) => {
                    if !CircuitBreakerRegistry::is_transient_failure(failure.class) {
                        return WorkerOutcome {
                            used: cand_route.used(),
                            first_failure_reason: repair_reason,
                            result: Err(failure),
                            compaction: None,
                        };
                    }
                    let opened = circuit_breakers.record_transient_failure(
                        &cand_route.label,
                        &cand_route.model,
                        meter.clock.now(),
                        policy.failure_threshold,
                    );
                    if opened {
                        meter.diagnostics.log(
                            meter.clock.now(),
                            LogLevel::Warn,
                            "gateway.circuit_breaker",
                            &format!(
                                "circuit opened provider={} model={} class={} threshold={}",
                                cand_route.label,
                                cand_route.model,
                                failure.class,
                                policy.failure_threshold
                            ),
                        );
                    }
                    let is_timeout = failure.class == ProviderFailureClass::Timeout;
                    last_failure = Some(WorkerOutcome {
                        used: cand_route.used(),
                        first_failure_reason: repair_reason,
                        result: Err(failure),
                        compaction: None,
                    });
                    if opened || is_timeout {
                        break;
                    }
                    if attempt < policy.max_retries && !call_for_worker.is_claimed() {
                        let elapsed_after = wall_start.elapsed().as_millis() as u64;
                        let rem = timeout_ms.saturating_sub(elapsed_after);
                        let delay_ms = CircuitBreakerRegistry::deterministic_backoff_ms(
                            policy.backoff_base_ms,
                            attempt,
                            req.request_id,
                            target_idx,
                        )
                        .min(rem.saturating_sub(25));
                        if delay_ms > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                        }
                    }
                }
            }
        }
    }

    last_failure.unwrap_or_else(|| {
        let (primary_route, _) = &candidates[0];
        let msg = "all configured model provider circuits are open".to_owned();
        let record = ModelCallRecord {
            request_id: req.request_id,
            purpose: meter.purpose,
            provider: primary_route.label.clone(),
            model: primary_route.model.clone(),
            usage: None,
            latency_ms: wall_start.elapsed().as_millis() as u64,
            outcome: CallOutcome::Failed(ProviderFailureClass::Server),
            strict_schema: true,
        };
        WorkerOutcome {
            used: primary_route.used(),
            first_failure_reason: None,
            result: Err(ModelCallFailure {
                class: ProviderFailureClass::Server,
                status_code: None,
                detail: msg,
                failed_wake: None,
                record: Box::new(record),
                raw_text: None,
            }),
            compaction: None,
        }
    })
}

pub(super) fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn plain_text_fallback_failure(ok: monoharness_reason::ModelCallSuccess) -> ModelCallFailure {
    let fw = monoharness_reason::FailedWake::new(
        "output",
        "expected strict ThoughtBatch JSON object matching the schema, got plain text",
    );
    let mut record = ok.record;
    record.outcome = CallOutcome::Failed(ProviderFailureClass::InvalidOutput);
    ModelCallFailure {
        class: ProviderFailureClass::InvalidOutput,
        status_code: None,
        detail: fw.to_string(),
        failed_wake: Some(Box::new(fw)),
        record: Box::new(record),
        raw_text: Some(ok.raw_text),
    }
}

fn reject_plain_text_fallback(
    res: Result<monoharness_reason::ModelCallSuccess, ModelCallFailure>,
    purpose: ModelPurpose,
) -> Result<monoharness_reason::ModelCallSuccess, ModelCallFailure> {
    match res {
        Ok(ok)
            if matches!(purpose, ModelPurpose::Reason | ModelPurpose::Consolidate)
                && matches!(&ok.output, ModelOutput::ThoughtActs(p) if p.fallback_plain_text) =>
        {
            Err(plain_text_fallback_failure(ok))
        }
        other => other,
    }
}

pub(super) fn build_repair_request(
    req: &monoharness_reason::ModelRequest,
    failure: &ModelCallFailure,
    fw: &monoharness_reason::FailedWake,
    remaining_ms: u64,
) -> monoharness_reason::ModelRequest {
    let mut repair = req.clone();
    repair.timeout_ms = remaining_ms;
    let assistant_text = failure
        .raw_text
        .as_deref()
        .map(|s| truncate_utf8(s, 4096).to_owned())
        .unwrap_or_else(|| failure.detail.clone());
    let user_prompt = if !req.native_tools.is_empty() {
        format!(
            "Your previous response could not be processed ({}: {}). \
             Invoke the required function tool(s) directly via native tool calling, \
             OR respond with clean natural-language text for the user. \
             NEVER output raw ThoughtBatch JSON, act/capability_id objects, or [ACT: ...] tags in assistant text.",
            fw.field, fw.reason
        )
    } else {
        let act_hint = if fw.field.ends_with(".act") {
            " Valid `act` values are \"think\", \"act\", \"expect\", \"resolve\", \"revise\", or \"consolidate\" \
             (for capabilities such as \"chat.speak\", set \"act\": \"act\" and put the capability in \"capability_id\")."
        } else if fw.field == "output" {
            " Return a strict JSON ThoughtBatch object {\"acts\":[...]} (use \"act\": \"act\" with \"capability_id\": \"chat.speak\" \
             and \"places\": [trigger place] to reply visibly to the user, or \"act\": \"think\" to stay silent)."
        } else {
            " Top-level JSON MUST have ONLY the key \"acts\" (array). \
             Inside \"acts\", \"act\":\"act\" allows ONLY keys [act, capability_id, places, people, payload, motivation, confidence_0_20, used_ids, expected, domain] \
             and \"act\":\"think\" allows ONLY keys [act, thought, motivation, confidence_0_20, used_ids, importance, basis, value, cost, domain]. \
             Remove all extra/unknown keys."
        };
        format!(
            "Your previous JSON output failed schema validation on field '{}': {}.{} \
             Return corrected JSON matching the schema with no commentary.",
            fw.field, fw.reason, act_hint
        )
    };
    repair.messages.push(monoharness_reason::ModelMessage::text(
        monoharness_reason::MessageRole::Assistant,
        assistant_text,
    ));
    repair.messages.push(monoharness_reason::ModelMessage::text(
        monoharness_reason::MessageRole::User,
        user_prompt,
    ));
    repair
}
