//! Event-sourced, per-soul structured Working Memory for long-horizon coding & tool tasks.
//!
//! Tracks `active_goal`, `constraints`, `plan_steps`, `touched_artifacts`,
//! `verification_state`, and `decisions`, persisted via `EventKind::LearningChange`
//! (`EventDetail::WorkingMemoryUpdated`) and checksummed `CoreState` snapshots.

use core::fmt;

use monoharness_protocol::{ActorId, Audience, CapabilityId, EventId, ReceiptOutcome, Taint, Time};
use serde::{Deserialize, Serialize};

use crate::event::{BinReader, BinWriter, EventFormatError, decode_taint, encode_taint};

pub const MAX_CONSTRAINTS: usize = 16;
pub const MAX_PLAN_STEPS: usize = 32;
pub const MAX_TOUCHED_ARTIFACTS: usize = 32;
pub const MAX_VERIFICATION_ENTRIES: usize = 8;
pub const MAX_DECISIONS: usize = 24;
const MAX_ARTIFACT_SYMBOLS: usize = 16;
const MAX_GOAL_CHARS: usize = 320;
const MAX_NOTE_CHARS: usize = 240;
const MAX_ERROR_TRACE_CHARS: usize = 480;

/// Checklist status for a [`PlanStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Done,
    Blocked,
}

impl PlanStepStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Done => "done",
            Self::Blocked => "blocked",
        }
    }

    #[must_use]
    pub fn from_str_ci(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" | "todo" | "open" => Some(Self::Pending),
            "in_progress" | "in-progress" | "active" | "working" => Some(Self::InProgress),
            "done" | "completed" | "complete" | "passed" => Some(Self::Done),
            "blocked" | "stuck" | "failed" => Some(Self::Blocked),
            _ => None,
        }
    }

    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Pending => 1,
            Self::InProgress => 2,
            Self::Done => 3,
            Self::Blocked => 4,
        }
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Pending),
            2 => Some(Self::InProgress),
            3 => Some(Self::Done),
            4 => Some(Self::Blocked),
            _ => None,
        }
    }
}

impl fmt::Display for PlanStepStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Ordered checklist item in [`WorkingMemoryState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub step: String,
    pub status: PlanStepStatus,
}

/// Touched file/module artifact with exact path, key symbols, and brief change note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouchedArtifact {
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Verification command outcome in [`VerificationEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Passed,
    Failed,
    Unknown,
}

impl VerificationStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    #[must_use]
    pub fn from_str_ci(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "passed" | "pass" | "ok" | "done" | "success" | "succeeded" | "green" => {
                Some(Self::Passed)
            }
            "failed" | "fail" | "error" | "err" | "refused" | "red" => Some(Self::Failed),
            "unknown" | "pending" | "skipped" => Some(Self::Unknown),
            _ => None,
        }
    }

    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Passed => 1,
            Self::Failed => 2,
            Self::Unknown => 3,
        }
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Passed),
            2 => Some(Self::Failed),
            3 => Some(Self::Unknown),
            _ => None,
        }
    }
}

impl fmt::Display for VerificationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Recorded build/test/lint command execution outcome and optional diagnostic trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationEntry {
    pub command: String,
    pub status: VerificationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_trace: Option<String>,
    #[serde(default)]
    pub recorded_at_ms: Time,
}

/// Event-sourced, per-soul structured Working Memory state (`[WORKING_MEMORY]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingMemoryState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_goal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_steps: Vec<PlanStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched_artifacts: Vec<TouchedArtifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verification_state: Vec<VerificationEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub audience: Audience,
    #[serde(default = "default_trusted_taint")]
    pub taint: Taint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_id: Option<EventId>,
    #[serde(default)]
    pub updated_at_ms: Time,
    #[serde(default)]
    pub revision: u64,
}

const fn default_trusted_taint() -> Taint {
    Taint::Trusted
}

impl Default for WorkingMemoryState {
    fn default() -> Self {
        Self {
            active_goal: None,
            constraints: Vec::new(),
            plan_steps: Vec::new(),
            touched_artifacts: Vec::new(),
            verification_state: Vec::new(),
            decisions: Vec::new(),
            audience: Audience::default(),
            taint: Taint::Trusted,
            last_event_id: None,
            updated_at_ms: Time::from_millis(0),
            revision: 0,
        }
    }
}

/// Deterministic incremental update applied to [`WorkingMemoryState`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkingMemoryUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_goal: Option<String>,
    #[serde(default)]
    pub clear_active_goal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_constraints: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_steps: Option<Vec<PlanStep>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert_artifacts: Vec<TouchedArtifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert_verifications: Vec<VerificationEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_decisions: Vec<String>,
    #[serde(default)]
    pub clear_all: bool,
}

impl WorkingMemoryUpdate {
    /// Returns `true` when the update performs no changes.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        !self.clear_all
            && !self.clear_active_goal
            && self.active_goal.is_none()
            && self.constraints.is_none()
            && self.add_constraints.is_empty()
            && self.plan_steps.is_none()
            && self.upsert_artifacts.is_empty()
            && self.upsert_verifications.is_empty()
            && self.add_decisions.is_empty()
    }
}

impl WorkingMemoryState {
    /// Returns `true` when all structured working memory fields are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active_goal.is_none()
            && self.constraints.is_empty()
            && self.plan_steps.is_empty()
            && self.touched_artifacts.is_empty()
            && self.verification_state.is_empty()
            && self.decisions.is_empty()
    }

    /// Estimates serialized/rendered footprint in bytes for `ContextSections` accounting.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        if self.is_empty() {
            return 0;
        }
        let mut bytes = 64usize;
        if let Some(g) = &self.active_goal {
            bytes += g.len() + 16;
        }
        for c in &self.constraints {
            bytes += c.len() + 4;
        }
        for s in &self.plan_steps {
            bytes += s.step.len() + 20;
        }
        for a in &self.touched_artifacts {
            bytes += a.path.len()
                + a.symbols.iter().map(String::len).sum::<usize>()
                + a.note.as_ref().map_or(0, String::len)
                + 24;
        }
        for v in &self.verification_state {
            bytes += v.command.len()
                + v.summary.as_ref().map_or(0, String::len)
                + v.error_trace.as_ref().map_or(0, String::len)
                + 32;
        }
        for d in &self.decisions {
            bytes += d.len() + 4;
        }
        bytes
    }

    /// Compact single/multi-line summary suitable for FTS5 indexing on `EventRecord.payload`.
    #[must_use]
    pub fn summary_text(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut parts = Vec::new();
        if let Some(goal) = &self.active_goal {
            parts.push(format!("goal: {goal}"));
        }
        if !self.constraints.is_empty() {
            parts.push(format!("constraints: {}", self.constraints.join("; ")));
        }
        if !self.plan_steps.is_empty() {
            let steps: Vec<String> = self
                .plan_steps
                .iter()
                .map(|s| format!("[{}] {}", s.status, s.step))
                .collect();
            parts.push(format!("plan: {}", steps.join("; ")));
        }
        if !self.touched_artifacts.is_empty() {
            let files: Vec<String> = self
                .touched_artifacts
                .iter()
                .map(|a| {
                    if a.symbols.is_empty() {
                        a.path.clone()
                    } else {
                        format!("{}({})", a.path, a.symbols.join(","))
                    }
                })
                .collect();
            parts.push(format!("artifacts: {}", files.join(", ")));
        }
        if !self.verification_state.is_empty() {
            let checks: Vec<String> = self
                .verification_state
                .iter()
                .map(|v| match &v.error_trace {
                    Some(err) => format!("[{}] {}: {}", v.status, v.command, err),
                    None => format!("[{}] {}", v.status, v.command),
                })
                .collect();
            parts.push(format!("verification: {}", checks.join("; ")));
        }
        if !self.decisions.is_empty() {
            parts.push(format!("decisions: {}", self.decisions.join("; ")));
        }
        parts.join(" | ")
    }

    /// Applies an event-sourced [`WorkingMemoryUpdate`] deterministically.
    pub fn apply_update(
        &mut self,
        update: &WorkingMemoryUpdate,
        event_id: EventId,
        audience: &Audience,
        taint: Taint,
        now: Time,
    ) {
        let was_empty = self.is_empty();
        if update.clear_all {
            self.active_goal = None;
            self.constraints.clear();
            self.plan_steps.clear();
            self.touched_artifacts.clear();
            self.verification_state.clear();
            self.decisions.clear();
            self.audience = Audience::default();
            self.taint = Taint::Trusted;
        }

        if update.clear_active_goal {
            self.active_goal = None;
        } else if let Some(goal) = &update.active_goal {
            let clean = clean_bounded(goal, MAX_GOAL_CHARS);
            if !clean.is_empty() {
                self.active_goal = Some(clean);
            }
        }

        if let Some(list) = &update.constraints {
            self.constraints.clear();
            for item in list {
                push_unique_bounded(
                    &mut self.constraints,
                    &clean_bounded(item, MAX_NOTE_CHARS),
                    MAX_CONSTRAINTS,
                );
            }
        }
        for item in &update.add_constraints {
            push_unique_bounded(
                &mut self.constraints,
                &clean_bounded(item, MAX_NOTE_CHARS),
                MAX_CONSTRAINTS,
            );
        }

        if let Some(steps) = &update.plan_steps {
            self.plan_steps.clear();
            for item in steps {
                let clean = clean_bounded(&item.step, MAX_NOTE_CHARS);
                if !clean.is_empty() {
                    self.plan_steps.push(PlanStep {
                        step: clean,
                        status: item.status,
                    });
                    if self.plan_steps.len() >= MAX_PLAN_STEPS {
                        break;
                    }
                }
            }
        }

        for art in &update.upsert_artifacts {
            let clean_path = clean_bounded(&art.path, MAX_NOTE_CHARS);
            if clean_path.is_empty() {
                continue;
            }
            let clean_note = art
                .note
                .as_deref()
                .map(|n| clean_bounded(n, MAX_NOTE_CHARS))
                .filter(|n| !n.is_empty());
            let mut clean_syms = Vec::new();
            for s in &art.symbols {
                push_unique_bounded(&mut clean_syms, &clean_bounded(s, 96), MAX_ARTIFACT_SYMBOLS);
            }

            if let Some(pos) = self
                .touched_artifacts
                .iter()
                .position(|existing| existing.path == clean_path)
            {
                let mut existing = self.touched_artifacts.remove(pos);
                for sym in clean_syms {
                    push_unique_bounded(&mut existing.symbols, &sym, MAX_ARTIFACT_SYMBOLS);
                }
                if clean_note.is_some() {
                    existing.note = clean_note;
                }
                self.touched_artifacts.push(existing);
            } else {
                if self.touched_artifacts.len() >= MAX_TOUCHED_ARTIFACTS {
                    self.touched_artifacts.remove(0);
                }
                self.touched_artifacts.push(TouchedArtifact {
                    path: clean_path,
                    symbols: clean_syms,
                    note: clean_note,
                });
            }
        }

        for ver in &update.upsert_verifications {
            let clean_cmd = clean_bounded(&ver.command, MAX_NOTE_CHARS);
            if clean_cmd.is_empty() {
                continue;
            }
            let clean_summary = ver
                .summary
                .as_deref()
                .map(|s| clean_bounded(s, MAX_NOTE_CHARS))
                .filter(|s| !s.is_empty());
            let clean_err = ver
                .error_trace
                .as_deref()
                .map(|e| clean_bounded(e, MAX_ERROR_TRACE_CHARS))
                .filter(|e| !e.is_empty());
            let ts = if ver.recorded_at_ms.as_millis() == 0 {
                now
            } else {
                ver.recorded_at_ms
            };

            if let Some(pos) = self
                .verification_state
                .iter()
                .position(|existing| existing.command == clean_cmd)
            {
                self.verification_state.remove(pos);
            } else if self.verification_state.len() >= MAX_VERIFICATION_ENTRIES {
                self.verification_state.remove(0);
            }
            self.verification_state.push(VerificationEntry {
                command: clean_cmd,
                status: ver.status,
                summary: clean_summary,
                error_trace: clean_err,
                recorded_at_ms: ts,
            });
        }

        for dec in &update.add_decisions {
            push_unique_bounded(
                &mut self.decisions,
                &clean_bounded(dec, MAX_NOTE_CHARS),
                MAX_DECISIONS,
            );
        }

        if !audience.is_empty()
            && (update.clear_all
                || was_empty
                || self.audience.is_empty()
                || audience.is_subset_of(&self.audience))
        {
            self.audience = audience.clone();
        }
        self.taint = if update.clear_all || was_empty {
            taint
        } else {
            self.taint.combine(taint)
        };
        if event_id.as_u64() != 0 {
            self.last_event_id = Some(event_id);
        }
        self.updated_at_ms = now;
        self.revision = self.revision.saturating_add(1);
    }
}

/// Returns `true` if `cap_id` belongs to workspace, filesystem, or shell/exec capability namespaces.
#[must_use]
pub fn is_workspace_or_shell_capability(cap_id: &str) -> bool {
    let lower = cap_id.trim().to_ascii_lowercase();
    lower.starts_with("workspace.")
        || lower.starts_with("fs.")
        || lower.starts_with("file.")
        || lower.starts_with("shell.")
        || lower.starts_with("exec.")
        || lower.starts_with("terminal.")
        || lower == "bash"
        || lower.starts_with("bash.")
        || lower == "shell"
        || lower == "exec"
}

/// Returns `true` if `cap_id` belongs to web-search, fetch, or MCP capability namespaces.
#[must_use]
pub fn is_web_or_mcp_capability(cap_id: &str) -> bool {
    let lower = cap_id.trim().to_ascii_lowercase();
    lower.starts_with("web.")
        || lower.starts_with("web_search.")
        || lower.starts_with("search.")
        || lower.starts_with("mcp.")
        || lower.starts_with("fetch.")
}

fn is_verification_command_capability(cap_id: &str) -> bool {
    let lower = cap_id.trim().to_ascii_lowercase();
    lower.starts_with("shell.")
        || lower.starts_with("exec.")
        || lower.starts_with("terminal.")
        || lower == "bash"
        || lower.starts_with("bash.")
        || lower == "shell"
        || lower == "exec"
        || matches!(
            lower.as_str(),
            "workspace.exec"
                | "workspace.run"
                | "workspace.shell"
                | "workspace.test"
                | "workspace.build"
                | "workspace.lint"
                | "workspace.check"
                | "workspace.clippy"
                | "workspace.cargo"
                | "fs.exec"
        )
}

fn is_artifact_file_capability(cap_id: &str) -> bool {
    let lower = cap_id.trim().to_ascii_lowercase();
    let Some((ns, op)) = lower.split_once('.') else {
        return false;
    };
    if !matches!(ns, "workspace" | "fs" | "file") {
        return false;
    }
    matches!(
        op,
        "read"
            | "write"
            | "edit"
            | "patch"
            | "create"
            | "delete"
            | "remove"
            | "move"
            | "rename"
            | "append"
            | "update"
            | "insert"
            | "replace"
            | "view"
    )
}

/// Extracts a structured [`WorkingMemoryUpdate`] from a completed tool `Action` + `Receipt`.
///
/// Returns `None` for non-workspace/non-shell capabilities or unresolved (`Held`/`Unknown`) receipts.
#[must_use]
pub fn extract_working_memory_update_from_receipt(
    capability_id: &CapabilityId,
    action_payload: &[u8],
    outcome: ReceiptOutcome,
    reason_code: Option<&str>,
    detail: Option<&str>,
    active_goal_if_unset: Option<&str>,
    now: Time,
) -> Option<WorkingMemoryUpdate> {
    if matches!(outcome, ReceiptOutcome::Held | ReceiptOutcome::Unknown) {
        return None;
    }

    let cap_str = capability_id.as_str();
    let action_text = core::str::from_utf8(action_payload).ok().map(str::trim);
    let action_json = action_text.and_then(parse_json);
    let detail_json = detail.map(str::trim).and_then(parse_json);

    let mut update = WorkingMemoryUpdate::default();

    let has_command_field = action_json
        .as_ref()
        .is_some_and(|v| v.get("command").is_some() || v.get("cmd").is_some());

    if is_verification_command_capability(cap_str)
        || (is_workspace_or_shell_capability(cap_str) && has_command_field)
    {
        let command = extract_command_from_action(cap_str, action_json.as_ref(), action_text);
        let status = infer_verification_status(outcome, detail_json.as_ref(), detail);
        let summary = infer_verification_summary(status, reason_code, detail_json.as_ref(), detail);
        let error_trace = if status == VerificationStatus::Failed {
            extract_error_trace(reason_code, detail_json.as_ref(), detail)
        } else {
            None
        };
        update.upsert_verifications.push(VerificationEntry {
            command,
            status,
            summary,
            error_trace,
            recorded_at_ms: now,
        });
    } else if is_artifact_file_capability(cap_str) {
        let mut paths = Vec::new();
        if let Some(j) = &action_json {
            for key in ["path", "file_path", "target_file", "file", "to", "dest"] {
                if let Some(p) = j.get(key).and_then(JsonVal::as_str) {
                    let clean = clean_bounded(p, MAX_NOTE_CHARS);
                    if !clean.is_empty() && !paths.contains(&clean) {
                        paths.push(clean);
                    }
                }
            }
            if let Some(arr) = j.get("files").and_then(JsonVal::as_array) {
                for item in arr {
                    if let Some(p) = item.as_str() {
                        let clean = clean_bounded(p, MAX_NOTE_CHARS);
                        if !clean.is_empty() && !paths.contains(&clean) {
                            paths.push(clean);
                        }
                    }
                }
            }
        } else if let Some(raw) = action_text
            && !raw.is_empty()
            && !raw.starts_with('{')
            && !raw.contains('\n')
        {
            paths.push(clean_bounded(raw, MAX_NOTE_CHARS));
        }

        if paths.is_empty() {
            return None;
        }

        let mut symbols = Vec::new();
        if let Some(j) = &action_json {
            for key in ["symbol", "function", "struct", "fn"] {
                if let Some(s) = j.get(key).and_then(JsonVal::as_str) {
                    push_unique_bounded(&mut symbols, &clean_bounded(s, 96), MAX_ARTIFACT_SYMBOLS);
                }
            }
            if let Some(arr) = j.get("symbols").and_then(JsonVal::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push_unique_bounded(
                            &mut symbols,
                            &clean_bounded(s, 96),
                            MAX_ARTIFACT_SYMBOLS,
                        );
                    }
                }
            }
        }

        let op_name = cap_str
            .split_once('.')
            .map_or("touched", |(_, op)| op)
            .to_ascii_lowercase();
        let note = match outcome {
            ReceiptOutcome::Done => Some(op_name),
            ReceiptOutcome::Failed | ReceiptOutcome::Refused => Some(format!("{op_name}_failed")),
            ReceiptOutcome::Held | ReceiptOutcome::Unknown => None,
        };

        for path in paths {
            update.upsert_artifacts.push(TouchedArtifact {
                path,
                symbols: symbols.clone(),
                note: note.clone(),
            });
        }
    } else {
        return None;
    }

    if let Some(goal) = active_goal_if_unset {
        let clean_goal = clean_bounded(goal, MAX_GOAL_CHARS);
        if !clean_goal.is_empty() {
            update.active_goal = Some(clean_goal);
        }
    }

    Some(update)
}

/// Parses a `working_memory.update` JSON act payload into [`WorkingMemoryUpdate`].
pub fn parse_working_memory_update_json(payload: &[u8]) -> Result<WorkingMemoryUpdate, String> {
    let raw = core::str::from_utf8(payload)
        .map_err(|e| format!("working_memory.update payload is not valid UTF-8: {e}"))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("working_memory.update payload must not be empty".to_owned());
    }
    let val = parse_json(trimmed)
        .ok_or_else(|| "working_memory.update payload must be a valid JSON object".to_owned())?;
    let obj = val
        .as_object()
        .ok_or_else(|| "working_memory.update payload must be a JSON object".to_owned())?;

    let mut update = WorkingMemoryUpdate::default();

    if get_key(obj, &["clear", "clear_all"])
        .and_then(JsonVal::as_bool)
        .unwrap_or(false)
    {
        update.clear_all = true;
    }
    if get_key(obj, &["clear_active_goal"])
        .and_then(JsonVal::as_bool)
        .unwrap_or(false)
    {
        update.clear_active_goal = true;
    }

    if let Some(goal) =
        get_key(obj, &["active_goal", "goal", "objective"]).and_then(JsonVal::as_str)
    {
        let clean = clean_bounded(goal, MAX_GOAL_CHARS);
        if !clean.is_empty() {
            update.active_goal = Some(clean);
        }
    }

    if let Some(arr) = get_key(obj, &["constraints"]).and_then(JsonVal::as_array) {
        let mut items = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                push_unique_bounded(
                    &mut items,
                    &clean_bounded(s, MAX_NOTE_CHARS),
                    MAX_CONSTRAINTS,
                );
            }
        }
        update.constraints = Some(items);
    }

    if let Some(arr) = get_key(obj, &["add_constraints"]).and_then(JsonVal::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                push_unique_bounded(
                    &mut update.add_constraints,
                    &clean_bounded(s, MAX_NOTE_CHARS),
                    MAX_CONSTRAINTS,
                );
            }
        }
    }

    if let Some(arr) = get_key(obj, &["plan_steps", "plan", "steps"]).and_then(JsonVal::as_array) {
        let mut steps = Vec::new();
        for item in arr {
            if let Some(step_obj) = item.as_object() {
                let text = get_key(step_obj, &["step", "title", "description", "task"])
                    .and_then(JsonVal::as_str)
                    .unwrap_or_default();
                let clean = clean_bounded(text, MAX_NOTE_CHARS);
                if clean.is_empty() {
                    continue;
                }
                let status = get_key(step_obj, &["status", "state"])
                    .and_then(JsonVal::as_str)
                    .and_then(PlanStepStatus::from_str_ci)
                    .unwrap_or(PlanStepStatus::Pending);
                steps.push(PlanStep {
                    step: clean,
                    status,
                });
            } else if let Some(s) = item.as_str() {
                let trimmed_s = s.trim();
                let (status, rest) = if let Some(r) = trimmed_s.strip_prefix("[x]") {
                    (PlanStepStatus::Done, r)
                } else if let Some(r) = trimmed_s.strip_prefix("[>]") {
                    (PlanStepStatus::InProgress, r)
                } else if let Some(r) = trimmed_s.strip_prefix("[!]") {
                    (PlanStepStatus::Blocked, r)
                } else if let Some(r) = trimmed_s.strip_prefix("[ ]") {
                    (PlanStepStatus::Pending, r)
                } else {
                    (PlanStepStatus::Pending, trimmed_s)
                };
                let clean = clean_bounded(rest, MAX_NOTE_CHARS);
                if !clean.is_empty() {
                    steps.push(PlanStep {
                        step: clean,
                        status,
                    });
                }
            }
            if steps.len() >= MAX_PLAN_STEPS {
                break;
            }
        }
        update.plan_steps = Some(steps);
    }

    if let Some(arr) = get_key(obj, &["touched_artifacts", "upsert_artifacts", "artifacts"])
        .and_then(JsonVal::as_array)
    {
        for item in arr {
            if let Some(art_obj) = item.as_object() {
                let path = get_key(art_obj, &["path", "file_path", "target_file", "file"])
                    .and_then(JsonVal::as_str)
                    .unwrap_or_default();
                let clean_path = clean_bounded(path, MAX_NOTE_CHARS);
                if clean_path.is_empty() {
                    continue;
                }
                let mut symbols = Vec::new();
                if let Some(sym_arr) =
                    get_key(art_obj, &["symbols", "functions"]).and_then(JsonVal::as_array)
                {
                    for s in sym_arr {
                        if let Some(sym) = s.as_str() {
                            push_unique_bounded(
                                &mut symbols,
                                &clean_bounded(sym, 96),
                                MAX_ARTIFACT_SYMBOLS,
                            );
                        }
                    }
                } else if let Some(sym) =
                    get_key(art_obj, &["symbol", "function"]).and_then(JsonVal::as_str)
                {
                    push_unique_bounded(
                        &mut symbols,
                        &clean_bounded(sym, 96),
                        MAX_ARTIFACT_SYMBOLS,
                    );
                }
                let note = get_key(art_obj, &["note", "change", "summary"])
                    .and_then(JsonVal::as_str)
                    .map(|n| clean_bounded(n, MAX_NOTE_CHARS))
                    .filter(|n| !n.is_empty());
                update.upsert_artifacts.push(TouchedArtifact {
                    path: clean_path,
                    symbols,
                    note,
                });
            } else if let Some(s) = item.as_str() {
                let clean_path = clean_bounded(s, MAX_NOTE_CHARS);
                if !clean_path.is_empty() {
                    update.upsert_artifacts.push(TouchedArtifact {
                        path: clean_path,
                        symbols: Vec::new(),
                        note: None,
                    });
                }
            }
        }
    }

    if let Some(arr) = get_key(
        obj,
        &[
            "verification_state",
            "upsert_verifications",
            "verifications",
            "verification",
        ],
    )
    .and_then(JsonVal::as_array)
    {
        for item in arr {
            if let Some(ver_obj) = item.as_object() {
                let cmd = get_key(ver_obj, &["command", "cmd"])
                    .and_then(JsonVal::as_str)
                    .unwrap_or_default();
                let clean_cmd = clean_bounded(cmd, MAX_NOTE_CHARS);
                if clean_cmd.is_empty() {
                    continue;
                }
                let status = get_key(ver_obj, &["status", "outcome", "result"])
                    .and_then(JsonVal::as_str)
                    .and_then(VerificationStatus::from_str_ci)
                    .or_else(|| {
                        get_key(ver_obj, &["passed", "ok", "success"])
                            .and_then(JsonVal::as_bool)
                            .map(|ok| {
                                if ok {
                                    VerificationStatus::Passed
                                } else {
                                    VerificationStatus::Failed
                                }
                            })
                    })
                    .unwrap_or(VerificationStatus::Unknown);
                let summary = get_key(ver_obj, &["summary", "output"])
                    .and_then(JsonVal::as_str)
                    .map(|s| clean_bounded(s, MAX_NOTE_CHARS))
                    .filter(|s| !s.is_empty());
                let error_trace = get_key(ver_obj, &["error_trace", "error", "trace", "stderr"])
                    .and_then(JsonVal::as_str)
                    .map(|e| clean_bounded(e, MAX_ERROR_TRACE_CHARS))
                    .filter(|e| !e.is_empty());
                update.upsert_verifications.push(VerificationEntry {
                    command: clean_cmd,
                    status,
                    summary,
                    error_trace,
                    recorded_at_ms: Time::from_millis(0),
                });
            }
        }
    }

    if let Some(arr) = get_key(obj, &["decisions", "add_decisions"]).and_then(JsonVal::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                push_unique_bounded(
                    &mut update.add_decisions,
                    &clean_bounded(s, MAX_NOTE_CHARS),
                    MAX_DECISIONS,
                );
            }
        }
    } else if let Some(single) = get_key(obj, &["decision"]).and_then(JsonVal::as_str) {
        push_unique_bounded(
            &mut update.add_decisions,
            &clean_bounded(single, MAX_NOTE_CHARS),
            MAX_DECISIONS,
        );
    }

    if update.is_noop() {
        return Err("working_memory.update contained no recognized update fields".to_owned());
    }
    Ok(update)
}

// --- Binary MGEV / MGSN codecs ---

pub(crate) fn encode_working_memory_update(w: &mut BinWriter, u: &WorkingMemoryUpdate) {
    w.opt_str(u.active_goal.as_deref());
    w.u8(u8::from(u.clear_active_goal));
    match &u.constraints {
        Some(list) => {
            w.u8(1);
            w.u32(list.len() as u32);
            for item in list {
                w.str(item);
            }
        }
        None => w.u8(0),
    }
    w.u32(u.add_constraints.len() as u32);
    for item in &u.add_constraints {
        w.str(item);
    }
    match &u.plan_steps {
        Some(steps) => {
            w.u8(1);
            w.u32(steps.len() as u32);
            for s in steps {
                w.str(&s.step);
                w.u8(s.status.code());
            }
        }
        None => w.u8(0),
    }
    w.u32(u.upsert_artifacts.len() as u32);
    for a in &u.upsert_artifacts {
        w.str(&a.path);
        w.u32(a.symbols.len() as u32);
        for sym in &a.symbols {
            w.str(sym);
        }
        w.opt_str(a.note.as_deref());
    }
    w.u32(u.upsert_verifications.len() as u32);
    for v in &u.upsert_verifications {
        w.str(&v.command);
        w.u8(v.status.code());
        w.opt_str(v.summary.as_deref());
        w.opt_str(v.error_trace.as_deref());
        w.u64(v.recorded_at_ms.as_millis());
    }
    w.u32(u.add_decisions.len() as u32);
    for d in &u.add_decisions {
        w.str(d);
    }
    w.u8(u8::from(u.clear_all));
}

pub(crate) fn decode_working_memory_update(
    r: &mut BinReader<'_>,
) -> Result<WorkingMemoryUpdate, EventFormatError> {
    let active_goal = r.opt_string()?;
    let clear_active_goal = r.u8()? != 0;
    let constraints = match r.u8()? {
        0 => None,
        1 => {
            let len = r.u32()? as usize;
            let mut list = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                list.push(r.string()?);
            }
            Some(list)
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid working_memory constraints tag {tag}"
            )));
        }
    };
    let add_c_len = r.u32()? as usize;
    let mut add_constraints = Vec::with_capacity(add_c_len.min(64));
    for _ in 0..add_c_len {
        add_constraints.push(r.string()?);
    }
    let plan_steps = match r.u8()? {
        0 => None,
        1 => {
            let len = r.u32()? as usize;
            let mut steps = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                let step = r.string()?;
                let status_code = r.u8()?;
                let status = PlanStepStatus::from_code(status_code).ok_or_else(|| {
                    EventFormatError::MalformedRecord(format!(
                        "invalid plan_step status code {status_code}"
                    ))
                })?;
                steps.push(PlanStep { step, status });
            }
            Some(steps)
        }
        tag => {
            return Err(EventFormatError::MalformedRecord(format!(
                "invalid working_memory plan_steps tag {tag}"
            )));
        }
    };
    let art_len = r.u32()? as usize;
    let mut upsert_artifacts = Vec::with_capacity(art_len.min(64));
    for _ in 0..art_len {
        let path = r.string()?;
        let sym_len = r.u32()? as usize;
        let mut symbols = Vec::with_capacity(sym_len.min(64));
        for _ in 0..sym_len {
            symbols.push(r.string()?);
        }
        let note = r.opt_string()?;
        upsert_artifacts.push(TouchedArtifact {
            path,
            symbols,
            note,
        });
    }
    let ver_len = r.u32()? as usize;
    let mut upsert_verifications = Vec::with_capacity(ver_len.min(64));
    for _ in 0..ver_len {
        let command = r.string()?;
        let status_code = r.u8()?;
        let status = VerificationStatus::from_code(status_code).ok_or_else(|| {
            EventFormatError::MalformedRecord(format!(
                "invalid verification status code {status_code}"
            ))
        })?;
        let summary = r.opt_string()?;
        let error_trace = r.opt_string()?;
        let recorded_at_ms = Time::from_millis(r.u64()?);
        upsert_verifications.push(VerificationEntry {
            command,
            status,
            summary,
            error_trace,
            recorded_at_ms,
        });
    }
    let dec_len = r.u32()? as usize;
    let mut add_decisions = Vec::with_capacity(dec_len.min(64));
    for _ in 0..dec_len {
        add_decisions.push(r.string()?);
    }
    let clear_all = r.u8()? != 0;
    Ok(WorkingMemoryUpdate {
        active_goal,
        clear_active_goal,
        constraints,
        add_constraints,
        plan_steps,
        upsert_artifacts,
        upsert_verifications,
        add_decisions,
        clear_all,
    })
}

pub(crate) fn encode_working_memory_state(w: &mut BinWriter, s: &WorkingMemoryState) {
    w.opt_str(s.active_goal.as_deref());
    w.u32(s.constraints.len() as u32);
    for c in &s.constraints {
        w.str(c);
    }
    w.u32(s.plan_steps.len() as u32);
    for p in &s.plan_steps {
        w.str(&p.step);
        w.u8(p.status.code());
    }
    w.u32(s.touched_artifacts.len() as u32);
    for a in &s.touched_artifacts {
        w.str(&a.path);
        w.u32(a.symbols.len() as u32);
        for sym in &a.symbols {
            w.str(sym);
        }
        w.opt_str(a.note.as_deref());
    }
    w.u32(s.verification_state.len() as u32);
    for v in &s.verification_state {
        w.str(&v.command);
        w.u8(v.status.code());
        w.opt_str(v.summary.as_deref());
        w.opt_str(v.error_trace.as_deref());
        w.u64(v.recorded_at_ms.as_millis());
    }
    w.u32(s.decisions.len() as u32);
    for d in &s.decisions {
        w.str(d);
    }
    w.u32(s.audience.members.len() as u32);
    for m in &s.audience.members {
        w.str(m.as_str());
    }
    w.u8(encode_taint(s.taint));
    w.opt_u64(s.last_event_id.map(EventId::as_u64));
    w.u64(s.updated_at_ms.as_millis());
    w.u64(s.revision);
}

pub(crate) fn decode_working_memory_state(
    r: &mut BinReader<'_>,
) -> Result<WorkingMemoryState, EventFormatError> {
    let active_goal = r.opt_string()?;
    let c_len = r.u32()? as usize;
    let mut constraints = Vec::with_capacity(c_len.min(64));
    for _ in 0..c_len {
        constraints.push(r.string()?);
    }
    let p_len = r.u32()? as usize;
    let mut plan_steps = Vec::with_capacity(p_len.min(64));
    for _ in 0..p_len {
        let step = r.string()?;
        let code = r.u8()?;
        let status = PlanStepStatus::from_code(code).ok_or_else(|| {
            EventFormatError::MalformedRecord(format!("invalid plan_step status code {code}"))
        })?;
        plan_steps.push(PlanStep { step, status });
    }
    let a_len = r.u32()? as usize;
    let mut touched_artifacts = Vec::with_capacity(a_len.min(64));
    for _ in 0..a_len {
        let path = r.string()?;
        let sym_len = r.u32()? as usize;
        let mut symbols = Vec::with_capacity(sym_len.min(64));
        for _ in 0..sym_len {
            symbols.push(r.string()?);
        }
        let note = r.opt_string()?;
        touched_artifacts.push(TouchedArtifact {
            path,
            symbols,
            note,
        });
    }
    let v_len = r.u32()? as usize;
    let mut verification_state = Vec::with_capacity(v_len.min(64));
    for _ in 0..v_len {
        let command = r.string()?;
        let code = r.u8()?;
        let status = VerificationStatus::from_code(code).ok_or_else(|| {
            EventFormatError::MalformedRecord(format!("invalid verification status code {code}"))
        })?;
        let summary = r.opt_string()?;
        let error_trace = r.opt_string()?;
        let recorded_at_ms = Time::from_millis(r.u64()?);
        verification_state.push(VerificationEntry {
            command,
            status,
            summary,
            error_trace,
            recorded_at_ms,
        });
    }
    let d_len = r.u32()? as usize;
    let mut decisions = Vec::with_capacity(d_len.min(64));
    for _ in 0..d_len {
        decisions.push(r.string()?);
    }
    let aud_len = r.u32()? as usize;
    let mut members = Vec::with_capacity(aud_len.min(64));
    for _ in 0..aud_len {
        members.push(ActorId::new(r.string()?));
    }
    let taint = decode_taint(r.u8()?)?;
    let last_event_id = r.opt_u64()?.map(EventId::new);
    let updated_at_ms = Time::from_millis(r.u64()?);
    let revision = r.u64()?;
    Ok(WorkingMemoryState {
        active_goal,
        constraints,
        plan_steps,
        touched_artifacts,
        verification_state,
        decisions,
        audience: Audience::new(members),
        taint,
        last_event_id,
        updated_at_ms,
        revision,
    })
}

// --- Receipt extraction helpers ---

fn extract_command_from_action(
    cap_str: &str,
    action_json: Option<&JsonVal>,
    action_text: Option<&str>,
) -> String {
    if let Some(j) = action_json
        && let Some(cmd) = j
            .get("command")
            .or_else(|| j.get("cmd"))
            .and_then(JsonVal::as_str)
    {
        let mut full = cmd.trim().to_owned();
        if let Some(args) = j.get("args").and_then(JsonVal::as_array) {
            for a in args {
                if let Some(arg_s) = a.as_str() {
                    full.push(' ');
                    full.push_str(arg_s.trim());
                }
            }
        }
        let clean = clean_bounded(&full, MAX_NOTE_CHARS);
        if !clean.is_empty() {
            return clean;
        }
    }
    if let Some(raw) = action_text
        && !raw.is_empty()
        && !raw.starts_with('{')
    {
        let clean = clean_bounded(raw, MAX_NOTE_CHARS);
        if !clean.is_empty() {
            return clean;
        }
    }
    cap_str.to_owned()
}

fn infer_verification_status(
    outcome: ReceiptOutcome,
    detail_json: Option<&JsonVal>,
    detail: Option<&str>,
) -> VerificationStatus {
    if matches!(outcome, ReceiptOutcome::Failed | ReceiptOutcome::Refused) {
        return VerificationStatus::Failed;
    }
    if let Some(j) = detail_json {
        if let Some(code) = j
            .get("exit_code")
            .or_else(|| j.get("exitCode"))
            .or_else(|| j.get("code"))
            .and_then(JsonVal::as_i64)
            && code != 0
        {
            return VerificationStatus::Failed;
        }
        if let Some(ok) = j
            .get("passed")
            .or_else(|| j.get("success"))
            .or_else(|| j.get("ok"))
            .and_then(JsonVal::as_bool)
            && !ok
        {
            return VerificationStatus::Failed;
        }
    }
    if let Some(d) = detail {
        let lower = d.to_ascii_lowercase();
        if lower.contains("exit_code=1")
            || lower.contains("exit code 1")
            || lower.contains("exit status: 1")
            || lower.contains("test result: failed")
        {
            return VerificationStatus::Failed;
        }
    }
    VerificationStatus::Passed
}

fn infer_verification_summary(
    status: VerificationStatus,
    reason_code: Option<&str>,
    detail_json: Option<&JsonVal>,
    detail: Option<&str>,
) -> Option<String> {
    if let Some(j) = detail_json {
        if let Some(s) = j
            .get("summary")
            .or_else(|| j.get("message"))
            .and_then(JsonVal::as_str)
        {
            let clean = clean_bounded(s, MAX_NOTE_CHARS);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
        if let Some(code) = j
            .get("exit_code")
            .or_else(|| j.get("exitCode"))
            .and_then(JsonVal::as_i64)
        {
            return Some(format!("exit_code={code}"));
        }
    }
    if let Some(d) = detail {
        for line in d.lines() {
            let clean = clean_bounded(line, MAX_NOTE_CHARS);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    if let Some(rc) = reason_code {
        let clean = clean_bounded(rc, MAX_NOTE_CHARS);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    Some(status.as_str().to_owned())
}

fn extract_error_trace(
    reason_code: Option<&str>,
    detail_json: Option<&JsonVal>,
    detail: Option<&str>,
) -> Option<String> {
    if let Some(j) = detail_json {
        for key in ["error_trace", "stderr", "error", "detail", "output"] {
            if let Some(s) = j.get(key).and_then(JsonVal::as_str) {
                let picked = pick_diagnostic_lines(s);
                if !picked.is_empty() {
                    return Some(picked);
                }
            }
        }
    }
    if let Some(d) = detail {
        let picked = pick_diagnostic_lines(d);
        if !picked.is_empty() {
            return Some(picked);
        }
    }
    reason_code
        .map(|r| clean_bounded(r, MAX_ERROR_TRACE_CHARS))
        .filter(|r| !r.is_empty())
}

fn pick_diagnostic_lines(raw: &str) -> String {
    let mut key_lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("error")
            || lower.contains("failed")
            || lower.contains("panicked")
            || lower.contains("assertion")
            || lower.contains("traceback")
            || lower.contains("exception")
            || lower.contains("exit")
            || lower.starts_with("-->")
        {
            key_lines.push(trimmed.to_owned());
        }
    }
    let joined = if key_lines.is_empty() {
        raw.trim().to_owned()
    } else {
        key_lines.join(" | ")
    };
    clean_bounded(&joined, MAX_ERROR_TRACE_CHARS)
}

fn push_unique_bounded(vec: &mut Vec<String>, val: &str, cap: usize) {
    if val.is_empty() || vec.iter().any(|existing| existing == val) {
        return;
    }
    if vec.len() >= cap {
        vec.remove(0);
    }
    vec.push(val.to_owned());
}

fn clean_bounded(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars));
    let mut prev_space = true;
    for ch in s.chars() {
        let mapped = match ch {
            '\n' | '\r' | '\t' | '\0' => ' ',
            other => other,
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut truncated: String = trimmed.chars().take(keep).collect();
    truncated.push_str("...");
    truncated
}

// --- Minimal dependency-free JSON parser (Core uses strict no-serde_json runtime deps) ---

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool(bool),
    Int(i64),
    Float,
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn as_object(&self) -> Option<&[(String, JsonVal)]> {
        match self {
            Self::Obj(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonVal]> {
        match self {
            Self::Arr(items) => Some(items),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&JsonVal> {
        self.as_object()
            .and_then(|entries| entries.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v))
    }
}

fn get_key<'a>(obj: &'a [(String, JsonVal)], keys: &[&str]) -> Option<&'a JsonVal> {
    for &key in keys {
        if let Some((_, v)) = obj.iter().rev().find(|(k, _)| k == key) {
            return Some(v);
        }
    }
    None
}

fn parse_json(input: &str) -> Option<JsonVal> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(val)
    } else {
        None
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Option<JsonVal> {
        if depth > 32 {
            return None;
        }
        match self.peek()? {
            b'{' => self.parse_object(depth),
            b'[' => self.parse_array(depth),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => self.consume_lit(b"true").then_some(JsonVal::Bool(true)),
            b'f' => self.consume_lit(b"false").then_some(JsonVal::Bool(false)),
            b'n' => self.consume_lit(b"null").then_some(JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    fn consume_lit(&mut self, lit: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<JsonVal> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonVal::Obj(entries));
        }
        loop {
            if self.peek() != Some(b'"') {
                return None;
            }
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value(depth + 1)?;
            entries.push((key, val));
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(JsonVal::Obj(entries));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<JsonVal> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonVal::Arr(items));
        }
        loop {
            let val = self.parse_value(depth + 1)?;
            items.push(val);
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(JsonVal::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                        {
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                out.push(char::from_u32(cp)?);
                            } else {
                                return None;
                            }
                        } else {
                            out.push(char::from_u32(u32::from(code))?);
                        }
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                let rest = core::str::from_utf8(&self.bytes[self.pos..]).ok()?;
                let ch = rest.chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        let s = core::str::from_utf8(slice).ok()?;
        u16::from_str_radix(s, 16).ok()
    }

    fn parse_number(&mut self) -> Option<JsonVal> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        let mut has_digit = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
            has_digit = true;
        }
        if !has_digit {
            return None;
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            let mut frac_digit = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                frac_digit = true;
            }
            if !frac_digit {
                return None;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digit = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                exp_digit = true;
            }
            if !exp_digit {
                return None;
            }
        }
        let raw = core::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        if is_float {
            Some(JsonVal::Float)
        } else {
            raw.parse::<i64>().ok().map(JsonVal::Int)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_apply_working_memory_update_roundtrips_and_bounds() {
        let payload = br#"{
            "active_goal": "Implement track 2 working memory",
            "constraints": ["No manual role presets", "Keep gateway untouched"],
            "plan_steps": [
                {"step": "Add working_memory module", "status": "done"},
                {"step": "Wire into turns", "status": "in_progress"},
                "[ ] Run clippy"
            ],
            "touched_artifacts": [
                {"path": "crates/core/src/working_memory.rs", "symbols": ["WorkingMemoryState"], "note": "created"}
            ],
            "verification_state": [
                {"command": "cargo test -p monoharness-core", "status": "failed", "summary": "1 failed", "error_trace": "assertion failed at line 42"}
            ],
            "decisions": ["Use LearningChange event with MGEV tag 43"]
        }"#;
        let update = parse_working_memory_update_json(payload).expect("parse update");
        let mut state = WorkingMemoryState::default();
        let aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);
        state.apply_update(
            &update,
            EventId::new(10),
            &aud,
            Taint::Trusted,
            Time::from_millis(1_000),
        );

        assert_eq!(
            state.active_goal.as_deref(),
            Some("Implement track 2 working memory")
        );
        assert_eq!(state.constraints.len(), 2);
        assert_eq!(state.plan_steps.len(), 3);
        assert_eq!(state.plan_steps[0].status, PlanStepStatus::Done);
        assert_eq!(state.plan_steps[1].status, PlanStepStatus::InProgress);
        assert_eq!(state.plan_steps[2].status, PlanStepStatus::Pending);
        assert_eq!(
            state.touched_artifacts[0].path,
            "crates/core/src/working_memory.rs"
        );
        assert_eq!(
            state.verification_state[0].status,
            VerificationStatus::Failed
        );
        assert_eq!(
            state.verification_state[0].error_trace.as_deref(),
            Some("assertion failed at line 42")
        );
        assert_eq!(state.decisions.len(), 1);
        assert_eq!(state.revision, 1);

        // Re-running cargo test passes and replaces previous verification entry in place.
        let update2 = parse_working_memory_update_json(
            br#"{"verification_state":[{"command":"cargo test -p monoharness-core","status":"passed","summary":"121 passed"}]}"#,
        )
        .expect("parse update 2");
        state.apply_update(
            &update2,
            EventId::new(11),
            &aud,
            Taint::Trusted,
            Time::from_millis(2_000),
        );
        assert_eq!(state.verification_state.len(), 1);
        assert_eq!(
            state.verification_state[0].status,
            VerificationStatus::Passed
        );
        assert_eq!(state.verification_state[0].error_trace, None);
        assert_eq!(state.revision, 2);
    }

    #[test]
    fn receipt_extraction_captures_touched_files_and_verification_errors() {
        let edit_up = extract_working_memory_update_from_receipt(
            &CapabilityId::new("workspace.edit"),
            br#"{"path":"crates/reason/src/render.rs","symbol":"render_context_plan_for_purpose"}"#,
            ReceiptOutcome::Done,
            None,
            Some("edited 12 lines"),
            Some("Fix render prompt"),
            Time::from_millis(500),
        )
        .expect("artifact update");
        assert_eq!(edit_up.active_goal.as_deref(), Some("Fix render prompt"));
        assert_eq!(edit_up.upsert_artifacts.len(), 1);
        assert_eq!(
            edit_up.upsert_artifacts[0].path,
            "crates/reason/src/render.rs"
        );
        assert_eq!(
            edit_up.upsert_artifacts[0].symbols,
            vec!["render_context_plan_for_purpose"]
        );

        let test_up = extract_working_memory_update_from_receipt(
            &CapabilityId::new("shell.exec"),
            br#"{"command":"cargo test -p monoharness-reason"}"#,
            ReceiptOutcome::Done,
            None,
            Some("{\"exit_code\":101,\"stderr\":\"error[E0425]: cannot find value foo\\ntest result: FAILED\"}"),
            None,
            Time::from_millis(900),
        )
        .expect("verification update");
        assert_eq!(test_up.upsert_verifications.len(), 1);
        assert_eq!(
            test_up.upsert_verifications[0].status,
            VerificationStatus::Failed
        );
        assert!(
            test_up.upsert_verifications[0]
                .error_trace
                .as_deref()
                .is_some_and(|e| e.contains("error[E0425]"))
        );
    }

    #[test]
    fn capability_classifiers_distinguish_workspace_and_web_namespaces() {
        assert!(is_workspace_or_shell_capability("workspace.read"));
        assert!(is_workspace_or_shell_capability("fs.write"));
        assert!(is_workspace_or_shell_capability("shell.exec"));
        assert!(is_workspace_or_shell_capability("exec.run"));
        assert!(!is_workspace_or_shell_capability("chat.speak"));
        assert!(!is_workspace_or_shell_capability("web.search"));

        assert!(is_web_or_mcp_capability("web.search"));
        assert!(is_web_or_mcp_capability("search.docs"));
        assert!(is_web_or_mcp_capability("mcp.context7.query"));
        assert!(!is_web_or_mcp_capability("workspace.search"));
        assert!(!is_web_or_mcp_capability("memory.recall"));
    }
}
