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
use std::sync::atomic::{AtomicU64, Ordering};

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

struct PendingQuestionEntry {
    soul_id: String,
    place: String,
    turn_id: String,
    item: TurnQuestionItem,
    waiter: Option<oneshot::Sender<QuestionOutcome>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedQuestionRecord {
    pub soul_id: String,
    pub place: String,
    pub turn_id: String,
    pub item: TurnQuestionItem,
    pub continuation_text: String,
    pub had_waiter: bool,
}

/// Registry of open and recently settled structured user questions across active web turns.
pub struct PendingQuestionRegistry {
    next_id: AtomicU64,
    entries: Mutex<HashMap<String, PendingQuestionEntry>>,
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
            next_id: AtomicU64::new(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ask(
        &self,
        soul_id: String,
        place: String,
        turn_id: String,
        header: String,
        question: String,
        options: Vec<QuestionOption>,
        multiple: bool,
        custom: bool,
    ) -> (TurnQuestionItem, oneshot::Receiver<QuestionOutcome>) {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = format!("q-{seq}");
        let item = TurnQuestionItem {
            id: id.clone(),
            header,
            question,
            options,
            multiple,
            custom,
            answered: false,
            dismissed: false,
            answers: None,
        };
        let (tx, rx) = oneshot::channel();
        let entry = PendingQuestionEntry {
            soul_id,
            place,
            turn_id,
            item: item.clone(),
            waiter: Some(tx),
        };
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(id, entry);
        (item, rx)
    }

    pub fn register_card(&self, soul: &str, place: &str, turn_id: &str, item: TurnQuestionItem) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, entry| !entry.item.answered && !entry.item.dismissed);
        entries
            .entry(item.id.clone())
            .or_insert_with(|| PendingQuestionEntry {
                soul_id: soul.to_owned(),
                place: place.to_owned(),
                turn_id: turn_id.to_owned(),
                item,
                waiter: None,
            });
    }

    pub fn reply(&self, id: &str, answers: Vec<String>) -> Option<ResolvedQuestionRecord> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(id)?;
        if entry.item.answered || entry.item.dismissed {
            return None;
        }
        entry.item.answered = true;
        entry.item.answers = Some(answers.clone());
        let had_waiter = entry
            .waiter
            .take()
            .and_then(|tx| tx.send(QuestionOutcome::Answered(answers.clone())).ok())
            .is_some();
        let joined = if answers.is_empty() {
            "Unanswered".to_owned()
        } else {
            answers.join(", ")
        };
        let continuation_text = format!(
            "User has answered your question \"{}\": \"{}\". You can now continue with the user's answer in mind.",
            entry.item.question, joined
        );
        Some(ResolvedQuestionRecord {
            soul_id: entry.soul_id.clone(),
            place: entry.place.clone(),
            turn_id: entry.turn_id.clone(),
            item: entry.item.clone(),
            continuation_text,
            had_waiter,
        })
    }

    pub fn dismiss(&self, id: &str) -> Option<ResolvedQuestionRecord> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(id)?;
        if entry.item.answered || entry.item.dismissed {
            return None;
        }
        entry.item.dismissed = true;
        entry.item.answers = Some(Vec::new());
        let had_waiter = entry
            .waiter
            .take()
            .and_then(|tx| tx.send(QuestionOutcome::Dismissed).ok())
            .is_some();
        let continuation_text = format!(
            "User dismissed your question \"{}\". Proceed carefully or ask differently if needed.",
            entry.item.question
        );
        Some(ResolvedQuestionRecord {
            soul_id: entry.soul_id.clone(),
            place: entry.place.clone(),
            turn_id: entry.turn_id.clone(),
            item: entry.item.clone(),
            continuation_text,
            had_waiter,
        })
    }

    /// Marks every open question belonging to `turn_id` dismissed (user Stop).
    /// Returns the affected items so the caller can publish their resolved parts.
    pub fn cancel_for_turn(&self, turn_id: &str) -> Vec<TurnQuestionItem> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for entry in guard.values_mut() {
            if entry.turn_id == turn_id && !entry.item.answered && !entry.item.dismissed {
                entry.item.dismissed = true;
                entry.item.answers = Some(Vec::new());
                if let Some(tx) = entry.waiter.take() {
                    let _ = tx.send(QuestionOutcome::Dismissed);
                }
                out.push(entry.item.clone());
            }
        }
        out
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<TurnQuestionItem> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(id).map(|e| e.item.clone())
    }

    #[must_use]
    pub fn list(&self) -> Vec<TurnQuestionItem> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().map(|e| e.item.clone()).collect()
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
    fn pending_question_registry_supports_reply_and_dismiss_and_rejects_replay() {
        let reg = PendingQuestionRegistry::new();
        let (q1, mut rx1) = reg.ask(
            "soul".to_owned(),
            "web:soul".to_owned(),
            "turn-1".to_owned(),
            "Runtime".to_owned(),
            "Which mode?".to_owned(),
            vec![QuestionOption {
                label: "Sandbox (Recommended)".to_owned(),
                description: "Isolated".to_owned(),
            }],
            false,
            true,
        );
        let settled = reg
            .reply(&q1.id, vec!["Sandbox (Recommended)".to_owned()])
            .expect("reply succeeds");
        assert!(settled.item.answered);
        assert!(settled.continuation_text.contains("Sandbox (Recommended)"));
        assert_eq!(
            rx1.try_recv().unwrap(),
            QuestionOutcome::Answered(vec!["Sandbox (Recommended)".to_owned()])
        );
        assert!(reg.reply(&q1.id, vec!["Other".to_owned()]).is_none());

        let (q2, mut rx2) = reg.ask(
            "soul".to_owned(),
            "web:soul".to_owned(),
            "turn-2".to_owned(),
            "Skip".to_owned(),
            "Proceed?".to_owned(),
            vec![],
            false,
            true,
        );
        let dismissed = reg.dismiss(&q2.id).expect("dismiss succeeds");
        assert!(dismissed.item.dismissed);
        assert_eq!(rx2.try_recv().unwrap(), QuestionOutcome::Dismissed);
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
