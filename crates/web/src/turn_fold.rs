//! Single source of truth for a chat turn's view: the closed `Part` union, the
//! v2 event envelope, and the pure `apply` / `fold` / `compact` functions
//! shared by the live registry, reattach, and persisted history.
//!
//! No I/O lives here. The TypeScript port (`web/src/lib/turnParts.ts`) is
//! verified against the same golden fixtures
//! (`crates/web/tests/fixtures/turn-fold/*.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::working_context::{TurnQuestionItem, WorkingTask};

/// Envelope version carried on every frame.
pub const ENVELOPE_VERSION: u8 = 2;
/// Durable envelopes retained per active turn for cursor replay.
pub const TURN_LOG_CAPACITY: usize = 2048;
/// Part id of the single per-turn metrics part.
pub const METRICS_PART_ID: &str = "turn.metrics";
/// Part id of the in-flight (uncommitted) speech draft. Never durable.
pub const SPEECH_DRAFT_ID: &str = "speech:draft";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    #[default]
    Queued,
    Running,
    RequiresAction,
    Completed,
    Failed,
    Interrupted,
}

impl TurnStatus {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Interrupted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParkReason {
    Approval,
    Question,
    BackgroundJob,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnErrorInfo {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartStatus {
    Running,
    Done,
    Error,
    Incomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteReason {
    Cancelled,
    TurnFailed,
    Retried,
    Length,
    Filtered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    Pending,
    Running,
    AwaitingApproval,
    Completed,
    Error,
    Denied,
    Cancelled,
}

impl ToolState {
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Running | Self::AwaitingApproval)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Exited,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionState {
    Pending,
    Answered,
    Dismissed,
    Expired,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Pending,
    Approved,
    Denied,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryState {
    Waiting,
    Resumed,
    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechRole {
    Opening,
    Progress,
    Final,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineInfo {
    pub mime: String,
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    Provider,
    PriceTable,
}

/// Per-turn telemetry (design D9). Behaviour-neutral: nothing reads it back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TurnMetrics {
    pub input_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: u64,
    pub reasoning_tokens: Option<u64>,
    pub usage_unknown_calls: u64,
    pub model_calls: u64,
    pub retries: u64,
    pub tool_calls_ok: u64,
    pub tool_calls_failed: u64,
    pub wall_ms: u64,
    pub model_ms: u64,
    pub waiting_user_ms: u64,
    pub waiting_background_ms: u64,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<CostSource>,
    pub model_alias: String,
    pub provider_route: String,
    pub upstream_model: String,
    pub effort: Option<String>,
}

/// Kind-specific content of a part (closed union).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PartBody {
    Speech {
        role: SpeechRole,
        text: String,
    },
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_ms: Option<u64>,
    },
    Summary {
        text: String,
    },
    Tool {
        call_id: String,
        name: String,
        state: ToolState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "is_false")]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label_i18n: Option<BTreeMap<String, String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completed_label_i18n: Option<BTreeMap<String, String>>,
    },
    Tasks {
        tasks: Vec<WorkingTask>,
    },
    Job {
        job_id: String,
        state: JobState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_preview: Option<String>,
    },
    Question {
        question: TurnQuestionItem,
        state: QuestionState,
    },
    Approval {
        action_id: String,
        decision: ApprovalDecision,
    },
    Artifact {
        artifact_id: String,
        title: String,
        artifact_kind: String,
        version: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inline: Option<InlineInfo>,
    },
    Media {
        items: Vec<Value>,
    },
    Retry {
        attempt: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u64>,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_at: Option<u64>,
        state: RetryState,
    },
    Notice {
        level: NoticeLevel,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        text: String,
    },
    Metrics {
        metrics: TurnMetrics,
    },
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub id: String,
    /// Seq of the first upsert for this id: the stable position.
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub step: u32,
    pub status: PartStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incomplete_reason: Option<IncompleteReason>,
    pub t0: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t1: Option<u64>,
    #[serde(flatten)]
    pub body: PartBody,
}

impl Part {
    #[must_use]
    pub fn new(id: impl Into<String>, status: PartStatus, body: PartBody) -> Self {
        Self {
            id: id.into(),
            seq: 0,
            step: 0,
            status,
            incomplete_reason: None,
            t0: 0,
            t1: None,
            body,
        }
    }

    /// Applies the terminal rule: a non-final part becomes `incomplete`.
    fn close(&mut self, status: TurnStatus) {
        let (reason, question_state) = if status == TurnStatus::Interrupted {
            (IncompleteReason::Cancelled, QuestionState::Cancelled)
        } else {
            (IncompleteReason::TurnFailed, QuestionState::Expired)
        };
        let mut closed = self.status == PartStatus::Running;
        match &mut self.body {
            PartBody::Tool { state, .. } if state.is_open() => {
                *state = ToolState::Cancelled;
                closed = true;
            }
            PartBody::Job { state, .. } if *state == JobState::Running => {
                *state = JobState::Lost;
                closed = true;
            }
            PartBody::Question { state, .. } if *state == QuestionState::Pending => {
                *state = question_state;
                closed = true;
            }
            PartBody::Approval { decision, .. } if *decision == ApprovalDecision::Pending => {
                *decision = ApprovalDecision::Expired;
                closed = true;
            }
            PartBody::Retry { state, .. } if *state == RetryState::Waiting => {
                closed = true;
            }
            _ => {}
        }
        if closed {
            self.status = PartStatus::Incomplete;
            self.incomplete_reason = Some(reason);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Model,
    Tool,
    Waiting,
    Retrying,
    Queued,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub kind: ActivityKind,
    pub label_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    pub since_ms: u64,
    pub last_event_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum TurnEv {
    #[serde(rename = "turn.status")]
    Status {
        status: TurnStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<ParkReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<TurnErrorInfo>,
    },
    #[serde(rename = "part.upsert")]
    PartUpsert { part: Part },
    #[serde(rename = "part.delta")]
    PartDelta {
        part_id: String,
        field: String,
        delta: String,
    },
    #[serde(rename = "turn.activity")]
    Activity { activity: Activity },
    /// Session title decided for the place (ephemeral; also broadcast globally).
    #[serde(rename = "session.title")]
    SessionTitle { place: String, title: String },
    #[serde(rename = "resync")]
    Resync {
        status: TurnStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<ParkReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<TurnErrorInfo>,
        parts: Vec<Part>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<Activity>,
    },
}

impl TurnEv {
    /// Durable events take a seq, carry an SSE `id:`, and enter the log.
    #[must_use]
    pub const fn is_durable(&self) -> bool {
        matches!(self, Self::Status { .. } | Self::PartUpsert { .. })
    }

    /// Wire name used as the SSE `event:` field.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Status { .. } => "turn.status",
            Self::PartUpsert { .. } => "part.upsert",
            Self::PartDelta { .. } => "part.delta",
            Self::Activity { .. } => "turn.activity",
            Self::SessionTitle { .. } => "session.title",
            Self::Resync { .. } => "resync",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnEnvelope {
    pub v: u8,
    pub turn_id: String,
    pub seq: u64,
    pub ts: u64,
    pub ev: TurnEv,
}

impl TurnEnvelope {
    #[must_use]
    pub fn new(turn_id: &str, seq: u64, ts: u64, ev: TurnEv) -> Self {
        Self {
            v: ENVELOPE_VERSION,
            turn_id: turn_id.to_owned(),
            seq,
            ts,
            ev,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TurnView {
    pub status: TurnStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ParkReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<TurnErrorInfo>,
    pub parts: Vec<Part>,
    pub last_seq: u64,
}

impl TurnView {
    #[must_use]
    pub fn part(&self, id: &str) -> Option<&Part> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// Visible speech joined in order (titles, history text): committed speech and partial
    /// replies, never a draft that was closed because the model call was retried.
    #[must_use]
    pub fn speech_text(&self) -> String {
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

/// Folds one envelope into `view`. Idempotent for durable events with
/// `seq <= view.last_seq`; ephemeral events never change the durable view.
pub fn apply(view: &mut TurnView, env: &TurnEnvelope) {
    match &env.ev {
        TurnEv::Resync {
            status,
            reason,
            error,
            parts,
            ..
        } => {
            view.status = *status;
            view.reason = *reason;
            view.error = error.clone();
            view.parts.clone_from(parts);
            view.last_seq = env.seq;
        }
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
            view.error = error.clone();
            if status.is_terminal() {
                for part in &mut view.parts {
                    part.close(*status);
                }
            }
        }
        TurnEv::PartUpsert { part } => {
            if env.seq <= view.last_seq {
                return;
            }
            view.last_seq = env.seq;
            let mut part = part.clone();
            if view.status.is_terminal() {
                part.close(view.status);
            }
            if let Some(slot) = view.parts.iter_mut().find(|p| p.id == part.id) {
                part.seq = slot.seq;
                *slot = part;
            } else {
                part.seq = env.seq;
                view.parts.push(part);
            }
        }
        TurnEv::PartDelta { .. } | TurnEv::Activity { .. } | TurnEv::SessionTitle { .. } => {}
    }
}

#[must_use]
pub fn fold(envs: &[TurnEnvelope]) -> TurnView {
    let mut view = TurnView::default();
    for env in envs {
        apply(&mut view, env);
    }
    view
}

/// Keeps the last upsert per part id (stamped with the id's first seq) plus the
/// last `turn.status`. `fold(compact(log))` has the same content as `fold(log)`.
#[must_use]
pub fn compact(envs: &[TurnEnvelope]) -> Vec<TurnEnvelope> {
    let mut first_seq: BTreeMap<&str, u64> = BTreeMap::new();
    let mut last: BTreeMap<&str, &TurnEnvelope> = BTreeMap::new();
    let mut status: Option<&TurnEnvelope> = None;
    for env in envs {
        match &env.ev {
            TurnEv::PartUpsert { part } => {
                first_seq.entry(part.id.as_str()).or_insert(env.seq);
                last.insert(part.id.as_str(), env);
            }
            TurnEv::Status { .. } => status = Some(env),
            _ => {}
        }
    }
    let mut out: Vec<TurnEnvelope> = last
        .into_iter()
        .map(|(id, env)| {
            let mut env = env.clone();
            env.seq = first_seq[id];
            env
        })
        .chain(status.cloned())
        .collect();
    out.sort_by_key(|e| e.seq);
    out
}

/// Builds the full-view resync frame.
#[must_use]
pub fn resync_envelope(
    turn_id: &str,
    ts: u64,
    view: &TurnView,
    draft_parts: Vec<Part>,
    activity: Option<Activity>,
) -> TurnEnvelope {
    let mut parts = view.parts.clone();
    parts.extend(draft_parts);
    TurnEnvelope::new(
        turn_id,
        view.last_seq,
        ts,
        TurnEv::Resync {
            status: view.status,
            reason: view.reason,
            error: view.error.clone(),
            parts,
            activity,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(seq: u64, ev: TurnEv) -> TurnEnvelope {
        TurnEnvelope::new("t1", seq, 1000 + seq, ev)
    }

    fn status(seq: u64, s: TurnStatus) -> TurnEnvelope {
        env(
            seq,
            TurnEv::Status {
                status: s,
                reason: None,
                error: None,
            },
        )
    }

    fn up(seq: u64, id: &str, body: PartBody, st: PartStatus) -> TurnEnvelope {
        env(
            seq,
            TurnEv::PartUpsert {
                part: Part::new(id, st, body),
            },
        )
    }

    fn speech(text: &str) -> PartBody {
        PartBody::Speech {
            role: SpeechRole::Progress,
            text: text.to_owned(),
        }
    }

    fn tool(state: ToolState) -> PartBody {
        PartBody::Tool {
            call_id: "c".into(),
            name: "shell.run".into(),
            state,
            args: None,
            result: None,
            is_error: false,
            plugin_id: None,
            approval_id: None,
            label_i18n: None,
            completed_label_i18n: None,
        }
    }

    #[test]
    fn upsert_keeps_first_position_and_replaces_content() {
        let log = vec![
            status(1, TurnStatus::Running),
            up(2, "tool:a", tool(ToolState::Running), PartStatus::Running),
            up(3, "speech:x", speech("hi"), PartStatus::Done),
            up(4, "tool:a", tool(ToolState::Completed), PartStatus::Done),
        ];
        let view = fold(&log);
        let ids: Vec<_> = view.parts.iter().map(|p| (p.id.as_str(), p.seq)).collect();
        assert_eq!(ids, vec![("tool:a", 2), ("speech:x", 3)]);
        assert!(matches!(
            view.parts[0].body,
            PartBody::Tool {
                state: ToolState::Completed,
                ..
            }
        ));
    }

    #[test]
    fn duplicate_and_stale_seq_are_ignored() {
        let a = up(2, "speech:x", speech("one"), PartStatus::Done);
        let mut view = TurnView::default();
        apply(&mut view, &a);
        apply(
            &mut view,
            &up(2, "speech:y", speech("dup"), PartStatus::Done),
        );
        apply(
            &mut view,
            &up(1, "speech:z", speech("old"), PartStatus::Done),
        );
        assert_eq!(view.parts.len(), 1);
    }

    #[test]
    fn terminal_status_closes_open_parts_with_reason() {
        let log = vec![
            status(1, TurnStatus::Running),
            up(2, "tool:a", tool(ToolState::Running), PartStatus::Running),
            up(
                3,
                "job:j",
                PartBody::Job {
                    job_id: "j".into(),
                    state: JobState::Running,
                    command: None,
                    exit_code: None,
                    output_preview: None,
                },
                PartStatus::Running,
            ),
            status(4, TurnStatus::Failed),
        ];
        let view = fold(&log);
        for part in &view.parts {
            assert_eq!(part.status, PartStatus::Incomplete);
            assert_eq!(part.incomplete_reason, Some(IncompleteReason::TurnFailed));
        }
        assert!(matches!(
            view.parts[1].body,
            PartBody::Job {
                state: JobState::Lost,
                ..
            }
        ));
        let cancelled = fold(&[
            log[0].clone(),
            log[1].clone(),
            status(4, TurnStatus::Interrupted),
        ]);
        assert_eq!(
            cancelled.parts[0].incomplete_reason,
            Some(IncompleteReason::Cancelled)
        );
    }

    #[test]
    fn compact_preserves_fold_content() {
        let log = vec![
            status(1, TurnStatus::Running),
            up(2, "tool:a", tool(ToolState::Running), PartStatus::Running),
            up(3, "speech:x", speech("hi"), PartStatus::Done),
            up(4, "tool:a", tool(ToolState::Completed), PartStatus::Done),
            status(5, TurnStatus::Completed),
            up(6, METRICS_PART_ID, speech("m"), PartStatus::Done),
        ];
        let full = fold(&log);
        let mut small = fold(&compact(&log));
        small.last_seq = full.last_seq;
        assert_eq!(full, small);
    }

    #[test]
    fn envelope_serialization_matches_contract() {
        let e = up(7, "speech:x", speech("hello"), PartStatus::Done);
        let v = serde_json::to_value(&e).expect("serialize");
        assert_eq!(v["v"], json!(2));
        assert_eq!(v["ev"]["type"], json!("part.upsert"));
        assert_eq!(v["ev"]["part"]["kind"], json!("speech"));
        assert_eq!(v["ev"]["part"]["status"], json!("done"));
        let back: TurnEnvelope = serde_json::from_value(v).expect("deserialize");
        assert_eq!(back, e);
    }

    fn fixtures_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/turn-fold")
    }

    fn fixture_files() -> Vec<std::path::PathBuf> {
        let mut files: Vec<_> = std::fs::read_dir(fixtures_dir())
            .expect("fixtures dir")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        files
    }

    #[test]
    fn turn_fold_fixtures_parse() {
        let names: Vec<String> = fixture_files()
            .iter()
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect();
        for required in [
            "two-questions",
            "approval",
            "bg-job",
            "provider-retry",
            "artifact-inline",
            "cancelled-mid-tool",
            "failed-with-tasks",
            "metrics",
        ] {
            assert!(
                names.iter().any(|n| n == required),
                "missing fixture {required}"
            );
        }
        for path in fixture_files() {
            let doc: Value =
                serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
            let envs: Vec<TurnEnvelope> = serde_json::from_value(doc["envelopes"].clone())
                .unwrap_or_else(|e| panic!("{path:?}: {e}"));
            assert!(!envs.is_empty());
            let durable: Vec<u64> = envs
                .iter()
                .filter(|e| e.ev.is_durable())
                .map(|e| e.seq)
                .collect();
            assert!(
                durable.windows(2).all(|w| w[1] == w[0] + 1),
                "{path:?}: durable seq must be dense"
            );
        }
    }

    #[test]
    fn turn_fold_golden() {
        let update = std::env::var("MONO_UPDATE_GOLDEN").is_ok();
        for path in fixture_files() {
            let mut doc: Value =
                serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
            let envs: Vec<TurnEnvelope> =
                serde_json::from_value(doc["envelopes"].clone()).expect("envelopes");
            let view = serde_json::to_value(fold(&envs)).expect("view");
            if update {
                doc["expected_view"] = view;
                let mut text = serde_json::to_string_pretty(&doc).expect("pretty");
                text.push('\n');
                std::fs::write(&path, text).expect("write fixture");
                continue;
            }
            assert_eq!(view, doc["expected_view"], "golden mismatch for {path:?}");
            // Compaction and resume-after-k are equivalent to the full fold.
            let full = fold(&envs);
            let durable: Vec<TurnEnvelope> =
                envs.iter().filter(|e| e.ev.is_durable()).cloned().collect();
            let mut compacted = fold(&compact(&durable));
            compacted.last_seq = full.last_seq;
            assert_eq!(compacted, full, "compact differs for {path:?}");
            for k in 0..=full.last_seq {
                let mut resumed = fold(
                    &durable
                        .iter()
                        .filter(|e| e.seq <= k)
                        .cloned()
                        .collect::<Vec<_>>(),
                );
                for env in durable.iter().filter(|e| e.seq > k) {
                    apply(&mut resumed, env);
                }
                assert_eq!(resumed, full, "resume after {k} differs for {path:?}");
            }
        }
    }
}
