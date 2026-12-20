//! Delegating tasks from one assistant to another and watching them to completion.
use super::*;

impl GatewayOwner {
    pub async fn delegations_submit(&self, params: &Value) -> Result<Value, AdminError> {
        self.delegations_submit_as(params, "owner").await
    }

    /// Delegation submit with an explicit authenticated principal (bot-envelope
    /// path for in-process trusted callers). Non-owner principals may only send
    /// as themselves; enforced in the registry with audited refusals.
    pub async fn delegations_submit_as(
        &self,
        params: &Value,
        principal: &str,
    ) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let (task, created) = {
            let mut reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.submit_delegation(params, principal, now_ms)?
        };
        if created && task.routable {
            self.dispatch_delegation_task(&task.task_id).await?;
        }
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        Ok(reg
            .task_routable(&task.task_id)
            .map(|t| t.view(true))
            .unwrap_or_else(|| task.view(true)))
    }

    /// Claims and dispatches one queued delegation task. The claim
    /// (`queued -> dispatched`) is journaled under the registry lock first,
    /// so boot-time draining can never double-dispatch a live submission.
    /// Delivery failures finalize the task as `failed` instead of erroring.
    async fn dispatch_delegation_task(&self, task_id: &str) -> Result<(), AdminError> {
        let task = {
            let mut reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.claim_queued_task(task_id, self.handle.clock().now().as_millis())?
        };
        let Some(task) = task else {
            return Ok(());
        };
        let text = task.message_text.clone().unwrap_or_default();
        let baseline = self
            .soul_events(&task.receiver_soul_id)
            .await
            .map_or(0, |events| events.len());
        match self
            .turn_submit_delegated_to_soul(&text, &task.sender_soul_id, &task.receiver_soul_id)
            .await
        {
            Ok(_) => {
                {
                    let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.set_task_state(
                        &task.task_id,
                        "running",
                        self.handle.clock().now().as_millis(),
                        None,
                        None,
                        None,
                    )?;
                }
                let now = self.handle.clock().now();
                let timeout_ms = self
                    .runtime_settings()
                    .model_timeout_ms
                    .max(120_000)
                    .saturating_mul(2);
                let exp_id = self
                    .handle
                    .open_commitment(
                        Some(&task.sender_soul_id),
                        monoharness_protocol::PlaceId::new(format!("delegation:{}", task.task_id)),
                        monoharness_protocol::ExpectKind::Wait,
                        now.saturating_add_ms(timeout_ms),
                        now.saturating_add_ms(timeout_ms),
                        format!("delegation:{}", task.task_id),
                        None,
                    )
                    .await
                    .ok()
                    .filter(|&id| id > 0);
                self.spawn_delegation_watcher(
                    &task.task_id,
                    &task.sender_soul_id,
                    &task.receiver_soul_id,
                    baseline,
                    exp_id,
                );
            }
            Err(e) => {
                let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                let report = monoharness_protocol::TaskReport {
                    status: monoharness_protocol::TaskReportStatus::Failed,
                    result: crate::souls::bounded_result_summary(&e.message),
                    artifacts: Vec::new(),
                    decisions: Vec::new(),
                    remaining_work_or_risks: vec!["delivery_failed".to_owned()],
                    lessons: Vec::new(),
                    event_refs: Vec::new(),
                };
                reg.set_task_state(
                    &task.task_id,
                    "failed",
                    self.handle.clock().now().as_millis(),
                    Some(report),
                    Some("delivery_failed".to_owned()),
                    Some(e.message.clone()),
                )?;
            }
        }
        Ok(())
    }

    /// Drains delegations that were queued offline (no gateway running at
    /// submit time). Called once at owner boot; returns how many queued tasks
    /// were claimed for dispatch. Tasks whose receiver is unknown stay queued
    /// visibly instead of stranding silently.
    pub async fn drain_queued_delegations(&self) -> usize {
        let queued = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.queued_routable_tasks()
        };
        let mut drained = 0usize;
        for task in &queued {
            if self.dispatch_delegation_task(&task.task_id).await.is_ok() {
                drained += 1;
            }
        }
        drained
    }

    pub fn delegations_get(&self, params: &Value) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .get_task(params, "owner")
    }

    pub fn delegations_list(&self, params: &Value) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .list_tasks(params, "owner")
    }

    /// Spawns the bounded completion watcher for a dispatched delegation: it
    /// scans receiver events past `baseline` and persists the deterministic
    /// `result_summary` on completion/failure (restart reconciles leftovers
    /// to `unknown`, as before).
    fn spawn_delegation_watcher(
        &self,
        task_id: &str,
        sender: &str,
        receiver: &str,
        baseline: usize,
        wait_expectation_id: Option<u64>,
    ) {
        let souls = Arc::clone(&self.souls);
        let handle = self.handle.clone();
        let clock = Arc::clone(self.handle.clock());
        let task_id = task_id.to_owned();
        let sender = sender.to_owned();
        let receiver = receiver.to_owned();
        tokio::spawn(async move {
            watch_delegation_completion(
                souls,
                handle,
                clock,
                task_id,
                sender,
                receiver,
                baseline,
                wait_expectation_id,
            )
            .await;
        });
    }

    pub fn delegations_cancel(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .cancel_task(params, "owner", now_ms)
    }
}

fn delegation_task_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "unknown")
}

/// Bounded watcher finalizing one delegation from receiver events (see
/// `spawn_delegation_watcher`); first terminal signal wins.
#[allow(clippy::too_many_arguments)]
async fn watch_delegation_completion(
    souls: Arc<Mutex<crate::souls::SoulRegistry>>,
    handle: GatewayHandle,
    clock: Arc<dyn crate::clock::Clock>,
    task_id: String,
    sender: String,
    receiver: String,
    mut scanned: usize,
    wait_expectation_id: Option<u64>,
) {
    fn finalize(
        souls: &Arc<Mutex<crate::souls::SoulRegistry>>,
        clock: &Arc<dyn crate::clock::Clock>,
        task_id: &str,
        state: &str,
        summary: Option<String>,
        error_code: Option<String>,
        error_message: Option<String>,
    ) {
        let mut reg = souls.lock_unpoisoned("souls registry lock");
        let Some(current) = reg.task_routable(task_id) else {
            return;
        };
        if delegation_task_terminal(&current.state) {
            return;
        }
        let (state, summary) = if current.cancel_requested && state == "completed" {
            ("cancelled", summary)
        } else {
            (state, summary)
        };
        let report = summary.map(|s| monoharness_protocol::TaskReport {
            status: match state {
                "completed" => monoharness_protocol::TaskReportStatus::Completed,
                "cancelled" => monoharness_protocol::TaskReportStatus::Cancelled,
                "failed" => monoharness_protocol::TaskReportStatus::Failed,
                _ => monoharness_protocol::TaskReportStatus::Incomplete,
            },
            result: crate::souls::bounded_result_summary(&s),
            artifacts: Vec::new(),
            decisions: Vec::new(),
            remaining_work_or_risks: Vec::new(),
            lessons: Vec::new(),
            event_refs: Vec::new(),
        });
        let _ = reg.set_task_state(
            task_id,
            state,
            clock.now().as_millis(),
            report,
            error_code,
            error_message,
        );
    }

    let mut last_speak: Option<String> = None;
    let mut silent_since: Option<(std::time::Instant, monoharness_core::DecisionOutcome)> = None;
    let settle_wait = |handle: &GatewayHandle, sender: &str, state: &'static str| {
        let handle = handle.clone();
        let sender = sender.to_owned();
        let souls = Arc::clone(&souls);
        let task_id = task_id.clone();
        async move {
            if let Some(eid) = wait_expectation_id {
                let next = match state {
                    "completed" => monoharness_core::ExpectationLifecycleState::Answered,
                    "cancelled" => monoharness_core::ExpectationLifecycleState::Cancelled,
                    _ => monoharness_core::ExpectationLifecycleState::Expired,
                };
                let _ = handle
                    .update_commitment(
                        Some(&sender),
                        monoharness_protocol::EventId::new(eid),
                        Some(next),
                        None,
                        None,
                        None,
                    )
                    .await;
            }
            let report = souls
                .lock_unpoisoned("souls registry lock")
                .task_routable(&task_id)
                .and_then(|t| t.report.clone());
            if let Some(report) = report
                && !report.lessons.is_empty()
            {
                let _ = handle
                    .ingest_task_report_lessons(Some(&sender), report)
                    .await;
            }
        }
    };
    loop {
        if let Some(eid) = wait_expectation_id
            && let Ok(waits) = handle
                .list_commitments(
                    Some(&sender),
                    Some(monoharness_protocol::ExpectKind::Wait),
                    true,
                )
                .await
            && let Some(w) = waits.into_iter().find(|w| w.expectation_id == eid)
        {
            if w.state == monoharness_core::ExpectationLifecycleState::Cancelled {
                finalize(&souls, &clock, &task_id, "cancelled", None, None, None);
                return;
            }
            if w.overdue || w.state == monoharness_core::ExpectationLifecycleState::Expired {
                finalize(
                    &souls,
                    &clock,
                    &task_id,
                    "unknown",
                    Some(last_speak.unwrap_or_else(|| {
                        "delegation timed out waiting for receiver turn".to_owned()
                    })),
                    Some("completion_timeout".to_owned()),
                    Some("receiver turn did not complete within the delegation window".to_owned()),
                );
                settle_wait(&handle, &sender, "failed").await;
                return;
            }
        }
        let terminal_action = {
            let reg = souls.lock_unpoisoned("souls registry lock");
            match reg.task_routable(&task_id) {
                None => Some("cancelled"),
                Some(current) if delegation_task_terminal(&current.state) => {
                    Some(match current.state.as_str() {
                        "completed" => "completed",
                        "cancelled" => "cancelled",
                        _ => "failed",
                    })
                }
                Some(_) => None,
            }
        };
        if let Some(st) = terminal_action {
            settle_wait(&handle, &sender, st).await;
            return;
        }
        let events = if receiver == crate::souls::DEFAULT_SOUL_ID {
            handle.read_events().await.unwrap_or_default()
        } else {
            handle
                .read_events_for_soul(Some(&receiver))
                .await
                .unwrap_or_default()
        };
        let fresh: Vec<&EventRecord> = events.iter().skip(scanned).collect();
        scanned = events.len();
        for ev in fresh {
            match &ev.detail {
                Some(EventDetail::Action { capability_id, .. })
                    if capability_id.as_str() == "chat.speak" =>
                {
                    if let Some(text) = chat_text_of_event(ev) {
                        finalize(
                            &souls,
                            &clock,
                            &task_id,
                            "completed",
                            Some(text),
                            None,
                            None,
                        );
                        settle_wait(&handle, &sender, "completed").await;
                        return;
                    }
                }
                Some(EventDetail::Failure {
                    component, detail, ..
                }) => {
                    finalize(
                        &souls,
                        &clock,
                        &task_id,
                        "failed",
                        Some(format!("{component}: {detail}")),
                        Some("turn_failed".to_owned()),
                        Some(detail.clone()),
                    );
                    settle_wait(&handle, &sender, "failed").await;
                    return;
                }
                Some(EventDetail::Decision { outcome, .. })
                    if matches!(
                        outcome,
                        monoharness_core::DecisionOutcome::Silent
                            | monoharness_core::DecisionOutcome::DoorBlocked
                    ) =>
                {
                    silent_since.get_or_insert_with(|| (std::time::Instant::now(), *outcome));
                }
                _ if ev.kind == EventKind::Thought => {
                    if let Some(text) = chat_text_of_event(ev) {
                        last_speak = Some(text);
                    }
                }
                _ => {}
            }
        }
        if let Some((since, outcome)) = silent_since
            && since.elapsed() >= std::time::Duration::from_millis(500)
        {
            if outcome == monoharness_core::DecisionOutcome::DoorBlocked {
                finalize(
                    &souls,
                    &clock,
                    &task_id,
                    "failed",
                    Some(last_speak.unwrap_or_else(|| {
                        "door_blocked: receiver door refused the delegated turn".to_owned()
                    })),
                    Some("door_blocked".to_owned()),
                    Some("receiver door refused the delegated percept".to_owned()),
                );
            } else {
                finalize(
                    &souls,
                    &clock,
                    &task_id,
                    "completed",
                    Some(last_speak.unwrap_or_default()),
                    None,
                    None,
                );
            }
            settle_wait(
                &handle,
                &sender,
                if outcome == monoharness_core::DecisionOutcome::DoorBlocked {
                    "failed"
                } else {
                    "completed"
                },
            )
            .await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
