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
                let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                reg.set_task_state(
                    &task.task_id,
                    "running",
                    self.handle.clock().now().as_millis(),
                    None,
                    None,
                    None,
                )?;
                drop(reg);
                self.spawn_delegation_watcher(&task.task_id, &task.receiver_soul_id, baseline);
            }
            Err(e) => {
                let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                reg.set_task_state(
                    &task.task_id,
                    "failed",
                    self.handle.clock().now().as_millis(),
                    Some(crate::souls::bounded_result_summary(&e.message)),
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
    fn spawn_delegation_watcher(&self, task_id: &str, receiver: &str, baseline: usize) {
        let souls = Arc::clone(&self.souls);
        let handle = self.handle.clone();
        let clock = Arc::clone(self.handle.clock());
        let timeout_ms = self
            .config_snapshot()
            .runtime
            .model_timeout_ms
            .max(15_000)
            .saturating_mul(2);
        let task_id = task_id.to_owned();
        let receiver = receiver.to_owned();
        tokio::spawn(async move {
            watch_delegation_completion(
                souls, handle, clock, task_id, receiver, baseline, timeout_ms,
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
async fn watch_delegation_completion(
    souls: Arc<Mutex<crate::souls::SoulRegistry>>,
    handle: GatewayHandle,
    clock: Arc<dyn crate::clock::Clock>,
    task_id: String,
    receiver: String,
    mut scanned: usize,
    timeout_ms: u64,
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
        let _ = reg.set_task_state(
            task_id,
            state,
            clock.now().as_millis(),
            summary.map(|s| crate::souls::bounded_result_summary(&s)),
            error_code,
            error_message,
        );
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut last_speak: Option<String> = None;
    let mut silent_since: Option<(std::time::Instant, monoharness_core::DecisionOutcome)> = None;
    loop {
        {
            let reg = souls.lock_unpoisoned("souls registry lock");
            match reg.task_routable(&task_id) {
                None => return,
                Some(current) if delegation_task_terminal(&current.state) => return,
                Some(_) => {}
            }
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
            return;
        }
        if std::time::Instant::now() >= deadline {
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
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
