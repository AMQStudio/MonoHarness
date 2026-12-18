//! Backend-owned active turn registry for HTTP/SSE-disconnect resilience,
//! reload re-attachment, and cross-chat activity tracking.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::response::sse::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::sse::sse_event;
use crate::working_context::{BgTaskSummary, TurnQuestionItem, WorkingTask};

/// Retention duration for completed/failed turn tombstones so reloads and
/// late re-attach requests still observe the terminal snapshot.
pub const TOMBSTONE_TTL: Duration = Duration::from_secs(60);
/// Maximum persisted turn traces retained per conversation place.
pub const MAX_TRACES_PER_PLACE: usize = 64;

const TURN_CHANNEL_CAPACITY: usize = 1024;
const GLOBAL_CHANNEL_CAPACITY: usize = 256;
const TRACES_FILENAME: &str = "web_turn_traces.json";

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

/// Builds chronological per-step records from thinking chunks interleaved with
/// tool calls. `marks[i]` is the number of tool calls already recorded when chunk
/// `i` arrived, so chunks group into the step they preceded; every tool call keeps
/// its arrival position and the full history is preserved in order.
#[must_use]
pub fn build_turn_steps(
    chunks: &[String],
    marks: &[usize],
    tool_calls: &[TurnToolCall],
) -> Vec<TurnStep> {
    if tool_calls.is_empty() {
        return Vec::new();
    }
    // Group chunk texts by the tool-call count at their arrival time.
    let mut reasoning_by_mark: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let mark = marks.get(i).copied().unwrap_or(0).min(tool_calls.len());
        reasoning_by_mark
            .entry(mark)
            .or_default()
            .push(chunk.clone());
    }
    let mut steps = Vec::new();
    // Step boundaries are the distinct marks in arrival order, plus a trailing step
    // for tool calls recorded after the last reasoning chunk.
    let mut boundaries: Vec<usize> = reasoning_by_mark.keys().copied().collect();
    if !boundaries.contains(&tool_calls.len()) {
        boundaries.push(tool_calls.len());
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    for (step_idx, mark) in boundaries.iter().enumerate() {
        let prev = if step_idx == 0 {
            0
        } else {
            boundaries[step_idx - 1]
        };
        let ids: Vec<String> = tool_calls[prev.min(*mark)..*mark.min(&tool_calls.len())]
            .iter()
            .map(|tc| tc.id.clone())
            .collect();
        let chunk_texts = reasoning_by_mark.get(mark).cloned().unwrap_or_default();
        let reasoning = join_reasoning_chunks(&chunk_texts);
        if ids.is_empty() && reasoning.trim().is_empty() {
            continue;
        }
        steps.push(TurnStep {
            index: steps.len(),
            reasoning,
            tool_call_ids: ids,
        });
    }
    steps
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

fn is_false(b: &bool) -> bool {
    !*b
}

/// Recorded tool invocation captured during a turn for reload persistence.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TurnToolCall {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_label_i18n: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_label_i18n: Option<BTreeMap<String, String>>,
}

/// One chronological step of a turn: the reasoning streamed before its tool calls,
/// plus the tool calls themselves. Steps preserve full turn history order so
/// collapsing/expanding the timeline never drops early calls (Wave 5 #15/#21).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TurnStep {
    pub index: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_call_ids: Vec<String>,
}

/// Persisted per-turn trace (thinking, tool calls, timing, and terminal error)
/// stored atomically in `<data_dir>/web_turn_traces.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TurnTrace {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Value>,
    pub turn_id: String,
    pub user_text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub assistant_text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<TurnToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<TurnStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bg_tasks: Vec<BgTaskSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<WorkingTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_reason: Option<String>,
    pub started_at: u64,
    pub finished_at: u64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_upstream_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnPhase {
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub enum TurnEvent {
    Started {
        turn_id: String,
    },
    Part {
        turn_id: String,
        part: Value,
    },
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
    Thinking {
        text: String,
    },
    Delta {
        text: String,
    },
    Media {
        attachments: Vec<Value>,
        caption: Option<String>,
    },
    ApprovalRequested {
        action_id: Option<String>,
        soul_id: String,
        place: String,
        verdict: Option<String>,
    },
    ToolCall {
        tool_call: TurnToolCall,
    },
    ToolResult {
        tool_call: TurnToolCall,
    },
    BgStarted {
        job_id: String,
        command: Option<String>,
        status: Option<String>,
    },
    BgUpdate {
        job_id: String,
        status: Option<String>,
        output_preview: Option<String>,
    },
    BgExited {
        job_id: String,
        status: Option<String>,
        exit_code: Option<i32>,
        output_preview: Option<String>,
    },
    TaskUpdate {
        tasks: Vec<WorkingTask>,
    },
    QuestionAsked {
        question: TurnQuestionItem,
    },
    QuestionAnswered {
        id: String,
        dismissed: bool,
        answers: Option<Vec<String>>,
    },
    TurnExit {
        exit_reason: String,
        detail: Option<String>,
    },
    Error {
        payload: Value,
    },
    Done {
        ok: bool,
    },
}

impl TurnEvent {
    pub fn to_sse_event(&self) -> Event {
        match self {
            Self::Started { turn_id } => sse_event(
                "turn_started",
                &json!({"type":"turn_started", "turn_id":turn_id}),
            ),
            Self::Part { turn_id, part } => sse_event(
                "turn_part",
                &json!({"type":"turn_part", "turn_id":turn_id,"part":part}),
            ),
            Self::SessionTitle { place, title } => sse_event(
                "session_title",
                &json!({ "type": "session_title", "place": place, "title": title }),
            ),
            Self::Phase {
                phase,
                tool_name,
                attempt,
                detail,
            } => {
                let mut obj = json!({ "type": "phase", "phase": phase });
                if let Some(t) = tool_name {
                    obj["tool_name"] = json!(t);
                }
                if let Some(a) = attempt {
                    obj["attempt"] = json!(a);
                }
                if let Some(d) = detail {
                    obj["detail"] = json!(d);
                }
                sse_event("phase", &obj)
            }
            Self::Thinking { text } => {
                sse_event("reasoning", &json!({ "type": "reasoning", "text": text }))
            }
            Self::Delta { text } => sse_event("delta", &json!({ "type": "delta", "text": text })),
            Self::Media {
                attachments,
                caption,
            } => {
                let mut obj = json!({
                    "type": "media",
                    "attachments": attachments,
                });
                if let Some(c) = caption {
                    obj["caption"] = json!(c);
                }
                sse_event("media", &obj)
            }
            Self::ApprovalRequested {
                action_id,
                soul_id,
                place,
                verdict,
            } => {
                let mut obj = json!({
                    "type": "approval_requested",
                    "soul_id": soul_id,
                    "place": place,
                });
                if let Some(id) = action_id {
                    obj["action_id"] = json!(id);
                }
                if let Some(v) = verdict {
                    obj["verdict"] = json!(v);
                }
                sse_event("approval_requested", &obj)
            }
            Self::ToolCall { tool_call } => sse_event(
                "tool_call",
                &json!({ "type": "tool_call", "tool_call": tool_call }),
            ),
            Self::ToolResult { tool_call } => sse_event(
                "tool_result",
                &json!({ "type": "tool_result", "tool_call": tool_call }),
            ),
            Self::BgStarted {
                job_id,
                command,
                status,
            } => {
                let mut obj = json!({ "type": "bg_started", "job_id": job_id });
                if let Some(cmd) = command {
                    obj["command"] = json!(cmd);
                }
                if let Some(st) = status {
                    obj["status"] = json!(st);
                }
                sse_event("bg_started", &obj)
            }
            Self::BgUpdate {
                job_id,
                status,
                output_preview,
            } => {
                let mut obj = json!({ "type": "bg_update", "job_id": job_id });
                if let Some(st) = status {
                    obj["status"] = json!(st);
                }
                if let Some(out) = output_preview {
                    obj["output_preview"] = json!(out);
                }
                sse_event("bg_update", &obj)
            }
            Self::BgExited {
                job_id,
                status,
                exit_code,
                output_preview,
            } => {
                let mut obj = json!({ "type": "bg_exited", "job_id": job_id });
                if let Some(st) = status {
                    obj["status"] = json!(st);
                }
                if let Some(code) = exit_code {
                    obj["exit_code"] = json!(code);
                }
                if let Some(out) = output_preview {
                    obj["output_preview"] = json!(out);
                }
                sse_event("bg_exited", &obj)
            }
            Self::TaskUpdate { tasks } => sse_event(
                "task_update",
                &json!({ "type": "task_update", "tasks": tasks }),
            ),
            Self::QuestionAsked { question } => {
                let mut obj = serde_json::to_value(question).unwrap_or_else(|_| json!({}));
                if let Some(m) = obj.as_object_mut() {
                    m.insert("type".to_owned(), json!("question_asked"));
                }
                sse_event("question_asked", &obj)
            }
            Self::QuestionAnswered {
                id,
                dismissed,
                answers,
            } => {
                let mut obj = json!({
                    "type": "question_answered",
                    "id": id,
                    "dismissed": dismissed,
                });
                if let Some(ans) = answers {
                    obj["answers"] = json!(ans);
                }
                sse_event("question_answered", &obj)
            }
            Self::TurnExit {
                exit_reason,
                detail,
            } => {
                let mut obj = json!({ "type": "turn_exit", "exit_reason": exit_reason });
                if let Some(d) = detail {
                    obj["detail"] = json!(d);
                }
                sse_event("turn_exit", &obj)
            }
            Self::Error { payload } => sse_event("error", payload),
            Self::Done { ok } => sse_event("done", &json!({ "type": "done", "ok": ok })),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnSnapshot {
    pub turn_id: String,
    pub soul_id: String,
    pub place: String,
    pub started_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<TurnPhase>,
    pub thinking_chunks: Vec<String>,
    pub draft_text: String,
    pub status: TurnStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
    pub is_tombstone: bool,
}

struct TurnRecord {
    ordered: bool,
    parts: Vec<Value>,
    turn_id: String,
    soul_id: String,
    place: String,
    user_text: String,
    started_at_ms: u64,
    phase: Option<TurnPhase>,
    thinking_chunks: Vec<String>,
    /// `tool_calls.len()` at the moment each thinking chunk arrived (step interleave marks).
    thinking_marks: Vec<usize>,
    tool_calls: Vec<TurnToolCall>,
    bg_tasks: BTreeMap<String, BgTaskSummary>,
    tasks: Vec<WorkingTask>,
    exit_reason: Option<String>,
    draft_text: String,
    media: Vec<Value>,
    session_title: Option<String>,
    error: Option<Value>,
    status: TurnStatus,
    finished_at: Option<Instant>,
    finished_at_ms: Option<u64>,
    tx: broadcast::Sender<TurnEvent>,
}

fn part_is_pending_for(part: &Value, key: &str) -> bool {
    if part["id"] != key {
        return false;
    }
    if part["status"] == "pending" {
        return true;
    }
    part["kind"] == "question"
        && part["question"]["answered"] != true
        && part["question"]["dismissed"] != true
}

fn parked_reason_for_phase(phase: &str) -> Option<&'static str> {
    match phase {
        "approval_wait" | "waiting_approval" => Some("awaiting_approval"),
        "waiting_for_question" | "waiting_question" => Some("waiting_for_question"),
        "waiting_background" => Some("waiting_background"),
        _ => None,
    }
}

impl TurnRecord {
    /// Exit reason to send when the turn is parked waiting for an external event.
    /// Derived from the phase and from pending approval/question parts so a late
    /// phase update cannot hide a parked turn.
    fn parked_exit_reason(&self) -> Option<&'static str> {
        if let Some(reason) = self
            .phase
            .as_ref()
            .and_then(|p| parked_reason_for_phase(&p.phase))
        {
            return Some(reason);
        }
        if self.parts.iter().any(|p| {
            p["kind"] == "approval"
                && matches!(p["status"].as_str(), Some("pending" | "awaiting_approval"))
        }) {
            return Some("awaiting_approval");
        }
        if self.parts.iter().any(|p| {
            p["kind"] == "question"
                && p["question"]["answered"] != true
                && p["question"]["dismissed"] != true
        }) {
            return Some("waiting_for_question");
        }
        None
    }

    // Existing cards keep their original position when a result or resolution arrives.
    fn upsert_part(&mut self, mut part: Value) -> Option<TurnEvent> {
        let id = part.get("id")?.as_str()?;
        let seq = self
            .parts
            .iter()
            .position(|p| p["id"] == id)
            .unwrap_or(self.parts.len());
        part["seq"] = json!(seq);
        if let Some(old) = self.parts.get_mut(seq) {
            if *old == part {
                return None;
            }
            *old = part.clone();
        } else {
            self.parts.push(part.clone());
        }
        Some(TurnEvent::Part {
            turn_id: self.turn_id.clone(),
            part,
        })
    }

    fn project(&mut self, event: &TurnEvent) -> Option<TurnEvent> {
        if !self.ordered {
            return None;
        }
        let part = match event {
            TurnEvent::Part { part, .. } => part.clone(),
            TurnEvent::ToolCall { tool_call } | TurnEvent::ToolResult { tool_call } => {
                json!({"kind":"tool","id":format!("tool:{}", tool_call.id),"tool_call":tool_call})
            }
            TurnEvent::TaskUpdate { tasks } => json!({"kind":"tasks","id":"tasks","tasks":tasks}),
            TurnEvent::BgStarted { job_id, .. }
            | TurnEvent::BgUpdate { job_id, .. }
            | TurnEvent::BgExited { job_id, .. } => {
                json!({"kind":"job","id":format!("job:{job_id}"),"job":self.bg_tasks.get(job_id)?})
            }
            TurnEvent::QuestionAsked { question } => {
                json!({"kind":"question","id":format!("question:{}",question.id),"question":question})
            }
            TurnEvent::QuestionAnswered {
                id,
                dismissed,
                answers,
            } => {
                let mut p = self
                    .parts
                    .iter()
                    .find(|p| p["kind"] == "question" && p["question"]["id"] == *id)?
                    .clone();
                p["question"]["answered"] = json!(!dismissed);
                p["question"]["dismissed"] = json!(dismissed);
                p["question"]["answers"] = json!(answers);
                p
            }
            TurnEvent::ApprovalRequested {
                action_id: Some(id),
                ..
            } => {
                json!({"kind":"approval","id":format!("approval:{id}"),"action_id":id,"status":"pending"})
            }
            TurnEvent::Media { attachments, .. } => {
                json!({"kind":"media","id":format!("media:{}",self.media.len()),"items":attachments})
            }
            _ => return None,
        };
        self.upsert_part(part)
    }

    fn snapshot(&self) -> TurnSnapshot {
        TurnSnapshot {
            turn_id: self.turn_id.clone(),
            soul_id: self.soul_id.clone(),
            place: self.place.clone(),
            started_at_ms: self.started_at_ms,
            phase: self.phase.clone(),
            thinking_chunks: self.thinking_chunks.clone(),
            draft_text: self.draft_text.clone(),
            status: self.status,
            finished_at_ms: self.finished_at_ms,
            is_tombstone: self.status != TurnStatus::Running,
        }
    }

    fn to_trace(&self, finished_at: u64, ok: bool) -> TurnTrace {
        let (error, error_code, error_upstream_status, error_detail) = match &self.error {
            Some(err) => (
                err.get("user_message")
                    .or_else(|| err.get("message"))
                    .or_else(|| err.get("error"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                err.get("code")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                err.get("upstream_status")
                    .and_then(Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok()),
                err.get("technical_detail")
                    .or_else(|| err.get("detail"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            ),
            None if !ok => (
                Some("The assistant could not generate a response.".to_owned()),
                Some("turn_failed".to_owned()),
                None,
                None,
            ),
            None => (None, None, None, None),
        };
        TurnTrace {
            parts: self.parts.clone(),
            turn_id: self.turn_id.clone(),
            user_text: self.user_text.clone(),
            assistant_text: if self.ordered {
                self.parts
                    .iter()
                    .filter(|p| p["kind"] == "speech")
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            } else {
                self.draft_text.clone()
            },
            reasoning: join_reasoning_chunks(&self.thinking_chunks),
            tool_calls: self.tool_calls.clone(),
            steps: build_turn_steps(
                &self.thinking_chunks,
                &self.thinking_marks,
                &self.tool_calls,
            ),
            bg_tasks: self.bg_tasks.values().cloned().collect(),
            tasks: self.tasks.clone(),
            exit_reason: self.exit_reason.clone(),
            started_at: self.started_at_ms,
            finished_at,
            duration_ms: finished_at.saturating_sub(self.started_at_ms),
            error,
            error_code,
            error_upstream_status,
            error_detail,
        }
    }
}

struct RegistryInner {
    turns: HashMap<(String, String), TurnRecord>,
    by_id: HashMap<String, (String, String)>,
    next_seq: u64,
    traces: BTreeMap<String, Vec<TurnTrace>>,
}

type PlaceGate = Arc<tokio::sync::Mutex<()>>;
type PlaceGateMap = HashMap<(String, String), PlaceGate>;

/// In-memory registry of active (and recently finished tombstone) chat turns
/// keyed by `(soul_id, place)`, with atomic per-place trace persistence.
pub struct ActiveTurnRegistry {
    inner: Mutex<RegistryInner>,
    place_gates: Mutex<PlaceGateMap>,
    global_tx: broadcast::Sender<Value>,
    tombstone_ttl: Duration,
    traces_path: Option<PathBuf>,
    persist_lock: Mutex<()>,
}

impl Default for ActiveTurnRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn load_traces_file(path: &Path) -> BTreeMap<String, Vec<TurnTrace>> {
    let Ok(bytes) = std::fs::read(path) else {
        return BTreeMap::new();
    };
    let mut map: BTreeMap<String, Vec<TurnTrace>> =
        serde_json::from_slice(&bytes).unwrap_or_default();
    for list in map.values_mut() {
        if list.len() > MAX_TRACES_PER_PLACE {
            let excess = list.len() - MAX_TRACES_PER_PLACE;
            list.drain(..excess);
        }
    }
    map
}

fn write_traces_atomic(path: &Path, json_bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json_bytes).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

impl ActiveTurnRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::with_tombstone_ttl(TOMBSTONE_TTL)
    }

    #[must_use]
    pub fn with_tombstone_ttl(tombstone_ttl: Duration) -> Self {
        let (global_tx, _) = broadcast::channel(GLOBAL_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(RegistryInner {
                turns: HashMap::new(),
                by_id: HashMap::new(),
                next_seq: 0,
                traces: BTreeMap::new(),
            }),
            place_gates: Mutex::new(HashMap::new()),
            global_tx,
            tombstone_ttl,
            traces_path: None,
            persist_lock: Mutex::new(()),
        }
    }

    /// Creates a registry backed by `<data_dir>/web_turn_traces.json`.
    #[must_use]
    pub fn with_data_dir(data_dir: &Path) -> Self {
        let traces_path = data_dir.join(TRACES_FILENAME);
        let traces = load_traces_file(&traces_path);
        let (global_tx, _) = broadcast::channel(GLOBAL_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(RegistryInner {
                turns: HashMap::new(),
                by_id: HashMap::new(),
                next_seq: 0,
                traces,
            }),
            place_gates: Mutex::new(HashMap::new()),
            global_tx,
            tombstone_ttl: TOMBSTONE_TTL,
            traces_path: Some(traces_path),
            persist_lock: Mutex::new(()),
        }
    }

    fn prune_expired(inner: &mut RegistryInner, ttl: Duration) {
        let expired_keys: Vec<(String, String)> = inner
            .turns
            .iter()
            .filter_map(|(k, rec)| {
                rec.finished_at
                    .filter(|t| t.elapsed() >= ttl)
                    .map(|_| k.clone())
            })
            .collect();
        for key in expired_keys {
            if let Some(removed) = inner.turns.remove(&key) {
                inner.by_id.remove(&removed.turn_id);
            }
        }
    }

    /// Returns the per-`(soul_id, place)` FIFO admission gate used to serialize overlapping
    /// turns at the same place without dropping or clobbering queued user inputs.
    #[must_use]
    pub fn place_gate(&self, soul_id: &str, place: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.place_gates.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            gates
                .entry((soul_id.to_owned(), place.to_owned()))
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Registers a new running turn for `(soul_id, place)`, returning its
    /// unique `turn_id` and a pre-subscribed live receiver.
    pub fn start_turn(
        &self,
        soul_id: String,
        place: String,
        started_at_ms: u64,
        auto_title: Option<String>,
    ) -> (String, broadcast::Receiver<TurnEvent>) {
        self.start_turn_with_prompt(soul_id, place, started_at_ms, auto_title, String::new())
    }

    /// Registers a new running turn including the triggering `user_text`.
    pub fn start_turn_with_prompt(
        &self,
        soul_id: String,
        place: String,
        started_at_ms: u64,
        auto_title: Option<String>,
        user_text: String,
    ) -> (String, broadcast::Receiver<TurnEvent>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired(&mut inner, self.tombstone_ttl);

        inner.next_seq = inner.next_seq.saturating_add(1);
        let turn_id = format!("turn-{started_at_ms}-{}", inner.next_seq);
        let key = (soul_id.clone(), place.clone());

        if let Some(prev) = inner.turns.remove(&key) {
            inner.by_id.remove(&prev.turn_id);
        }

        let (tx, rx) = broadcast::channel(TURN_CHANNEL_CAPACITY);
        if let Some(ref title) = auto_title {
            let _ = tx.send(TurnEvent::SessionTitle {
                place: place.clone(),
                title: title.clone(),
            });
        }

        let record = TurnRecord {
            ordered: false,
            parts: Vec::new(),
            turn_id: turn_id.clone(),
            soul_id: soul_id.clone(),
            place: place.clone(),
            user_text,
            started_at_ms,
            phase: Some(TurnPhase {
                phase: "waiting_model".to_owned(),
                tool_name: None,
                attempt: None,
                detail: None,
            }),
            thinking_chunks: Vec::new(),
            thinking_marks: Vec::new(),
            tool_calls: Vec::new(),
            bg_tasks: BTreeMap::new(),
            tasks: Vec::new(),
            exit_reason: None,
            draft_text: String::new(),
            media: Vec::new(),
            session_title: auto_title,
            error: None,
            status: TurnStatus::Running,
            finished_at: None,
            finished_at_ms: None,
            tx,
        };
        inner.by_id.insert(turn_id.clone(), key.clone());
        inner.turns.insert(key, record);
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

    /// Records a tool call observed during `turn_id`, returning the stored record.
    pub fn record_tool_call(&self, turn_id: &str, tc: TurnToolCall) -> Option<TurnToolCall> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = inner.by_id.get(turn_id).cloned()?;
        let rec = inner.turns.get_mut(&key)?;
        if let Some(existing) = rec.tool_calls.iter_mut().find(|x| x.id == tc.id) {
            *existing = tc.clone();
        } else {
            rec.tool_calls.push(tc.clone());
        }
        Some(tc)
    }

    /// Updates the matching (or latest) tool call with a settlement receipt, returning the updated record.
    pub fn update_tool_receipt(
        &self,
        turn_id: &str,
        action_id: Option<&str>,
        outcome: &str,
        result: Option<Value>,
    ) -> Option<TurnToolCall> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = inner.by_id.get(turn_id).cloned()?;
        let rec = inner.turns.get_mut(&key)?;
        let target = if let Some(aid) = action_id {
            rec.tool_calls.iter_mut().find(|x| x.id == aid)
        } else {
            rec.tool_calls.last_mut()
        };
        if let Some(tc) = target {
            tc.status = Some(outcome.to_owned());
            tc.is_error =
                outcome.eq_ignore_ascii_case("refused") || outcome.eq_ignore_ascii_case("failed");
            if result.is_some() {
                tc.result = result;
            }
            Some(tc.clone())
        } else {
            None
        }
    }

    /// Cancels and removes any still-running turn on `(soul_id, place)` so a
    /// retry/regenerate starts cleanly without a stale driver overwriting it.
    /// Returns `true` while `turn_id` is still registered and running (not cancelled/finished).
    #[must_use]
    pub fn contains_running(&self, turn_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .by_id
            .get(turn_id)
            .and_then(|k| inner.turns.get(k))
            .is_some_and(|r| r.status == TurnStatus::Running)
    }

    /// Notifies any active running turn at `(soul_id, place)` that a held approval was resolved
    /// so the UI immediately transitions from `approval_wait` to `tool_call` / `waiting_model`.
    pub fn notify_approval_resolved(&self, soul_id: &str, place: &str, approved: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let phase_str = if approved {
            "tool_call"
        } else {
            "waiting_model"
        };
        let phase = TurnPhase {
            phase: phase_str.to_owned(),
            tool_name: None,
            attempt: None,
            detail: Some(if approved {
                "Approval granted; executing action".to_owned()
            } else {
                "Approval denied; resuming reply".to_owned()
            }),
        };
        for ((sid, p), rec) in &mut inner.turns {
            if rec.status == TurnStatus::Running && sid == soul_id && p == place {
                rec.phase = Some(phase.clone());
                let _ = rec.tx.send(TurnEvent::Phase {
                    phase: phase.phase.clone(),
                    tool_name: None,
                    attempt: None,
                    detail: phase.detail.clone(),
                });
            }
        }
    }

    /// Locate an interaction by the server-issued id. Never trust an answer's supplied place.
    pub fn pending_origin(
        &self,
        soul_id: &str,
        field: &str,
        id: &str,
    ) -> Option<(String, String, String)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = format!("{field}:{id}");
        let rec = inner.turns.values().find(|rec| {
            rec.status == TurnStatus::Running
                && rec.soul_id == soul_id
                && rec.parts.iter().any(|p| part_is_pending_for(p, &key))
        })?;
        Some((rec.soul_id.clone(), rec.place.clone(), rec.turn_id.clone()))
    }

    /// Like [`Self::pending_origin`] but searches every soul (interaction sessions may
    /// not carry a soul id after a restart).
    pub fn pending_origin_any_soul(
        &self,
        field: &str,
        id: &str,
    ) -> Option<(String, String, String)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = format!("{field}:{id}");
        let rec = inner.turns.values().find(|rec| {
            rec.status == TurnStatus::Running
                && rec.parts.iter().any(|p| part_is_pending_for(p, &key))
        })?;
        Some((rec.soul_id.clone(), rec.place.clone(), rec.turn_id.clone()))
    }

    pub fn is_parked(&self, turn_id: &str) -> bool {
        self.parked_exit_reason(turn_id).is_some()
    }

    /// Returns the `turn_exit` reason when `turn_id` is parked waiting for an
    /// approval, a question answer, or background work.
    #[must_use]
    pub fn parked_exit_reason(&self, turn_id: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .by_id
            .get(turn_id)
            .and_then(|key| inner.turns.get(key))
            .filter(|r| r.status == TurnStatus::Running)
            .and_then(TurnRecord::parked_exit_reason)
            .map(str::to_owned)
    }

    /// Returns the running turn id for `(soul_id, place)`, if any.
    #[must_use]
    pub fn active_turn_id_for_place(&self, soul_id: &str, place: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .turns
            .get(&(soul_id.to_owned(), place.to_owned()))
            .filter(|r| r.status == TurnStatus::Running)
            .map(|r| r.turn_id.clone())
    }

    pub fn cancel_active_for_place(&self, soul_id: &str, place: &str) -> bool {
        let removed = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let key = (soul_id.to_owned(), place.to_owned());
            if inner
                .turns
                .get(&key)
                .is_some_and(|r| r.status == TurnStatus::Running)
            {
                if let Some(rec) = inner.turns.remove(&key) {
                    inner.by_id.remove(&rec.turn_id);
                    Some(rec)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(rec) = removed {
            let _ = rec.tx.send(TurnEvent::Done { ok: false });
            true
        } else {
            false
        }
    }

    /// Returns persisted turn traces for `place` in chronological order.
    #[must_use]
    pub fn traces_for_place(&self, place: &str) -> Vec<TurnTrace> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.traces.get(place).cloned().unwrap_or_default()
    }

    /// Returns whether `(soul_id, place)` currently has a running turn.
    #[must_use]
    pub fn is_running(&self, soul_id: &str, place: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .turns
            .get(&(soul_id.to_owned(), place.to_owned()))
            .is_some_and(|r| r.status == TurnStatus::Running)
    }

    /// Publishes one turn lifecycle event to both the snapshot state and any
    /// attached SSE subscribers, persisting completed/failed traces atomically.
    pub fn publish(&self, turn_id: &str, event: TurnEvent, now_ms: u64) {
        let mut global_ev: Option<Value> = None;
        let mut snapshot_to_write: Option<Vec<u8>> = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(key) = inner.by_id.get(turn_id).cloned() else {
                return;
            };
            let mut done_trace: Option<(String, TurnTrace)> = None;
            {
                let Some(rec) = inner.turns.get_mut(&key) else {
                    return;
                };
                match &event {
                    TurnEvent::Started { .. } => rec.ordered = true,
                    TurnEvent::Part { .. } => {}
                    TurnEvent::SessionTitle { title, .. } => {
                        rec.session_title = Some(title.clone());
                    }
                    TurnEvent::Phase {
                        phase,
                        tool_name,
                        attempt,
                        detail,
                    } => {
                        rec.phase = Some(TurnPhase {
                            phase: phase.clone(),
                            tool_name: tool_name.clone(),
                            attempt: *attempt,
                            detail: detail.clone(),
                        });
                    }
                    TurnEvent::Thinking { text } => {
                        rec.thinking_chunks.push(text.clone());
                        let mark = rec.tool_calls.len();
                        rec.thinking_marks.push(mark);
                    }
                    TurnEvent::Delta { text } => {
                        rec.draft_text.push_str(text);
                    }
                    TurnEvent::Media { attachments, .. } => {
                        rec.media.extend(attachments.iter().cloned());
                    }
                    TurnEvent::ApprovalRequested {
                        action_id,
                        soul_id,
                        place,
                        verdict,
                    } => {
                        let mut payload = json!({
                            "type": "approval.created",
                            "turn_id": turn_id,
                            "soul_id": soul_id,
                            "place": place,
                        });
                        if let Some(id) = action_id {
                            payload["action_id"] = json!(id);
                        }
                        if let Some(v) = verdict {
                            payload["verdict"] = json!(v);
                        }
                        global_ev = Some(payload);
                    }
                    TurnEvent::ToolCall { .. }
                    | TurnEvent::ToolResult { .. }
                    | TurnEvent::QuestionAsked { .. }
                    | TurnEvent::QuestionAnswered { .. } => {}
                    TurnEvent::BgStarted {
                        job_id,
                        command,
                        status,
                    } => {
                        rec.bg_tasks.insert(
                            job_id.clone(),
                            BgTaskSummary {
                                job_id: job_id.clone(),
                                command: command.clone(),
                                status: status.clone().unwrap_or_else(|| "running".to_owned()),
                                exit_code: None,
                                output_preview: None,
                            },
                        );
                    }
                    TurnEvent::BgUpdate {
                        job_id,
                        status,
                        output_preview,
                    } => {
                        let entry =
                            rec.bg_tasks
                                .entry(job_id.clone())
                                .or_insert_with(|| BgTaskSummary {
                                    job_id: job_id.clone(),
                                    command: None,
                                    status: "running".to_owned(),
                                    exit_code: None,
                                    output_preview: None,
                                });
                        if let Some(st) = status {
                            entry.status = st.clone();
                        }
                        if let Some(prev) = output_preview {
                            entry.output_preview = Some(prev.clone());
                        }
                    }
                    TurnEvent::BgExited {
                        job_id,
                        status,
                        exit_code,
                        output_preview,
                    } => {
                        let entry =
                            rec.bg_tasks
                                .entry(job_id.clone())
                                .or_insert_with(|| BgTaskSummary {
                                    job_id: job_id.clone(),
                                    command: None,
                                    status: "exited".to_owned(),
                                    exit_code: *exit_code,
                                    output_preview: None,
                                });
                        entry.status = status.clone().unwrap_or_else(|| "exited".to_owned());
                        if exit_code.is_some() {
                            entry.exit_code = *exit_code;
                        }
                        if let Some(prev) = output_preview {
                            entry.output_preview = Some(prev.clone());
                        }
                    }
                    TurnEvent::TaskUpdate { tasks } => {
                        rec.tasks = tasks.clone();
                    }
                    TurnEvent::TurnExit { exit_reason, .. } => {
                        rec.exit_reason = Some(exit_reason.clone());
                    }
                    TurnEvent::Error { payload } => {
                        rec.error = Some(payload.clone());
                    }
                    TurnEvent::Done { ok } => {
                        rec.status = if *ok {
                            TurnStatus::Completed
                        } else {
                            TurnStatus::Failed
                        };
                        rec.finished_at = Some(Instant::now());
                        rec.finished_at_ms = Some(now_ms);
                        let trace = rec.to_trace(now_ms, *ok);
                        done_trace = Some((rec.place.clone(), trace));
                        global_ev = Some(json!({
                            "type": "turn.completed",
                            "turn_id": turn_id,
                            "soul_id": rec.soul_id,
                            "place": rec.place,
                            "ok": ok,
                            "finished_at_ms": now_ms,
                        }));
                    }
                }
                let projected = rec.project(&event);
                if !matches!(event, TurnEvent::Part { .. }) {
                    let _ = rec.tx.send(event);
                }
                if let Some(part) = projected {
                    let _ = rec.tx.send(part);
                }
            }
            if let Some((trace_place, trace)) = done_trace {
                let list = inner.traces.entry(trace_place).or_default();
                list.push(trace);
                if list.len() > MAX_TRACES_PER_PLACE {
                    let excess = list.len() - MAX_TRACES_PER_PLACE;
                    list.drain(..excess);
                }
                if self.traces_path.is_some() {
                    snapshot_to_write = serde_json::to_vec_pretty(&inner.traces).ok();
                }
            }
        }
        if let Some(ev) = global_ev {
            let _ = self.global_tx.send(ev);
        }
        if let (Some(path), Some(bytes)) = (&self.traces_path, snapshot_to_write) {
            let _guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
            write_traces_atomic(path, &bytes);
        }
    }

    /// Notifies any running turn on `(soul_id, place)` of an event (used when
    /// an out-of-band store event such as a `DoorVerdict` hold is observed).
    pub fn notify_place_approval(&self, soul_id: &str, place: &str, verdict: Option<&str>) {
        let turn_id = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .turns
                .get(&(soul_id.to_owned(), place.to_owned()))
                .filter(|r| r.status == TurnStatus::Running)
                .map(|r| r.turn_id.clone())
        };
        if let Some(tid) = turn_id {
            self.publish(
                &tid,
                TurnEvent::ApprovalRequested {
                    action_id: None,
                    soul_id: soul_id.to_owned(),
                    place: place.to_owned(),
                    verdict: verdict.map(ToOwned::to_owned),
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
    /// `approval.created`, `approval.resolved`).
    #[must_use]
    pub fn subscribe_global(&self) -> broadcast::Receiver<Value> {
        self.global_tx.subscribe()
    }

    /// Lists all active turns plus non-expired tombstones.
    #[must_use]
    pub fn list_active(&self) -> Vec<TurnSnapshot> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired(&mut inner, self.tombstone_ttl);
        let mut out: Vec<TurnSnapshot> = inner.turns.values().map(TurnRecord::snapshot).collect();
        out.sort_by_key(|t| t.started_at_ms);
        out
    }

    /// Re-attaches to `turn_id`: returns replay snapshot events plus a live
    /// receiver if the turn is still running (or `None` receiver if already
    /// finished as a tombstone). Returns `None` if unknown or expired.
    #[must_use]
    pub fn reattach(
        &self,
        turn_id: &str,
    ) -> Option<(Vec<TurnEvent>, Option<broadcast::Receiver<TurnEvent>>)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired(&mut inner, self.tombstone_ttl);
        let key = inner.by_id.get(turn_id)?.clone();
        let rec = inner.turns.get(&key)?;

        let mut replay = Vec::new();
        if rec.ordered {
            replay.push(TurnEvent::Started {
                turn_id: rec.turn_id.clone(),
            });
        }
        if let Some(ref title) = rec.session_title {
            replay.push(TurnEvent::SessionTitle {
                place: rec.place.clone(),
                title: title.clone(),
            });
        }
        if let Some(ref p) = rec.phase {
            replay.push(TurnEvent::Phase {
                phase: p.phase.clone(),
                tool_name: p.tool_name.clone(),
                attempt: p.attempt,
                detail: p.detail.clone(),
            });
        }
        if !rec.thinking_chunks.is_empty() {
            replay.push(TurnEvent::Thinking {
                text: join_reasoning_chunks(&rec.thinking_chunks),
            });
        }
        for tc in &rec.tool_calls {
            replay.push(TurnEvent::ToolCall {
                tool_call: tc.clone(),
            });
            if tc.result.is_some() || tc.status.as_deref().is_some_and(|s| s != "running") {
                replay.push(TurnEvent::ToolResult {
                    tool_call: tc.clone(),
                });
            }
        }
        if !rec.tasks.is_empty() {
            replay.push(TurnEvent::TaskUpdate {
                tasks: rec.tasks.clone(),
            });
        }
        if !rec.ordered && !rec.draft_text.is_empty() {
            replay.push(TurnEvent::Delta {
                text: rec.draft_text.clone(),
            });
        }
        if !rec.media.is_empty() {
            replay.push(TurnEvent::Media {
                attachments: rec.media.clone(),
                caption: None,
            });
        }

        if rec.ordered {
            replay.extend(rec.parts.iter().map(|part| TurnEvent::Part {
                turn_id: rec.turn_id.clone(),
                part: part.clone(),
            }));
            // Replay only the uncommitted streaming draft after the committed
            // speech parts so reconnect never duplicates or drops in-flight text.
            let committed = rec
                .parts
                .iter()
                .filter(|p| p["kind"] == "speech")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let pending_draft = rec
                .draft_text
                .strip_prefix(committed.as_str())
                .unwrap_or("")
                .trim_start_matches('\n');
            if !pending_draft.is_empty() {
                replay.push(TurnEvent::Delta {
                    text: pending_draft.to_owned(),
                });
            }
        }

        let live_rx = if rec.status == TurnStatus::Running {
            // A parked turn's stream closes with its waiting exit reason; clients
            // reattach on the same turn when it resumes (approval/question/background).
            if let Some(reason) = rec.parked_exit_reason() {
                replay.push(TurnEvent::TurnExit {
                    exit_reason: reason.to_owned(),
                    detail: None,
                });
            }
            Some(rec.tx.subscribe())
        } else {
            if let Some(ref payload) = rec.error {
                replay.push(TurnEvent::Error {
                    payload: payload.clone(),
                });
            }
            if let Some(ref exit_reason) = rec.exit_reason {
                replay.push(TurnEvent::TurnExit {
                    exit_reason: exit_reason.clone(),
                    detail: None,
                });
            }
            replay.push(TurnEvent::Done {
                ok: rec.status == TurnStatus::Completed,
            });
            None
        };

        Some((replay, live_rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::working_context::WorkingTaskStatus;

    #[test]
    fn turn_registry_replays_snapshot_and_expires_tombstone() {
        let reg = ActiveTurnRegistry::with_tombstone_ttl(Duration::from_millis(30));
        let (tid, _rx) = reg.start_turn(
            "soul".to_owned(),
            "web:soul:1".to_owned(),
            1000,
            Some("My chat".to_owned()),
        );
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "reasoning".to_owned(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            1010,
        );
        reg.publish(
            &tid,
            TurnEvent::Thinking {
                text: "plan".to_owned(),
            },
            1020,
        );
        reg.publish(
            &tid,
            TurnEvent::Delta {
                text: "Hello".to_owned(),
            },
            1030,
        );

        let active = reg.list_active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].status, TurnStatus::Running);
        assert!(!active[0].is_tombstone);
        assert_eq!(active[0].draft_text, "Hello");

        let (replay, live_rx) = reg.reattach(&tid).expect("running turn reattaches");
        assert!(live_rx.is_some());
        assert_eq!(replay.len(), 4);

        reg.publish(&tid, TurnEvent::Done { ok: true }, 1050);
        let (replay_done, live_done) = reg.reattach(&tid).expect("tombstone reattaches");
        assert!(live_done.is_none());
        assert!(matches!(
            replay_done.last(),
            Some(TurnEvent::Done { ok: true })
        ));

        std::thread::sleep(Duration::from_millis(45));
        assert!(reg.list_active().is_empty());
        assert!(reg.reattach(&tid).is_none());
    }

    #[test]
    fn turn_traces_persist_atomically_across_reopen_and_bound_ring_buffer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let reg = ActiveTurnRegistry::with_data_dir(dir.path());
        let (tid1, _) = reg.start_turn_with_prompt(
            "soul".to_owned(),
            "web:s1".to_owned(),
            1000,
            None,
            "hello".to_owned(),
        );
        reg.publish(
            &tid1,
            TurnEvent::Thinking {
                text: "step 1".to_owned(),
            },
            1050,
        );
        reg.record_tool_call(
            &tid1,
            TurnToolCall {
                id: "tc1".to_owned(),
                name: "workspace.read".to_owned(),
                args: Some(json!({ "path": "a.txt" })),
                result: None,
                is_error: false,
                status: Some("running".to_owned()),
                ..TurnToolCall::default()
            },
        );
        reg.update_tool_receipt(&tid1, Some("tc1"), "ok", Some(json!("contents")));
        reg.publish(
            &tid1,
            TurnEvent::Delta {
                text: "done".to_owned(),
            },
            1100,
        );
        reg.publish(&tid1, TurnEvent::Done { ok: true }, 1500);

        let (tid2, _) = reg.start_turn_with_prompt(
            "soul".to_owned(),
            "web:s1".to_owned(),
            2000,
            None,
            "make 3d game".to_owned(),
        );
        reg.publish(
            &tid2,
            TurnEvent::Thinking {
                text: "planning".to_owned(),
            },
            2100,
        );
        reg.publish(
            &tid2,
            TurnEvent::Error {
                payload: json!({
                    "type": "error",
                    "code": "provider_timeout",
                    "user_message": "Timed out",
                    "upstream_status": 504,
                    "technical_detail": "idle read timeout"
                }),
            },
            2500,
        );
        reg.publish(&tid2, TurnEvent::Done { ok: false }, 2500);

        let reopened = ActiveTurnRegistry::with_data_dir(dir.path());
        let traces = reopened.traces_for_place("web:s1");
        assert_eq!(traces.len(), 2);
        assert_eq!(traces[0].reasoning, "step 1");
        assert_eq!(traces[0].duration_ms, 500);
        assert_eq!(traces[0].tool_calls.len(), 1);
        assert_eq!(traces[0].tool_calls[0].status.as_deref(), Some("ok"));
        assert_eq!(traces[1].error.as_deref(), Some("Timed out"));
        assert_eq!(traces[1].error_code.as_deref(), Some("provider_timeout"));
        assert_eq!(traces[1].error_upstream_status, Some(504));
        assert_eq!(traces[1].error_detail.as_deref(), Some("idle read timeout"));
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

        let spaced = vec!["Already spaced. ".to_owned(), "Next".to_owned()];
        assert_eq!(join_reasoning_chunks(&spaced), "Already spaced. Next");
    }

    #[test]
    fn ordered_parts_upsert_in_place_and_replay_chronologically() {
        let reg = ActiveTurnRegistry::with_tombstone_ttl(Duration::from_secs(60));
        let (tid, _rx) = reg.start_turn_with_prompt(
            "soul".to_owned(),
            "web:soul".to_owned(),
            1000,
            None,
            "buat laporan".to_owned(),
        );
        reg.publish(
            &tid,
            TurnEvent::Started {
                turn_id: tid.clone(),
            },
            1001,
        );
        reg.publish(
            &tid,
            TurnEvent::Part {
                turn_id: tid.clone(),
                part: json!({"kind":"speech","id":"speech:act-1","role":"opening","text":"Saya buat dulu."}),
            },
            1002,
        );
        let tc = reg
            .record_tool_call(
                &tid,
                TurnToolCall {
                    id: "act-2".to_owned(),
                    name: "workspace.run".to_owned(),
                    status: Some("running".to_owned()),
                    ..TurnToolCall::default()
                },
            )
            .expect("recorded tool call");
        reg.publish(&tid, TurnEvent::ToolCall { tool_call: tc }, 1002);
        if let Some(updated) =
            reg.update_tool_receipt(&tid, Some("act-2"), "done", Some(json!({"exit_code":0})))
        {
            reg.publish(&tid, TurnEvent::ToolResult { tool_call: updated }, 1003);
        }
        reg.publish(
            &tid,
            TurnEvent::Part {
                turn_id: tid.clone(),
                part: json!({"kind":"approval","id":"approval:act-2","action_id":"act-2","status":"pending"}),
            },
            1003,
        );
        reg.publish(
            &tid,
            TurnEvent::Part {
                turn_id: tid.clone(),
                part: json!({"kind":"approval","id":"approval:act-2","action_id":"act-2","status":"approved"}),
            },
            1004,
        );
        reg.publish(
            &tid,
            TurnEvent::TaskUpdate {
                tasks: vec![WorkingTask {
                    id: "step-1".to_owned(),
                    title: "Tulis laporan".to_owned(),
                    status: WorkingTaskStatus::InProgress,
                    detail: None,
                    bg_job_id: None,
                }],
            },
            1004,
        );
        reg.publish(
            &tid,
            TurnEvent::Part {
                turn_id: tid.clone(),
                part: json!({"kind":"speech","id":"speech:act-3","role":"final","text":"Selesai."}),
            },
            1005,
        );
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "waiting_background".to_owned(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            1006,
        );
        assert!(
            reg.is_parked(&tid),
            "waiting_background must keep the turn parked"
        );

        let (replay, live) = reg.reattach(&tid).expect("reattach");
        assert!(live.is_some());
        assert!(matches!(replay.first(), Some(TurnEvent::Started { .. })));
        let parts: Vec<Value> = replay
            .iter()
            .filter_map(|ev| match ev {
                TurnEvent::Part { part, .. } => Some(part.clone()),
                _ => None,
            })
            .collect();
        let ids: Vec<&str> = parts.iter().filter_map(|p| p["id"].as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "speech:act-1",
                "tool:act-2",
                "approval:act-2",
                "tasks",
                "speech:act-3"
            ],
            "parts keep first-seen order with no duplicates: {parts:?}"
        );
        let seqs: Vec<u64> = parts.iter().filter_map(|p| p["seq"].as_u64()).collect();
        assert_eq!(seqs, vec![0, 1, 2, 3, 4]);
        assert_eq!(parts[1]["tool_call"]["status"], "done");
        assert_eq!(parts[2]["status"], "approved");
        assert_eq!(parts[3]["tasks"][0]["title"], "Tulis laporan");
        assert_eq!(parts[3]["tasks"][0]["status"], "in_progress");
        // No raw Delta duplicates the committed speech on ordered replay.
        assert!(
            !replay.iter().any(
                |ev| matches!(ev, TurnEvent::Delta { text } if text.contains("Saya buat dulu."))
            )
        );
    }
}
