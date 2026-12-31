//! The turn driver: follows one running turn's gateway events and publishes them as parts to the turn registry.
use super::*;
use crate::turn_fold::ShownItem;
use monoharness_protocol::DisplayItem;

/// Calls that show as something else than a step, or that only wrap another call.
const UNSEEN_CALLS: &[&str] = &[
    "chat.send_media",
    "chat.speak",
    "tool.call",
    "tool.describe",
    "working_memory.update",
];

/// Deduplicates final `chat.speak` texts against already-streamed draft text
/// so `PreviewEvent::Draft` followed by `PreviewEvent::End` never re-emits
/// the full reply or near-identical preambles as duplicate deltas.
pub(super) fn dedup_flush_deltas(
    texts: &[String],
    current_draft: &str,
    last_emitted_draft: &str,
    emitted_text: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut pushed_trimmed: Vec<String> = Vec::new();
    for text in texts {
        let trimmed = text.trim();
        if *text == current_draft
            || *text == last_emitted_draft
            || *text == emitted_text
            || (!trimmed.is_empty()
                && (trimmed == current_draft.trim()
                    || trimmed == last_emitted_draft.trim()
                    || trimmed == emitted_text.trim()
                    || emitted_text.trim_end().ends_with(trimmed)
                    || emitted_text.contains(trimmed)
                    || crate::sse::is_near_duplicate_text(emitted_text, trimmed)
                    || pushed_trimmed
                        .iter()
                        .any(|p| p == trimmed || crate::sse::is_near_duplicate_text(p, trimmed))))
        {
            continue;
        }
        if !last_emitted_draft.is_empty()
            && let Some(suffix) = text.strip_prefix(last_emitted_draft)
        {
            if !suffix.is_empty() {
                out.push(suffix.to_owned());
                pushed_trimmed.push(trimmed.to_owned());
            }
            continue;
        }
        if !current_draft.is_empty()
            && let Some(suffix) = text.strip_prefix(current_draft)
        {
            if !suffix.is_empty() {
                out.push(suffix.to_owned());
                pushed_trimmed.push(trimmed.to_owned());
            }
            continue;
        }
        out.push(text.clone());
        pushed_trimmed.push(trimmed.to_owned());
    }
    out
}

/// Maps a receipt outcome onto the closed tool state set (one producer, no normalizer).
fn tool_state_for_outcome(outcome: &str) -> ToolState {
    match outcome {
        "ok" | "done" | "success" | "completed" => ToolState::Completed,
        "refused" | "denied" => ToolState::Denied,
        "held" => ToolState::AwaitingApproval,
        _ => ToolState::Error,
    }
}

/// MIME types the kit may render inline (generic artifact metadata, no plugin logic).
fn inline_eligible(mime: &str) -> bool {
    matches!(mime, "text/html" | "image/svg+xml")
        || mime.starts_with("image/")
        || mime.starts_with("video/")
}

fn artifact_part_body(id: &str, data: &Value) -> PartBody {
    let text = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
    let mime = text("mime_type");
    let inline = (!mime.is_empty()).then(|| InlineInfo {
        eligible: inline_eligible(&mime),
        mime,
        bytes: data["size_bytes"].as_u64(),
    });
    PartBody::Artifact {
        artifact_id: id.to_owned(),
        title: if data["title"].as_str().is_some_and(|t| !t.is_empty()) {
            text("title")
        } else {
            id.to_owned()
        },
        artifact_kind: text("kind"),
        version: data["version"].as_u64().unwrap_or(1),
        inline,
    }
}

pub(super) struct TurnDriver {
    turns: Arc<ActiveTurnRegistry>,
    sessions: Arc<std::sync::Mutex<crate::artifacts::SessionsMeta>>,
    turn_id: String,
    owner: Arc<GatewayOwner>,
    data_dir: std::path::PathBuf,
    attachments: Arc<std::sync::Mutex<monoharness_gateway::AttachmentStore>>,
    soul_id: String,
    place: String,
    user_prompt: String,
    preview: Option<monoharness_gateway::PreviewSubscription>,
    result_rx: Option<tokio::sync::oneshot::Receiver<Result<Value, TurnError>>>,
    current_draft: String,
    last_emitted_draft: String,
    emitted_text: String,
    cursor_seq: u64,
    seq_rx: tokio::sync::watch::Receiver<u64>,
    ended_rx: tokio::sync::watch::Receiver<bool>,
    seen_window_events: usize,
    pending_tool_ids: std::collections::HashSet<String>,
    held_tool_ids: std::collections::HashSet<String>,
    action_caps_by_id: HashMap<String, String>,
    /// Running child task places (`task:<action id>` -> `<action id>`).
    task_places: HashMap<String, String>,
    /// Display titles of child tasks by action id.
    task_titles: HashMap<String, String>,
    speeches: BTreeMap<String, String>,
    spoken: std::collections::HashSet<String>,
    causal_ids: std::collections::HashSet<u64>,
    /// The turn that an event belongs to, for the events looked up so far.
    turns_by_event: HashMap<u64, Option<String>>,
    final_spoken: bool,
    completed: bool,
    /// When true, completing with no spoken text and no error succeeds silently (open-group wake).
    allow_silent: bool,
    failure: Option<TurnError>,
    /// The turn was cancelled in Core: it ends as interrupted, whatever the model call said.
    cancelled: bool,
    /// Media attachment keys (`path`/`handle`/`id`) already emitted this turn, so one
    /// file yields exactly one live card even if its receipt is observed twice.
    emitted_media_keys: std::collections::HashSet<String>,
    media_parts: usize,
    working: crate::working_context::WorkingContext,
    /// Keeps the next turn of this chat waiting while this one works. A turn that waits for a
    /// person or a job gives it back.
    place_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    last_activity_at: std::time::Instant,
    flushing_started_at: Option<std::time::Instant>,
    finished: bool,
}

impl TurnDriver {
    fn new(
        state: &AppState,
        turn_id: String,
        soul_id: String,
        place: String,
        user_prompt: String,
    ) -> Self {
        let now = std::time::Instant::now();
        let seq_rx = state.owner.handle().subscribe_soul_seq(&soul_id);
        let ended_rx = state.turns.subscribe_turn_ended(&turn_id);
        Self {
            turns: Arc::clone(&state.turns),
            attachments: Arc::clone(&state.attachments),
            sessions: Arc::clone(&state.sessions),
            turn_id,
            owner: Arc::clone(&state.owner),
            data_dir: state.data_dir.clone(),
            soul_id,
            place,
            user_prompt,
            preview: None,
            result_rx: None,
            current_draft: String::new(),
            last_emitted_draft: String::new(),
            emitted_text: String::new(),
            cursor_seq: 0,
            seq_rx,
            ended_rx,
            seen_window_events: 0,
            pending_tool_ids: Default::default(),
            held_tool_ids: Default::default(),
            action_caps_by_id: HashMap::new(),
            task_places: HashMap::new(),
            task_titles: HashMap::new(),
            speeches: Default::default(),
            spoken: Default::default(),
            causal_ids: Default::default(),
            turns_by_event: HashMap::new(),
            final_spoken: false,
            completed: false,
            allow_silent: false,
            failure: None,
            cancelled: false,
            emitted_media_keys: Default::default(),
            media_parts: 0,
            working: crate::working_context::WorkingContext::default(),
            place_guard: None,
            last_activity_at: now,
            flushing_started_at: None,
            finished: false,
        }
    }

    /// Notes stream activity and restarts the flush window when one is open.
    fn touch(&mut self) {
        self.last_activity_at = std::time::Instant::now();
        if self.flushing_started_at.is_some() {
            self.flushing_started_at = Some(std::time::Instant::now());
        }
    }

    fn publish(&self, event: TurnEvent) {
        self.turns
            .publish(&self.turn_id, event, now_ms(&self.owner));
    }

    /// Generates an LLM topic title for the session (also on failed/stopped turns so
    /// they never stay stuck on the raw prompt prefix).
    fn spawn_titler_if_needed(&self) {
        if self.place == CONCIERGE_PLACE || self.user_prompt.trim().is_empty() {
            return;
        }
        if self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_manual_title(&self.place)
        {
            return;
        }
        let assistant = (!self.emitted_text.trim().is_empty()).then(|| self.emitted_text.clone());
        spawn_background_session_titler(
            Arc::clone(&self.owner),
            Arc::clone(&self.turns),
            Arc::clone(&self.sessions),
            self.turn_id.clone(),
            self.soul_id.clone(),
            self.place.clone(),
            self.user_prompt.clone(),
            assistant,
        );
    }

    /// Attributes one finished model call to this turn (`turn.metrics`). Cost comes from the
    /// user's price table and is `None` when unknown: never estimated.
    fn record_model_call(&self, event: &PreviewEvent) {
        let PreviewEvent::ModelCall {
            provider_route,
            model,
            upstream_model,
            effort,
            latency_ms,
            usage,
            ..
        } = event
        else {
            return;
        };
        let cost_usd = usage.and_then(|u| {
            self.owner.call_cost_usd(
                model,
                u.input_tokens,
                u.cached_tokens.unwrap_or(0),
                u.output_tokens,
            )
        });
        self.publish(TurnEvent::ModelCall(ModelCallSample {
            input_tokens: usage.map(|u| u.input_tokens),
            cached_tokens: usage.and_then(|u| u.cached_tokens),
            output_tokens: usage.map(|u| u.output_tokens),
            reasoning_tokens: usage.and_then(|u| u.reasoning_tokens),
            latency_ms: *latency_ms,
            cost_usd,
            cost_source: cost_usd.map(|_| CostSource::PriceTable),
            model_alias: model.clone(),
            provider_route: provider_route.clone(),
            upstream_model: upstream_model.clone(),
            effort: effort.clone(),
        }));
    }

    /// Applies the model calls and reasoning already queued by the gateway, so that a turn's
    /// final call is shown before its terminal status.
    async fn drain_model_calls(&mut self) {
        while let Some(preview) = self.preview.as_mut() {
            let next = tokio::time::timeout(Duration::from_millis(2), preview.recv()).await;
            if let Ok(Some(event)) = &next
                && !self.is_own_request(event.request_id()).await
            {
                continue;
            }
            match next {
                Ok(Some(call @ PreviewEvent::ModelCall { .. })) => self.record_model_call(&call),
                Ok(Some(PreviewEvent::Reasoning { text, .. })) if !text.is_empty() => {
                    self.publish(TurnEvent::Thinking { text });
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
    }

    fn phase(&self, phase: &str, tool: Option<&str>) {
        let parked_phase = matches!(
            phase,
            "approval_wait" | "waiting_for_question" | "waiting_background"
        );
        // A late preview/model phase must not overwrite a parked turn's phase.
        if !parked_phase && self.turns.is_parked(&self.turn_id) {
            return;
        }
        self.publish(TurnEvent::Phase {
            phase: phase.to_owned(),
            tool_name: tool.map(str::to_owned),
            attempt: None,
            detail: None,
        });
    }

    fn part(&self, id: impl Into<String>, status: PartStatus, body: PartBody) {
        self.publish(TurnEvent::Part(Part::new(id, status, body)));
    }

    fn set_tool_state(
        &self,
        call_id: &str,
        state: ToolState,
        result: Option<Value>,
        display: Vec<ShownItem>,
        plugin_id: Option<String>,
    ) {
        self.publish(TurnEvent::ToolUpdate {
            call_id: call_id.to_owned(),
            state,
            result,
            is_error: matches!(state, ToolState::Error | ToolState::Denied),
            display,
            plugin_id,
        });
    }

    fn publish_tasks(&self, tasks: Vec<WorkingTask>) {
        let open = tasks.iter().any(|t| {
            !matches!(
                t.status,
                WorkingTaskStatus::Completed | WorkingTaskStatus::Failed
            )
        });
        let status = if open {
            PartStatus::Running
        } else {
            PartStatus::Done
        };
        self.part("tasks", status, PartBody::Tasks { tasks });
    }

    fn publish_question(&self, question: TurnQuestionItem) {
        let (status, state) = if question.answered {
            (PartStatus::Done, QuestionState::Answered)
        } else if question.dismissed {
            (PartStatus::Done, QuestionState::Dismissed)
        } else {
            (PartStatus::Running, QuestionState::Pending)
        };
        self.part(
            format!("question:{}", question.id),
            status,
            PartBody::Question { question, state },
        );
    }

    fn speech(&mut self, id: &str, role: &str, text: &str) {
        if text.trim().is_empty() || !self.spoken.insert(id.to_owned()) {
            return;
        }
        for delta in dedup_flush_deltas(
            &[text.to_owned()],
            &self.current_draft,
            &self.last_emitted_draft,
            &self.emitted_text,
        ) {
            let suffix = if self.emitted_text.is_empty() || delta.starts_with('\n') {
                delta
            } else {
                format!("\n\n{delta}")
            };
            self.emitted_text.push_str(&suffix);
            self.publish(TurnEvent::Delta { text: suffix });
        }
        let speech_role = match role {
            "opening" => SpeechRole::Opening,
            "final" => SpeechRole::Final,
            _ => SpeechRole::Progress,
        };
        self.part(
            format!("speech:{id}"),
            PartStatus::Done,
            PartBody::Speech {
                role: speech_role,
                text: text.to_owned(),
            },
        );
        self.last_emitted_draft.clear();
        self.final_spoken = role == "final";
    }

    /// Opens the step of an action. A held action has its step from the moment it is held, so
    /// it is on the record whether it later runs, is denied or expires.
    fn tool_action(&mut self, ev: &Value, aid: &str, cap: &str) {
        let held = event_kind(ev) == "receipt";
        self.action_caps_by_id
            .insert(aid.to_owned(), cap.to_owned());
        if cap == "chat.speak" {
            self.speeches
                .insert(aid.to_owned(), crate::sse::action_text(ev));
            return;
        }
        // A plan/task update is bookkeeping, not new work output: it must not clear
        // `final_spoken` (a batch with chat.speak + working_memory.update previously
        // ended with completed=true, final_spoken=false -> empty_reply).
        if cap == "working_memory.update" {
            let args = ev.get("payload").cloned().map(decode_payload_value);
            if let Some(tasks) = extract_tasks_from_working_memory_payload(args.as_ref()) {
                self.working.tasks.clone_from(&tasks);
                self.publish_tasks(tasks);
            }
            return;
        }
        // Media delivery is rendered as a delivery card from its receipt, not as a
        // raw tool row; it must not clear a final speech from the same batch.
        if cap == "chat.send_media" {
            return;
        }
        // A side task is shown as one background job line rather than a raw tool row.
        if cap == "task.start" {
            let args = ev
                .get("payload")
                .cloned()
                .map(decode_payload_value)
                .and_then(|v| parse_value_json(&v));
            let title = args
                .as_ref()
                .and_then(|v| v.get("title")?.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| self.owner.runlog().mask(t))
                .map(|t| t.chars().take(80).collect::<String>())
                .unwrap_or_else(|| "task".to_owned());
            let task_place = format!("task:{aid}");
            self.task_places.insert(task_place.clone(), aid.to_owned());
            self.task_titles.insert(aid.to_owned(), title.clone());
            self.publish(TurnEvent::JobUpdate {
                job_id: aid.to_owned(),
                command: Some(title),
                state: JobState::Running,
                exit_code: None,
                output_preview: None,
                place: Some(task_place),
                activity: Some("queued".to_owned()),
            });
            return;
        }
        self.final_spoken = false;
        // Synchronous actions can finish without a separate asynchronous receipt.
        if cap != "receipt.read" {
            self.pending_tool_ids.insert(aid.to_owned());
        }
        let args = ev.get("payload").cloned().map(decode_payload_value);
        let action = self.step_text(cap, args.as_ref());
        let body = PartBody::Tool {
            call_id: aid.to_owned(),
            name: cap.to_owned(),
            state: if held {
                ToolState::AwaitingApproval
            } else {
                ToolState::Running
            },
            args: self.safe_detail(args),
            result: None,
            is_error: false,
            approval_id: (held || self.held_tool_ids.contains(aid)).then(|| aid.to_owned()),
            action: Some(Box::new(action)),
            display: Vec::new(),
            plugin_id: None,
        };
        self.part(format!("tool:{aid}"), PartStatus::Running, body);
        if !held {
            self.phase("tool_call", Some(cap));
        }
    }

    /// The step text of an action. Its subject is the argument the manifest names, masked and
    /// cut to a readable length; the request that asks the owner shows it whole.
    fn step_text(&self, capability_id: &str, args: Option<&Value>) -> ActionText {
        let parsed = args.and_then(parse_value_json);
        let text = (self.owner.handle().router())
            .capability_text(capability_id)
            .for_call(capability_id, parsed.as_ref());
        let subject = text.subject.as_deref().and_then(|name| {
            let value = parsed.as_ref()?.get(name)?.as_str()?.trim();
            if name == "plugin_id" {
                return Some(self.owner.plugin_name(value));
            }
            let masked = self.owner.runlog().mask(value);
            (!masked.is_empty()).then(|| masked.chars().take(300).collect())
        });
        ActionText {
            kind: text.kind,
            label: text.label,
            subject,
            activity: text.activity,
        }
    }

    // Project a bounded set of display fields. Never copy whole request bodies,
    // credentials, interaction values or binary content into public traces.
    fn safe_detail(&self, raw: Option<Value>) -> Option<Value> {
        project_safe_detail(raw, |s| self.owner.runlog().mask(s))
    }

    /// The plugin whose body offers `cap`. An assistant's own instance is named `<plugin>@<soul>`.
    fn plugin_of(&self, cap: &str) -> Option<String> {
        let bodies = self.owner.handle().router().capabilities_by_body();
        let (body, _) = bodies
            .iter()
            .find(|(_, caps)| caps.iter().any(|c| c.id.as_str() == cap))?;
        let shared = self.owner.body_to_plugin_map().remove(body.as_str());
        Some(shared.unwrap_or_else(|| {
            let id = body.as_str();
            id.split_once('@')
                .map_or(id, |(plugin, _)| plugin)
                .to_owned()
        }))
    }

    /// The typed results of a receipt, masked. Long text goes to the attachment store.
    fn shown_items(&self, result: &Value) -> Vec<ShownItem> {
        let items = result
            .get("display")
            .and_then(|v| serde_json::from_value::<Vec<DisplayItem>>(v.clone()).ok())
            .unwrap_or_default();
        let mask = |s: &mut String| *s = self.owner.runlog().mask(s);
        items
            .into_iter()
            .map(|mut item| {
                let text = match &mut item {
                    DisplayItem::Diff { path, patch, .. } => {
                        mask(path);
                        mask(patch);
                        Some(&*patch)
                    }
                    DisplayItem::Terminal {
                        command, output, ..
                    } => {
                        mask(command);
                        mask(output);
                        Some(&*output)
                    }
                    DisplayItem::File { name, .. } => {
                        mask(name);
                        None
                    }
                };
                let full = text
                    .filter(|t| t.len() > MAX_INLINE_ATTACHMENT_BYTES)
                    .and_then(|t| self.store_text(t));
                item.cut(MAX_INLINE_ATTACHMENT_BYTES);
                ShownItem { item, full }
            })
            .collect()
    }

    fn store_text(&self, text: &str) -> Option<String> {
        super::attachments::store_web_file(
            &self.attachments,
            self.owner.owner_actor(),
            self.owner.handle().clock().now(),
            monoharness_protocol::ModalitySlot::SensorBlob,
            text.as_bytes(),
            "output.txt",
            "text/plain; charset=utf-8",
        )
        .ok()
        .map(|handle| handle.handle_id)
    }

    fn media(&mut self, result: &Value) {
        let Some(items) = result["attachments"].as_array() else {
            return;
        };
        let fresh: Vec<_> = items
            .iter()
            .filter(|item| {
                let key = ["path", "handle", "id"]
                    .iter()
                    .find_map(|key| item[*key].as_str())
                    .map_or_else(|| item.to_string(), str::to_owned);
                self.emitted_media_keys.insert(key)
            })
            .cloned()
            .collect();
        if fresh.is_empty() {
            return;
        }
        let caption = fresh
            .iter()
            .find_map(|a| a["caption"].as_str())
            .map(str::to_owned);
        let _ = caption;
        let n = self.media_parts;
        self.media_parts += 1;
        self.part(
            format!("media:{n}"),
            PartStatus::Done,
            PartBody::Media { items: fresh },
        );
    }

    async fn receipt(&mut self, ev: &Value, aid: &str) {
        let outcome = detail_field(ev, "outcome")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_ascii_lowercase();
        if outcome == "held"
            && let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
        {
            // The receipt says that the action is held, not what it would run.
            let payload = self.held_payload(aid).await;
            let mut held = ev.clone();
            held["payload"] = json!(payload);
            self.tool_action(&held, aid, cap);
            let request = match payload {
                Some(text) => {
                    super::approvals::approval_request(&self.owner, cap, &text).await
                }
                None => None,
            };
            self.hold(aid, request);
            self.pending_tool_ids.remove(aid);
            return;
        }
        if outcome == "refused"
            && !self.action_caps_by_id.contains_key(aid)
            && detail_field(ev, "reason_code").is_some_and(Value::is_string)
            && let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
        {
            // A rule refused the action before it started, so no action event opened its step.
            let mut refused = ev.clone();
            refused["kind"] = json!("action");
            refused["payload"] = Value::Null;
            let spoken = self.final_spoken;
            self.tool_action(&refused, aid, cap);
            self.final_spoken = spoken;
        }
        let Some(cap) = self.action_caps_by_id.get(aid).cloned() else {
            return;
        };
        self.pending_tool_ids.remove(aid);
        // The owner may have answered elsewhere.
        if self.held_tool_ids.remove(aid)
            && self
                .turns
                .pending_origin(&self.soul_id, "approval", aid)
                .is_some()
        {
            let approved = tool_state_for_outcome(&outcome) != ToolState::Denied;
            let now = now_ms(&self.owner);
            self.turns
                .approval_resolved(&self.turn_id, aid, approved, None, now);
        }
        if cap == "chat.speak" {
            return;
        }
        if cap == "task.start" {
            let task_place = format!("task:{aid}");
            self.task_places.remove(&task_place);
            let title = self.task_titles.get(aid).cloned();
            let raw = detail_field(ev, "detail")
                .filter(|v| !v.is_null())
                .or_else(|| ev.get("payload"))
                .cloned()
                .map(decode_payload_value);
            let parsed = raw.as_ref().and_then(parse_value_json);
            let status = parsed
                .as_ref()
                .and_then(|v| v.get("status")?.as_str())
                .unwrap_or(if matches!(outcome.as_str(), "ok" | "done") {
                    "completed"
                } else {
                    "failed"
                });
            let result_text = parsed
                .as_ref()
                .and_then(|v| v.get("result")?.as_str())
                .or_else(|| raw.as_ref().and_then(Value::as_str))
                .map(|s| self.owner.runlog().mask(s.trim()))
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(1200).collect::<String>());
            let (state, exit_code) = match status {
                "cancelled" => (JobState::Lost, None),
                "failed" => (JobState::Exited, Some(1)),
                _ => (JobState::Exited, Some(0)),
            };
            self.publish(TurnEvent::JobUpdate {
                job_id: aid.to_owned(),
                command: title,
                state,
                exit_code,
                output_preview: result_text,
                place: Some(task_place),
                activity: None,
            });
            self.phase("waiting_model", None);
            return;
        }
        let raw = detail_field(ev, "detail")
            .filter(|v| !v.is_null())
            .or_else(|| ev.get("payload"))
            .cloned()
            .map(decode_payload_value);
        let safe = self.safe_detail(raw.clone());
        let result = maybe_spill_tool_result(
            &mut self.working,
            &self.data_dir,
            &self.turn_id,
            aid,
            &cap,
            safe,
        );
        let data = raw.as_ref().and_then(parse_value_json);
        let display = data.as_ref().map_or_else(Vec::new, |d| self.shown_items(d));
        let holds_file = display
            .iter()
            .any(|shown| matches!(shown.item, DisplayItem::File { .. }));
        let plugin_id = holds_file.then(|| self.plugin_of(&cap)).flatten();
        self.set_tool_state(
            aid,
            tool_state_for_outcome(&outcome),
            result,
            display,
            plugin_id,
        );
        self.phase("waiting_model", None);
        if !matches!(outcome.as_str(), "ok" | "done") {
            return;
        }
        let Some(data) = data else {
            return;
        };
        if cap == "chat.send_media" {
            self.media(&data);
        }
        if let Some(ui_parts) = data["ui_parts"].as_array()
            && let Some(plugin_id) = self.plugin_of(&cap)
        {
            for (idx, entry) in ui_parts.iter().enumerate() {
                let Some(kind) = entry
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let part_data = entry.get("data").cloned().unwrap_or(Value::Null);
                let part_type = format!("plugin:{plugin_id}/{kind}");
                self.part(
                    format!("{part_type}:{aid}:{idx}"),
                    PartStatus::Done,
                    PartBody::PluginPart {
                        part_type,
                        plugin_id: plugin_id.clone(),
                        part_kind: kind.to_owned(),
                        data: part_data,
                    },
                );
            }
        }
        if let Some(part_type) = data["part_type"]
            .as_str()
            .filter(|s| s.starts_with("plugin:"))
        {
            let id = data["id"].as_str().filter(|s| !s.is_empty()).unwrap_or(aid);
            self.part(
                format!("{part_type}:{id}"),
                PartStatus::Done,
                artifact_part_body(id, &data),
            );
        }
        if data["job_id"].is_string() {
            let mut job = self
                .safe_detail(Some(data.clone()))
                .unwrap_or_else(|| json!({}));
            for field in ["bg", "running"] {
                job[field] = data[field].clone();
            }
            self.emit_bg_events_from_receipt(Some(&job));
        }
        self.emit_interaction_events_from_receipt(&cap, Some(&data))
            .await;
    }

    /// The exact payload the owner is asked to allow. The approval is recorded right after the
    /// receipt, so it may take a moment to appear.
    async fn held_payload(&self, aid: &str) -> Option<String> {
        for _ in 0..20 {
            let pending = if self.soul_id == DEFAULT_SOUL_ID {
                self.owner.approvals_pending().await
            } else {
                self.owner.approvals_pending_for_soul(&self.soul_id).await
            };
            let entry = pending.ok()?.into_iter().find(|e| e.action_id == aid);
            if let Some(entry) = entry {
                return Some(entry.canonical_payload_utf8);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        None
    }

    fn hold(&mut self, aid: &str, request: Option<ApprovalRequest>) {
        if aid.is_empty() || !self.held_tool_ids.insert(aid.to_owned()) {
            return;
        }
        self.phase("approval_wait", None);
        self.publish(TurnEvent::ApprovalRequested {
            action_id: Some(aid.to_owned()),
            soul_id: self.soul_id.clone(),
            place: self.place.clone(),
            verdict: None,
            request: request.map(Box::new),
        });
    }

    async fn event(&self, id: u64) -> Option<Value> {
        let id = monoharness_protocol::EventId::new(id);
        let handle = self.owner.handle();
        let found = handle.get_event_for_soul(Some(&self.soul_id), id).await;
        serde_json::to_value(found.ok()??).ok()
    }

    /// The turn that `ev` names itself.
    fn turn_named_by(ev: &Value) -> Option<String> {
        if let Some(id) = detail_field(ev, "correlation_id").and_then(Value::as_str) {
            return Some(id.to_owned());
        }
        let label = detail_field(ev, "label")?.as_str()?;
        if !label.starts_with("turn.") {
            return None;
        }
        let data = parse_value_json(&decode_payload_value(ev.get("payload")?.clone()))?;
        data["turn_id"].as_str().map(str::to_owned)
    }

    /// The turn that `ev` belongs to: the one it names, or the one its nearest cause names.
    async fn turn_of(&mut self, ev: &Value) -> Option<String> {
        if let Some(turn) = Self::turn_named_by(ev) {
            return Some(turn);
        }
        for cause in event_caused_by(ev) {
            if let Some(turn) = self.turn_named_by_event(cause).await {
                return Some(turn);
            }
        }
        None
    }

    async fn turn_named_by_event(&mut self, id: u64) -> Option<String> {
        if let Some(known) = self.turns_by_event.get(&id) {
            return known.clone();
        }
        let turn = Self::turn_named_by(&self.event(id).await?);
        self.turns_by_event.insert(id, turn.clone());
        turn
    }

    /// Whether the model call `request` works for this turn. It has the id of the event that
    /// woke the model.
    async fn is_own_request(&mut self, request: u64) -> bool {
        if let Some(known) = self.turns_by_event.get(&request) {
            return known.as_ref().is_none_or(|turn| *turn == self.turn_id);
        }
        let Some(event) = self.event(request).await else {
            // Event not yet visible in the read view: accept this soul-scoped frame for now,
            // without caching so later frames still verify turn ownership.
            return true;
        };
        let turn = self.turn_of(&event).await;
        if let Some(ref resolved) = turn {
            self.turns_by_event.insert(request, Some(resolved.clone()));
            return resolved == &self.turn_id;
        }
        true
    }

    /// Shows a message that joined the running turn (never internal director wake prompts).
    async fn message(&mut self, event_id: u64) {
        let Some(event) = self.event(event_id).await else {
            return;
        };
        if event_kind(&event) != "percept" || crate::sse::event_actor(&event) == "director" {
            return;
        }
        let (text, attachments) = crate::sse::user_message(&event, &self.place);
        let schedule = monoharness_gateway::fired_schedule(&text).map(|(name, _)| name.to_owned());
        self.part(
            format!("message:{event_id}"),
            PartStatus::Done,
            PartBody::Message {
                text,
                attachments,
                schedule,
            },
        );
    }

    async fn observe_marker(&mut self, label: &str, data: &Value) {
        let aid = data["action_id"].as_str().unwrap_or_default();
        match label {
            "turn.speech" => {
                if let Some(text) = self
                    .speeches
                    .get(aid)
                    .cloned()
                    .or_else(|| data["text"].as_str().map(str::to_owned))
                {
                    self.speech(
                        aid,
                        data["speech_role"].as_str().unwrap_or("progress"),
                        &text,
                    );
                }
            }
            "turn.waiting_approval" => self.hold(aid, None),
            "turn.waiting_background" => self.phase("waiting_background", None),
            "turn.waiting_question" => {
                if let (Some(id), Some(prompt)) =
                    (data["question_id"].as_str(), data["question"].as_str())
                {
                    // A receipt-driven interaction card may already be persisted in the
                    // book with richer options; never overwrite it with the marker's summary.
                    if let Some((_, known)) = find_question_in_book(&self.owner, id).await {
                        self.publish_question(known.item);
                    } else {
                        let question = TurnQuestionItem {
                            id: id.into(),
                            header: data["header"].as_str().unwrap_or("").into(),
                            question: prompt.into(),
                            options: serde_json::from_value(data["options"].clone())
                                .unwrap_or_default(),
                            fields: Vec::new(),
                            multiple: data["multiple"].as_bool().unwrap_or(false),
                            custom: data["custom"].as_bool().unwrap_or(true),
                            secret: data["secret"].as_bool().unwrap_or(false),
                            connects: None,
                            answered: false,
                            dismissed: false,
                            answers: None,
                        };
                        let _ = open_question_in_book(
                            &self.owner,
                            &self.soul_id,
                            &self.place,
                            &self.turn_id,
                            &question,
                        )
                        .await;
                        self.publish_question(question);
                    }
                }
                self.phase("waiting_for_question", None);
            }
            // The reply that was streamed is held back: it is not part of the turn.
            "turn.check" if data["reply_held_back"] == true => {
                self.publish(TurnEvent::Phase {
                    phase: "retry".to_owned(),
                    tool_name: None,
                    attempt: None,
                    detail: Some("unresolved_work".to_owned()),
                });
            }
            "turn.input" => {
                if let Some(id) = data["event_id"].as_u64() {
                    self.message(id).await;
                }
            }
            "turn.question_resolved" => {
                // An answer from the card carries the id of this turn; a message does not.
                if let Some(id) = data["answer_event_id"].as_u64()
                    && let Some(event) = self.event(id).await
                    && detail_field(&event, "correlation_id").and_then(Value::as_str)
                        != Some(self.turn_id.as_str())
                {
                    self.message(id).await;
                    // The card of a question that came after the message is still open.
                    let question = data["question_id"].as_str().unwrap_or_default();
                    if let Some((book_id, asked)) =
                        find_question_in_book(&self.owner, question).await
                    {
                        close_question(&self.owner, &self.turns, book_id, asked, Vec::new(), true)
                            .await;
                    }
                }
                self.phase("waiting_model", None);
            }
            "turn.recovery" => self.phase("waiting_model", None),
            "turn.background_completed" => {
                if let Some(id) = data["job_id"].as_str() {
                    let preview_raw = data["stderr_tail"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| {
                            data["stdout_tail"]
                                .as_str()
                                .filter(|s| !s.trim().is_empty())
                        });
                    let output_preview =
                        preview_raw.map(|s| s.chars().take(240).collect::<String>());
                    self.publish(TurnEvent::JobUpdate {
                        job_id: id.to_owned(),
                        command: None,
                        state: JobState::Exited,
                        exit_code: data["exit_code"]
                            .as_i64()
                            .and_then(|c| i32::try_from(c).ok()),
                        output_preview,
                        place: None,
                        activity: None,
                    });
                }
                self.phase("waiting_model", None);
            }
            "turn.completed" => {
                self.completed = true;
                crate::routes::sessions::emit_plugin_event_for_owner(
                    &self.owner,
                    "turn.completed",
                    json!({
                        "turn_id": self.turn_id,
                        "soul_id": self.soul_id,
                        "place": self.place,
                    }),
                );
            }
            "turn.cancelled" => self.cancelled = true,
            "turn.failed" => {
                let reason = data["reason"].as_str().unwrap_or("turn_failed");
                let mut failure = classify_turn_error(reason);
                if let Some(id) = data["last_receipt"].as_u64()
                    && let Some(event) = self.event(id).await
                {
                    let text = crate::sse::value_text(&event["payload"]);
                    failure = failure.with_last_error(&self.owner.runlog().mask(&text));
                }
                self.failure = Some(failure);
            }
            _ => {}
        }
    }

    /// Reads what is new in the log. `true` when there is nothing left to follow.
    async fn poll_flush_step(&mut self) -> bool {
        let mut error = None;
        loop {
            let Ok(batch) = self
                .owner
                .events_since_seq(self.cursor_seq, 256, Some(&self.soul_id))
                .await
            else {
                // The gateway has stopped. The next process goes on with this turn.
                return true;
            };
            let Some(events) = batch["events"].as_array() else {
                return false;
            };
            if events.is_empty() {
                if let Some(total) = batch["total"].as_u64() {
                    self.cursor_seq = self.cursor_seq.max(total);
                }
                break;
            }
            // What was streamed while the log was read comes before what the log says.
            if self.preview.as_ref().is_some_and(|p| p.has_next()) {
                return false;
            }
            let batch_len = events.len();
            self.seen_window_events += batch_len;
            if let Some(last_seq) = events
                .last()
                .and_then(|ev| ev.get("seq").and_then(Value::as_u64))
            {
                self.cursor_seq = self.cursor_seq.max(last_seq);
            }
            for ev in events {
                let kind = event_kind(ev);
                let aid = detail_field(ev, "action_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let ev_place = event_place(ev);
                let task_aid = self.task_places.get(&ev_place).cloned().or_else(|| {
                    let tid = Self::turn_named_by(ev)?;
                    let a = tid.strip_prefix("turn-task-")?;
                    self.task_places.get(&format!("task:{a}")).cloned()
                });
                if let Some(task_aid) = task_aid {
                    self.observe_task_event(ev, &task_aid, &kind, aid).await;
                    continue;
                }
                if kind == "verdict"
                    && let Some(label) = detail_field(ev, "label").and_then(Value::as_str)
                    && label.starts_with("turn.")
                {
                    if let Some(data) = ev
                        .get("payload")
                        .cloned()
                        .map(decode_payload_value)
                        .as_ref()
                        .and_then(parse_value_json)
                        && data["turn_id"] == self.turn_id
                    {
                        self.observe_marker(label, &data).await;
                    }
                    continue;
                }
                let belongs = (!aid.is_empty() && self.action_caps_by_id.contains_key(aid))
                    || match self.turn_of(ev).await {
                        Some(turn) => turn == self.turn_id,
                        None => {
                            event_place(ev) == self.place
                                || event_caused_by(ev)
                                    .iter()
                                    .any(|id| self.causal_ids.contains(id))
                        }
                    };
                if !belongs {
                    continue;
                }
                self.causal_ids.insert(event_id_value(ev));
                self.last_activity_at = std::time::Instant::now();
                match kind.as_str() {
                    "action" => {
                        if let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
                        {
                            self.tool_action(ev, aid, cap);
                        }
                    }
                    "receipt" => self.receipt(ev, aid).await,
                    // Only a model-call failure is terminal here. Withheld/decision
                    // records are intermediate: the logical turn recovers and its
                    // terminal state is signalled by turn.completed / turn.failed.
                    "failure" => {
                        if let Some(e) = extract_turn_error(std::slice::from_ref(ev), &self.place) {
                            error = Some(e);
                        }
                    }
                    _ => {}
                }
            }
            if batch_len < 256 {
                break;
            }
        }
        if !self.current_draft.is_empty() {
            return false;
        }
        if self.cancelled {
            self.drain_model_calls().await;
            self.publish(TurnEvent::Cancelled);
            return true;
        }
        // A structured provider error extracted from the failure event wins
        // over the generic turn.failed marker reason; classify the marker
        // reason only when no structured error was found.
        let failure = self.failure.take();
        if error.is_none()
            && let Some(failure) = failure
        {
            error = Some(failure);
        }
        if !self.completed && error.is_none() {
            return false;
        }
        if self.completed
            && (self.final_spoken || (self.allow_silent && error.is_none()))
            && self.pending_tool_ids.is_empty()
        {
            self.drain_model_calls().await;
            self.publish(TurnEvent::Done { ok: true });
            self.spawn_titler_if_needed();
        } else {
            let mut err = error.unwrap_or_else(|| TurnError::empty_reply(self.place.clone()));
            err.localize_for_owner(&self.owner);
            err.record(&self.owner, &self.place);
            self.drain_model_calls().await;
            self.publish(TurnEvent::Error {
                payload: err.payload(),
            });
            self.publish(TurnEvent::Done { ok: false });
            // Failed/stopped turns still get a proper LLM title instead of the raw prompt prefix.
            self.spawn_titler_if_needed();
        }
        true
    }

    async fn observe_task_event(&mut self, ev: &Value, task_aid: &str, kind: &str, aid: &str) {
        let task_place = format!("task:{task_aid}");
        let update_activity = |this: &Self, activity: String| {
            this.publish(TurnEvent::JobUpdate {
                job_id: task_aid.to_owned(),
                command: this.task_titles.get(task_aid).cloned(),
                state: JobState::Running,
                exit_code: None,
                output_preview: None,
                place: Some(task_place.clone()),
                activity: Some(activity),
            });
        };
        match kind {
            "verdict" => {
                if detail_field(ev, "label").and_then(Value::as_str) == Some("turn.started") {
                    update_activity(self, "thinking".to_owned());
                }
            }
            "action" => {
                if let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
                    && !matches!(cap, "task.report" | "working_memory.update")
                {
                    let args = ev.get("payload").cloned().map(decode_payload_value);
                    let text = self.step_text(cap, args.as_ref());
                    let label = match text.subject {
                        Some(subject) => format!("{}: {subject}", text.label),
                        None => text.label,
                    };
                    update_activity(self, label);
                }
            }
            "receipt" => {
                let outcome = detail_field(ev, "outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if outcome == "held"
                    && let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
                {
                    let payload = self.held_payload(aid).await;
                    let request = match payload {
                        Some(text) => {
                            super::approvals::approval_request(&self.owner, cap, &text).await
                        }
                        None => None,
                    };
                    self.hold(aid, request);
                    update_activity(self, "waiting_approval".to_owned());
                } else {
                    update_activity(self, "thinking".to_owned());
                }
            }
            _ => {}
        }
    }

    fn emit_bg_events_from_receipt(&mut self, raw_res: Option<&Value>) {
        let Some(parsed) = raw_res.and_then(parse_value_json) else {
            return;
        };
        if parsed.get("bg").and_then(Value::as_bool).unwrap_or(false)
            && let Some(job_id) = parsed.get("job_id").and_then(Value::as_str)
        {
            let command = parsed
                .get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let status = parsed
                .get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            self.working
                .upsert_bg_task(crate::working_context::BgTaskSummary {
                    job_id: job_id.to_owned(),
                    command: command.clone(),
                    status: status.clone().unwrap_or_else(|| "running".to_owned()),
                    exit_code: None,
                    output_preview: None,
                });
            self.publish(TurnEvent::JobUpdate {
                job_id: job_id.to_owned(),
                command,
                state: JobState::Running,
                exit_code: None,
                output_preview: None,
                place: None,
                activity: None,
            });
            return;
        }
        if (parsed.get("running").is_some() || parsed.get("exit_code").is_some())
            && let Some(job_id) = parsed.get("job_id").and_then(Value::as_str)
        {
            let status = parsed
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("exited")
                .to_owned();
            let exit_code = parsed
                .get("exit_code")
                .and_then(Value::as_i64)
                .and_then(|c| i32::try_from(c).ok());
            let stdout = parsed.get("stdout").and_then(Value::as_str).unwrap_or("");
            let stderr = parsed.get("stderr").and_then(Value::as_str).unwrap_or("");
            let preview_raw = if stderr.is_empty() { stdout } else { stderr };
            let output_preview = (!preview_raw.trim().is_empty())
                .then(|| preview_raw.chars().take(240).collect::<String>());
            self.working
                .upsert_bg_task(crate::working_context::BgTaskSummary {
                    job_id: job_id.to_owned(),
                    command: parsed
                        .get("command")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    status: status.clone(),
                    exit_code,
                    output_preview: output_preview.clone(),
                });
            let state = if status == "running" {
                JobState::Running
            } else {
                JobState::Exited
            };
            self.publish(TurnEvent::JobUpdate {
                job_id: job_id.to_owned(),
                command: None,
                state,
                exit_code,
                output_preview,
                place: None,
                activity: None,
            });
        }
    }

    async fn emit_interaction_events_from_receipt(&self, cap_id: &str, raw_res: Option<&Value>) {
        if !matches!(
            cap_id,
            "system.interaction_request" | "system.plugin_manage"
        ) {
            return;
        }
        let Some(parsed) = raw_res.and_then(parse_value_json) else {
            return;
        };
        let Some(interaction_id) = parsed.get("interaction_id").and_then(Value::as_str) else {
            return;
        };
        let Some(sess) = self.owner.interactions().get(interaction_id) else {
            return;
        };
        self.turns.emit_global(json!({
            "type": "interaction_request",
            "interaction": sess,
            "place": self.place,
            "soul_id": self.soul_id,
        }));
        if let Some(question) = interaction_to_turn_question(&sess) {
            let _ = open_question_in_book(
                &self.owner,
                &self.soul_id,
                &self.place,
                &self.turn_id,
                &question,
            )
            .await;
            if question.connects.is_some() {
                follow_connection(
                    Arc::clone(&self.owner),
                    Arc::clone(&self.turns),
                    question.id.clone(),
                );
            } else {
                self.phase("waiting_for_question", None);
            }
            self.publish_question(question);
        }
    }
}

pub(super) async fn run_turn_driver(mut drv: TurnDriver) {
    let mut needs_flush_read = drv.flushing_started_at.is_some();
    while !drv.finished {
        if *drv.ended_rx.borrow() || !drv.turns.contains_running(&drv.turn_id) {
            drv.finished = true;
            break;
        }
        drv.turns.heartbeat(&drv.turn_id, now_ms(&drv.owner));
        if drv.turns.is_parked(&drv.turn_id) {
            drv.place_guard = None;
        }

        // 1. Check if submission result already arrived.
        if let Some(rx) = drv.result_rx.as_mut()
            && let Ok(result) = rx.try_recv()
        {
            drv.result_rx = None;
            match result {
                Ok(_) => {
                    drv.flushing_started_at = Some(std::time::Instant::now());
                    needs_flush_read = true;
                }
                Err(err) => {
                    drv.finished = true;
                    err.record(&drv.owner, &drv.place);
                    drv.drain_model_calls().await;
                    drv.publish(TurnEvent::Error {
                        payload: err.payload(),
                    });
                    drv.publish(TurnEvent::Done { ok: false });
                    drv.spawn_titler_if_needed();
                }
            }
            continue;
        }

        // 2. Drain new events whenever the watch sequence moved ahead of our cursor
        //    (catches any event appended between reading and waiting).
        //    Previews come first: they tell of what happened before the log entry.
        let seq_ahead = *drv.seq_rx.borrow_and_update() > drv.cursor_seq;
        let preview_first = drv.preview.as_ref().is_some_and(|p| p.has_next());
        if drv.flushing_started_at.is_some() {
            if (needs_flush_read || seq_ahead) && !preview_first {
                needs_flush_read = false;
                if drv.poll_flush_step().await {
                    drv.finished = true;
                    drv.flushing_started_at = None;
                    continue;
                }
                drv.flushing_started_at = Some(std::time::Instant::now());
                continue;
            }
            // While Core says the turn is open, never end it by a wall-clock timeout:
            // retries (429, long thinking) keep showing their phase/wait until Core ends
            // the turn or the gateway channel closes.
        } else if drv.result_rx.is_none() {
            break;
        }

        // 3. No wall-clock deadline while a turn is open in Core (wakes on preview,
        //    submission result, new event seq, or gateway shutdown).

        // 4. Wait until preview arrives, submission completes, a new event is appended,
        //    or the watchdog expires.
        enum Wake {
            Preview(Option<PreviewEvent>),
            Submit(Result<Result<Value, TurnError>, tokio::sync::oneshot::error::RecvError>),
            SeqChanged(bool),
            Ended,
        }
        let wake = {
            let preview_opt = &mut drv.preview;
            let result_opt = &mut drv.result_rx;
            let seq_rx = &mut drv.seq_rx;
            let ended_rx = &mut drv.ended_rx;
            tokio::select! {
                biased;
                ev = async {
                    match preview_opt.as_mut() {
                        Some(p) => p.recv().await,
                        None => std::future::pending().await,
                    }
                } => Wake::Preview(ev),
                res = async {
                    match result_opt.as_mut() {
                        Some(rx) => rx.await,
                        None => std::future::pending().await,
                    }
                } => Wake::Submit(res),
                ch = seq_rx.changed() => Wake::SeqChanged(ch.is_ok()),
                _ = ended_rx.changed() => Wake::Ended,
            }
        };

        if let Wake::Preview(Some(event)) = &wake
            && !drv.is_own_request(event.request_id()).await
        {
            continue;
        }
        match wake {
            Wake::Preview(Some(PreviewEvent::Draft { text, .. })) => {
                let is_fresh_step_draft = drv.current_draft.is_empty();
                let suppress_repeat = is_fresh_step_draft && text.trim() == drv.emitted_text.trim();
                if suppress_repeat {
                    drv.touch();
                    continue;
                }
                let suffix = if !drv.current_draft.is_empty() {
                    text.strip_prefix(&drv.current_draft)
                        .unwrap_or(&text)
                        .to_owned()
                } else if !drv.emitted_text.is_empty()
                    && !drv.emitted_text.ends_with('\n')
                    && !text.starts_with('\n')
                {
                    format!("\n\n{text}")
                } else {
                    text.clone()
                };
                drv.current_draft = text.clone();
                if !text.is_empty() {
                    drv.last_emitted_draft = text;
                }
                if !suffix.is_empty() {
                    drv.emitted_text.push_str(&suffix);
                    drv.publish(TurnEvent::Delta { text: suffix });
                }
                drv.touch();
            }
            Wake::Preview(Some(PreviewEvent::Reasoning { text, .. })) => {
                if !text.is_empty() {
                    drv.publish(TurnEvent::Thinking { text });
                }
                drv.touch();
            }
            Wake::Preview(Some(PreviewEvent::Phase {
                phase,
                tool_name,
                attempt,
                detail,
                ..
            })) => {
                if phase == "retry" {
                    drv.current_draft.clear();
                }
                if phase == "writing_call" {
                    let shown = tool_name.filter(|cap| !UNSEEN_CALLS.contains(&cap.as_str()));
                    if let Some(cap) = shown {
                        let action = drv.step_text(&cap, None);
                        drv.publish(TurnEvent::WritesCall { action });
                    }
                } else {
                    drv.publish(TurnEvent::Phase {
                        phase,
                        tool_name,
                        attempt: attempt.map(u64::from),
                        detail,
                    });
                }
                drv.touch();
            }
            Wake::Preview(Some(call @ PreviewEvent::ModelCall { .. })) => {
                drv.record_model_call(&call);
            }
            Wake::Preview(Some(PreviewEvent::End { .. })) => {
                if !drv.current_draft.is_empty() {
                    drv.last_emitted_draft = drv.current_draft.clone();
                }
                drv.current_draft.clear();
                if drv.flushing_started_at.is_some() {
                    needs_flush_read = true;
                }
            }
            Wake::Preview(None) => drv.preview = None,
            Wake::Submit(Ok(Ok(_))) => {
                drv.result_rx = None;
                drv.flushing_started_at = Some(std::time::Instant::now());
                needs_flush_read = true;
            }
            Wake::Submit(Ok(Err(err))) => {
                drv.result_rx = None;
                drv.finished = true;
                err.record(&drv.owner, &drv.place);
                drv.drain_model_calls().await;
                drv.publish(TurnEvent::Error {
                    payload: err.payload(),
                });
                drv.publish(TurnEvent::Done { ok: false });
                drv.spawn_titler_if_needed();
            }
            Wake::Submit(Err(_)) => {
                drv.result_rx = None;
            }
            Wake::SeqChanged(true) => {
                if drv.flushing_started_at.is_some() {
                    needs_flush_read = true;
                }
            }
            Wake::SeqChanged(false) => drv.finished = true,
            Wake::Ended => {
                drv.finished = true;
            }
        }
    }
    // Before the next turn of this place may start: keep what was shown, so a reload shows it.
    if let Some(view) = drv.turns.ended_view(&drv.turn_id) {
        let recorded = drv
            .owner
            .turn_view_record(&drv.soul_id, &drv.turn_id, &view)
            .await;
        match recorded {
            Ok(()) => drv.turns.mark_stored(&drv.turn_id),
            Err(e) => drv
                .owner
                .runlog()
                .warn("turn", &format!("turn view was not stored: {}", e.message)),
        }
    }
}

/// Starts a turn for `text` at a free place. `sending` is held until the runtime has the message.
#[allow(clippy::too_many_arguments)]
pub(super) async fn spawn_queued_or_immediate_turn(
    state: AppState,
    place: String,
    soul_id: String,
    text: String,
    auto_title: Option<String>,
    attachment_handle_ids: Vec<String>,
    place_guard: tokio::sync::OwnedMutexGuard<()>,
    sending: tokio::sync::OwnedMutexGuard<()>,
) -> (String, tokio::sync::broadcast::Receiver<TurnEnvelope>) {
    let owner = Arc::clone(&state.owner);
    let started_ms = now_ms(&owner);
    let (turn_id, rx) = state.turns.start_turn_with_prompt(
        soul_id.clone(),
        place.clone(),
        started_ms,
        auto_title,
        text.clone(),
    );
    // Capture the pre-turn sequence AFTER subscribing to the watch channel and acquiring the
    // per-place gate so no event appended between reading and waiting can be missed.
    let seq_rx = owner.handle().subscribe_soul_seq(&soul_id);
    let start_seq = owner.last_seq_for_soul(Some(&soul_id)).await.unwrap_or(0);
    let preview = owner
        .handle()
        .preview()
        .subscribe_for_soul_place(&soul_id, &place);
    let correlation = turn_id.clone();
    let (tx, result_rx) = tokio::sync::oneshot::channel::<Result<Value, TurnError>>();
    let owner_t = Arc::clone(&owner);
    let place_t = place.clone();
    let soul_t = soul_id.clone();
    let prompt_for_title = text.clone();
    tokio::spawn(async move {
        let res = owner_t
            .chat_turn_submit_with_id(
                &soul_t,
                &place_t,
                &text,
                &attachment_handle_ids,
                &correlation,
            )
            .await;
        drop(sending);
        let _ = tx.send(res.map_err(|e| turn_error_from_admin(&e)));
    });
    let mut driver = TurnDriver::new(&state, turn_id.clone(), soul_id, place, prompt_for_title);
    driver.preview = Some(preview);
    driver.result_rx = Some(result_rx);
    driver.cursor_seq = start_seq;
    driver.seq_rx = seq_rx;
    driver.place_guard = Some(place_guard);
    tokio::spawn(run_turn_driver(driver));
    (turn_id, rx)
}

/// Starts a director-woken turn through the standard turn driver so live thinking, failure
/// cards, retry, and reload parity match direct turns.
pub(super) async fn spawn_director_turn(
    state: AppState,
    place: String,
    soul_id: String,
    percept: monoharness_protocol::Percept,
    allow_silent: bool,
    asked_message_id: Option<u64>,
) -> (String, tokio::sync::broadcast::Receiver<TurnEnvelope>) {
    let place_guard = state.turns.place_gate(&soul_id, &place).lock_owned().await;
    spawn_director_turn_with_guard(
        state,
        place,
        soul_id,
        percept,
        allow_silent,
        asked_message_id,
        place_guard,
    )
    .await
}

pub(super) async fn spawn_director_turn_with_guard(
    state: AppState,
    place: String,
    soul_id: String,
    mut percept: monoharness_protocol::Percept,
    allow_silent: bool,
    asked_message_id: Option<u64>,
    place_guard: tokio::sync::OwnedMutexGuard<()>,
) -> (String, tokio::sync::broadcast::Receiver<TurnEnvelope>) {
    let owner = Arc::clone(&state.owner);
    let started_ms = now_ms(&owner);
    let (turn_id, rx) = state.turns.start_turn_with_prompt(
        soul_id.clone(),
        place.clone(),
        started_ms,
        None,
        String::new(),
    );
    if let Some(asked_id) = asked_message_id {
        state.turns.set_asked_id(&turn_id, asked_id);
    }
    let seq_rx = owner.handle().subscribe_soul_seq(&soul_id);
    let start_seq = owner.last_seq_for_soul(Some(&soul_id)).await.unwrap_or(0);
    let preview = owner
        .handle()
        .preview()
        .subscribe_for_soul_place(&soul_id, &place);
    percept.correlation_id = Some(monoharness_protocol::CorrelationId::new(turn_id.clone()));
    let (tx, result_rx) = tokio::sync::oneshot::channel::<Result<Value, TurnError>>();
    let owner_t = Arc::clone(&owner);
    let soul_t = soul_id.clone();
    tokio::spawn(async move {
        let res = owner_t
            .turn_submit_percept_to_soul(percept, &soul_t)
            .await;
        let _ = tx.send(res.map_err(|e| turn_error_from_admin(&e)));
    });
    let mut driver = TurnDriver::new(&state, turn_id.clone(), soul_id, place, String::new());
    driver.preview = Some(preview);
    driver.result_rx = Some(result_rx);
    driver.cursor_seq = start_seq;
    driver.seq_rx = seq_rx;
    driver.allow_silent = allow_silent;
    driver.place_guard = Some(place_guard);
    tokio::spawn(run_turn_driver(driver));
    (turn_id, rx)
}

/// Shows `turn`, which the runtime continued after a restart, like any running turn. Its parts
/// come from the event log, from the turn's first event on.
pub(super) async fn follow_restarted_turn(
    state: AppState,
    turn: monoharness_gateway::UnseenTurn,
    preview: monoharness_gateway::PreviewSubscription,
) {
    let place_guard = state
        .turns
        .place_gate(&turn.soul_id, &turn.place)
        .lock_owned()
        .await;
    let (driver, _) = drive_from_log(&state, turn, preview, place_guard);
    run_turn_driver(driver).await;
}

/// Shows the turn that the runtime works on at `place` and nobody here started, such as that of a
/// schedule. The next message joins it, and its sender has to see the answer.
pub(super) async fn show_open_turn(state: &AppState, soul_id: &str, place: &str) {
    let Ok(place_guard) = state.turns.place_gate(soul_id, place).try_lock_owned() else {
        return;
    };
    let preview = state
        .owner
        .handle()
        .preview()
        .subscribe_for_soul_place(soul_id, place);
    if let Ok(Some(turn)) = state.owner.open_turn_at(soul_id, place).await {
        let (driver, _) = drive_from_log(state, turn, preview, place_guard);
        tokio::spawn(run_turn_driver(driver));
    }
}

/// The driver of a turn that the runtime already works on, and the frames it will publish.
fn drive_from_log(
    state: &AppState,
    turn: monoharness_gateway::UnseenTurn,
    preview: monoharness_gateway::PreviewSubscription,
    place_guard: tokio::sync::OwnedMutexGuard<()>,
) -> (TurnDriver, tokio::sync::broadcast::Receiver<TurnEnvelope>) {
    let rx = state.turns.resume_turn(
        turn.turn_id.clone(),
        turn.soul_id.clone(),
        turn.place.clone(),
        turn.started_at_ms,
    );
    let seq_rx = state.owner.handle().subscribe_soul_seq(&turn.soul_id);
    let mut driver = TurnDriver::new(state, turn.turn_id, turn.soul_id, turn.place, turn.prompt);
    driver.preview = Some(preview);
    driver.cursor_seq = turn.first_event as u64;
    driver.seq_rx = seq_rx;
    driver.flushing_started_at = Some(std::time::Instant::now());
    driver.place_guard = Some(place_guard);
    (driver, rx)
}

/// Where a message went that was sent while a turn was running.
enum Sent {
    /// The running turn takes it.
    Joined(String),
    /// It started a turn of its own, which waits to be shown until the place is free.
    Started(monoharness_gateway::UnseenTurn),
}

/// Sends `text` to the runtime while `running` works or waits at `place`. The runtime decides
/// which turn takes it. It answers a question that is open there; a card that asks for a secret is
/// skipped, because what is written in the chat is not secret.
async fn send_during_turn(
    state: &AppState,
    running: &str,
    soul_id: &str,
    place: &str,
    text: &str,
    attachment_handle_ids: &[String],
) -> Result<Sent, TurnError> {
    for (exp_id, rec) in list_questions_from_book(&state.owner, false).await {
        // A card for the phone stays while the person writes.
        if rec.turn_id == running && rec.item.connects.is_none() {
            let skipped = rec.item.secret || text.trim().is_empty();
            let answers = if skipped {
                Vec::new()
            } else {
                vec![text.to_owned()]
            };
            close_question(&state.owner, &state.turns, exp_id, rec, answers, skipped).await;
        }
    }
    let owner = &state.owner;
    let started_at_ms = now_ms(owner);
    let own_id = state.turns.new_turn_id(started_at_ms);
    let first_event = owner.last_seq_for_soul(Some(soul_id)).await.unwrap_or(0);
    let sent = owner
        .chat_turn_submit_with_id(soul_id, place, text, attachment_handle_ids, &own_id)
        .await
        .map_err(|e| turn_error_from_admin(&e))?;
    match sent["turn_id"].as_str() {
        Some(taken_by) if taken_by != own_id => Ok(Sent::Joined(taken_by.to_owned())),
        _ => Ok(Sent::Started(monoharness_gateway::UnseenTurn {
            soul_id: soul_id.to_owned(),
            turn_id: own_id,
            place: place.to_owned(),
            prompt: text.to_owned(),
            started_at_ms,
            first_event: first_event as usize,
        })),
    }
}

/// Sends a message to a place where a turn is running and returns the turn that answers it, with
/// the frames shown so far.
pub(super) async fn join_or_follow_turn(
    state: &AppState,
    gate: Arc<tokio::sync::Mutex<()>>,
    running: &str,
    soul_id: &str,
    place: &str,
    text: &str,
    attachment_handle_ids: &[String],
) -> Result<
    (
        String,
        Vec<TurnEnvelope>,
        Option<tokio::sync::broadcast::Receiver<TurnEnvelope>>,
    ),
    TurnError,
> {
    // Before the message is sent, so that no draft of its answer is missed.
    let preview = state
        .owner
        .handle()
        .preview()
        .subscribe_for_soul_place(soul_id, place);
    let sent =
        send_during_turn(state, running, soul_id, place, text, attachment_handle_ids).await?;
    match sent {
        Sent::Joined(turn_id) => {
            let attach = state.turns.resubscribe(&turn_id, now_ms(&state.owner));
            let (initial, rx) = attach.map_or((Vec::new(), None), |a| (a.initial, a.rx));
            Ok((turn_id, initial, rx))
        }
        Sent::Started(turn) => {
            let turn_id = turn.turn_id.clone();
            let place_guard = gate.lock_owned().await;
            let (driver, rx) = drive_from_log(state, turn, preview, place_guard);
            tokio::spawn(run_turn_driver(driver));
            Ok((turn_id, Vec::new(), Some(rx)))
        }
    }
}
