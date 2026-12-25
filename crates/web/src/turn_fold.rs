//! Single source of truth for a chat turn's view: the closed `Part` union, the
//! v2 event envelope, and the pure `apply` / `fold` / `compact` functions
//! shared by the live registry, reattach, and persisted history.
//!
//! No I/O lives here. The TypeScript port (`web/src/lib/turnParts.ts`) is
//! verified against the same golden fixtures
//! (`crates/web/tests/fixtures/turn-fold/*.json`).

use std::collections::BTreeMap;

use monoharness_protocol::DisplayItem;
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

/// What a person reads about an action. The capability id is never part of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionText {
    /// Declared capability kind; absent when the plugin declares none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<monoharness_protocol::CapabilityKind>,
    pub label: String,
    /// What the action works on, such as the command that will run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Step sentences of the plugin, by language.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub activity: BTreeMap<String, monoharness_gateway::ActivityText>,
}

/// What an approval asks for, read from the held action itself. `arguments` always has
/// everything that will run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    #[serde(flatten)]
    pub action: ActionText,
    pub arguments: Value,
    /// The context of the plugin it runs in, such as a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextText>,
}

/// The label a person chose, or the plugin's own words for when nothing is chosen, by language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContextText {
    Chosen(String),
    Default(BTreeMap<String, String>),
}

/// A typed result with its secrets masked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShownItem {
    #[serde(flatten)]
    pub item: DisplayItem,
    /// Attachment that holds the whole text, when the item shows only a part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<String>,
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
    /// What a person wrote while the turn was running.
    Message {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Value>,
        /// Name of the schedule that wrote it instead of a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<String>,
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
        approval_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Box<ActionText>>,
        /// Typed results. Their text is untrusted.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        display: Vec<ShownItem>,
        /// The plugin that ran it, when `display` names a file this plugin holds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_id: Option<String>,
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
        /// Private place of a side task (`task:<action id>`) when this job is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        /// Current activity of a running side task.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<String>,
    },
    Question {
        question: TurnQuestionItem,
        state: QuestionState,
    },
    Approval {
        action_id: String,
        decision: ApprovalDecision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<Box<ApprovalRequest>>,
        /// What the owner said when they did not allow it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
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
    PluginPart {
        part_type: String,
        plugin_id: String,
        part_kind: String,
        data: Value,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub kind: ActivityKind,
    pub label_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    /// What the model is writing a call for, before the step itself exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Box<ActionText>>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(seq: u64, ev: TurnEv) -> TurnEnvelope {
        TurnEnvelope::new("t1", seq, 1000 + seq, ev)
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
}
