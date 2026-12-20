//! Ephemeral intra-turn `WorkingContext`, structured `WorkingTask` / `TurnQuestion` tracking,
//! and lossless tool-output truncation/spillover.
//!
//! Scoped strictly to one active multi-step user turn (adapted from OpenCode's turn execution,
//! `todo.ts`, `question.ts`, and `tool/truncation.ts`):
//! - Accumulates live steps, tool calls, background jobs, and tasks during a turn.
//! - Spills oversized tool outputs to `<data_dir>/turn_spills/<turn_id>/<tool_id>.txt` with a
//!   bounded retention policy and appends an explicit agent-facing retrieval footer so nothing is
//!   silently lost.
//! - Manages structured `question` prompts (`question_asked` -> `POST /api/questions/{id}/reply|dismiss`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

const DEFAULT_TOOL_PREVIEW_MAX_BYTES: usize = 8192;
const MAX_RETAINED_SPILL_TURNS: usize = 64;
const MAX_PRUNE_PASSES_PER_TURN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingTaskStatus {
    Pending,
    InProgress,
    Blocked,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingTask {
    pub id: String,
    pub title: String,
    pub status: WorkingTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_job_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BgTaskSummary {
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnQuestionItem {
    pub id: String,
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multiple: bool,
    #[serde(default = "default_true")]
    pub custom: bool,
    #[serde(default)]
    pub answered: bool,
    #[serde(default)]
    pub dismissed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<String>>,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionOutcome {
    Answered(Vec<String>),
    Dismissed,
}

pub const QUESTION_CONDITION_PREFIX: &str = "question:";

/// Question record persisted in a core `ExpectationBook` `ExpectKind::Response` condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookQuestionRecord {
    pub soul_id: String,
    pub place: String,
    pub turn_id: String,
    pub item: TurnQuestionItem,
}

#[must_use]
pub fn encode_question_condition(rec: &BookQuestionRecord) -> String {
    format!(
        "{QUESTION_CONDITION_PREFIX}{}",
        serde_json::to_string(rec).unwrap_or_else(|_| "{}".to_owned())
    )
}

#[must_use]
pub fn decode_question_condition(condition: &str) -> Option<BookQuestionRecord> {
    serde_json::from_str(condition.strip_prefix(QUESTION_CONDITION_PREFIX)?).ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedQuestionRecord {
    pub expectation_id: u64,
    pub soul_id: String,
    pub place: String,
    pub turn_id: String,
    pub item: TurnQuestionItem,
    pub continuation_text: String,
    pub had_waiter: bool,
}

/// Live turn wakers keyed by the core `ExpectationBook` expectation id.
/// Question content, options, and answer state live exclusively in the book.
pub struct PendingQuestionRegistry {
    waiters: Mutex<HashMap<u64, oneshot::Sender<QuestionOutcome>>>,
}

impl Default for PendingQuestionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PendingQuestionRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self {
            waiters: Mutex::new(HashMap::new()),
        }
    }

    pub fn register_waiter(&self, expectation_id: u64) -> oneshot::Receiver<QuestionOutcome> {
        let (tx, rx) = oneshot::channel();
        let mut guard = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(expectation_id, tx);
        rx
    }

    /// Fires the live waker for `expectation_id`, returning `true` if a turn was waiting.
    pub fn wake(&self, expectation_id: u64, outcome: QuestionOutcome) -> bool {
        let mut guard = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .remove(&expectation_id)
            .and_then(|tx| tx.send(outcome).ok())
            .is_some()
    }
}

/// Ephemeral intra-turn state accumulated strictly for one multi-step user turn.
#[derive(Debug, Default)]
pub struct WorkingContext {
    pub tasks: Vec<WorkingTask>,
    pub bg_tasks: BTreeMap<String, BgTaskSummary>,
    pub approx_bytes: usize,
    pub spilled_handles: Vec<String>,
    pub spilled_action_ids: HashSet<String>,
    pub prune_passes: usize,
}

impl WorkingContext {
    pub fn upsert_task(&mut self, task: WorkingTask) {
        if let Some(existing) = self.tasks.iter_mut().find(|t| t.id == task.id) {
            *existing = task;
        } else {
            self.tasks.push(task);
        }
    }

    pub fn upsert_bg_task(&mut self, summary: BgTaskSummary) {
        self.bg_tasks.insert(summary.job_id.clone(), summary);
    }

    #[must_use]
    pub fn sorted_bg_tasks(&self) -> Vec<BgTaskSummary> {
        self.bg_tasks.values().cloned().collect()
    }

    /// Bounded single-pass pruning/spillover guard: ensures any individual `action_id` is spilled
    /// at most once per turn and total pruning passes stay strictly bounded (`MAX_PRUNE_PASSES_PER_TURN`),
    /// preventing infinite compaction/pruning loops (OpenCode v2 session compaction guard).
    pub fn spill_tool_output(
        &mut self,
        data_dir: &Path,
        turn_id: &str,
        action_id: &str,
        cap_id: &str,
        raw_output: &str,
        max_bytes: Option<usize>,
    ) -> TruncatedSpillResult {
        let budget = max_bytes.unwrap_or(DEFAULT_TOOL_PREVIEW_MAX_BYTES).max(128);
        if raw_output.len() <= budget {
            self.approx_bytes = self.approx_bytes.saturating_add(raw_output.len());
            return TruncatedSpillResult {
                text: raw_output.to_owned(),
                truncated: false,
                spill_ref: None,
                spill_path: None,
            };
        }
        if self.spilled_action_ids.contains(action_id)
            || self.prune_passes >= MAX_PRUNE_PASSES_PER_TURN
        {
            let mut cut = budget;
            while cut > 0 && !raw_output.is_char_boundary(cut) {
                cut -= 1;
            }
            let preview = &raw_output[..cut];
            return TruncatedSpillResult {
                text: format!(
                    "{preview}\n\n[OUTPUT PRUNE GUARD: already spilled or per-turn prune cap ({MAX_PRUNE_PASSES_PER_TURN}) reached; omitted {} bytes]",
                    raw_output.len().saturating_sub(cut)
                ),
                truncated: true,
                spill_ref: None,
                spill_path: None,
            };
        }
        self.prune_passes += 1;
        self.spilled_action_ids.insert(action_id.to_owned());
        let res =
            truncate_with_spillover(data_dir, turn_id, action_id, cap_id, raw_output, max_bytes);
        if let Some(ref handle) = res.spill_ref {
            self.spilled_handles.push(handle.clone());
        }
        self.approx_bytes = self.approx_bytes.saturating_add(res.text.len());
        res
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatedSpillResult {
    pub text: String,
    pub truncated: bool,
    pub spill_ref: Option<String>,
    pub spill_path: Option<PathBuf>,
}

fn sanitize_path_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "item".to_owned()
    } else {
        cleaned.chars().take(64).collect()
    }
}

/// Truncates oversized intra-turn tool output while persisting the full raw output to
/// `<data_dir>/turn_spills/<turn_id>/<tool_id>.txt` and appending an explicit retrieval footer.
pub fn truncate_with_spillover(
    data_dir: &Path,
    turn_id: &str,
    tool_id: &str,
    cap_id: &str,
    raw_output: &str,
    max_bytes: Option<usize>,
) -> TruncatedSpillResult {
    let budget = max_bytes.unwrap_or(DEFAULT_TOOL_PREVIEW_MAX_BYTES).max(128);
    if raw_output.len() <= budget {
        return TruncatedSpillResult {
            text: raw_output.to_owned(),
            truncated: false,
            spill_ref: None,
            spill_path: None,
        };
    }

    let safe_turn = sanitize_path_token(turn_id);
    let safe_tool = sanitize_path_token(tool_id);
    let spill_root = data_dir.join("turn_spills");
    let turn_dir = spill_root.join(&safe_turn);
    let file_path = turn_dir.join(format!("{safe_tool}.txt"));
    let spill_ref = format!("{safe_turn}/{safe_tool}.txt");

    if std::fs::create_dir_all(&turn_dir).is_ok() {
        let tmp = file_path.with_extension("txt.tmp");
        if std::fs::write(&tmp, raw_output.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &file_path);
        }
        prune_old_spill_dirs(&spill_root, MAX_RETAINED_SPILL_TURNS);
    }

    let mut cut = budget;
    while cut > 0 && !raw_output.is_char_boundary(cut) {
        cut -= 1;
    }
    let preview = &raw_output[..cut];
    let kept_lines = preview.lines().count();
    let total_lines = raw_output.lines().count();
    let omitted_bytes = raw_output.len().saturating_sub(cut);
    let omitted_lines = total_lines.saturating_sub(kept_lines);
    let read_hint = if cap_id.starts_with("workspace.") || cap_id.starts_with("artifact.") {
        format!(
            "call workspace.read {{\"path\": \"{}\", \"offset\": {}, \"limit\": 200}} or GET /api/turns/spills/{}",
            file_path.display(),
            kept_lines,
            spill_ref
        )
    } else {
        format!(
            "call workspace.read {{\"path\": \"{}\", \"offset\": {}, \"limit\": 200}} or artifact.read / GET /api/turns/spills/{}",
            file_path.display(),
            kept_lines,
            spill_ref
        )
    };

    let text = format!(
        "{preview}\n\n[OUTPUT TRUNCATED: omitted {omitted_bytes} bytes / {omitted_lines} lines of {} total bytes; full output preserved at spill_ref={} (path: {}). To inspect remaining lines, {read_hint}]",
        raw_output.len(),
        spill_ref,
        file_path.display(),
    );
    TruncatedSpillResult {
        text,
        truncated: true,
        spill_ref: Some(spill_ref),
        spill_path: Some(file_path),
    }
}

/// Reads the full preserved output for `<turn_id>/<file>` inside `<data_dir>/turn_spills`,
/// failing closed on any traversal attempt.
pub fn read_spill_file(data_dir: &Path, turn_id: &str, file: &str) -> Result<String, &'static str> {
    if turn_id.is_empty()
        || file.is_empty()
        || turn_id.contains("..")
        || file.contains("..")
        || turn_id.contains('/')
        || turn_id.contains('\\')
        || file.contains('/')
        || file.contains('\\')
    {
        return Err("invalid_spill_path");
    }
    let base = data_dir.join("turn_spills");
    let target = base.join(turn_id).join(file);
    let Ok(canon_base) = base.canonicalize() else {
        return Err("spill_not_found");
    };
    let Ok(canon_target) = target.canonicalize() else {
        return Err("spill_not_found");
    };
    if !canon_target.starts_with(&canon_base) {
        return Err("invalid_spill_path");
    }
    std::fs::read_to_string(&canon_target).map_err(|_| "spill_not_found")
}

fn prune_old_spill_dirs(spill_root: &Path, max_dirs: usize) {
    let Ok(entries) = std::fs::read_dir(spill_root) else {
        return;
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, e.path()))
        })
        .collect();
    if dirs.len() <= max_dirs {
        return;
    }
    dirs.sort_by_key(|(t, _)| *t);
    let remove_count = dirs.len() - max_dirs;
    for (_, path) in dirs.into_iter().take(remove_count) {
        let _ = std::fs::remove_dir_all(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_with_spillover_preserves_full_output_and_retrieves_cleanly() {
        let dir = tempfile::TempDir::new().unwrap();
        let raw = (0..120)
            .map(|i| format!("line-{i:03}: payload content alpha beta gamma"))
            .collect::<Vec<_>>()
            .join("\n");
        let res = truncate_with_spillover(
            dir.path(),
            "turn-42",
            "act-9",
            "workspace.run",
            &raw,
            Some(512),
        );
        assert!(res.truncated);
        assert!(res.text.contains("OUTPUT TRUNCATED: omitted"));
        assert!(res.text.contains("lines of"));
        assert!(res.text.contains("spill_ref=turn-42/act-9.txt"));
        assert!(res.text.contains("workspace.read"));
        let spill_ref = res.spill_ref.expect("spill_ref expected");
        let (t, f) = spill_ref.split_once('/').unwrap();
        let restored = read_spill_file(dir.path(), t, f).expect("read spill file");
        assert_eq!(restored, raw);
        assert_eq!(
            read_spill_file(dir.path(), "..", "act-9.txt").unwrap_err(),
            "invalid_spill_path"
        );
    }

    #[test]
    fn question_book_codec_and_single_shot_waker() {
        let rec = BookQuestionRecord {
            soul_id: "soul".to_owned(),
            place: "web:soul".to_owned(),
            turn_id: "turn-1".to_owned(),
            item: TurnQuestionItem {
                id: "q-1".to_owned(),
                header: "Runtime".to_owned(),
                question: "Which mode?".to_owned(),
                options: vec![QuestionOption {
                    label: "Sandbox (Recommended)".to_owned(),
                    description: "Isolated".to_owned(),
                }],
                multiple: false,
                custom: true,
                answered: false,
                dismissed: false,
                answers: None,
            },
        };
        let encoded = encode_question_condition(&rec);
        assert!(encoded.starts_with(QUESTION_CONDITION_PREFIX));
        assert_eq!(decode_question_condition(&encoded), Some(rec));
        assert_eq!(decode_question_condition("plain condition"), None);

        let reg = PendingQuestionRegistry::new();
        let mut rx = reg.register_waiter(42);
        assert!(reg.wake(
            42,
            QuestionOutcome::Answered(vec!["Sandbox (Recommended)".to_owned()])
        ));
        assert_eq!(
            rx.try_recv().unwrap(),
            QuestionOutcome::Answered(vec!["Sandbox (Recommended)".to_owned()])
        );
        assert!(!reg.wake(42, QuestionOutcome::Dismissed));
    }

    #[test]
    fn working_context_spill_guard_prevents_re_spill_and_caps_prune_passes() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut wc = WorkingContext::default();
        let raw = "x".repeat(4096);

        let first = wc.spill_tool_output(
            dir.path(),
            "turn-g",
            "act-1",
            "workspace.run",
            &raw,
            Some(512),
        );
        assert!(first.truncated);
        assert!(first.spill_ref.is_some());
        assert_eq!(wc.prune_passes, 1);

        // Same action_id is never re-spilled or counted as another pruning pass.
        let second = wc.spill_tool_output(
            dir.path(),
            "turn-g",
            "act-1",
            "workspace.run",
            &raw,
            Some(512),
        );
        assert!(second.truncated);
        assert!(second.spill_ref.is_none());
        assert!(second.text.contains("OUTPUT PRUNE GUARD"));
        assert_eq!(wc.prune_passes, 1);

        // Exceeding MAX_PRUNE_PASSES_PER_TURN stays bounded without disk loops.
        for idx in 2..=(MAX_PRUNE_PASSES_PER_TURN + 5) {
            let aid = format!("act-{idx}");
            let r =
                wc.spill_tool_output(dir.path(), "turn-g", &aid, "workspace.run", &raw, Some(512));
            assert!(r.truncated);
        }
        assert_eq!(wc.prune_passes, MAX_PRUNE_PASSES_PER_TURN);
    }
}
