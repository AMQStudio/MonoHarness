//! Backend-owned active turn registry for HTTP/SSE-disconnect resilience,
//! reload re-attachment, and cross-chat activity tracking.
//!
//! Every turn owns one durable envelope log and broadcasts envelopes over SSE.
//! The server never folds turn views; the WebUI client is the single fold site.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::turn_fold::{
    ActionText, Activity, ActivityKind, ApprovalDecision, CostSource, JobState, METRICS_PART_ID,
    NoticeLevel, ParkReason, Part, PartBody, PartStatus, QuestionState, RetryState,
    SPEECH_DRAFT_ID, ShownItem, TURN_LOG_CAPACITY, ToolState, TurnEnvelope, TurnErrorInfo, TurnEv,
    TurnMetrics, TurnStatus,
};

/// Retention duration for completed/failed turn tombstones so reloads and
/// late re-attach requests still observe the terminal event log.
pub const TOMBSTONE_TTL: Duration = Duration::from_secs(60);
/// Idle heartbeat period for `turn.activity` while a turn is quiet.
pub const ACTIVITY_HEARTBEAT_MS: u64 = 15_000;
const TURN_CHANNEL_CAPACITY: usize = 1024;
const GLOBAL_CHANNEL_CAPACITY: usize = 256;

const KNOWN_DOT_EXTENSIONS_OR_TLDS: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "rs", "py", "go", "rb", "java", "c",
    "cpp", "h", "hpp", "cs", "php", "swift", "kt", "md", "mdx", "txt", "json", "jsonc", "toml",
    "yaml", "yml", "xml", "csv", "tsv", "sql", "sh", "bash", "zsh", "html", "htm", "css", "scss",
    "sass", "less", "svg", "vue", "svelte", "astro", "png", "jpg", "jpeg", "gif", "webp", "avif",
    "bmp", "ico", "mp4", "webm", "mov", "m4v", "mp3", "wav", "ogg", "m4a", "flac", "aac", "pdf",
    "doc", "docx", "xls", "xlsx", "ods", "ppt", "pptx", "obj", "stl", "gltf", "glb", "zip", "tar",
    "gz", "wasm", "lock", "log", "env", "ini", "conf", "com", "net", "org", "io", "dev", "ai",
    "app", "edu", "gov", "co", "uk", "de", "id", "xyz",
];

fn trailing_non_ws_token(text: &str) -> &str {
    match text.rfind(char::is_whitespace) {
        Some(idx) => {
            let ws_len = text[idx..].chars().next().map_or(0, char::len_utf8);
            &text[idx + ws_len..]
        }
        None => text,
    }
}

fn leading_non_ws_token(text: &str) -> &str {
    match text.find(char::is_whitespace) {
        Some(idx) => &text[..idx],
        None => text,
    }
}

fn is_known_dot_suffix(next: &str) -> bool {
    let lead: String = next
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    !lead.is_empty() && KNOWN_DOT_EXTENSIONS_OR_TLDS.contains(&lead.as_str())
}

fn should_insert_reasoning_space(prev: &str, next: &str) -> bool {
    let Some(last) = prev.chars().next_back() else {
        return false;
    };
    if !matches!(last, '.' | '!' | '?') {
        return false;
    }
    let Some(first) = next.chars().next() else {
        return false;
    };
    if !first.is_alphabetic() {
        return false;
    }
    if last == '!' {
        return true;
    }
    let prev_token = trailing_non_ws_token(prev);
    if last == '?' {
        return !prev_token.contains("://") && !prev_token.starts_with('/');
    }
    if first.is_lowercase() {
        if prev_token.contains("://")
            || prev_token.to_ascii_lowercase().starts_with("www.")
            || prev_token.contains('/')
            || prev_token.contains('\\')
        {
            return false;
        }
        if leading_non_ws_token(next).contains('.') || is_known_dot_suffix(next) {
            return false;
        }
        let without_dot = &prev_token[..prev_token.len().saturating_sub(1)];
        if without_dot.contains('.') {
            return false;
        }
    }
    true
}

/// Joins streamed reasoning chunks while inserting a single space at sentence
/// boundaries (`.` / `!` / `?` followed by an alphabetic char without leading
/// whitespace) while preserving decimals, filenames, and URLs.
#[must_use]
pub fn join_reasoning_chunks(chunks: &[String]) -> String {
    let total_len: usize = chunks.iter().map(String::len).sum();
    let mut out = String::with_capacity(total_len + chunks.len());
    for chunk in chunks {
        if chunk.is_empty() {
            continue;
        }
        if should_insert_reasoning_space(&out, chunk) {
            out.push(' ');
        }
        out.push_str(chunk);
    }
    out
}

/// One finished-or-running model call attributed to a turn (feeds `turn.metrics`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelCallSample {
    /// Canonical prompt tokens including cached; `None` when the provider reported no usage.
    pub input_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub latency_ms: u64,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<CostSource>,
    pub model_alias: String,
    pub provider_route: String,
    pub upstream_model: String,
    pub effort: Option<String>,
}

/// Internal turn lifecycle input produced by the turn driver and HTTP handlers.
/// `TurnRecord::apply` is the only place that maps these onto wire envelopes.
// Events are built, applied and dropped immediately; boxing `Part` would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum TurnEvent {
    SessionTitle {
        place: String,
        title: String,
    },
    Phase {
        phase: String,
        tool_name: Option<String>,
        attempt: Option<u64>,
        detail: Option<String>,
    },
    /// The model began to write a call; its step comes when the call is whole.
    WritesCall {
        action: ActionText,
    },
    Thinking {
        text: String,
    },
    Delta {
        text: String,
    },
    /// Upserts a fully built part (position, step and timing are filled by the record).
    Part(Part),
    ToolUpdate {
        call_id: String,
        state: ToolState,
        result: Option<Value>,
        is_error: bool,
        display: Vec<ShownItem>,
        plugin_id: Option<String>,
    },
    JobUpdate {
        job_id: String,
        command: Option<String>,
        state: JobState,
        exit_code: Option<i32>,
        output_preview: Option<String>,
        place: Option<String>,
        activity: Option<String>,
    },
    QuestionResolved {
        id: String,
        dismissed: bool,
        answers: Option<Vec<String>>,
    },
    ApprovalRequested {
        action_id: Option<String>,
        soul_id: String,
        place: String,
        verdict: Option<String>,
        request: Option<Box<crate::turn_fold::ApprovalRequest>>,
    },
    ApprovalResolved {
        action_id: String,
        approved: bool,
        reason: Option<String>,
    },
    ModelCall(ModelCallSample),
    Error {
        payload: Value,
    },
    Done {
        ok: bool,
    },
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnSnapshot {
    pub turn_id: String,
    pub soul_id: String,
    pub place: String,
    pub started_at_ms: u64,
    pub status: TurnStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ParkReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
    pub is_tombstone: bool,
}

/// Result of attaching to a turn: frames to replay first, then the live receiver.
pub struct TurnAttach {
    pub initial: Vec<TurnEnvelope>,
    pub rx: Option<broadcast::Receiver<TurnEnvelope>>,
}

/// Everything one `publish` produced besides the envelopes sent to subscribers.
#[derive(Default)]
struct Applied {
    envelopes: Vec<TurnEnvelope>,
    global: Option<Value>,
}

struct TurnRecord {
    turn_id: String,
    soul_id: String,
    place: String,
    started_at_ms: u64,
    status: TurnStatus,
    reason: Option<ParkReason>,
    error: Option<TurnErrorInfo>,
    last_seq: u64,
    log: VecDeque<TurnEnvelope>,
    step: u32,
    activity: Option<Activity>,
    last_event_ms: u64,
    last_activity_emit_ms: u64,
    reasoning: Vec<String>,
    reasoning_t0: u64,
    speech_draft: String,
    pending_error: Option<TurnErrorInfo>,
    park_since: Option<(u64, ParkReason)>,
    /// It has waited for something, so another turn of its chat may run beside it.
    waited: bool,
    /// Person message id that a director-woken turn answers (has no `turn_id` on its percept).
    asked_id: Option<u64>,
    /// Its view is in the event log.
    stored: bool,
    waiting_user_ms: u64,
    waiting_background_ms: u64,
    calls: Vec<ModelCallSample>,
    session_title: Option<String>,
    finished_at: Option<Instant>,
    finished_at_ms: Option<u64>,
    ended_tx: tokio::sync::watch::Sender<bool>,
    tx: broadcast::Sender<TurnEnvelope>,
}

fn part_is_pending_for(part: &Part, key: &str) -> bool {
    part.id == key
        && match &part.body {
            PartBody::Approval { decision, .. } => *decision == ApprovalDecision::Pending,
            PartBody::Question { state, .. } => *state == QuestionState::Pending,
            _ => false,
        }
}

fn parked_reason_for_phase(phase: &str) -> Option<ParkReason> {
    match phase {
        "approval_wait" | "waiting_approval" => Some(ParkReason::Approval),
        "waiting_for_question" | "waiting_question" => Some(ParkReason::Question),
        "waiting_background" => Some(ParkReason::BackgroundJob),
        _ => None,
    }
}

fn error_info_from_payload(payload: &Value) -> TurnErrorInfo {
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| payload.get(*k).and_then(Value::as_str))
            .map(ToOwned::to_owned)
    };
    TurnErrorInfo {
        code: text(&["code"]).unwrap_or_else(|| "turn_failed".to_owned()),
        message: text(&["user_message", "message", "error"])
            .unwrap_or_else(|| "The assistant could not generate a response.".to_owned()),
        detail: text(&["technical_detail", "detail"]),
        upstream_status: payload
            .get("upstream_status")
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok()),
    }
}

fn activity_for_phase(
    phase: &str,
    tool_name: Option<&str>,
    park: Option<ParkReason>,
) -> (ActivityKind, &'static str) {
    match (park, phase) {
        (Some(ParkReason::Approval), _) => (ActivityKind::Waiting, "activity.waiting_approval"),
        (Some(ParkReason::Question), _) => (ActivityKind::Waiting, "activity.waiting_question"),
        (Some(ParkReason::BackgroundJob), _) => {
            (ActivityKind::Waiting, "activity.waiting_background")
        }
        (None, "retry") => (ActivityKind::Retrying, "activity.retrying"),
        (None, "queued") => (ActivityKind::Queued, "activity.queued"),
        (None, "tool_call") if tool_name.is_some() => (ActivityKind::Tool, "activity.tool"),
        (None, _) => (ActivityKind::Model, "activity.thinking"),
    }
}

impl TurnRecord {
    /// What is not in the log yet: the thought or the text that is being written, and what the
    /// turn does right now.
    fn unsettled(&self) -> impl Iterator<Item = TurnEnvelope> + '_ {
        let draft = |part_id: String, delta: String, ts: u64| {
            let field = "text".to_owned();
            (!delta.is_empty()).then_some((
                ts,
                TurnEv::PartDelta {
                    part_id,
                    field,
                    delta,
                },
            ))
        };
        let thought = join_reasoning_chunks(&self.reasoning);
        [
            draft(
                format!("reasoning:{}", self.step),
                thought,
                self.reasoning_t0,
            ),
            draft(
                SPEECH_DRAFT_ID.to_owned(),
                self.speech_draft.clone(),
                self.last_event_ms,
            ),
            self.activity
                .clone()
                .map(|activity| (self.last_event_ms, TurnEv::Activity { activity })),
        ]
        .into_iter()
        .flatten()
        .map(|(ts, ev)| TurnEnvelope::new(&self.turn_id, self.last_seq, ts, ev))
    }

    fn latest_part(&self, id: &str) -> Option<&Part> {
        self.log.iter().rev().find_map(|env| match &env.ev {
            TurnEv::PartUpsert { part } if part.id == id => Some(part),
            _ => None,
        })
    }

    fn latest_parts(&self) -> Vec<&Part> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut out = Vec::new();
        for env in self.log.iter().rev() {
            if let TurnEv::PartUpsert { part } = &env.ev
                && seen.insert(part.id.as_str())
            {
                out.push(part);
            }
        }
        out
    }

    fn emit(&mut self, ev: TurnEv, now: u64, out: &mut Applied) {
        let durable = ev.is_durable();
        let seq = if durable {
            self.last_seq += 1;
            self.last_seq
        } else {
            self.last_seq
        };
        if let TurnEv::Status {
            status,
            reason,
            error,
        } = &ev
        {
            self.status = *status;
            self.reason = *reason;
            self.error.clone_from(error);
        }
        let env = TurnEnvelope::new(&self.turn_id, seq, now, ev);
        if durable {
            self.log.push_back(env.clone());
            while self.log.len() > TURN_LOG_CAPACITY {
                self.log.pop_front();
            }
        }
        out.envelopes.push(env);
    }

    fn set_status(
        &mut self,
        status: TurnStatus,
        reason: Option<ParkReason>,
        error: Option<TurnErrorInfo>,
        now: u64,
        out: &mut Applied,
    ) {
        if self.status == status && self.reason == reason && self.error == error {
            return;
        }
        if let Some((since, parked_on)) = self.park_since
            && (status != TurnStatus::RequiresAction || reason != Some(parked_on))
        {
            let elapsed = now.saturating_sub(since);
            match parked_on {
                ParkReason::BackgroundJob => self.waiting_background_ms += elapsed,
                ParkReason::Approval | ParkReason::Question => self.waiting_user_ms += elapsed,
            }
            self.park_since = None;
        }
        self.waited |= status == TurnStatus::RequiresAction;
        if status == TurnStatus::RequiresAction
            && self.park_since.is_none()
            && let Some(r) = reason
        {
            self.park_since = Some((now, r));
        }
        self.emit(
            TurnEv::Status {
                status,
                reason,
                error,
            },
            now,
            out,
        );
    }

    fn upsert(&mut self, mut part: Part, now: u64, out: &mut Applied) {
        if let Some(existing) = self.latest_part(&part.id) {
            if existing.body == part.body
                && existing.status == part.status
                && existing.incomplete_reason == part.incomplete_reason
            {
                return;
            }
            part.t0 = existing.t0;
            part.step = existing.step;
        } else {
            part.t0 = now;
            part.step = self.step;
        }
        part.t1 = (part.status != PartStatus::Running).then_some(now);
        self.emit(TurnEv::PartUpsert { part }, now, out);
    }

    fn upsert_new(
        &mut self,
        id: &str,
        status: PartStatus,
        body: PartBody,
        now: u64,
        out: &mut Applied,
    ) {
        self.upsert(Part::new(id, status, body), now, out);
    }

    /// Closes the in-flight reasoning draft into its durable `reasoning:<step>` part.
    fn flush_reasoning(&mut self, now: u64, out: &mut Applied) {
        if self.reasoning.is_empty() {
            return;
        }
        let text = join_reasoning_chunks(&self.reasoning);
        let model_ms = now.saturating_sub(self.reasoning_t0);
        self.reasoning.clear();
        let id = format!("reasoning:{}", self.step);
        self.upsert_new(
            &id,
            PartStatus::Done,
            PartBody::Reasoning {
                text,
                model_ms: Some(model_ms),
            },
            now,
            out,
        );
    }

    /// Turns an uncommitted speech draft into a closed part so it never silently vanishes.
    fn settle_speech_draft(
        &mut self,
        id: &str,
        reason: crate::turn_fold::IncompleteReason,
        now: u64,
        out: &mut Applied,
    ) {
        if self.speech_draft.trim().is_empty() {
            self.speech_draft.clear();
            return;
        }
        let text = std::mem::take(&mut self.speech_draft);
        let mut part = Part::new(
            id,
            PartStatus::Incomplete,
            PartBody::Speech {
                role: crate::turn_fold::SpeechRole::Progress,
                text,
            },
        );
        part.incomplete_reason = Some(reason);
        self.upsert(part, now, out);
    }

    fn set_activity(
        &mut self,
        kind: ActivityKind,
        label_key: &str,
        tool: Option<&str>,
        now: u64,
        out: &mut Applied,
    ) {
        let since_ms = match &self.activity {
            Some(a) if a.kind == kind && a.tool_name.as_deref() == tool => a.since_ms,
            _ => now,
        };
        self.show_activity(kind, label_key, tool, None, since_ms, now, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn show_activity(
        &mut self,
        kind: ActivityKind,
        label_key: &str,
        tool: Option<&str>,
        action: Option<Box<ActionText>>,
        since_ms: u64,
        now: u64,
        out: &mut Applied,
    ) {
        let activity = Activity {
            kind,
            label_key: label_key.to_owned(),
            tool_name: tool.map(ToOwned::to_owned),
            part_id: None,
            action,
            since_ms,
            last_event_ms: now,
        };
        self.activity = Some(activity.clone());
        self.last_activity_emit_ms = now;
        self.emit(TurnEv::Activity { activity }, now, out);
    }

    fn resume_retries(&mut self, now: u64, out: &mut Applied) {
        let waiting: Vec<Part> = self
            .latest_parts()
            .into_iter()
            .filter(|p| {
                matches!(
                    p.body,
                    PartBody::Retry {
                        state: RetryState::Waiting,
                        ..
                    }
                )
            })
            .cloned()
            .collect();
        for mut p in waiting {
            if let PartBody::Retry { state, .. } = &mut p.body {
                *state = RetryState::Resumed;
            }
            p.status = PartStatus::Done;
            self.upsert(p, now, out);
        }
    }

    fn waits_for_a_person(&self) -> bool {
        self.latest_parts().iter().any(|part| {
            matches!(
                &part.body,
                PartBody::Approval {
                    decision: ApprovalDecision::Pending,
                    ..
                } | PartBody::Question {
                    state: QuestionState::Pending,
                    ..
                }
            )
        })
    }

    fn on_phase(
        &mut self,
        phase: &str,
        tool: Option<&str>,
        attempt: Option<u64>,
        detail: Option<String>,
        now: u64,
        out: &mut Applied,
    ) {
        let park = parked_reason_for_phase(phase);
        if let Some(reason) = park {
            self.flush_reasoning(now, out);
            self.set_status(TurnStatus::RequiresAction, Some(reason), None, now, out);
        } else if self.waits_for_a_person() {
            return;
        } else {
            if self.status == TurnStatus::RequiresAction || self.status == TurnStatus::Queued {
                self.set_status(TurnStatus::Running, None, None, now, out);
            }
            if phase == "retry" {
                self.flush_reasoning(now, out);
                let parts = self.latest_parts();
                let retried_idx = parts.len();
                let n = parts
                    .iter()
                    .filter(|p| matches!(p.body, PartBody::Retry { .. }))
                    .count() as u64
                    + 1;
                self.settle_speech_draft(
                    &format!("speech:retried:{retried_idx}"),
                    crate::turn_fold::IncompleteReason::Retried,
                    now,
                    out,
                );
                self.upsert_new(
                    &format!("retry:{n}"),
                    PartStatus::Running,
                    PartBody::Retry {
                        attempt: attempt.unwrap_or(n),
                        max: None,
                        reason: detail.unwrap_or_else(|| "provider_retry".to_owned()),
                        retry_at: None,
                        state: RetryState::Waiting,
                    },
                    now,
                    out,
                );
            } else if phase != "queued" {
                self.resume_retries(now, out);
            }
        }
        let (kind, label) = activity_for_phase(phase, tool, park);
        self.set_activity(kind, label, tool, now, out);
    }

    fn build_metrics(&self, now: u64) -> TurnMetrics {
        let mut m = TurnMetrics {
            model_calls: self.calls.len() as u64,
            ..TurnMetrics::default()
        };
        let mut cost_unknown = false;
        let mut cost_sources = Vec::new();
        for call in &self.calls {
            m.model_ms += call.latency_ms;
            match call.input_tokens {
                None => m.usage_unknown_calls += 1,
                Some(i) => {
                    m.input_tokens += i;
                    m.output_tokens += call.output_tokens.unwrap_or(0);
                    match call.cost_usd {
                        Some(c) => {
                            *m.cost_usd.get_or_insert(0.0) += c;
                            cost_sources.extend(call.cost_source);
                        }
                        None => cost_unknown = true,
                    }
                }
            }
            if let Some(c) = call.cached_tokens {
                *m.cached_input_tokens.get_or_insert(0) += c;
            }
            if let Some(r) = call.reasoning_tokens {
                *m.reasoning_tokens.get_or_insert(0) += r;
            }
        }
        if cost_unknown {
            m.cost_usd = None;
        } else if m.cost_usd.is_some() {
            m.cost_source = if cost_sources.iter().all(|s| *s == CostSource::Provider) {
                Some(CostSource::Provider)
            } else {
                Some(CostSource::PriceTable)
            };
        }
        if let Some(last) = self.calls.last() {
            m.model_alias.clone_from(&last.model_alias);
            m.provider_route.clone_from(&last.provider_route);
            m.upstream_model.clone_from(&last.upstream_model);
            m.effort.clone_from(&last.effort);
        }
        for part in self.latest_parts() {
            match &part.body {
                PartBody::Retry { state, .. } if *state != RetryState::Exhausted => m.retries += 1,
                PartBody::Tool { state, .. } => match state {
                    ToolState::Completed => m.tool_calls_ok += 1,
                    ToolState::Error | ToolState::Denied | ToolState::Cancelled => {
                        m.tool_calls_failed += 1;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        m.waiting_user_ms = self.waiting_user_ms;
        m.waiting_background_ms = self.waiting_background_ms;
        if let Some((since, reason)) = self.park_since {
            let elapsed = now.saturating_sub(since);
            match reason {
                ParkReason::BackgroundJob => m.waiting_background_ms += elapsed,
                ParkReason::Approval | ParkReason::Question => m.waiting_user_ms += elapsed,
            }
        }
        m.wall_ms = self
            .finished_at_ms
            .unwrap_or(now)
            .saturating_sub(self.started_at_ms);
        m
    }

    fn upsert_metrics(&mut self, final_part: bool, now: u64, out: &mut Applied) {
        let metrics = self.build_metrics(now);
        let status = if final_part {
            PartStatus::Done
        } else {
            PartStatus::Running
        };
        self.upsert_new(
            METRICS_PART_ID,
            status,
            PartBody::Metrics { metrics },
            now,
            out,
        );
    }

    fn finish(&mut self, status: TurnStatus, now: u64, out: &mut Applied) {
        use crate::turn_fold::IncompleteReason;
        self.flush_reasoning(now, out);
        let reason = if status == TurnStatus::Interrupted {
            IncompleteReason::Cancelled
        } else {
            IncompleteReason::TurnFailed
        };
        self.settle_speech_draft("speech:partial", reason, now, out);
        let error = match status {
            TurnStatus::Failed => {
                Some(self.pending_error.clone().unwrap_or_else(|| TurnErrorInfo {
                    code: "turn_failed".to_owned(),
                    message: "The assistant could not generate a response.".to_owned(),
                    detail: None,
                    upstream_status: None,
                }))
            }
            _ => None,
        };
        if let Some(err) = &error {
            self.upsert_new(
                "notice:error",
                PartStatus::Error,
                PartBody::Notice {
                    level: NoticeLevel::Error,
                    code: Some(err.code.clone()),
                    text: err.message.clone(),
                },
                now,
                out,
            );
        }
        self.finished_at_ms = Some(now);
        self.upsert_metrics(true, now, out);
        self.set_status(status, None, error, now, out);
        self.finished_at = Some(Instant::now());
    }

    /// Maps one internal event onto zero or more envelopes (the single mapping site).
    fn apply(&mut self, event: TurnEvent, now: u64) -> Applied {
        let mut out = Applied::default();
        if self.status.is_terminal() {
            return out;
        }
        if !matches!(event, TurnEvent::ModelCall(_)) {
            self.last_event_ms = now;
        }
        match event {
            TurnEvent::SessionTitle { place, title } => {
                self.session_title = Some(title.clone());
                self.emit(TurnEv::SessionTitle { place, title }, now, &mut out);
            }
            TurnEvent::Phase {
                phase,
                tool_name,
                attempt,
                detail,
            } => self.on_phase(&phase, tool_name.as_deref(), attempt, detail, now, &mut out),
            TurnEvent::WritesCall { action } => {
                if !self.waits_for_a_person() {
                    self.flush_reasoning(now, &mut out);
                    self.show_activity(
                        ActivityKind::Model,
                        "activity.writing_call",
                        None,
                        Some(Box::new(action)),
                        now,
                        now,
                        &mut out,
                    );
                }
            }
            TurnEvent::Thinking { text } => {
                if self.reasoning.is_empty() {
                    if self
                        .latest_part(&format!("reasoning:{}", self.step))
                        .is_some()
                    {
                        self.step += 1;
                    }
                    self.reasoning_t0 = now;
                }
                let prefix = join_reasoning_chunks(&self.reasoning);
                let delta = if should_insert_reasoning_space(&prefix, &text) {
                    format!(" {text}")
                } else {
                    text.clone()
                };
                self.reasoning.push(text);
                let part_id = format!("reasoning:{}", self.step);
                self.emit(
                    TurnEv::PartDelta {
                        part_id,
                        field: "text".to_owned(),
                        delta,
                    },
                    now,
                    &mut out,
                );
            }
            TurnEvent::Delta { text } => {
                self.flush_reasoning(now, &mut out);
                self.speech_draft.push_str(&text);
                self.emit(
                    TurnEv::PartDelta {
                        part_id: SPEECH_DRAFT_ID.to_owned(),
                        field: "text".to_owned(),
                        delta: text,
                    },
                    now,
                    &mut out,
                );
            }
            TurnEvent::Part(part) => {
                self.flush_reasoning(now, &mut out);
                if matches!(part.body, PartBody::Speech { .. }) {
                    self.speech_draft.clear();
                }
                let park = match &part.body {
                    PartBody::Question {
                        state: QuestionState::Pending,
                        ..
                    } => Some(ParkReason::Question),
                    PartBody::Approval {
                        decision: ApprovalDecision::Pending,
                        ..
                    } => Some(ParkReason::Approval),
                    _ => None,
                };
                self.upsert(part, now, &mut out);
                if park == Some(ParkReason::Question) {
                    out.global = Some(json!({
                        "type": "question.created",
                        "turn_id": self.turn_id,
                        "soul_id": self.soul_id,
                        "place": self.place,
                    }));
                }
                if let Some(reason) = park {
                    self.set_status(
                        TurnStatus::RequiresAction,
                        Some(reason),
                        None,
                        now,
                        &mut out,
                    );
                }
            }
            TurnEvent::ToolUpdate {
                call_id,
                state,
                result,
                is_error,
                display,
                plugin_id,
            } => {
                self.update_part(&format!("tool:{call_id}"), now, &mut out, |p| {
                    if let PartBody::Tool {
                        state: s,
                        result: r,
                        is_error: e,
                        display: d,
                        plugin_id: owner,
                        ..
                    } = &mut p.body
                    {
                        *s = state;
                        if result.is_some() {
                            *r = result;
                        }
                        *e = is_error;
                        *d = display;
                        *owner = plugin_id;
                    }
                    p.status = match state {
                        ToolState::Error => PartStatus::Error,
                        ToolState::Completed | ToolState::Denied | ToolState::Cancelled => {
                            PartStatus::Done
                        }
                        _ => PartStatus::Running,
                    };
                });
            }
            TurnEvent::JobUpdate {
                job_id,
                command,
                state,
                exit_code,
                output_preview,
                place,
                activity,
            } => {
                let id = format!("job:{job_id}");
                if self.latest_part(&id).is_none() {
                    let body = PartBody::Job {
                        job_id,
                        command,
                        state,
                        exit_code,
                        output_preview,
                        place,
                        activity,
                    };
                    let status = job_status(state);
                    self.upsert_new(&id, status, body, now, &mut out);
                } else {
                    self.update_part(&id, now, &mut out, |p| {
                        if let PartBody::Job {
                            command: c,
                            state: s,
                            exit_code: x,
                            output_preview: o,
                            place: pl,
                            activity: a,
                            ..
                        } = &mut p.body
                        {
                            if command.is_some() {
                                *c = command;
                            }
                            *s = state;
                            if exit_code.is_some() {
                                *x = exit_code;
                            }
                            if output_preview.is_some() {
                                *o = output_preview;
                            }
                            if place.is_some() {
                                *pl = place;
                            }
                            *a = activity;
                        }
                        p.status = job_status(state);
                    });
                }
            }
            TurnEvent::QuestionResolved {
                id,
                dismissed,
                answers,
            } => {
                self.update_part(&format!("question:{id}"), now, &mut out, |p| {
                    if let PartBody::Question { question, state } = &mut p.body {
                        question.answered = !dismissed;
                        question.dismissed = dismissed;
                        question.answers = answers;
                        *state = if dismissed {
                            QuestionState::Dismissed
                        } else {
                            QuestionState::Answered
                        };
                    }
                    p.status = PartStatus::Done;
                });
            }
            TurnEvent::ApprovalRequested {
                action_id,
                soul_id,
                place,
                verdict,
                request,
            } => {
                let mut payload = json!({
                    "type": "approval.created",
                    "turn_id": self.turn_id,
                    "soul_id": soul_id,
                    "place": place,
                });
                if let Some(id) = &action_id {
                    payload["action_id"] = json!(id);
                }
                if let Some(v) = verdict {
                    payload["verdict"] = json!(v);
                }
                out.global = Some(payload);
                if let Some(id) = action_id {
                    self.flush_reasoning(now, &mut out);
                    self.upsert_new(
                        &format!("approval:{id}"),
                        PartStatus::Running,
                        PartBody::Approval {
                            action_id: id,
                            decision: ApprovalDecision::Pending,
                            request,
                            reason: None,
                        },
                        now,
                        &mut out,
                    );
                    self.set_status(
                        TurnStatus::RequiresAction,
                        Some(ParkReason::Approval),
                        None,
                        now,
                        &mut out,
                    );
                }
            }
            TurnEvent::ApprovalResolved {
                action_id,
                approved,
                reason: said,
            } => {
                self.update_part(&format!("approval:{action_id}"), now, &mut out, |p| {
                    if let PartBody::Approval {
                        decision, reason, ..
                    } = &mut p.body
                    {
                        *reason = said;
                        *decision = if approved {
                            ApprovalDecision::Approved
                        } else {
                            ApprovalDecision::Denied
                        };
                    }
                    p.status = PartStatus::Done;
                });
            }
            TurnEvent::ModelCall(sample) => {
                self.calls.push(sample);
                self.upsert_metrics(false, now, &mut out);
                // The calls are written; their steps follow.
                if self.activity.as_ref().is_some_and(|a| a.action.is_some()) {
                    self.activity = None;
                    self.set_activity(
                        ActivityKind::Model,
                        "activity.thinking",
                        None,
                        now,
                        &mut out,
                    );
                }
            }
            TurnEvent::Error { payload } => {
                let info = error_info_from_payload(&payload);
                self.upsert_new(
                    "notice:error",
                    PartStatus::Error,
                    PartBody::Notice {
                        level: NoticeLevel::Error,
                        code: Some(info.code.clone()),
                        text: info.message.clone(),
                    },
                    now,
                    &mut out,
                );
                self.pending_error = Some(info);
            }
            TurnEvent::Done { ok } => {
                self.finish(
                    if ok {
                        TurnStatus::Completed
                    } else {
                        TurnStatus::Failed
                    },
                    now,
                    &mut out,
                );
            }
            TurnEvent::Cancelled => self.finish(TurnStatus::Interrupted, now, &mut out),
        }
        if self.status.is_terminal() {
            out.global = Some(json!({
                "type": "turn.completed",
                "turn_id": self.turn_id,
                "soul_id": self.soul_id,
                "place": self.place,
                "ok": self.status == TurnStatus::Completed,
                "status": self.status,
                "finished_at_ms": now,
            }));
        }
        out
    }

    fn update_part(&mut self, id: &str, now: u64, out: &mut Applied, f: impl FnOnce(&mut Part)) {
        if let Some(existing) = self.latest_part(id) {
            let mut part = existing.clone();
            f(&mut part);
            self.upsert(part, now, out);
        }
    }

    /// The log without superseded versions: each part once, at the position of its first
    /// upsert, then the current status. Folds to the same view as the whole log.
    fn compact_events(&self) -> Vec<TurnEnvelope> {
        let mut out: Vec<TurnEnvelope> = Vec::new();
        let mut at: HashMap<&str, usize> = HashMap::new();
        let mut status = None;
        for env in &self.log {
            match &env.ev {
                TurnEv::PartUpsert { part } => match at.get(part.id.as_str()) {
                    Some(&i) => out[i].ev = env.ev.clone(),
                    None => {
                        at.insert(&part.id, out.len());
                        out.push(env.clone());
                    }
                },
                TurnEv::Status { .. } => status = Some(env),
                _ => {}
            }
        }
        out.extend(status.cloned());
        out
    }

    fn snapshot(&self) -> TurnSnapshot {
        TurnSnapshot {
            turn_id: self.turn_id.clone(),
            soul_id: self.soul_id.clone(),
            place: self.place.clone(),
            started_at_ms: self.started_at_ms,
            status: self.status,
            reason: self.reason,
            activity: self.activity.clone(),
            finished_at_ms: self.finished_at_ms,
            is_tombstone: self.status.is_terminal(),
        }
    }
}

const fn job_status(state: JobState) -> PartStatus {
    match state {
        JobState::Running => PartStatus::Running,
        JobState::Exited | JobState::Lost => PartStatus::Done,
    }
}

struct RegistryInner {
    /// By turn id. A turn that waits for something stays beside the next one of its chat.
    turns: HashMap<String, TurnRecord>,
    last_turn_by_place: BTreeMap<String, String>,
    next_seq: u64,
}

impl RegistryInner {
    fn new_turn_id(&mut self, now_ms: u64) -> String {
        self.next_seq = self.next_seq.saturating_add(1);
        format!("turn-{now_ms}-{}", self.next_seq)
    }

    /// The turns of one chat, oldest first.
    fn at_place(&self, soul_id: &str, place: &str) -> Vec<&TurnRecord> {
        let mut turns: Vec<_> = self
            .turns
            .values()
            .filter(|r| r.soul_id == soul_id && r.place == place)
            .collect();
        turns.sort_by(|a, b| (a.started_at_ms, &a.turn_id).cmp(&(b.started_at_ms, &b.turn_id)));
        turns
    }

    fn remove(&mut self, turn_id: &str) {
        if let Some(removed) = self.turns.remove(turn_id) {
            let _ = removed.ended_tx.send_replace(true);
        }
    }
}

type PlaceGate = Arc<tokio::sync::Mutex<()>>;
type PlaceGateMap = HashMap<(String, String), PlaceGate>;

/// In-memory registry of active (and recently finished tombstone) chat turns. Streams and replays durable envelopes only.
pub struct ActiveTurnRegistry {
    inner: Mutex<RegistryInner>,
    place_gates: Mutex<PlaceGateMap>,
    send_gates: Mutex<PlaceGateMap>,
    global_tx: broadcast::Sender<Value>,
    tombstone_ttl: Duration,
}

impl Default for ActiveTurnRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ActiveTurnRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::with_tombstone_ttl(TOMBSTONE_TTL)
    }

    fn build(tombstone_ttl: Duration) -> Self {
        let (global_tx, _) = broadcast::channel(GLOBAL_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(RegistryInner {
                turns: HashMap::new(),
                last_turn_by_place: BTreeMap::new(),
                next_seq: 0,
            }),
            place_gates: Mutex::new(HashMap::new()),
            send_gates: Mutex::new(HashMap::new()),
            global_tx,
            tombstone_ttl,
        }
    }

    #[must_use]
    pub fn with_tombstone_ttl(tombstone_ttl: Duration) -> Self {
        Self::build(tombstone_ttl)
    }

    /// Creates a registry. Folded server-side trace persistence has been removed.
    #[must_use]
    pub fn with_data_dir(_data_dir: &Path) -> Self {
        Self::build(TOMBSTONE_TTL)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RegistryInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prune_expired(inner: &mut RegistryInner, ttl: Duration) {
        let expired: Vec<String> = inner
            .turns
            .iter()
            .filter(|(_, rec)| rec.finished_at.is_some_and(|t| t.elapsed() >= ttl))
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            inner.remove(&id);
        }
    }

    /// Returns the per-`(soul_id, place)` FIFO admission gate used to serialize overlapping
    /// turns at the same place without dropping or clobbering queued user inputs.
    #[must_use]
    pub fn place_gate(&self, soul_id: &str, place: &str) -> Arc<tokio::sync::Mutex<()>> {
        Self::gate_in(&self.place_gates, soul_id, place)
    }

    /// Returns the per-`(soul_id, place)` FIFO gate that a message holds from the look at what
    /// runs there until the runtime has it and its turn, if it started one, is registered here.
    /// A message that looked in between would miss that turn and be shown as one that never ends.
    #[must_use]
    pub fn send_gate(&self, soul_id: &str, place: &str) -> Arc<tokio::sync::Mutex<()>> {
        Self::gate_in(&self.send_gates, soul_id, place)
    }

    fn gate_in(gates: &Mutex<PlaceGateMap>, soul_id: &str, place: &str) -> PlaceGate {
        let mut gates = gates.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            gates
                .entry((soul_id.to_owned(), place.to_owned()))
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Registers a new running turn including the triggering `user_text`.
    pub fn start_turn_with_prompt(
        &self,
        soul_id: String,
        place: String,
        started_at_ms: u64,
        auto_title: Option<String>,
        _user_text: String,
    ) -> (String, broadcast::Receiver<TurnEnvelope>) {
        self.register_turn(None, soul_id, place, started_at_ms, auto_title)
    }

    /// Shows the turn `turn_id` as running that the runtime already works on.
    pub fn resume_turn(
        &self,
        turn_id: String,
        soul_id: String,
        place: String,
        started_at_ms: u64,
    ) -> broadcast::Receiver<TurnEnvelope> {
        self.register_turn(Some(turn_id), soul_id, place, started_at_ms, None)
            .1
    }

    /// A name for a turn that is not registered yet.
    #[must_use]
    pub fn new_turn_id(&self, now_ms: u64) -> String {
        self.lock().new_turn_id(now_ms)
    }

    fn register_turn(
        &self,
        known: Option<String>,
        soul_id: String,
        place: String,
        started_at_ms: u64,
        auto_title: Option<String>,
    ) -> (String, broadcast::Receiver<TurnEnvelope>) {
        let mut inner = self.lock();
        Self::prune_expired(&mut inner, self.tombstone_ttl);

        let turn_id = known.unwrap_or_else(|| inner.new_turn_id(started_at_ms));
        // A turn that waited does not end with the next message, and what it showed is needed
        // until it is stored.
        let replaced: Vec<String> = inner
            .at_place(&soul_id, &place)
            .into_iter()
            .filter(|prev| !prev.waited || prev.stored)
            .map(|prev| prev.turn_id.clone())
            .collect();
        for prev in replaced {
            inner.remove(&prev);
        }

        let (tx, rx) = broadcast::channel(TURN_CHANNEL_CAPACITY);
        let (ended_tx, _) = tokio::sync::watch::channel(false);
        let mut record = TurnRecord {
            turn_id: turn_id.clone(),
            soul_id: soul_id.clone(),
            place: place.clone(),
            started_at_ms,
            status: TurnStatus::Queued,
            reason: None,
            error: None,
            last_seq: 0,
            log: VecDeque::new(),
            step: 1,
            activity: None,
            last_event_ms: started_at_ms,
            last_activity_emit_ms: started_at_ms,
            reasoning: Vec::new(),
            reasoning_t0: started_at_ms,
            speech_draft: String::new(),
            pending_error: None,
            park_since: None,
            waited: false,
            asked_id: None,
            stored: false,
            waiting_user_ms: 0,
            waiting_background_ms: 0,
            calls: Vec::new(),
            session_title: auto_title.clone(),
            finished_at: None,
            finished_at_ms: None,
            ended_tx,
            tx,
        };
        let mut applied = Applied::default();
        record.set_status(TurnStatus::Running, None, None, started_at_ms, &mut applied);
        if let Some(title) = auto_title {
            record.emit(
                TurnEv::SessionTitle {
                    place: place.clone(),
                    title,
                },
                started_at_ms,
                &mut applied,
            );
        }
        for env in applied.envelopes {
            let _ = record.tx.send(env);
        }
        inner
            .last_turn_by_place
            .insert(place.clone(), turn_id.clone());
        inner.turns.insert(turn_id.clone(), record);
        drop(inner);

        let _ = self.global_tx.send(json!({
            "type": "turn.started",
            "turn_id": turn_id,
            "soul_id": soul_id,
            "place": place,
            "started_at_ms": started_at_ms,
        }));

        (turn_id, rx)
    }

    /// Returns `true` while `turn_id` is still registered and not terminal.
    #[must_use]
    pub fn contains_running(&self, turn_id: &str) -> bool {
        self.lock()
            .turns
            .get(turn_id)
            .is_some_and(|r| !r.status.is_terminal())
    }

    /// Shows the owner's answer to the held action `action_id` in `turn_id`, which goes on unless
    /// it waits for another answer.
    pub fn approval_resolved(
        &self,
        turn_id: &str,
        action_id: &str,
        approved: bool,
        reason: Option<String>,
        now_ms: u64,
    ) {
        self.publish(
            turn_id,
            TurnEvent::ApprovalResolved {
                action_id: action_id.to_owned(),
                approved,
                reason,
            },
            now_ms,
        );
        let (phase, detail) = if approved {
            ("tool_call", "Approval granted; executing action")
        } else {
            ("waiting_model", "Approval denied; resuming reply")
        };
        self.publish(
            turn_id,
            TurnEvent::Phase {
                phase: phase.to_owned(),
                tool_name: None,
                attempt: None,
                detail: Some(detail.to_owned()),
            },
            now_ms,
        );
    }

    fn pending_origin_where(
        &self,
        soul_id: Option<&str>,
        field: &str,
        id: &str,
    ) -> Option<(String, String, String)> {
        let inner = self.lock();
        let key = format!("{field}:{id}");
        let rec = inner.turns.values().find(|rec| {
            !rec.status.is_terminal()
                && soul_id.is_none_or(|s| rec.soul_id == s)
                && rec
                    .latest_parts()
                    .iter()
                    .any(|p| part_is_pending_for(p, &key))
        })?;
        Some((rec.soul_id.clone(), rec.place.clone(), rec.turn_id.clone()))
    }

    /// Locate an interaction by the server-issued id. Never trust an answer's supplied place.
    pub fn pending_origin(
        &self,
        soul_id: &str,
        field: &str,
        id: &str,
    ) -> Option<(String, String, String)> {
        self.pending_origin_where(Some(soul_id), field, id)
    }

    /// Like [`Self::pending_origin`] but searches every soul (interaction sessions may
    /// not carry a soul id after a restart).
    pub fn pending_origin_any_soul(
        &self,
        field: &str,
        id: &str,
    ) -> Option<(String, String, String)> {
        self.pending_origin_where(None, field, id)
    }

    pub fn is_parked(&self, turn_id: &str) -> bool {
        self.parked_reason(turn_id).is_some()
    }

    /// Returns the park reason when `turn_id` waits on approval, a question answer, or background work.
    #[must_use]
    pub fn parked_reason(&self, turn_id: &str) -> Option<ParkReason> {
        self.lock()
            .turns
            .get(turn_id)
            .filter(|r| r.status == TurnStatus::RequiresAction)
            .and_then(|r| r.reason)
    }

    /// Chat of the turn that waits for an answer to `action_id`. An action's own places say where
    /// it goes, which need not be the chat that asked for it.
    #[must_use]
    pub fn chat_waiting_for(&self, action_id: &str) -> Option<String> {
        let inner = self.lock();
        inner
            .turns
            .values()
            .filter(|record| !record.status.is_terminal())
            .find(|record| {
                record.latest_parts().iter().any(|part| {
                    matches!(&part.body, PartBody::Approval { action_id: held, .. } if held == action_id)
                })
            })
            .map(|record| record.place.clone())
    }

    /// The turn that works on this chat, or else the newest one that waits there.
    #[must_use]
    pub fn active_turn_id_for_place(&self, soul_id: &str, place: &str) -> Option<String> {
        let inner = self.lock();
        let mut active = inner.at_place(soul_id, place);
        active.retain(|r| !r.status.is_terminal());
        active
            .iter()
            .rfind(|r| r.status != TurnStatus::RequiresAction)
            .or(active.last())
            .map(|r| r.turn_id.clone())
    }

    /// The chats in which `soul_id` is at work.
    #[must_use]
    pub fn active_places_of(&self, soul_id: &str) -> std::collections::BTreeSet<String> {
        let inner = self.lock();
        let active = (inner.turns.values()).filter(|r| !r.status.is_terminal());
        active
            .filter(|r| r.soul_id == soul_id)
            .map(|r| r.place.clone())
            .collect()
    }

    /// All turns of this chat that are known here, oldest first.
    #[must_use]
    pub fn turn_ids_at_place(&self, soul_id: &str, place: &str) -> Vec<String> {
        let inner = self.lock();
        let turns = inner.at_place(soul_id, place);
        turns.into_iter().map(|r| r.turn_id.clone()).collect()
    }

    /// Interrupts and settles the active turn on `(soul_id, place)`: pending question and
    /// approval parts become `cancelled`/`expired`, the trace persists, and the record stays
    /// as a tombstone so reload/reattach observe the same terminal view.
    pub fn cancel_active_for_place(&self, soul_id: &str, place: &str, now_ms: u64) -> bool {
        let Some(turn_id) = self.active_turn_id_for_place(soul_id, place) else {
            return false;
        };
        self.publish(&turn_id, TurnEvent::Cancelled, now_ms);
        true
    }

    /// Returns the most recently started turn id for `place`.
    #[must_use]
    pub fn last_turn_id_for_place(&self, place: &str) -> Option<String> {
        self.lock().last_turn_by_place.get(place).cloned()
    }

    /// Returns terminal/active turn metrics entries recorded in memory since `since_ms`.
    #[must_use]
    pub fn metrics_since(
        &self,
        since_ms: u64,
        soul: Option<&str>,
        place: Option<&str>,
    ) -> Vec<Value> {
        let inner = self.lock();
        let mut out = Vec::new();
        for rec in inner.turns.values() {
            let finished = rec.finished_at_ms.unwrap_or(rec.last_event_ms);
            if finished < since_ms {
                continue;
            }
            if soul.is_some_and(|v| rec.soul_id != v) || place.is_some_and(|v| rec.place != v) {
                continue;
            }
            let metrics = rec
                .latest_part(METRICS_PART_ID)
                .and_then(|p| match &p.body {
                    PartBody::Metrics { metrics } => Some(metrics),
                    _ => None,
                });
            out.push(json!({
                "turn_id": rec.turn_id,
                "soul_id": rec.soul_id,
                "place": rec.place,
                "started_at": rec.started_at_ms,
                "finished_at": rec.finished_at_ms,
                "status": rec.status,
                "metrics": metrics,
            }));
        }
        out.sort_by(|a, b| {
            let fa = a["finished_at"].as_u64().unwrap_or(0);
            let fb = b["finished_at"].as_u64().unwrap_or(0);
            fa.cmp(&fb)
                .then_with(|| a["turn_id"].as_str().cmp(&b["turn_id"].as_str()))
        });
        out
    }

    /// Durable envelope stream and start time of an active or tombstoned turn.
    /// The server does not fold `TurnView`; the client folds these envelopes.
    #[must_use]
    pub fn live_events(&self, turn_id: &str) -> Option<(Vec<TurnEnvelope>, bool, u64)> {
        self.lock().turns.get(turn_id).map(|r| {
            let works_again = r.waited && r.status != TurnStatus::RequiresAction;
            (
                r.log.iter().cloned().collect(),
                works_again,
                r.started_at_ms,
            )
        })
    }

    /// Records the person message id that a director-woken turn is answering.
    pub fn set_asked_id(&self, turn_id: &str, asked_id: u64) {
        if let Some(rec) = self.lock().turns.get_mut(turn_id) {
            rec.asked_id = Some(asked_id);
        }
    }

    /// The person message id that a director-woken turn is answering, if any.
    #[must_use]
    pub fn asked_id(&self, turn_id: &str) -> Option<u64> {
        self.lock().turns.get(turn_id)?.asked_id
    }

    /// What the client was shown of an ended turn, ready to be stored; `None` while it runs.
    #[must_use]
    pub fn ended_view(&self, turn_id: &str) -> Option<Value> {
        let inner = self.lock();
        let rec = inner.turns.get(turn_id)?;
        rec.status.is_terminal().then(|| {
            let mut view = json!({
                "started_at_ms": rec.started_at_ms,
                "finished_at_ms": rec.finished_at_ms,
                "waited": rec.waited,
                "events": rec.compact_events(),
            });
            if let Some(asked_id) = rec.asked_id {
                view["asked_id"] = json!(asked_id);
            }
            view
        })
    }

    /// The view of `turn_id` is in the event log now.
    pub fn mark_stored(&self, turn_id: &str) {
        if let Some(rec) = self.lock().turns.get_mut(turn_id) {
            rec.stored = true;
        }
    }

    /// Stops showing `turn_id`, and keeps its view from being stored.
    pub fn forget(&self, turn_id: &str) {
        self.lock().remove(turn_id);
    }

    /// Subscribes to a one-shot wake signal fired when `turn_id` becomes terminal, is
    /// replaced, or is removed from the registry. Returns an already-signalled receiver
    /// when `turn_id` is absent or already terminal.
    #[must_use]
    pub fn subscribe_turn_ended(&self, turn_id: &str) -> tokio::sync::watch::Receiver<bool> {
        let inner = self.lock();
        if let Some(rec) = inner.turns.get(turn_id) {
            if rec.status.is_terminal() {
                let (_, rx) = tokio::sync::watch::channel(true);
                return rx;
            }
            return rec.ended_tx.subscribe();
        }
        let (_, rx) = tokio::sync::watch::channel(true);
        rx
    }

    /// Applies one lifecycle event: appends durable envelopes to the log and
    /// broadcasts them to subscribers without folding a server-side `TurnView`.
    pub fn publish(&self, turn_id: &str, event: TurnEvent, now_ms: u64) {
        let global = {
            let mut inner = self.lock();
            let Some(rec) = inner.turns.get_mut(turn_id) else {
                return;
            };
            let applied = rec.apply(event, now_ms);
            if rec.status.is_terminal() {
                let _ = rec.ended_tx.send_replace(true);
            }
            for env in applied.envelopes {
                let _ = rec.tx.send(env);
            }
            applied.global
        };
        if let Some(ev) = global {
            let _ = self.global_tx.send(ev);
        }
    }

    /// Emits an idle `turn.activity` heartbeat when the turn has been quiet for
    /// [`ACTIVITY_HEARTBEAT_MS`]. The heartbeat keeps `last_event_ms` at the last real event.
    pub fn heartbeat(&self, turn_id: &str, now_ms: u64) {
        let mut inner = self.lock();
        let Some(rec) = inner.turns.get_mut(turn_id) else {
            return;
        };
        if rec.status.is_terminal()
            || now_ms.saturating_sub(rec.last_activity_emit_ms) < ACTIVITY_HEARTBEAT_MS
        {
            return;
        }
        let mut activity = rec.activity.clone().unwrap_or(Activity {
            kind: ActivityKind::Model,
            label_key: "activity.thinking".to_owned(),
            tool_name: None,
            part_id: None,
            action: None,
            since_ms: rec.started_at_ms,
            last_event_ms: rec.last_event_ms,
        });
        activity.last_event_ms = rec.last_event_ms;
        rec.activity = Some(activity.clone());
        rec.last_activity_emit_ms = now_ms;
        let env = TurnEnvelope::new(
            &rec.turn_id,
            rec.last_seq,
            now_ms,
            TurnEv::Activity { activity },
        );
        let _ = rec.tx.send(env);
    }

    /// Notifies any running turn on `(soul_id, place)` of an event (used when
    /// an out-of-band store event such as a `DoorVerdict` hold is observed).
    pub fn notify_place_approval(&self, soul_id: &str, place: &str, verdict: Option<&str>) {
        if let Some(tid) = self.active_turn_id_for_place(soul_id, place) {
            self.publish(
                &tid,
                TurnEvent::ApprovalRequested {
                    action_id: None,
                    soul_id: soul_id.to_owned(),
                    place: place.to_owned(),
                    verdict: verdict.map(ToOwned::to_owned),
                    request: None,
                },
                0,
            );
        }
    }

    /// Broadcasts a global lifecycle event onto `/api/events/stream`.
    pub fn emit_global(&self, event: Value) {
        let _ = self.global_tx.send(event);
    }

    /// Subscribes to global lifecycle events (`turn.started`, `turn.completed`,
    /// `approval.created`, `approval.resolved`, `question.created`).
    #[must_use]
    pub fn subscribe_global(&self) -> broadcast::Receiver<Value> {
        self.global_tx.subscribe()
    }

    /// Lists all active turns plus non-expired tombstones.
    #[must_use]
    pub fn list_active(&self) -> Vec<TurnSnapshot> {
        let mut inner = self.lock();
        Self::prune_expired(&mut inner, self.tombstone_ttl);
        let mut out: Vec<TurnSnapshot> = inner.turns.values().map(TurnRecord::snapshot).collect();
        out.sort_by_key(|t| t.started_at_ms);
        out
    }

    /// Attaches to `turn_id` and replays durable envelopes with `seq > after` (or the full
    /// durable log when `after` is omitted or `0`). No server-side fold is performed.
    #[must_use]
    pub fn reattach(&self, turn_id: &str, after: Option<u64>, _now_ms: u64) -> Option<TurnAttach> {
        let mut inner = self.lock();
        Self::prune_expired(&mut inner, self.tombstone_ttl);
        let rec = inner.turns.get(turn_id)?;
        let rx = (!rec.status.is_terminal()).then(|| rec.tx.subscribe());
        let cursor = after.unwrap_or(0);
        let mut initial: Vec<TurnEnvelope> =
            rec.log.iter().filter(|e| e.seq > cursor).cloned().collect();
        if cursor == 0 && rx.is_some() {
            initial.extend(rec.unsettled());
        }
        Some(TurnAttach { initial, rx })
    }

    /// Replacement for a lagged receiver: a fresh resync plus a fresh subscription taken
    /// atomically, so nothing stale remains queued behind the snapshot.
    #[must_use]
    pub fn resubscribe(&self, turn_id: &str, now_ms: u64) -> Option<TurnAttach> {
        let mut attach = self.reattach(turn_id, None, now_ms)?;
        // The page still has the draft it was following.
        attach
            .initial
            .retain(|env| !matches!(env.ev, TurnEv::PartDelta { .. }));
        Some(attach)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_fold::{IncompleteReason, SpeechRole};

    #[derive(Debug, Clone, Default)]
    struct TestView {
        status: TurnStatus,
        reason: Option<ParkReason>,
        error: Option<TurnErrorInfo>,
        parts: Vec<Part>,
        last_seq: u64,
    }

    impl TestView {
        fn part(&self, id: &str) -> Option<&Part> {
            self.parts.iter().find(|p| p.id == id)
        }

        fn speech_text(&self) -> String {
            self.parts
                .iter()
                .filter(|p| {
                    !(p.status == PartStatus::Incomplete
                        && p.incomplete_reason == Some(IncompleteReason::Retried))
                })
                .filter_map(|p| match &p.body {
                    PartBody::Speech { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        }
    }

    fn fold_apply(view: &mut TestView, env: &TurnEnvelope) {
        match &env.ev {
            TurnEv::Status {
                status,
                reason,
                error,
            } => {
                if env.seq <= view.last_seq {
                    return;
                }
                view.last_seq = env.seq;
                view.status = *status;
                view.reason = *reason;
                view.error.clone_from(error);
                if status.is_terminal() {
                    let (reason, qstate) = if *status == TurnStatus::Interrupted {
                        (IncompleteReason::Cancelled, QuestionState::Cancelled)
                    } else {
                        (IncompleteReason::TurnFailed, QuestionState::Expired)
                    };
                    for p in &mut view.parts {
                        let mut closed = p.status == PartStatus::Running;
                        match &mut p.body {
                            PartBody::Tool { state, .. } if state.is_open() => {
                                *state = ToolState::Cancelled;
                                closed = true;
                            }
                            PartBody::Job { state, .. } if *state == JobState::Running => {
                                *state = JobState::Lost;
                                closed = true;
                            }
                            PartBody::Question { state, .. }
                                if *state == QuestionState::Pending =>
                            {
                                *state = qstate;
                                closed = true;
                            }
                            PartBody::Approval { decision, .. }
                                if *decision == ApprovalDecision::Pending =>
                            {
                                *decision = ApprovalDecision::Expired;
                                closed = true;
                            }
                            _ => {}
                        }
                        if closed {
                            p.status = PartStatus::Incomplete;
                            p.incomplete_reason = Some(reason);
                        }
                    }
                }
            }
            TurnEv::PartUpsert { part } => {
                if env.seq <= view.last_seq {
                    return;
                }
                view.last_seq = env.seq;
                let mut part = part.clone();
                if let Some(slot) = view.parts.iter_mut().find(|p| p.id == part.id) {
                    part.seq = slot.seq;
                    *slot = part;
                } else {
                    part.seq = env.seq;
                    view.parts.push(part);
                }
            }
            _ => {}
        }
    }
    use crate::working_context::{TurnQuestionItem, WorkingTask, WorkingTaskStatus};

    fn start(reg: &ActiveTurnRegistry, now: u64) -> (String, broadcast::Receiver<TurnEnvelope>) {
        reg.start_turn_with_prompt(
            "soul".to_owned(),
            "web:soul:t".to_owned(),
            now,
            None,
            "hello".to_owned(),
        )
    }

    fn speech(id: &str, text: &str) -> TurnEvent {
        TurnEvent::Part(Part::new(
            format!("speech:{id}"),
            PartStatus::Done,
            PartBody::Speech {
                role: SpeechRole::Progress,
                text: text.to_owned(),
            },
        ))
    }

    fn tool(id: &str, state: ToolState) -> TurnEvent {
        TurnEvent::Part(Part::new(
            format!("tool:{id}"),
            PartStatus::Running,
            PartBody::Tool {
                call_id: id.to_owned(),
                name: "shell.run".to_owned(),
                state,
                args: None,
                result: None,
                is_error: false,
                approval_id: None,
                action: None,
                display: Vec::new(),
                plugin_id: None,
            },
        ))
    }

    fn question(id: &str) -> TurnEvent {
        TurnEvent::Part(Part::new(
            format!("question:{id}"),
            PartStatus::Running,
            PartBody::Question {
                question: TurnQuestionItem {
                    id: id.to_owned(),
                    header: "h".to_owned(),
                    question: "q?".to_owned(),
                    options: Vec::new(),
                    fields: Vec::new(),
                    multiple: false,
                    custom: true,
                    secret: false,
                    connects: None,
                    answered: false,
                    dismissed: false,
                    answers: None,
                },
                state: QuestionState::Pending,
            },
        ))
    }

    fn drain(rx: &mut broadcast::Receiver<TurnEnvelope>) -> Vec<TurnEnvelope> {
        let mut out = Vec::new();
        while let Ok(env) = rx.try_recv() {
            out.push(env);
        }
        out
    }

    fn view_of(reg: &ActiveTurnRegistry, id: &str) -> TestView {
        let (events, _status, _started) = reg.live_events(id).expect("turn");
        let mut v = TestView::default();
        for env in &events {
            fold_apply(&mut v, env);
        }
        v
    }

    #[test]
    fn turn_registry_assigns_monotonic_seq() {
        let reg = ActiveTurnRegistry::new();
        let (tid, mut rx) = start(&reg, 1000);
        reg.publish(&tid, TurnEvent::Delta { text: "he".into() }, 1001);
        reg.publish(&tid, speech("a", "hello"), 1002);
        reg.publish(&tid, TurnEvent::Delta { text: "x".into() }, 1003);
        reg.publish(&tid, speech("b", "bye"), 1004);
        let frames = drain(&mut rx);
        let durable: Vec<u64> = frames
            .iter()
            .filter(|e| e.ev.is_durable())
            .map(|e| e.seq)
            .collect();
        assert_eq!(
            durable,
            vec![1, 2, 3],
            "status running + two speech upserts"
        );
        for env in frames.iter().filter(|e| !e.ev.is_durable()) {
            // Ephemeral frames repeat the last durable seq and never advance it.
            assert!(durable.contains(&env.seq) || env.seq == 1);
        }
    }

    #[test]
    fn reattach_after_seq_replays_exact_tail() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        for i in 0..5 {
            reg.publish(&tid, speech(&i.to_string(), "t"), 1001 + i);
        }
        let attach = reg.reattach(&tid, Some(3), 2000).expect("attach");
        let seqs: Vec<u64> = attach.initial.iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            vec![4, 5, 6],
            "exactly the durable tail after the cursor"
        );
        assert!(attach.rx.is_some());
        // A client that folded everything up to seq 3 plus the tail equals the full view.
        let full = view_of(&reg, &tid);
        let mut client = TestView::default();
        let all = reg.reattach(&tid, None, 0).expect("resync").initial;
        for env in &all {
            fold_apply(&mut client, env);
        }
        assert_eq!(client.parts, full.parts);
    }

    #[test]
    fn a_page_opened_midway_gets_what_is_being_written() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        let think = |text: &str| TurnEvent::Thinking {
            text: text.to_owned(),
        };
        reg.publish(&tid, think("Let me "), 1100);
        reg.publish(&tid, think("see."), 1200);
        let shown = |after| {
            let initial = reg.reattach(&tid, after, 0).expect("attach").initial;
            let texts = initial.into_iter().filter_map(|env| match env.ev {
                TurnEv::PartDelta { delta, .. } => Some((env.ts, delta)),
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        assert_eq!(shown(None), [(1100, "Let me see.".to_owned())]);
        assert!(shown(Some(1)).is_empty(), "that page has it already");
        let again = reg.resubscribe(&tid, 0).expect("attach").initial;
        assert!(
            again
                .iter()
                .all(|e| !matches!(e.ev, TurnEv::PartDelta { .. }))
        );

        let action = ActionText {
            kind: None,
            label: "Write file".to_owned(),
            subject: None,
            activity: std::collections::BTreeMap::new(),
        };
        reg.publish(&tid, TurnEvent::WritesCall { action }, 1300);
        assert!(shown(None).is_empty(), "the thought is over");
        let writes =
            |ev: &TurnEv| matches!(ev, TurnEv::Activity { activity } if activity.action.is_some());
        let initial = reg.reattach(&tid, None, 0).expect("attach").initial;
        assert!(writes(&initial.last().expect("activity").ev));
        reg.publish(&tid, call(None, None, 1, None), 1400);
        let initial = reg.reattach(&tid, None, 0).expect("attach").initial;
        assert!(!writes(&initial.last().expect("activity").ev));
    }

    #[test]
    fn reattach_replays_retained_durable_log() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        for i in 0..(TURN_LOG_CAPACITY as u64 + 50) {
            reg.publish(&tid, speech(&i.to_string(), "t"), 1001 + i);
        }
        let attach = reg.reattach(&tid, Some(3), 9_999).expect("attach");
        assert_eq!(attach.initial.len(), TURN_LOG_CAPACITY);
        assert!(attach.initial.iter().all(|e| e.ev.is_durable()));
        assert!(attach.initial.windows(2).all(|w| w[1].seq == w[0].seq + 1));
    }

    #[test]
    fn lagged_receiver_resubscribes_with_fresh_stream() {
        let reg = ActiveTurnRegistry::new();
        let (tid, mut rx) = start(&reg, 1000);
        for i in 0..(TURN_CHANNEL_CAPACITY as u64 + 200) {
            reg.publish(&tid, tool(&i.to_string(), ToolState::Running), 1001 + i);
        }
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        let attach = reg.resubscribe(&tid, 5_000).expect("resubscribe");
        assert!(!attach.initial.is_empty());
        assert!(attach.initial.iter().all(|e| e.ev.is_durable()));
        assert!(attach.rx.is_some_and(|mut fresh| fresh.try_recv().is_err()));
    }

    #[test]
    fn reasoning_part_per_step_upserts_in_place() {
        let reg = ActiveTurnRegistry::new();
        let (tid, mut rx) = start(&reg, 1000);
        reg.publish(
            &tid,
            TurnEvent::Thinking {
                text: "plan.".into(),
            },
            1100,
        );
        reg.publish(
            &tid,
            TurnEvent::Thinking {
                text: "Next.".into(),
            },
            1200,
        );
        reg.publish(&tid, tool("t1", ToolState::Running), 1300);
        reg.publish(
            &tid,
            TurnEvent::Thinking {
                text: "again".into(),
            },
            1400,
        );
        reg.publish(&tid, speech("a", "done"), 1500);
        let view = view_of(&reg, &tid);
        let reasoning: Vec<(&str, &PartBody)> = view
            .parts
            .iter()
            .filter(|p| p.id.starts_with("reasoning:"))
            .map(|p| (p.id.as_str(), &p.body))
            .collect();
        assert_eq!(reasoning.len(), 2, "one reasoning part per model step");
        assert_eq!(reasoning[0].0, "reasoning:1");
        assert_eq!(
            reasoning[0].1,
            &PartBody::Reasoning {
                text: "plan. Next.".to_owned(),
                model_ms: Some(200),
            }
        );
        assert_eq!(reasoning[1].0, "reasoning:2");
        let ephemeral = drain(&mut rx)
            .into_iter()
            .filter(|e| !e.ev.is_durable())
            .count();
        assert!(ephemeral >= 3, "chunks stream as part.delta frames");
    }

    #[test]
    fn retry_part_preserves_committed_speech() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, speech("a", "Opening."), 1001);
        reg.publish(
            &tid,
            TurnEvent::Delta {
                text: "Draft that fails".into(),
            },
            1002,
        );
        let phase = |p: &str| TurnEvent::Phase {
            phase: p.to_owned(),
            tool_name: None,
            attempt: Some(1),
            detail: Some("HTTP 503".to_owned()),
        };
        reg.publish(&tid, phase("retry"), 1003);
        let mid = view_of(&reg, &tid);
        assert!(
            matches!(mid.part("speech:a").map(|p| &p.body), Some(PartBody::Speech { text, .. }) if text == "Opening.")
        );
        let retried = mid
            .parts
            .iter()
            .find(|p| p.incomplete_reason == Some(crate::turn_fold::IncompleteReason::Retried))
            .expect("running draft is closed as retried");
        assert_eq!(retried.status, PartStatus::Incomplete);
        let retry = mid
            .parts
            .iter()
            .find(|p| p.id == "retry:1")
            .expect("retry part");
        assert!(matches!(
            retry.body,
            PartBody::Retry {
                state: RetryState::Waiting,
                attempt: 1,
                ..
            }
        ));
        reg.publish(&tid, phase("waiting_model"), 1004);
        reg.publish(&tid, speech("b", "Final."), 1005);
        reg.publish(&tid, TurnEvent::Done { ok: true }, 1006);
        let end = view_of(&reg, &tid);
        assert!(matches!(
            end.part("retry:1").map(|p| &p.body),
            Some(PartBody::Retry {
                state: RetryState::Resumed,
                ..
            })
        ));
        assert_eq!(end.speech_text(), "Opening.\n\nFinal.");
    }

    #[test]
    fn idle_turn_emits_activity_heartbeat() {
        let reg = ActiveTurnRegistry::new();
        let (tid, mut rx) = start(&reg, 1000);
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "waiting_model".into(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            1000,
        );
        drain(&mut rx);
        reg.heartbeat(&tid, 1000 + ACTIVITY_HEARTBEAT_MS - 1);
        assert!(
            drain(&mut rx).is_empty(),
            "no heartbeat before the period elapsed"
        );
        reg.heartbeat(&tid, 1000 + ACTIVITY_HEARTBEAT_MS);
        let beats = drain(&mut rx);
        assert_eq!(beats.len(), 1);
        match &beats[0].ev {
            TurnEv::Activity { activity } => {
                assert_eq!(
                    activity.last_event_ms, 1000,
                    "heartbeat keeps the last real event time"
                );
            }
            other => panic!("expected activity, got {other:?}"),
        }
        assert!(!beats[0].ev.is_durable());
    }

    #[test]
    fn tool_state_set_by_driver_transitions() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, tool("t1", ToolState::Running), 1001);
        reg.publish(
            &tid,
            TurnEvent::ToolUpdate {
                call_id: "t1".into(),
                state: ToolState::AwaitingApproval,
                result: None,
                is_error: false,
                display: Vec::new(),
                plugin_id: None,
            },
            1002,
        );
        assert!(matches!(
            view_of(&reg, &tid).part("tool:t1").map(|p| &p.body),
            Some(PartBody::Tool {
                state: ToolState::AwaitingApproval,
                ..
            })
        ));
        reg.publish(
            &tid,
            TurnEvent::ToolUpdate {
                call_id: "t1".into(),
                state: ToolState::Completed,
                result: Some(json!({"ok": true})),
                is_error: false,
                display: Vec::new(),
                plugin_id: None,
            },
            1003,
        );
        let part = view_of(&reg, &tid).part("tool:t1").cloned().expect("tool");
        assert_eq!(part.status, PartStatus::Done);
        assert!(matches!(
            part.body,
            PartBody::Tool {
                state: ToolState::Completed,
                result: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn pending_hitl_parts_settle_on_terminal() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, question("q1"), 1001);
        reg.publish(
            &tid,
            TurnEvent::ApprovalRequested {
                action_id: Some("a1".into()),
                soul_id: "soul".into(),
                place: "web:soul:t".into(),
                verdict: None,
                request: None,
            },
            1002,
        );
        assert!(reg.is_parked(&tid));
        assert!(reg.cancel_active_for_place("soul", "web:soul:t", 1003));
        let view = view_of(&reg, &tid);
        assert_eq!(view.status, TurnStatus::Interrupted);
        assert!(matches!(
            view.part("question:q1").map(|p| &p.body),
            Some(PartBody::Question {
                state: QuestionState::Cancelled,
                ..
            })
        ));
        assert!(matches!(
            view.part("approval:a1").map(|p| &p.body),
            Some(PartBody::Approval {
                decision: ApprovalDecision::Expired,
                ..
            })
        ));
        assert!(view.parts.iter().all(|p| p.status != PartStatus::Running));
    }

    #[test]
    fn the_stored_view_of_an_ended_turn_folds_like_its_whole_log() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, tool("a", ToolState::Running), 1001);
        reg.publish(&tid, speech("s1", "first"), 1002);
        reg.publish(&tid, tool("a", ToolState::Completed), 1003);
        reg.publish(&tid, tool("b", ToolState::Running), 1004);
        reg.publish(
            &tid,
            TurnEvent::Delta {
                text: "half a sen".to_owned(),
            },
            1005,
        );
        assert!(reg.ended_view(&tid).is_none(), "the turn still runs");
        reg.publish(&tid, TurnEvent::Cancelled, 1006);

        let stored = reg.ended_view(&tid).expect("ended");
        let events: Vec<TurnEnvelope> =
            serde_json::from_value(stored["events"].clone()).expect("envelopes");
        let mut view = TestView::default();
        for env in &events {
            fold_apply(&mut view, env);
        }
        let live = view_of(&reg, &tid);
        assert_eq!(view.parts, live.parts);
        assert_eq!(view.status, TurnStatus::Interrupted);
        assert_eq!(view.error, None);
        assert_eq!(view.speech_text(), "first\n\nhalf a sen");
        assert_eq!(events.len(), view.parts.len() + 1, "no superseded version");
    }

    #[test]
    fn park_and_resume_track_requires_action_in_the_same_log() {
        let reg = ActiveTurnRegistry::new();
        let (tid, mut rx) = start(&reg, 1000);
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "waiting_background".into(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            1001,
        );
        assert_eq!(reg.parked_reason(&tid), Some(ParkReason::BackgroundJob));
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "waiting_model".into(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            1002,
        );
        assert_eq!(reg.parked_reason(&tid), None);
        let statuses: Vec<TurnStatus> = drain(&mut rx)
            .into_iter()
            .filter_map(|e| match e.ev {
                TurnEv::Status { status, .. } => Some(status),
                _ => None,
            })
            .collect();
        assert_eq!(
            statuses,
            vec![
                TurnStatus::Running,
                TurnStatus::RequiresAction,
                TurnStatus::Running
            ]
        );
        assert!(
            reg.contains_running(&tid),
            "parking never terminates the turn"
        );
    }

    fn call(input: Option<u64>, cached: Option<u64>, out: u64, cost: Option<f64>) -> TurnEvent {
        TurnEvent::ModelCall(ModelCallSample {
            input_tokens: input,
            cached_tokens: cached,
            output_tokens: input.map(|_| out),
            reasoning_tokens: None,
            latency_ms: 100,
            cost_usd: cost,
            cost_source: cost.map(|_| CostSource::PriceTable),
            model_alias: "alpha".into(),
            provider_route: "custom".into(),
            upstream_model: "vendor/alpha-up".into(),
            effort: Some("high".into()),
        })
    }

    #[test]
    fn a_question_announces_its_chat_on_the_global_stream() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        let mut global = reg.subscribe_global();
        reg.publish(&tid, question("q1"), 1100);
        let ev = global.try_recv().expect("global event");
        assert_eq!(ev["type"], "question.created");
        assert_eq!(ev["turn_id"], tid.as_str());
        assert!(ev["place"].as_str().is_some_and(|p| !p.is_empty()));
    }

    #[test]
    fn turn_metrics_fold_matches_calls_and_waits() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, call(Some(1000), Some(800), 50, Some(0.001)), 1100);
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "retry".into(),
                tool_name: None,
                attempt: Some(1),
                detail: None,
            },
            1150,
        );
        reg.publish(&tid, call(Some(200), None, 20, Some(0.0005)), 1200);
        reg.publish(&tid, tool("ok1", ToolState::Running), 1210);
        reg.publish(
            &tid,
            TurnEvent::ToolUpdate {
                call_id: "ok1".into(),
                state: ToolState::Completed,
                result: None,
                is_error: false,
                display: Vec::new(),
                plugin_id: None,
            },
            1220,
        );
        reg.publish(&tid, tool("bad", ToolState::Running), 1230);
        reg.publish(
            &tid,
            TurnEvent::ToolUpdate {
                call_id: "bad".into(),
                state: ToolState::Error,
                result: None,
                is_error: true,
                display: Vec::new(),
                plugin_id: None,
            },
            1240,
        );
        reg.publish(&tid, question("q1"), 2000);
        reg.publish(
            &tid,
            TurnEvent::QuestionResolved {
                id: "q1".into(),
                dismissed: false,
                answers: Some(vec!["x".into()]),
            },
            42_000,
        );
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "waiting_model".into(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            42_000,
        );
        reg.publish(&tid, call(None, None, 0, None), 42_100);
        reg.publish(&tid, TurnEvent::Done { ok: true }, 43_000);
        let live = view_of(&reg, &tid);
        let Some(PartBody::Metrics { metrics }) = live.part(METRICS_PART_ID).map(|p| &p.body)
        else {
            panic!("terminal metrics part");
        };
        assert_eq!(metrics.model_calls, 3);
        assert_eq!(metrics.input_tokens, 1200);
        assert_eq!(
            metrics.cached_input_tokens,
            Some(800),
            "unreported cache stays out of the sum"
        );
        assert_eq!(metrics.output_tokens, 70);
        assert_eq!(
            metrics.usage_unknown_calls, 1,
            "a call without usage is counted, never estimated"
        );
        assert_eq!(metrics.retries, 1);
        assert_eq!((metrics.tool_calls_ok, metrics.tool_calls_failed), (1, 1));
        assert_eq!(metrics.waiting_user_ms, 40_000);
        assert_eq!(metrics.waiting_background_ms, 0);
        assert_eq!(metrics.wall_ms, 42_000);
        assert_eq!(metrics.model_ms, 300);
        assert_eq!(metrics.cost_usd, Some(0.0015));
        assert_eq!(metrics.cost_source, Some(CostSource::PriceTable));
        assert_eq!(
            (
                metrics.model_alias.as_str(),
                metrics.provider_route.as_str(),
                metrics.upstream_model.as_str(),
                metrics.effort.as_deref()
            ),
            ("alpha", "custom", "vendor/alpha-up", Some("high"))
        );
        let exported = reg.metrics_since(0, Some("soul"), Some("web:soul:t"));
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0]["status"], json!("completed"));
    }

    #[test]
    fn unknown_price_keeps_cost_null() {
        let reg = ActiveTurnRegistry::new();
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, call(Some(100), None, 10, None), 1100);
        reg.publish(&tid, TurnEvent::Done { ok: true }, 1200);
        let live = view_of(&reg, &tid);
        let Some(PartBody::Metrics { metrics: m }) = live.part(METRICS_PART_ID).map(|p| &p.body)
        else {
            panic!("metrics");
        };
        assert_eq!((m.cost_usd, m.cost_source), (None, None));
        assert_eq!(
            m.cached_input_tokens, None,
            "provider without cache info stays null, not 0"
        );
    }

    #[test]
    fn live_events_preserve_error_and_incomplete_parts_without_server_fold() {
        let dir = tempfile::tempdir().expect("tempdir");
        let reg = ActiveTurnRegistry::with_data_dir(dir.path());
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(
            &tid,
            TurnEvent::Thinking {
                text: "plan".into(),
            },
            1001,
        );
        reg.publish(&tid, speech("a", "Hello"), 1002);
        reg.publish(
            &tid,
            TurnEvent::Part(Part::new(
                "tasks",
                PartStatus::Running,
                PartBody::Tasks {
                    tasks: vec![WorkingTask {
                        id: "1".into(),
                        title: "x".into(),
                        status: WorkingTaskStatus::InProgress,
                        detail: None,
                        bg_job_id: None,
                    }],
                },
            )),
            1003,
        );
        reg.publish(&tid, TurnEvent::Error { payload: json!({"code": "provider_timeout", "user_message": "Timed out", "upstream_status": 504}) }, 1004);
        reg.publish(&tid, TurnEvent::Done { ok: false }, 1005);
        let live = view_of(&reg, &tid);
        assert_eq!(live.status, TurnStatus::Failed);
        assert_eq!(
            live.error.as_ref().map(|e| e.upstream_status),
            Some(Some(504))
        );
        assert!(
            live.parts
                .iter()
                .any(|p| p.incomplete_reason == Some(IncompleteReason::TurnFailed))
        );
        assert!(!dir.path().join("web_turn_traces.json").exists());
    }

    #[test]
    fn turn_registry_expires_tombstone() {
        let reg = ActiveTurnRegistry::with_tombstone_ttl(Duration::from_millis(30));
        let (tid, _rx) = start(&reg, 1000);
        reg.publish(&tid, TurnEvent::Done { ok: true }, 1050);
        let attach = reg
            .reattach(&tid, None, 1100)
            .expect("tombstone reattaches");
        assert!(attach.rx.is_none());
        assert!(attach.initial.iter().any(|e| matches!(
            e.ev,
            TurnEv::Status {
                status: TurnStatus::Completed,
                ..
            }
        )));
        std::thread::sleep(Duration::from_millis(45));
        assert!(reg.list_active().is_empty());
        assert!(reg.reattach(&tid, None, 1200).is_none());
    }

    #[test]
    fn join_reasoning_chunks_inserts_sentence_spaces_without_mangling_tokens() {
        let sentence_chunks = vec![
            "First thought.".to_owned(),
            "Next I will check.".to_owned(),
            "Why?".to_owned(),
            "Because!".to_owned(),
            "Done.".to_owned(),
        ];
        assert_eq!(
            join_reasoning_chunks(&sentence_chunks),
            "First thought. Next I will check. Why? Because! Done."
        );
        let preserved = vec![
            "Version v1.".to_owned(),
            "0 and ratio 1.".to_owned(),
            "5 in app.".to_owned(),
            "tsx at https://docs.".to_owned(),
            "amqs.net.".to_owned(),
            "Then verify.".to_owned(),
        ];
        assert_eq!(
            join_reasoning_chunks(&preserved),
            "Version v1.0 and ratio 1.5 in app.tsx at https://docs.amqs.net. Then verify."
        );
    }
}
