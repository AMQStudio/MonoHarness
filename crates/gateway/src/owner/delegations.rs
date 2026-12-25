//! Delegating tasks from one assistant to another. The turn that works on a task settles it.
use monoharness_protocol::{TaskReport, TaskReportStatus};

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

    /// One task as the registry knows it.
    #[must_use]
    pub(crate) fn delegation(&self, task_id: &str) -> Option<crate::souls::DelegationTask> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .task_routable(task_id)
    }

    /// See [`crate::souls::SoulRegistry::finished_task_for`].
    #[must_use]
    pub(crate) fn finished_task_for(
        &self,
        soul_id: &str,
        need: &str,
    ) -> Option<crate::souls::DelegationTask> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .finished_task_for(soul_id, need)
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
        let started = self
            .turn_submit_delegated_to_soul(
                &text,
                &task.sender_soul_id,
                &task.receiver_soul_id,
                task.place.as_deref(),
                if task.from_others {
                    monoharness_protocol::Taint::Untrusted
                } else {
                    monoharness_protocol::Taint::Trusted
                },
            )
            .await;
        let refused = match started {
            Ok(outcome) => match outcome["turn_id"].as_str() {
                Some(turn_id) => {
                    self.set_running(&task.task_id)?;
                    self.settle_when_turn_ends(&task, turn_id.to_owned());
                    return Ok(());
                }
                None => (
                    "not_started",
                    "the assistant did not take the task".to_owned(),
                ),
            },
            Err(e) => ("delivery_failed", e.message),
        };
        let (code, message) = refused;
        let report = failed_report(code, &message);
        settle(
            &self.souls,
            self.handle.clock().now(),
            &task.task_id,
            report,
            Some((code, message)),
        );
        Ok(())
    }

    fn set_running(&self, task_id: &str) -> Result<(), AdminError> {
        let now = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .set_task_state(task_id, "running", now, None, None, None)
    }

    /// Settles `task` with the report of the turn that works on it, as soon as that turn ends.
    fn settle_when_turn_ends(&self, task: &crate::souls::DelegationTask, turn_id: String) {
        let souls = Arc::clone(&self.souls);
        let handle = self.handle.clone();
        let clock = Arc::clone(self.handle.clock());
        let (task_id, sender) = (task.task_id.clone(), task.sender_soul_id.clone());
        let receiver = task.receiver_soul_id.clone();
        self.delegated_turns
            .lock_unpoisoned("delegated turns lock")
            .insert(task_id.clone(), (receiver.clone(), turn_id.clone()));
        let turns = Arc::clone(&self.delegated_turns);
        let channels = Arc::clone(self.handle.channels());
        let hook = Arc::clone(&self.channels_changed_hook);
        let receiver_clone = receiver.clone();
        let owner_cost_handle = handle.clone();
        let owner_actor = self.owner_actor.clone();
        let receiver_name = self.soul_display_name(&receiver);
        let title = task
            .message_text
            .as_deref()
            .and_then(|text| text.lines().next())
            .unwrap_or_default()
            .to_owned();
        tokio::spawn(async move {
            let cost_before = owner_cost_handle.total_cost_usd_for_soul(&receiver_clone);
            let (report, error) = match handle.turn_ended(&receiver, &turn_id).await {
                Ok(report) => (report, None),
                Err(e) => {
                    let message = e.to_string();
                    let report = failed_report("turn_failed", &message);
                    (report, Some(("turn_failed", message)))
                }
            };
            let turn_cost =
                (owner_cost_handle.total_cost_usd_for_soul(&receiver_clone) - cost_before).max(0.0);
            if !report.lessons.is_empty() {
                let _ = handle
                    .ingest_task_report_lessons(Some(&sender), report.clone())
                    .await;
            }
            let failed = error.is_some() || matches!(report.status, TaskReportStatus::Failed);
            let final_state = if failed { "failed" } else { "done" };
            let settled_place = channels
                .lock_unpoisoned("channels store lock")
                .update_asked_by_task(&task_id, final_state, vec![json!(turn_id)], turn_cost)
                .ok()
                .flatten();
            let handed = channels
                .lock_unpoisoned("channels store lock")
                .get_asked_by_task(&task_id)
                .is_some_and(|asked| asked.handed);
            if let Some(src_place) = settled_place.as_deref().filter(|_| handed) {
                let result = crate::runtime::extract_plain_message_text(report.result.as_bytes());
                let outcome = match &error {
                    Some((_, message)) => Err(message.as_str()),
                    None if failed => Err(result.as_str()),
                    None => Ok(result.as_str()),
                };
                let note = crate::concierge::finished_note(&receiver_name, &title, outcome);
                let percept = super::turns::delegated_percept(
                    owner_actor,
                    clock.now(),
                    &note,
                    &receiver,
                    &sender,
                    Some(src_place),
                    // The other one may have read anything meanwhile.
                    monoharness_protocol::Taint::Untrusted,
                );
                let _ = handle
                    .submit_and_wait_to_soul(&sender, Input::Percept(Box::new(percept)))
                    .await;
            }
            if let Some(src_place) = settled_place
                && let Some(h) = hook.lock_unpoisoned("channels changed hook lock").clone()
            {
                h(json!({
                    "type": "message_changed",
                    "place": src_place,
                    "message_id": format!("asked-{src_place}"),
                }));
            }
            settle(&souls, clock.now(), &task_id, report, error);
            turns
                .lock_unpoisoned("delegated turns lock")
                .remove(&task_id);
        });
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

    /// Cancels a delegation: one that waits is dropped, and the turn of a running one is stopped,
    /// which settles it.
    pub fn delegations_cancel(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let view = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .cancel_task(params, "owner", now_ms)?;
        let turn = view["task_id"].as_str().and_then(|task_id| {
            let turns = self.delegated_turns.lock_unpoisoned("delegated turns lock");
            turns.get(task_id).cloned()
        });
        if let Some((receiver, turn_id)) = turn {
            let handle = self.handle.clone();
            tokio::spawn(async move {
                let correlation_id = monoharness_protocol::CorrelationId::new(turn_id);
                let _ = handle
                    .submit_and_wait_to_soul(&receiver, Input::CancelTurn { correlation_id })
                    .await;
            });
        }
        Ok(view)
    }
}

fn failed_report(code: &str, message: &str) -> TaskReport {
    TaskReport {
        status: TaskReportStatus::Failed,
        result: message.to_owned(),
        artifacts: Vec::new(),
        decisions: Vec::new(),
        remaining_work_or_risks: vec![code.to_owned()],
        lessons: Vec::new(),
        event_refs: Vec::new(),
    }
}

/// Writes the outcome of a delegation once; a task that has one keeps it.
fn settle(
    souls: &Mutex<crate::souls::SoulRegistry>,
    now: monoharness_protocol::Time,
    task_id: &str,
    mut report: TaskReport,
    error: Option<(&str, String)>,
) {
    let mut reg = souls.lock_unpoisoned("souls registry lock");
    let Some(current) = reg.task_routable(task_id) else {
        return;
    };
    if matches!(
        current.state.as_str(),
        "completed" | "failed" | "cancelled" | "unknown"
    ) {
        return;
    }
    if current.cancel_requested {
        report.status = TaskReportStatus::Cancelled;
    }
    report.result = crate::souls::bounded_result_summary(&report.result);
    let state = match report.status {
        TaskReportStatus::Completed | TaskReportStatus::Incomplete => "completed",
        TaskReportStatus::Failed => "failed",
        TaskReportStatus::Cancelled => "cancelled",
    };
    let error =
        error.or_else(|| (state == "failed").then(|| ("turn_failed", report.result.clone())));
    let (code, message) = error.unzip();
    let code = code.map(ToOwned::to_owned);
    let _ = reg.set_task_state(task_id, state, now.as_millis(), Some(report), code, message);
}
