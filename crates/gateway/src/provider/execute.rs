//! Bounded model execution: route selection, call with compaction, length retry, and settle.

use super::*;

/// Reason code recorded in `Input::ModelFailure` when the owner cancels an in-flight turn.
pub const CANCELLED_BY_OWNER: &str = "cancelled_by_owner";

/// One in-flight model call. Exactly one of {result, cancel, timeout} may *claim* it and
/// submit an `Input` for its request id (atomic compare-and-set).
#[derive(Debug)]
pub(super) struct InFlightCall {
    pub(super) request_id: EventId,
    purpose: ModelPurpose,
    claimed: AtomicBool,
    cancelled: tokio::sync::Notify,
    /// Origin soul for owner-cancel routing (internal tag, never from wire).
    soul_id: Option<String>,
    place: Option<PlaceId>,
    started: std::time::Instant,
    /// Milliseconds from `started` to the first streamed token; [`Self::NO_TOKEN`] until then.
    first_token_ms: AtomicU64,
    /// Characters of reasoning streamed so far.
    reasoning_chars: AtomicU64,
}

impl InFlightCall {
    const NO_TOKEN: u64 = u64::MAX;

    /// Notes that a content or reasoning token arrived (the first one fixes time-to-first-token).
    pub(super) fn note_token(&self) {
        let ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX - 1);
        let _ = self.first_token_ms.compare_exchange(
            Self::NO_TOKEN,
            ms,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub(super) fn note_reasoning(&self, chars: usize) {
        self.note_token();
        self.reasoning_chars
            .fetch_add(chars as u64, Ordering::Relaxed);
    }

    pub(super) fn first_token_ms(&self) -> Option<u64> {
        Some(self.first_token_ms.load(Ordering::Acquire)).filter(|ms| *ms != Self::NO_TOKEN)
    }

    /// Rough token count of the reasoning streamed so far (4 characters per token).
    pub(super) fn reasoning_tokens_estimate(&self) -> Option<u64> {
        let chars = self.reasoning_chars.load(Ordering::Relaxed);
        (chars > 0).then(|| chars.div_ceil(4))
    }

    pub(super) fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
    }

    fn try_claim(&self) -> bool {
        self.claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

/// Registry of in-flight model calls, shared by the executor and the owner-facing handle.
#[derive(Debug, Clone, Default)]
pub struct TurnRegistry {
    calls: Arc<Mutex<BTreeMap<u64, Arc<InFlightCall>>>>,
    next_key: Arc<AtomicU64>,
}

pub(super) struct InFlightGuard {
    registry: TurnRegistry,
    key: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.registry
            .calls
            .lock_unpoisoned("turn registry lock")
            .remove(&self.key);
    }
}

impl TurnRegistry {
    pub(super) fn register(
        &self,
        request_id: EventId,
        purpose: ModelPurpose,
        soul_id: Option<String>,
        place: Option<PlaceId>,
    ) -> (Arc<InFlightCall>, InFlightGuard) {
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        let call = Arc::new(InFlightCall {
            request_id,
            purpose,
            claimed: AtomicBool::new(false),
            cancelled: tokio::sync::Notify::new(),
            soul_id,
            place,
            started: std::time::Instant::now(),
            first_token_ms: AtomicU64::new(InFlightCall::NO_TOKEN),
            reasoning_chars: AtomicU64::new(0),
        });
        self.calls
            .lock_unpoisoned("turn registry lock")
            .insert(key, Arc::clone(&call));
        (
            call,
            InFlightGuard {
                registry: self.clone(),
                key,
            },
        )
    }

    /// Number of model calls currently in flight.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.calls.lock_unpoisoned("turn registry lock").len()
    }

    /// Number of in-flight calls for one soul (`None`/default matches calls
    /// registered without a soul tag or for the default soul).
    #[must_use]
    pub fn in_flight_for_soul(&self, soul_id: Option<&str>) -> usize {
        let matches = |stored: &Option<String>| match soul_id {
            None => stored.is_none() || stored.as_deref() == Some(crate::souls::DEFAULT_SOUL_ID),
            Some(sid) if sid == crate::souls::DEFAULT_SOUL_ID => {
                stored.is_none() || stored.as_deref() == Some(sid)
            }
            Some(sid) => stored.as_deref() == Some(sid),
        };
        self.calls
            .lock_unpoisoned("turn registry lock")
            .values()
            .filter(|c| matches(&c.soul_id))
            .count()
    }

    /// Cancels every in-flight `Reason` model call (optionally filtered to `soul_id`) that has
    /// not been settled yet: each one wins its claim, gets
    /// `Input::ModelFailure { reason: "cancelled_by_owner" }` submitted into `ingress`, and
    /// stops being awaited. Returns the cancelled request ids.
    pub fn cancel_reasoning(
        &self,
        ingress: &IngressQueue,
        diagnostics: &DiagnosticSink,
        now: Time,
    ) -> Vec<EventId> {
        self.cancel_reasoning_for(None, None, ingress, diagnostics, now)
    }

    /// Cancels in-flight `Reason` calls belonging to `soul_id` (`None` cancels all souls) and,
    /// when `place` is given, triggered in that conversation.
    pub fn cancel_reasoning_for(
        &self,
        soul_id: Option<&str>,
        place: Option<&str>,
        ingress: &IngressQueue,
        diagnostics: &DiagnosticSink,
        now: Time,
    ) -> Vec<EventId> {
        let candidates: Vec<Arc<InFlightCall>> = self
            .calls
            .lock_unpoisoned("turn registry lock")
            .values()
            .filter(|c| c.purpose == ModelPurpose::Reason)
            .filter(|c| match soul_id {
                None => true,
                Some(sid) if sid == crate::souls::DEFAULT_SOUL_ID => {
                    c.soul_id.is_none() || c.soul_id.as_deref() == Some(sid)
                }
                Some(sid) => c.soul_id.as_deref() == Some(sid),
            })
            .filter(|c| place.is_none() || c.place.as_ref().map(PlaceId::as_str) == place)
            .cloned()
            .collect();
        let mut cancelled = Vec::new();
        for call in candidates {
            if !call.try_claim() {
                continue;
            }
            match ingress.try_submit_for_soul(
                call.soul_id.clone(),
                Input::ModelFailure {
                    request_id: call.request_id,
                    reason: CANCELLED_BY_OWNER.to_owned(),
                },
                None,
            ) {
                Ok(_) => {
                    diagnostics.log(
                        now,
                        LogLevel::Info,
                        "gateway.model",
                        &format!("model call {} cancelled by owner", call.request_id),
                    );
                    cancelled.push(call.request_id);
                }
                Err(err) => {
                    diagnostics.log(
                        now,
                        LogLevel::Error,
                        "gateway.model",
                        &format!("failed to enqueue cancel for {}: {err}", call.request_id),
                    );
                }
            }
            call.cancelled.notify_one();
        }
        cancelled
    }
}

/// Guard ensuring any underlying blocking HTTP client (e.g. `reqwest::blocking::Client`)
/// is never dropped directly inside a Tokio async runtime context.
#[derive(Clone)]
pub(super) struct BlockingSafeProvider(pub(super) Arc<ProviderSlot>);

pub(super) struct ProviderSlot(pub(super) Option<Arc<dyn ModelProvider>>);

impl Drop for ProviderSlot {
    fn drop(&mut self) {
        if let Some(provider) = self.0.take()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            std::thread::spawn(move || drop(provider));
        }
    }
}

impl GatewayModelExecutor {
    /// Drops the answer that `soul_id` is working on at `place`.
    pub(crate) fn stop_answering(
        &self,
        soul_id: &str,
        place: &str,
        ingress: &IngressQueue,
        now: monoharness_protocol::Time,
    ) {
        self.turns.cancel_reasoning_for(
            Some(soul_id),
            Some(place),
            ingress,
            &self.diagnostics,
            now,
        );
    }

    /// Executes `req` off the Core owner task under `model_timeout_ms` and returns the
    /// resulting Core [`Input`] (`ModelResult`, `ClassifyResult`, or `ModelFailure`).
    ///
    /// Like [`Self::execute_prepared_cancellable`] but returns `None` when the owner cancelled the call:
    /// the cancel path already submitted `Input::ModelFailure { cancelled_by_owner }`, and a
    /// result that still arrives from the abandoned blocking call is discarded (logged
    /// "late result discarded"). Cancel, completion and timeout race through one atomic
    /// compare-and-set, so exactly one of them submits an input for the request.
    pub async fn execute_prepared_cancellable(
        &self,
        req: monoharness_reason::ModelRequest,
    ) -> Option<Input> {
        self.execute_prepared_inner(req, None, None).await
    }

    /// Soul-scoped variant: usage is attributed to `soul_id` and the soul's own
    /// registered route provides the provider (fail-closed upstream when absent:
    /// `prepare_request_for_soul` returns `None` before this is reached).
    pub(crate) async fn execute_prepared_cancellable_for_soul(
        &self,
        req: monoharness_reason::ModelRequest,
        soul_id: &str,
        place: Option<PlaceId>,
    ) -> Option<Input> {
        self.execute_prepared_inner(req, Some(soul_id.to_owned()), place)
            .await
    }

    /// Pops any transcript compaction recorded for `(soul_id, request_id)` so the owner loop
    /// appends `context.compacted` before stepping the model result.
    pub(crate) fn take_compaction(
        &self,
        soul_id: &str,
        request_id: EventId,
    ) -> Option<compaction::CompactedTranscript> {
        self.pending_compactions
            .lock_unpoisoned("pending compactions lock")
            .remove(&(soul_id.to_owned(), request_id))
    }

    async fn execute_prepared_inner(
        &self,
        req: monoharness_reason::ModelRequest,
        soul_id: Option<String>,
        plan_place: Option<PlaceId>,
    ) -> Option<Input> {
        let request_id = req.request_id;
        let purpose = req.purpose;
        let model = req.model.clone();
        if purpose == ModelPurpose::Reason {
            let sid = soul_id.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID);
            let limit = self.soul_daily_limit_for(sid);
            let now_ms = self.clock.now().as_millis();
            if self.soul_health.daily_limit_reached(sid, now_ms, limit) {
                let (_, today, _) = self.soul_health.snapshot(sid, now_ms);
                let lim = limit.unwrap_or(0.0);
                return Some(Input::ModelFailure {
                    request_id,
                    reason: format!(
                        "daily_limit_reached: today ${:.4} reached daily limit ${lim:.4}; raise this assistant's daily_limit to continue",
                        today.usd
                    ),
                });
            }
        }
        let (route, fallback_policy) = match self.route_call(purpose, soul_id.as_deref()) {
            Ok(pair) => pair,
            Err(reason) => return Some(Input::ModelFailure { request_id, reason }),
        };
        let timeout_ms = req.timeout_ms.max(1);
        let provider_ref = route
            .provider
            .0
            .0
            .as_ref()
            .expect("provider present before drop");
        let provider_name = provider_ref.provider_name().to_owned();
        let started_at = self.clock.now();
        let used_route = route.used();
        let fallback_targets = route.fallbacks.clone();
        let candidate_count = 1 + fallback_targets.len() as u64;
        let live_remote = provider_ref.is_live_remote();

        let wait_place =
            self.wait_places.lock().ok().and_then(|mut map| {
                map.remove(&(request_id.as_u64(), req.conversation_id.clone()))
            });
        let _cue_guard = spawn_wait_cue_monitor(
            Arc::clone(&self.clock),
            self.cues.clone(),
            format!("model:{request_id}"),
            soul_id.clone(),
            wait_place.clone(),
            self.working_cue_ms,
            self.progress_note_ms,
        );

        let (call, _in_flight_guard) =
            self.turns
                .register(request_id, purpose, soul_id.clone(), wait_place.clone());
        let (res_tx, mut res_rx) = tokio::sync::oneshot::channel::<WorkerOutcome>();
        let call_for_worker = Arc::clone(&call);
        let diagnostics = self.diagnostics.clone();
        let clock = Arc::clone(&self.clock);
        let budget_for_worker = self.budget.clone();
        let soul_budget_for_worker = {
            let sid = soul_id.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID);
            let mut guard = self.soul_budgets.lock_unpoisoned("soul budgets lock");
            guard
                .entry(sid.to_owned())
                .or_insert_with(|| DailyBudgetTracker::new(self.clock.now(), None))
                .clone()
        };
        let usage_tx_for_worker = self.usage_tx.clone();
        let circuit_breakers = self.circuit_breakers.clone();
        // The blocking HTTP call cannot be interrupted; on cancel/timeout it is abandoned and
        // finishes on its own thread, where losing the claim means its result is dropped.
        let sid_tag = soul_id.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let preview_place = if purpose == ModelPurpose::Reason {
            self.preview
                .take_eligible_for_soul(Some(sid_tag), request_id.as_u64(), req.conversation_id.clone())
        } else {
            None
        };
        let preview = preview_place
            .as_deref()
            .filter(|_| self.preview.is_active())
            .map(|place| self.preview.publisher_for_soul_place(sid_tag, place));
        let phase_hub = wait_place
            .as_ref()
            .filter(|place| {
                purpose == ModelPurpose::Reason
                    && self.preview.is_active()
                    && (place.as_str() == self.preview.place()
                        || place.as_str().starts_with("web:"))
            })
            .map(|place| self.preview.publisher_for_soul_place(sid_tag, place.as_str()));
        // Place-scoped publisher for the per-call usage event (same eligibility as phases).
        let call_hub = phase_hub.clone();
        let effort_enum = req
            .reasoning_effort
            .or_else(|| self.configured_reasoning_effort());
        let call_effort = wire_effort(effort_enum, &used_route);
        let on_cancel = || {
            self.record_cancelled(
                &call,
                &used_route,
                call_effort.clone(),
                purpose,
                soul_id.as_deref(),
                started_at,
            );
        };
        if let Some(hub) = &phase_hub {
            hub.publish(&crate::preview::PreviewEvent::Phase {
                request_id: request_id.as_u64(),
                phase: "waiting_model".to_owned(),
                tool_name: None,
                attempt: None,
                detail: Some(model.clone()),
            });
        }
        let soul_id_for_worker = soul_id.clone();
        let last_prompt_tokens_for_worker = Arc::clone(&self.last_prompt_tokens);
        let compaction_key = req.conversation_id.as_ref().map(|cid| {
            (
                soul_id
                    .as_deref()
                    .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
                    .to_owned(),
                cid.clone(),
            )
        });
        let stream_activity = Arc::new(tokio::sync::Notify::new());
        let preview_streaming = preview.is_some();
        let stream_activity_worker = preview_streaming.then(|| Arc::clone(&stream_activity));
        // Reasoning calls can think for minutes between visible chunks; the 45s
        // preview idle deadline must not kill them while the provider is still alive.
        let reasoning_active = purpose == ModelPurpose::Reason
            && req
                .reasoning_effort
                .or_else(|| self.configured_reasoning_effort())
                != Some(monoharness_reason::ReasoningEffort::Off);
        let _detached = tokio::task::spawn_blocking(move || {
            let wall_start = std::time::Instant::now();
            let meter = AttemptMeterCtx {
                purpose,
                clock: &clock,
                budget: &budget_for_worker,
                soul_budget: Some(&soul_budget_for_worker),
                usage_tx: usage_tx_for_worker.as_ref(),
                soul_id: soul_id_for_worker.as_deref(),
                diagnostics: &diagnostics,
            };

            let worker_outcome = call_with_compaction(
                &req,
                &route,
                &fallback_targets,
                &fallback_policy,
                &circuit_breakers,
                preview.as_ref(),
                phase_hub.as_ref(),
                stream_activity_worker.as_ref(),
                preview_place.as_deref().unwrap_or(""),
                &call_for_worker,
                wall_start,
                timeout_ms,
                &meter,
                compaction_key.as_ref(),
                &last_prompt_tokens_for_worker,
            );

            let won = call_for_worker.try_claim();
            if let Some(hub) = &preview {
                let end = match (&worker_outcome.result, won) {
                    (_, false) => crate::preview::PreviewEnd::Cancelled,
                    (Ok(_), true) => crate::preview::PreviewEnd::Completed,
                    (Err(_), true) => crate::preview::PreviewEnd::Failed,
                };
                hub.publish(&crate::preview::PreviewEvent::End {
                    request_id: call_for_worker.request_id.as_u64(),
                    outcome: end,
                });
            }
            if won {
                let _ = res_tx.send(worker_outcome);
            } else {
                // Account for any upstream tokens already spent before timeout/cancel.
                let late_now = clock.now();
                let (record, usage) = match &worker_outcome.result {
                    Ok(success) => (&success.record, success.record.usage),
                    Err(failure) => (&*failure.record, failure.record.usage),
                };
                if usage.is_some() {
                    let _ = budget_for_worker.record_call(
                        late_now,
                        purpose,
                        &worker_outcome.used,
                        usage,
                    );
                    let _ = soul_budget_for_worker.record_call(
                        late_now,
                        purpose,
                        &worker_outcome.used,
                        usage,
                    );
                    emit_persisted_usage(
                        usage_tx_for_worker.as_ref(),
                        soul_id_for_worker.as_deref(),
                        late_now,
                        purpose,
                        &worker_outcome.used,
                        &CallSummary::from_record(record).with_progress(
                            &call_for_worker,
                            wire_effort(effort_enum, &worker_outcome.used),
                        ),
                    );
                }
                diagnostics.log(
                    late_now,
                    LogLevel::Info,
                    "gateway.model",
                    &format!(
                        "late result discarded (request {})",
                        call_for_worker.request_id
                    ),
                );
            }
        });

        let waited = if timeout_ms >= monoharness_reason::NO_TIME_LIMIT_MS {
            // No wall-clock limit, but keep a silence/idle cap active so a hung provider
            // never keeps a chat waiting forever (user Stop still cancels immediately).
            let idle_ms = self.silence_timeout_ms.max(1);
            let grace_ms = if live_remote { 5_000 } else { 0 };
            let wait_ms = idle_ms.saturating_add(grace_ms);
            let mut deadline = started_at.saturating_add_ms(wait_ms);
            if preview_streaming {
                loop {
                    tokio::select! {
                        biased;
                        () = call.cancelled.notified() => {
                            on_cancel();
                            return None;
                        }
                        res = &mut res_rx => break Ok(res),
                        () = stream_activity.notified() => {
                            deadline = self.clock.now().saturating_add_ms(wait_ms);
                        }
                        () = self.clock.sleep_until(deadline) => {
                            break Err(TimeoutReason::Idle { idle_ms });
                        }
                    }
                }
            } else {
                // For non-preview calls (e.g. external messaging channels), live `GenAiModelProvider`
                // enforces `silent_stream_ms` per candidate so failover runs cleanly; give a safety
                // backstop proportional to candidate count so even a hung non-streaming provider exits.
                let backstop_ms = wait_ms.saturating_mul(candidate_count);
                tokio::select! {
                    biased;
                    () = call.cancelled.notified() => {
                        on_cancel();
                        return None;
                    }
                    res = run_with_clock_timeout(self.clock.as_ref(), backstop_ms, &mut res_rx) => {
                        res.map_err(|_| TimeoutReason::Idle { idle_ms })
                    }
                }
            }
        } else if preview_streaming {
            let total_cap_ms = timeout_ms.saturating_mul(3).clamp(timeout_ms, 600_000);
            let idle_ms = preview_idle_timeout_ms(timeout_ms, total_cap_ms, reasoning_active);
            let hard_deadline = started_at.saturating_add_ms(total_cap_ms);
            let mut deadline = started_at.saturating_add_ms(timeout_ms).min(hard_deadline);
            loop {
                tokio::select! {
                    biased;
                    () = call.cancelled.notified() => {
                        on_cancel();
                        return None;
                    }
                    res = &mut res_rx => break Ok(res),
                    () = stream_activity.notified() => {
                        deadline = self
                            .clock
                            .now()
                            .saturating_add_ms(idle_ms)
                            .min(hard_deadline);
                    }
                    () = self.clock.sleep_until(deadline) => {
                        let reason = if deadline >= hard_deadline {
                            TimeoutReason::Hard { cap_ms: total_cap_ms }
                        } else {
                            TimeoutReason::Idle { idle_ms }
                        };
                        break Err(reason);
                    }
                }
            }
        } else {
            tokio::select! {
                biased;
                () = call.cancelled.notified() => {
                    on_cancel();
                    return None;
                }
                res = run_with_clock_timeout(self.clock.as_ref(), timeout_ms, &mut res_rx) => {
                    res.map_err(|_| TimeoutReason::Deadline { timeout_ms })
                }
            }
        };

        let waited = match waited {
            Err(reason) => {
                if call.try_claim() {
                    let input = self.timeout_failure(
                        request_id,
                        purpose,
                        provider_name,
                        model.clone(),
                        reason,
                        started_at,
                    );
                    let timeout_record = ModelCallRecord {
                        request_id,
                        purpose,
                        provider: String::new(),
                        model,
                        usage: None,
                        latency_ms: self.clock.now().saturating_sub_ms(started_at),
                        outcome: CallOutcome::Failed(ProviderFailureClass::Timeout),
                        strict_schema: true,
                    };
                    emit_persisted_usage(
                        self.usage_tx.as_ref(),
                        soul_id.as_deref(),
                        self.clock.now(),
                        purpose,
                        &used_route,
                        &CallSummary::from_record(&timeout_record)
                            .with_progress(&call, call_effort.clone()),
                    );
                    publish_model_call(
                        call_hub.as_ref(),
                        &used_route,
                        call_effort.as_deref(),
                        &timeout_record,
                        false,
                    );
                    return Some(input);
                }
                // Lost the claim: either the owner cancelled, or the worker just delivered.
                tokio::select! {
                    biased;
                    () = call.cancelled.notified() => {
                        on_cancel();
                        return None;
                    }
                    res = &mut res_rx => res,
                }
            }
            Ok(res) => res,
        };

        match waited {
            Err(_worker_dropped) => {
                if !call.try_claim() {
                    return None;
                }
                let elapsed = self.clock.now().saturating_sub_ms(started_at);
                let record = ModelCallRecord {
                    request_id,
                    purpose,
                    provider: provider_name,
                    model: model.clone(),
                    usage: None,
                    latency_ms: elapsed,
                    outcome: CallOutcome::Failed(ProviderFailureClass::Server),
                    strict_schema: true,
                };
                self.diagnostics.record_model_call(record);
                let msg = "model worker panicked".to_owned();
                self.diagnostics
                    .log(self.clock.now(), LogLevel::Error, "gateway.model", &msg);
                Some(Input::ModelFailure {
                    request_id,
                    reason: self.diagnostics.redact(&msg),
                })
            }
            Ok(worker_outcome) => Some(self.settle_call(
                request_id,
                purpose,
                soul_id.as_deref(),
                plan_place,
                &call,
                effort_enum,
                call_hub.as_ref(),
                worker_outcome,
            )),
        }
    }

    /// Stage 1 (route): enforce per-soul concurrency and pick the soul's route and fallback policy.
    fn route_call(
        &self,
        purpose: ModelPurpose,
        soul_id: Option<&str>,
    ) -> Result<(Route, crate::config::ModelFallbackConfig), String> {
        if purpose == ModelPurpose::Reason {
            let sid = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
            if let Some(limit) = self.soul_max_concurrent_turns_for(sid)
                && self.turns.in_flight_for_soul(soul_id) >= limit as usize
            {
                return Err("soul concurrency limit reached".to_owned());
            }
        }
        let routes = self.live.snapshot();
        match soul_id {
            Some(s) if s != crate::souls::DEFAULT_SOUL_ID => match routes.soul_routes.get(s) {
                Some(lr) => Ok((lr.route(purpose).clone(), lr.fallback_policy.clone())),
                None => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Error,
                        "gateway.model",
                        &format!(
                            "no model route registered for soul '{s}'; refusing silent fallback to default route"
                        ),
                    );
                    Err(format!("no model route registered for soul '{s}'"))
                }
            },
            _ => Ok((
                routes.route(purpose).clone(),
                routes.fallback_policy.clone(),
            )),
        }
    }

    /// Stage 4 (settle): persist pending compaction, log retries, record budget/usage/diagnostics,
    /// and map the provider outcome to the core `Input`.
    #[allow(clippy::too_many_arguments)]
    fn settle_call(
        &self,
        request_id: EventId,
        purpose: ModelPurpose,
        soul_id: Option<&str>,
        plan_place: Option<PlaceId>,
        call: &InFlightCall,
        effort_enum: Option<monoharness_reason::ReasoningEffort>,
        call_hub: Option<&crate::preview::PreviewHub>,
        worker_outcome: WorkerOutcome,
    ) -> Input {
        let plan_place_str = plan_place.as_ref().map(|p| p.as_str().to_owned());
    if let (Some(place), Some(pending)) = (plan_place, worker_outcome.compaction)
            && !pending.source_event_ids.is_empty()
        {
            let sid = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID).to_owned();
            self.pending_compactions
                .lock_unpoisoned("pending compactions lock")
                .insert(
                    (sid, request_id),
                    compaction::CompactedTranscript {
                        place,
                        source_event_ids: pending.source_event_ids,
                        kept_event_ids: pending.kept_event_ids,
                        summary: pending.summary,
                    },
                );
        }
        let used = worker_outcome.used;
        if let Some(redacted_reason) = worker_outcome.first_failure_reason {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.model",
                &format!("schema repair retry after invalid output: {redacted_reason}"),
            );
        }
        match worker_outcome.result {
            Ok(success) => {
                let now = self.clock.now();
                let tokens = success.record.usage.map_or(0, |u| u.total_tokens);
                let sid = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
                let cost_usd = success.record.usage.and_then(|u| {
                    let cached = u.cached_tokens.unwrap_or(0);
                    let price = self.live.price_of(&used.alias)?;
                    Some(price.cost(u.input_tokens, cached, u.output_tokens))
                });
                if purpose == ModelPurpose::Reason {
                    self.soul_health.record_success_at(
                        sid,
                        plan_place_str.as_deref(),
                        now.as_millis(),
                        tokens,
                        cost_usd,
                    );
                } else {
                    self.soul_health
                        .record_usage(sid, now.as_millis(), tokens, cost_usd);
                }
                let (_used, _limit) =
                    self.budget
                        .record_call(now, purpose, &used, success.record.usage);
                {
                    let mut guard = self.soul_budgets.lock_unpoisoned("soul budgets lock");
                    let sb = guard
                        .entry(sid.to_owned())
                        .or_insert_with(|| DailyBudgetTracker::new(now, None));
                    let _ = sb.record_call(now, purpose, &used, success.record.usage);
                }
                let effort = wire_effort(effort_enum, &used);
                emit_persisted_usage(
                    self.usage_tx.as_ref(),
                    soul_id,
                    now,
                    purpose,
                    &used,
                    &CallSummary::from_record(&success.record).with_progress(call, effort.clone()),
                );
                self.diagnostics.record_model_call(success.record.clone());
                publish_model_call(call_hub, &used, effort.as_deref(), &success.record, true);
                self.diagnostics.log(
                    now,
                    LogLevel::Info,
                    "gateway.model",
                    &format!(
                        "model call ok provider={} model={} purpose={:?} tokens={} cached={:?} latency_ms={}",
                        used.provider,
                        used.alias,
                        success.record.purpose,
                        tokens,
                        success.record.usage.and_then(|u| u.cached_tokens),
                        success.record.latency_ms
                    ),
                );
                match success.output {
                    ModelOutput::ThoughtActs(parsed) => Input::ModelResult {
                        request_id,
                        acts: parsed.acts,
                    },
                    ModelOutput::Verdict(verdict) => Input::ClassifyResult {
                        request_id,
                        verdict,
                    },
                }
            }
            Err(failure) => {
                let now = self.clock.now();
                if failure.record.usage.is_some() {
                    let _ = self
                        .budget
                        .record_call(now, purpose, &used, failure.record.usage);
                    let sid = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
                    let mut guard = self.soul_budgets.lock_unpoisoned("soul budgets lock");
                    let sb = guard
                        .entry(sid.to_owned())
                        .or_insert_with(|| DailyBudgetTracker::new(now, None));
                    let _ = sb.record_call(now, purpose, &used, failure.record.usage);
                }
                let effort = wire_effort(effort_enum, &used);
                emit_persisted_usage(
                    self.usage_tx.as_ref(),
                    soul_id,
                    now,
                    purpose,
                    &used,
                    &CallSummary::from_record(&failure.record).with_progress(call, effort.clone()),
                );
                let mut record = *failure.record.clone();
                record.model = self.diagnostics.redact(&record.model);
                publish_model_call(call_hub, &used, effort.as_deref(), &record, false);
                self.diagnostics.record_model_call(record);
                let redacted_reason = self.diagnostics.redact(&failure.to_string());
                let sid = soul_id.unwrap_or(crate::souls::DEFAULT_SOUL_ID);
                let trouble_code = SoulHealthTracker::classify_trouble(failure.class, &redacted_reason);
                if purpose == ModelPurpose::Reason
                    || matches!(trouble_code, "key_refused" | "quota_used")
                {
                    self.soul_health.record_failure_at(
                        sid,
                        plan_place_str.as_deref(),
                        &used.provider,
                        failure.class,
                        &redacted_reason,
                    );
                }
                self.diagnostics
                    .log(now, LogLevel::Warn, "gateway.model", &redacted_reason);
                Input::ModelFailure {
                    request_id,
                    reason: redacted_reason,
                }
            }
        }
    }

    /// Persists the `model_call` record of a call the user stopped: elapsed time, time to first
    /// token and the reasoning streamed so far (estimated, the provider reports none).
    fn record_cancelled(
        &self,
        call: &InFlightCall,
        used: &UsedRoute,
        effort: Option<String>,
        purpose: ModelPurpose,
        soul_id: Option<&str>,
        started_at: Time,
    ) {
        let now = self.clock.now();
        let latency_ms = now.saturating_sub_ms(started_at);
        let summary = CallSummary {
            request_id: call.request_id.as_u64(),
            end: CallEnd::Cancelled,
            latency_ms,
            usage: None,
            first_token_ms: None,
            effort: None,
            reasoning_estimate: None,
        }
        .with_progress(call, effort);
        emit_persisted_usage(
            self.usage_tx.as_ref(),
            soul_id,
            now,
            purpose,
            used,
            &summary,
        );
        self.diagnostics.log(
            now,
            LogLevel::Info,
            "gateway.model",
            &format!(
                "model call {} cancelled after {latency_ms}ms (first token: {:?} ms)",
                call.request_id, summary.first_token_ms
            ),
        );
    }

    fn timeout_failure(
        &self,
        request_id: EventId,
        purpose: ModelPurpose,
        provider_name: String,
        model: String,
        reason: TimeoutReason,
        started_at: Time,
    ) -> Input {
        let elapsed = self.clock.now().saturating_sub_ms(started_at);
        let record = ModelCallRecord {
            request_id,
            purpose,
            provider: provider_name,
            model: model.clone(),
            usage: None,
            latency_ms: elapsed,
            outcome: CallOutcome::Failed(ProviderFailureClass::Timeout),
            strict_schema: true,
        };
        self.diagnostics.record_model_call(record);
        let msg = format_timeout_message(reason, elapsed, &model, purpose);
        self.diagnostics
            .log(self.clock.now(), LogLevel::Warn, "gateway.model", &msg);
        Input::ModelFailure {
            request_id,
            reason: self.diagnostics.redact(&msg),
        }
    }
}

/// Stage 2 (call): run proactive compaction when needed, call the provider chain with failover,
/// invoke stage 3 (`retry_on_length`) on length rejection, and update `last_prompt_tokens`.
#[allow(clippy::too_many_arguments)]
fn call_with_compaction(
    req: &monoharness_reason::ModelRequest,
    route: &Route,
    fallback_targets: &[Route],
    fallback_policy: &crate::config::ModelFallbackConfig,
    circuit_breakers: &CircuitBreakerRegistry,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity_worker: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
    compaction_key: Option<&(String, String)>,
    last_prompt_tokens_for_worker: &Arc<Mutex<HashMap<(String, String), u64>>>,
) -> WorkerOutcome {
    let mut candidates = Vec::with_capacity(1 + fallback_targets.len());
    candidates.push((route.clone(), true));
    for fb in fallback_targets {
        candidates.push((fb.clone(), false));
    }
    let mut summarize = |summary_req: &monoharness_reason::ModelRequest| {
        let summary_meter = AttemptMeterCtx {
            purpose: ModelPurpose::Consolidate,
            clock: meter.clock,
            budget: meter.budget,
            soul_budget: meter.soul_budget,
            usage_tx: meter.usage_tx,
            soul_id: meter.soul_id,
            diagnostics: meter.diagnostics,
        };
        let sum_outcome = execute_with_failover(
            &candidates,
            fallback_policy,
            circuit_breakers,
            summary_req,
            None,
            phase_hub,
            stream_activity_worker,
            preview_place,
            call_for_worker,
            wall_start,
            timeout_ms,
            &summary_meter,
        );
        let sum_now = meter.clock.now();
        let (rec, ok) = match &sum_outcome.result {
            Ok(s) => (&s.record, true),
            Err(f) => (&*f.record, false),
        };
        summary_meter.record_call(sum_now, ModelPurpose::Consolidate, &sum_outcome.used, rec.usage);
        emit_persisted_usage(
            summary_meter.usage_tx,
            summary_meter.soul_id,
            sum_now,
            ModelPurpose::Consolidate,
            &sum_outcome.used,
            &CallSummary::from_record(rec),
        );
        summary_meter.diagnostics.record_model_call(rec.clone());
        publish_model_call(phase_hub, &sum_outcome.used, None, rec, ok);
        match sum_outcome.result {
            Ok(s) => {
                let trimmed = s.raw_text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            Err(f) => {
                summary_meter.diagnostics.log(
                    sum_now,
                    LogLevel::Warn,
                    "gateway.compaction",
                    &format!("summary call failed: {}", f.detail),
                );
                None
            }
        }
    };
    let mut compaction_record: Option<PendingCompaction> = None;
    let active_req = if meter.purpose == ModelPurpose::Reason
        && req.messages.len() > 2
        && let Some(key) = compaction_key
        && let Some(last_tok) = last_prompt_tokens_for_worker
            .lock_unpoisoned("last prompt tokens lock")
            .get(key)
            .copied()
        && compaction::needs_proactive_compaction(Some(last_tok), route.context_window)
        && let Some(comp) = compaction::compact_request(
            req,
            compaction::keep_recent_tokens_for_window(route.context_window),
            route
                .context_window
                .or(Some(monoharness_core::context::ASSUMED_CONTEXT_WINDOW)),
            false,
            &mut summarize,
        ) {
        compaction_record = Some(PendingCompaction {
            source_event_ids: comp.source_event_ids,
            kept_event_ids: comp.kept_event_ids,
            summary: comp.summary,
        });
        comp.request
    } else {
        req.clone()
    };
    let mut outcome = execute_with_failover(
        &candidates,
        fallback_policy,
        circuit_breakers,
        &active_req,
        preview,
        phase_hub,
        stream_activity_worker,
        preview_place,
        call_for_worker,
        wall_start,
        timeout_ms,
        meter,
    );
    if meter.purpose == ModelPurpose::Reason
        && let Some((retried, merged)) = retry_on_length(
            &active_req,
            route.context_window,
            &candidates,
            fallback_policy,
            circuit_breakers,
            preview,
            phase_hub,
            stream_activity_worker,
            preview_place,
            call_for_worker,
            wall_start,
            timeout_ms,
            meter,
            &outcome,
            &mut compaction_record,
            &mut summarize,
        )
    {
        outcome = retried;
        compaction_record = Some(merged);
    }
    if meter.purpose == ModelPurpose::Reason
        && let Some(key) = compaction_key
        && let Ok(ref ok) = outcome.result
        && let Some(usage) = ok.record.usage
    {
        last_prompt_tokens_for_worker
            .lock_unpoisoned("last prompt tokens lock")
            .insert(key.clone(), usage.input_tokens);
    }
    outcome.compaction = compaction_record;
    outcome
}

/// Stage 3 (retry): when a reasoning call fails with a context-length rejection, compact more
/// aggressively, merge compacted event ids, and retry the provider chain once.
#[allow(clippy::too_many_arguments)]
fn retry_on_length(
    active_req: &monoharness_reason::ModelRequest,
    context_window: Option<u64>,
    candidates: &[(Route, bool)],
    fallback_policy: &crate::config::ModelFallbackConfig,
    circuit_breakers: &CircuitBreakerRegistry,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity_worker: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
    outcome: &WorkerOutcome,
    compaction_record: &mut Option<PendingCompaction>,
    summarize: &mut dyn FnMut(&monoharness_reason::ModelRequest) -> Option<String>,
) -> Option<(WorkerOutcome, PendingCompaction)> {
    if active_req.messages.len() <= 2 {
        return None;
    }
    let Err(ref failure) = outcome.result else {
        return None;
    };
    if !compaction::is_length_rejection(failure) {
        return None;
    }
    let comp = compaction::compact_request(
        active_req,
        compaction::keep_recent_tokens_for_window(context_window),
        context_window,
        true,
        summarize,
    )?;
    if comp.request.messages.len() >= active_req.messages.len() && comp.summary.is_none() {
        return None;
    }
    let (mut merged_ids, mut merged_kept) = compaction_record
        .take()
        .map(|p| (p.source_event_ids, p.kept_event_ids))
        .unwrap_or_default();
    merged_ids.extend(comp.source_event_ids);
    merged_ids.sort_unstable();
    merged_ids.dedup();
    merged_kept.extend(comp.kept_event_ids);
    merged_kept.sort_unstable();
    merged_kept.dedup();
    merged_ids.retain(|id| !merged_kept.contains(id));
    let merged = PendingCompaction {
        source_event_ids: merged_ids,
        kept_event_ids: merged_kept,
        summary: comp.summary,
    };
    let retried = execute_with_failover(
        candidates,
        fallback_policy,
        circuit_breakers,
        &comp.request,
        preview,
        phase_hub,
        stream_activity_worker,
        preview_place,
        call_for_worker,
        wall_start,
        timeout_ms,
        meter,
    );
    Some((retried, merged))
}

pub(super) struct PendingCompaction {
    source_event_ids: Vec<EventId>,
    kept_event_ids: Vec<EventId>,
    summary: Option<String>,
}

pub(super) struct WorkerOutcome {
    pub(super) used: UsedRoute,
    pub(super) first_failure_reason: Option<String>,
    pub(super) result: Result<ModelCallSuccess, ModelCallFailure>,
    pub(super) compaction: Option<PendingCompaction>,
}

pub(super) struct AttemptMeterCtx<'a> {
    pub(super) purpose: ModelPurpose,
    pub(super) clock: &'a Arc<dyn Clock>,
    pub(super) budget: &'a DailyBudgetTracker,
    pub(super) soul_budget: Option<&'a DailyBudgetTracker>,
    pub(super) usage_tx: Option<&'a UsageSink>,
    pub(super) soul_id: Option<&'a str>,
    pub(super) diagnostics: &'a DiagnosticSink,
}

impl AttemptMeterCtx<'_> {
    pub(super) fn record_call(
        &self,
        now: Time,
        purpose: ModelPurpose,
        used: &UsedRoute,
        usage: Option<monoharness_reason::TokenUsage>,
    ) {
        let _ = self.budget.record_call(now, purpose, used, usage);
        if let Some(sb) = self.soul_budget {
            let _ = sb.record_call(now, purpose, used, usage);
        }
    }
}

/// Selects the lowest reasoning effort level declared in `efforts`, or `None` when unknown.
#[must_use]
pub fn lowest_side_call_effort(efforts: &[String]) -> Option<monoharness_reason::ReasoningEffort> {
    use monoharness_reason::ReasoningEffort;
    const ORDER: [ReasoningEffort; 7] = [
        ReasoningEffort::Off,
        ReasoningEffort::Minimal,
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
        ReasoningEffort::XHigh,
        ReasoningEffort::Max,
    ];
    ORDER.into_iter().find(|candidate| {
        efforts
            .iter()
            .any(|declared| declared.trim().eq_ignore_ascii_case(candidate.as_str()))
    })
}

/// Stable provider-visible conversation id for `key` (a place, or a TUI chat id): the value
/// that fills `{conversation_id}` in `[model.extra_headers]` for every model request.
#[must_use]
pub fn conversation_id_for(key: &str) -> String {
    format!("conv_{}", &blake3::hash(key.as_bytes()).to_hex()[..32])
}
