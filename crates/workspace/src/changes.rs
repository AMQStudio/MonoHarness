//! Per-task reversible file changes, content-addressed history store,
//! incremental `.gitignore`-aware shell folder diffing, atomic restore/reapply,
//! and cross-assistant single-writer folder locking.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::waist2_io::sha256_hex;

/// Default maximum content-addressed restore history per assistant (500 MiB).
pub const DEFAULT_HISTORY_MAX_BYTES: u64 = 500 * 1024 * 1024;

/// Maximum files whose contents a single folder snapshot caches.
pub const MAX_SNAPSHOT_FILES: usize = 20_000;

const CHANGES_DIR: &str = "changes";
const BLOBS_DIR: &str = "blobs";
const INDEX_FILE: &str = "index.json";
const JOURNAL_FILE: &str = "journal.json";
const DEFAULT_LOCK_WAIT: Duration = Duration::from_millis(250);
const DEFAULT_IGNORE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "__pycache__",
    "dist",
    "build",
];

/// At the top of a folder these belong to the harness or to programs, never to the person.
const PROGRAM_DIRS: &[&str] = &[".git", ".artifacts", ".local", ".cache", ".npm"];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// High-level change category reported by `GET /api/tasks/{id}/changes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Created,
    Changed,
    Deleted,
    Moved,
}

/// Lifecycle state of a task's recorded change set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    Applied,
    Restored,
    Partial,
}

/// Metadata + optional content hash for one file state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSnapshot {
    pub sha256: String,
    pub size: u64,
    pub mtime_ms: u64,
    #[serde(default)]
    pub mode: u32,
    #[serde(default)]
    pub ino: u64,
    /// `true` when bytes are stored in the content-addressed blob store.
    pub stored: bool,
}

/// Single file change entry within a task's change set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Canonical folder root owning `path` (and `from_path`, if any).
    pub root: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_path: Option<String>,
    pub kind: ChangeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<FileSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<FileSnapshot>,
    pub restorable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Persisted change set for one task (turn or longer work unit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChangeSet {
    pub task_id: String,
    pub actor_key: String,
    pub files: Vec<FileChange>,
    pub state: ChangeState,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Lightweight directory metadata snapshot entry captured before a shell command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryMeta {
    pub size: u64,
    pub mtime_ms: u64,
    pub mode: u32,
    pub ino: u64,
    pub sha256: Option<String>,
    pub stored: bool,
}

/// Captured pre-command state of a folder (skipping symlinks & ignored paths).
#[derive(Debug, Clone)]
pub struct DirSnapshot {
    pub root: PathBuf,
    pub entries: BTreeMap<String, DirEntryMeta>,
}

/// Crash/partial recovery journal written atomically before multi-file restore/reapply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingJournal {
    task_id: String,
    direction: String,
    total: usize,
    completed: Vec<String>,
    remaining: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ChangesIndex {
    sets: Vec<TaskChangeSet>,
}

/// Typed error returned by [`ChangesStore`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeError {
    NotFound(String),
    Conflict {
        conflicts: Vec<String>,
    },
    StillRunning,
    FolderBusy(String),
    NotRestorable(String),
    PathRejected(String),
    PartialCrash {
        completed: Vec<String>,
        remaining: Vec<String>,
        state: ChangeState,
        message: String,
    },
    Io(String),
}

impl ChangeError {
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::NotFound(msg) => json!({ "error": "not_found", "message": msg }),
            Self::Conflict { conflicts } => json!({ "error": "conflict", "conflicts": conflicts }),
            Self::StillRunning => json!({ "error": "still_running" }),
            Self::FolderBusy(msg) => json!({ "error": "folder_busy", "message": msg }),
            Self::NotRestorable(msg) => json!({ "error": "not_restorable", "message": msg }),
            Self::PathRejected(msg) => json!({ "error": "path_rejected", "message": msg }),
            Self::PartialCrash {
                completed,
                remaining,
                state,
                message,
            } => json!({
                "error": "partial_restore",
                "state": state,
                "completed": completed,
                "remaining": remaining,
                "message": message,
            }),
            Self::Io(msg) => json!({ "error": "io_error", "message": msg }),
        }
    }
}

#[derive(Debug, Default)]
struct CachedState {
    snapshots: BTreeMap<String, BTreeMap<String, DirEntryMeta>>,
    running_tasks: BTreeMap<String, usize>,
    in_flight_blobs: BTreeMap<String, usize>,
}

/// Content-addressed per-assistant change history store with serialized index I/O
/// and incremental per-folder snapshot caching.
#[derive(Debug, Clone)]
pub struct ChangesStore {
    root_dir: PathBuf,
    lock_root: PathBuf,
    history_max_bytes: u64,
    max_file_bytes: u64,
    io_lock: Arc<Mutex<()>>,
    cached: Arc<Mutex<CachedState>>,
    last_snapshot_reads: Arc<AtomicU64>,
}

impl ChangesStore {
    #[must_use]
    pub fn new(state_dir: &Path, history_max_bytes: u64, max_file_bytes: u64) -> Self {
        let lock_root = state_dir
            .parent()
            .map_or_else(|| state_dir.to_path_buf(), Path::to_path_buf);
        Self {
            root_dir: state_dir.join(CHANGES_DIR),
            lock_root,
            history_max_bytes,
            max_file_bytes,
            io_lock: Arc::new(Mutex::new(())),
            cached: Arc::new(Mutex::new(CachedState::default())),
            last_snapshot_reads: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Number of files actually read from disk during the most recent [`Self::snapshot_dir`].
    #[must_use]
    pub fn last_snapshot_reads(&self) -> u64 {
        self.last_snapshot_reads.load(Ordering::Relaxed)
    }

    fn blobs_dir(&self) -> PathBuf {
        self.root_dir.join(BLOBS_DIR)
    }

    fn index_path(&self) -> PathBuf {
        self.root_dir.join(INDEX_FILE)
    }

    fn journal_path(&self) -> PathBuf {
        self.root_dir.join(JOURNAL_FILE)
    }

    fn blob_path(&self, sha: &str) -> PathBuf {
        let prefix = if sha.len() >= 2 { &sha[..2] } else { "00" };
        self.blobs_dir().join(prefix).join(sha)
    }

    fn ensure_private_dirs(&self) -> Result<(), ChangeError> {
        ensure_dir_0700(&self.root_dir)?;
        ensure_dir_0700(&self.blobs_dir())?;
        Ok(())
    }

    fn load_index(&self) -> ChangesIndex {
        fs::read_to_string(self.index_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_index(&self, index: &ChangesIndex) -> Result<(), ChangeError> {
        self.ensure_private_dirs()?;
        let data = serde_json::to_vec_pretty(index).map_err(|e| ChangeError::Io(e.to_string()))?;
        write_atomic_raw(&self.index_path(), &data, Some(0o600), true)
    }

    fn read_journal(&self) -> Option<PendingJournal> {
        fs::read_to_string(self.journal_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
    }

    fn write_journal(&self, journal: &PendingJournal) -> Result<(), ChangeError> {
        self.ensure_private_dirs()?;
        let data = serde_json::to_vec(journal).map_err(|e| ChangeError::Io(e.to_string()))?;
        write_atomic_raw(&self.journal_path(), &data, Some(0o600), true)
    }

    fn clear_journal(&self) {
        let _ = fs::remove_file(self.journal_path());
    }

    /// Reconciles an unfinished `journal.json` left by a crashed process into `index.json`.
    fn recover_journal_locked(&self, index: &mut ChangesIndex) {
        let Some(journal) = self.read_journal() else {
            return;
        };
        if let Some(set) = index.sets.iter_mut().find(|s| s.task_id == journal.task_id) {
            set.state = ChangeState::Partial;
            set.last_error = Some(format!(
                "{} interrupted after {} of {} file(s); retry to finish",
                journal.direction,
                journal.completed.len(),
                journal.total
            ));
            let _ = self.save_index(index);
        }
        self.clear_journal();
    }

    /// Writes a content-addressed blob with mode `0o600` and NO fsync (index keeps fsync).
    fn store_blob(&self, bytes: &[u8]) -> Result<(String, bool), ChangeError> {
        let sha = sha256_hex(bytes);
        if (bytes.len() as u64) > self.max_file_bytes {
            return Ok((sha, false));
        }
        self.ensure_private_dirs()?;
        let path = self.blob_path(&sha);
        if path.is_file() {
            return Ok((sha, true));
        }
        if let Some(parent) = path.parent() {
            ensure_dir_0700(parent)?;
        }
        write_atomic_raw(&path, bytes, Some(0o600), false)?;
        Ok((sha, true))
    }

    fn read_blob(&self, sha: &str) -> Result<Vec<u8>, ChangeError> {
        fs::read(self.blob_path(sha))
            .map_err(|e| ChangeError::NotRestorable(format!("missing backup blob {sha}: {e}")))
    }

    /// Increments or decrements the active shell-command count for `task_id`.
    pub fn mark_running(&self, task_id: &str, running: bool) {
        let mut st = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        if running {
            *st.running_tasks.entry(task_id.to_owned()).or_insert(0) += 1;
        } else if let Some(count) = st.running_tasks.get_mut(task_id) {
            if *count <= 1 {
                st.running_tasks.remove(task_id);
            } else {
                *count -= 1;
            }
        }
    }

    fn is_running(&self, task_id: &str) -> bool {
        let st = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        st.running_tasks.get(task_id).copied().unwrap_or(0) > 0
    }

    /// Preflight check for approval prompts: tells the caller before modifying a file
    /// whether its prior contents fit inside the restore limit.
    #[must_use]
    pub fn preflight(&self, target: &Path) -> Value {
        let Ok(meta) = fs::symlink_metadata(target) else {
            return json!({ "restorable": true, "size": 0, "limit": self.max_file_bytes });
        };
        if meta.file_type().is_symlink() {
            return json!({
                "restorable": false,
                "size": meta.len(),
                "limit": self.max_file_bytes,
                "reason": "symlinks are never followed or restored"
            });
        }
        let size = meta.len();
        if size > self.max_file_bytes {
            return json!({
                "restorable": false,
                "size": size,
                "limit": self.max_file_bytes,
                "reason": format!(
                    "file is {size} bytes, exceeding restore limit of {} bytes; it cannot be restored after this change",
                    self.max_file_bytes
                )
            });
        }
        json!({ "restorable": true, "size": size, "limit": self.max_file_bytes })
    }

    /// Captures the prior/post snapshot of `target` for a file mutation.
    pub fn capture_file(&self, target: &Path) -> Result<Option<FileSnapshot>, ChangeError> {
        let meta = match fs::symlink_metadata(target) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ChangeError::Io(e.to_string())),
        };
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Ok(None);
        }
        let size = meta.len();
        let mtime_ms = metadata_mtime_ms(&meta);
        let mode = metadata_mode(&meta);
        let ino = metadata_ino(&meta);
        if size > self.max_file_bytes {
            return Ok(Some(FileSnapshot {
                sha256: String::new(),
                size,
                mtime_ms,
                mode,
                ino,
                stored: false,
            }));
        }
        let bytes = fs::read(target).map_err(|e| ChangeError::Io(e.to_string()))?;
        let (sha, stored) = self.store_blob(&bytes)?;
        if stored && !sha.is_empty() {
            let mut st = self.cached.lock().unwrap_or_else(|e| e.into_inner());
            *st.in_flight_blobs.entry(sha.clone()).or_insert(0) += 1;
        }
        Ok(Some(FileSnapshot {
            sha256: sha,
            size: bytes.len() as u64,
            mtime_ms,
            mode,
            ino,
            stored,
        }))
    }

    /// Records one file mutation into `task_id`'s change set under `io_lock` and enforces limits.
    #[allow(clippy::too_many_arguments)]
    pub fn record_change(
        &self,
        task_id: &str,
        actor_key: &str,
        root: &Path,
        rel_path: &str,
        from_path: Option<&str>,
        kind: ChangeKind,
        before: Option<FileSnapshot>,
        after: Option<FileSnapshot>,
        now_ms: u64,
    ) -> Result<(), ChangeError> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut index = self.load_index();
        self.recover_journal_locked(&mut index);
        let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let release_shas: Vec<String> = [before.as_ref(), after.as_ref()]
            .into_iter()
            .flatten()
            .filter(|s| s.stored && !s.sha256.is_empty())
            .map(|s| s.sha256.clone())
            .collect();
        let entry = build_file_change(
            canonical_root.display().to_string(),
            rel_path,
            from_path,
            kind,
            before,
            after,
        );
        merge_file_change(&mut index, task_id, actor_key, entry, now_ms);
        if !release_shas.is_empty() {
            let mut st = self.cached.lock().unwrap_or_else(|e| e.into_inner());
            for sha in release_shas {
                if let Some(cnt) = st.in_flight_blobs.get_mut(&sha) {
                    if *cnt <= 1 {
                        st.in_flight_blobs.remove(&sha);
                    } else {
                        *cnt -= 1;
                    }
                }
            }
        }
        self.gc_and_evict_locked(&mut index);
        self.save_index(&index)
    }

    /// Incrementally snapshots `root`: unchanged files (same `size`, `mtime_ms`, `mode`, `ino`)
    /// reuse cached hashes without being read again. Snapshot blobs are capped at half of
    /// `history_max_bytes` and `MAX_SNAPSHOT_FILES` files.
    pub fn snapshot_dir(&self, root: &Path) -> Result<DirSnapshot, ChangeError> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_private_dirs()?;
        let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let root_key = canonical_root.display().to_string();
        let prev_entries = self
            .cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshots
            .get(&root_key)
            .cloned()
            .unwrap_or_default();

        let has_root_gitignore = canonical_root.join(".gitignore").is_file();
        let mut rules_stack = Vec::new();
        load_dir_ignore_rules(&canonical_root, "", &mut rules_stack);

        let snap_budget = self.history_max_bytes / 2;
        let mut snap_used: u64 = 0;
        let mut files_read: u64 = 0;
        let mut entries = BTreeMap::new();
        walk_dir_incremental(
            &canonical_root,
            &canonical_root,
            &rules_stack,
            !has_root_gitignore,
            &prev_entries,
            self,
            snap_budget,
            &mut snap_used,
            &mut files_read,
            &mut entries,
        )?;
        self.last_snapshot_reads
            .store(files_read, Ordering::Relaxed);

        self.cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshots
            .insert(root_key, entries.clone());

        let mut index = self.load_index();
        self.gc_and_evict_locked(&mut index);

        Ok(DirSnapshot {
            root: canonical_root,
            entries,
        })
    }

    /// Compares `before` with the folder's current state (metadata first, then content hash),
    /// detects moved files by matching deleted+created SHA-256 pairs, and records the diff.
    pub fn record_shell_diff(
        &self,
        task_id: &str,
        actor_key: &str,
        before: &DirSnapshot,
        now_ms: u64,
    ) -> Result<usize, ChangeError> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let has_root_gitignore = before.root.join(".gitignore").is_file();
        let mut rules_stack = Vec::new();
        load_dir_ignore_rules(&before.root, "", &mut rules_stack);

        let mut after_meta = BTreeMap::new();
        walk_dir_meta(
            &before.root,
            &before.root,
            &rules_stack,
            !has_root_gitignore,
            &mut after_meta,
        )?;

        let root_str = before.root.display().to_string();
        let mut created: Vec<(String, FileSnapshot)> = Vec::new();
        let mut deleted: Vec<(String, FileSnapshot)> = Vec::new();
        let mut changed: Vec<FileChange> = Vec::new();

        for (rel, prev) in &before.entries {
            match after_meta.get(rel) {
                None => {
                    deleted.push((
                        rel.clone(),
                        FileSnapshot {
                            sha256: prev.sha256.clone().unwrap_or_default(),
                            size: prev.size,
                            mtime_ms: prev.mtime_ms,
                            mode: prev.mode,
                            ino: prev.ino,
                            stored: prev.stored,
                        },
                    ));
                }
                Some(curr) => {
                    if prev.size == curr.size
                        && prev.mtime_ms == curr.mtime_ms
                        && prev.mode == curr.mode
                        && prev.ino == curr.ino
                    {
                        continue;
                    }
                    let target = before.root.join(rel);
                    if let Some(after_s) = self.capture_file(&target)? {
                        let same_content = prev.sha256.as_deref() == Some(after_s.sha256.as_str())
                            && !after_s.sha256.is_empty()
                            && prev.size == after_s.size
                            && prev.mode == after_s.mode;
                        if same_content {
                            continue;
                        }
                        let before_snap = FileSnapshot {
                            sha256: prev.sha256.clone().unwrap_or_default(),
                            size: prev.size,
                            mtime_ms: prev.mtime_ms,
                            mode: prev.mode,
                            ino: prev.ino,
                            stored: prev.stored,
                        };
                        changed.push(build_file_change(
                            root_str.clone(),
                            rel,
                            None,
                            ChangeKind::Changed,
                            Some(before_snap),
                            Some(after_s),
                        ));
                    }
                }
            }
        }

        for rel in after_meta.keys() {
            if !before.entries.contains_key(rel) {
                let target = before.root.join(rel);
                if let Some(after_s) = self.capture_file(&target)? {
                    created.push((rel.clone(), after_s));
                }
            }
        }

        // Update cached snapshot with the latest observed state.
        let mut next_cache = before.entries.clone();
        for (rel, _) in &deleted {
            next_cache.remove(rel);
        }
        for c in &changed {
            if let Some(a) = &c.after {
                next_cache.insert(
                    c.path.clone(),
                    DirEntryMeta {
                        size: a.size,
                        mtime_ms: a.mtime_ms,
                        mode: a.mode,
                        ino: a.ino,
                        sha256: (!a.sha256.is_empty()).then_some(a.sha256.clone()),
                        stored: a.stored,
                    },
                );
            }
        }
        for (rel, a) in &created {
            next_cache.insert(
                rel.clone(),
                DirEntryMeta {
                    size: a.size,
                    mtime_ms: a.mtime_ms,
                    mode: a.mode,
                    ino: a.ino,
                    sha256: (!a.sha256.is_empty()).then_some(a.sha256.clone()),
                    stored: a.stored,
                },
            );
        }
        self.cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshots
            .insert(root_str.clone(), next_cache);

        // Pair unique deleted + created entries with identical content hash as `moved`.
        let mut matched_del = BTreeSet::new();
        let mut matched_cre = BTreeSet::new();
        let mut all_changes = changed;
        for (di, (del_path, del_snap)) in deleted.iter().enumerate() {
            if del_snap.sha256.is_empty() {
                continue;
            }
            let candidates: Vec<usize> = created
                .iter()
                .enumerate()
                .filter(|(ci, (_, cre_snap))| {
                    !matched_cre.contains(ci)
                        && cre_snap.sha256 == del_snap.sha256
                        && cre_snap.size == del_snap.size
                })
                .map(|(ci, _)| ci)
                .collect();
            if candidates.len() == 1 {
                let ci = candidates[0];
                matched_del.insert(di);
                matched_cre.insert(ci);
                let (cre_path, cre_snap) = &created[ci];
                all_changes.push(build_file_change(
                    root_str.clone(),
                    cre_path,
                    Some(del_path),
                    ChangeKind::Moved,
                    Some(del_snap.clone()),
                    Some(cre_snap.clone()),
                ));
            }
        }

        for (di, (del_path, del_snap)) in deleted.into_iter().enumerate() {
            if matched_del.contains(&di) {
                continue;
            }
            all_changes.push(build_file_change(
                root_str.clone(),
                &del_path,
                None,
                ChangeKind::Deleted,
                Some(del_snap),
                None,
            ));
        }
        for (ci, (cre_path, cre_snap)) in created.into_iter().enumerate() {
            if matched_cre.contains(&ci) {
                continue;
            }
            all_changes.push(build_file_change(
                root_str.clone(),
                &cre_path,
                None,
                ChangeKind::Created,
                None,
                Some(cre_snap),
            ));
        }

        let count = all_changes.len();
        let mut index = self.load_index();
        self.recover_journal_locked(&mut index);
        if count > 0 {
            for entry in all_changes {
                merge_file_change(&mut index, task_id, actor_key, entry, now_ms);
            }
            self.gc_and_evict_locked(&mut index);
            self.save_index(&index)?;
        } else {
            self.gc_and_evict_locked(&mut index);
        }
        Ok(count)
    }

    /// Returns the API summary JSON matching `GET /api/tasks/{id}/changes`.
    pub fn describe(&self, task_id: &str) -> Result<Value, ChangeError> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut index = self.load_index();
        self.recover_journal_locked(&mut index);
        let running = self.is_running(task_id);
        let Some(set) = index.sets.iter().find(|s| s.task_id == task_id) else {
            if running {
                return Ok(json!({
                    "task_id": task_id,
                    "summary": "Command running",
                    "files": [],
                    "restored": false,
                    "running": true,
                    "state": ChangeState::Applied,
                    "last_error": Value::Null,
                }));
            }
            return Err(ChangeError::NotFound(format!(
                "no recorded changes for task '{task_id}'"
            )));
        };
        Ok(format_describe(set, running))
    }

    /// Reverts all restorable changes in `task_id` back to `before` (reversible via [`Self::reapply`]).
    pub fn restore(
        &self,
        task_id: &str,
        force: &[String],
        now_ms: u64,
    ) -> Result<Value, ChangeError> {
        self.apply_direction(task_id, true, force, now_ms)
    }

    /// Reapplies a previously restored `task_id` change set back to `after`.
    pub fn reapply(
        &self,
        task_id: &str,
        force: &[String],
        now_ms: u64,
    ) -> Result<Value, ChangeError> {
        self.apply_direction(task_id, false, force, now_ms)
    }

    fn apply_direction(
        &self,
        task_id: &str,
        is_restore: bool,
        force: &[String],
        now_ms: u64,
    ) -> Result<Value, ChangeError> {
        if self.is_running(task_id) {
            return Err(ChangeError::StillRunning);
        }

        // First read the set's unique roots under io_lock, then acquire folder locks in sorted order.
        let roots: BTreeSet<PathBuf> = {
            let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut index = self.load_index();
            self.recover_journal_locked(&mut index);
            let set = index
                .sets
                .iter()
                .find(|s| s.task_id == task_id)
                .ok_or_else(|| {
                    ChangeError::NotFound(format!("no recorded changes for task '{task_id}'"))
                })?;
            set.files.iter().map(|f| PathBuf::from(&f.root)).collect()
        };
        let mut _folder_guards = Vec::with_capacity(roots.len());
        for root in &roots {
            let guard = acquire_folder_write_lock(&self.lock_root, root)
                .map_err(ChangeError::FolderBusy)?;
            _folder_guards.push(guard);
        }

        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_running(task_id) {
            return Err(ChangeError::StillRunning);
        }
        let mut index = self.load_index();
        self.recover_journal_locked(&mut index);
        let pos = index
            .sets
            .iter()
            .position(|s| s.task_id == task_id)
            .ok_or_else(|| {
                ChangeError::NotFound(format!("no recorded changes for task '{task_id}'"))
            })?;
        let set = index.sets[pos].clone();
        let target_state = if is_restore {
            ChangeState::Restored
        } else {
            ChangeState::Applied
        };
        if set.state == target_state && set.last_error.is_none() {
            let mut out = format_describe(&set, false);
            out["restored"] = json!([]);
            out["skipped"] = json!([]);
            return Ok(out);
        }

        let force_set: BTreeSet<String> = force.iter().map(|s| normalize_rel(s)).collect();
        let direction = if is_restore { "restore" } else { "reapply" };

        // Phase 1: check conflicts, symlinks, skippable files, and preload ALL needed blobs.
        struct PlannedOp {
            file: FileChange,
            dest: PathBuf,
            from_path: Option<PathBuf>,
            already_done: bool,
            bytes: Option<Vec<u8>>,
            mode: Option<u32>,
        }
        let mut conflicts = Vec::new();
        let mut skipped: Vec<Value> = Vec::new();
        let mut ops: Vec<PlannedOp> = Vec::new();

        for f in &set.files {
            let forced = force_set.contains(&f.path)
                || f.from_path
                    .as_deref()
                    .is_some_and(|fp| force_set.contains(fp));
            let root = PathBuf::from(&f.root);
            let dest = match safe_join_no_symlink(&root, &f.path) {
                Ok(p) => p,
                Err(e) => {
                    skipped.push(json!({ "path": f.path, "reason": e.to_json()["message"] }));
                    continue;
                }
            };
            let from_abs = if let Some(from_rel) = &f.from_path {
                match safe_join_no_symlink(&root, from_rel) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        skipped.push(json!({ "path": f.path, "reason": e.to_json()["message"] }));
                        continue;
                    }
                }
            } else {
                None
            };

            // Oversized Created file can be undone by deleting it when size+mtime still match.
            let oversized_created_undo = is_restore
                && f.kind == ChangeKind::Created
                && f.before.is_none()
                && f.after.as_ref().is_some_and(|a| !a.stored);

            if !f.restorable && !oversized_created_undo {
                skipped.push(json!({
                    "path": f.path,
                    "reason": f.reason.as_deref().unwrap_or("backup content unavailable"),
                }));
                continue;
            }

            let expected_snap = if is_restore { &f.after } else { &f.before };
            let target_snap = if is_restore { &f.before } else { &f.after };

            // Check if already at target state (idempotent retry after partial failure/crash).
            let already_done = if f.kind == ChangeKind::Moved
                && let Some(ref fp) = from_abs
            {
                if is_restore {
                    !dest.exists() && matches_snapshot_or_meta(fp, f.before.as_ref())
                } else {
                    !fp.exists() && matches_snapshot_or_meta(&dest, f.after.as_ref())
                }
            } else if oversized_created_undo {
                !dest.exists()
            } else {
                matches_snapshot_or_meta(&dest, target_snap.as_ref())
            };

            if already_done {
                ops.push(PlannedOp {
                    file: f.clone(),
                    dest,
                    from_path: from_abs,
                    already_done: true,
                    bytes: None,
                    mode: None,
                });
                continue;
            }

            // Conflict checks (BOTH paths checked for moves).
            if !forced {
                if oversized_created_undo {
                    if !matches_size_mtime(&dest, f.after.as_ref()) {
                        conflicts.push(f.path.clone());
                        continue;
                    }
                } else if f.kind == ChangeKind::Moved
                    && let Some(ref fp) = from_abs
                {
                    let (src_cur, dst_must_be_absent) =
                        if is_restore { (&dest, fp) } else { (fp, &dest) };
                    if !matches_snapshot_or_meta(src_cur, expected_snap.as_ref())
                        || dst_must_be_absent.exists()
                    {
                        conflicts.push(f.path.clone());
                        continue;
                    }
                } else if !matches_snapshot_or_meta(&dest, expected_snap.as_ref()) {
                    conflicts.push(f.path.clone());
                    continue;
                }
            }

            // Preload needed bytes BEFORE writing any file.
            let (bytes, mode) = if oversized_created_undo {
                (None, None)
            } else if let Some(snap) = target_snap {
                if snap.sha256.is_empty() || !snap.stored {
                    skipped.push(json!({
                        "path": f.path,
                        "reason": "backup content unavailable",
                    }));
                    continue;
                }
                match self.read_blob(&snap.sha256) {
                    Ok(b) => (Some(b), (snap.mode != 0).then_some(snap.mode)),
                    Err(_) => {
                        skipped.push(json!({
                            "path": f.path,
                            "reason": "backup content missing",
                        }));
                        continue;
                    }
                }
            } else {
                (None, None)
            };

            ops.push(PlannedOp {
                file: f.clone(),
                dest,
                from_path: from_abs,
                already_done: false,
                bytes,
                mode,
            });
        }

        if !conflicts.is_empty() {
            return Err(ChangeError::Conflict { conflicts });
        }

        // Phase 2: write journal, apply each file atomically, record Partial on any real error.
        let total = ops.len();
        let all_paths: Vec<String> = ops.iter().map(|o| o.file.path.clone()).collect();
        let mut completed: Vec<String> = Vec::new();
        self.write_journal(&PendingJournal {
            task_id: task_id.to_owned(),
            direction: direction.to_owned(),
            total,
            completed: Vec::new(),
            remaining: all_paths.clone(),
        })?;

        for (idx, op) in ops.iter().enumerate() {
            if !op.already_done {
                let apply_res = if op.file.kind == ChangeKind::Moved
                    && let Some(ref fp) = op.from_path
                {
                    let (write_to, remove_from) = if is_restore {
                        (fp, &op.dest)
                    } else {
                        (&op.dest, fp)
                    };
                    match &op.bytes {
                        Some(bytes) => {
                            write_atomic_raw(write_to, bytes, op.mode, true).and_then(|()| {
                                if remove_from.exists() {
                                    fs::remove_file(remove_from)
                                        .map_err(|e| ChangeError::Io(e.to_string()))
                                } else {
                                    Ok(())
                                }
                            })
                        }
                        None => Ok(()),
                    }
                } else {
                    match &op.bytes {
                        None => {
                            if op.dest.exists() {
                                fs::remove_file(&op.dest)
                                    .map_err(|e| ChangeError::Io(e.to_string()))
                            } else {
                                Ok(())
                            }
                        }
                        Some(bytes) => write_atomic_raw(&op.dest, bytes, op.mode, true),
                    }
                };

                if let Err(err) = apply_res {
                    let remaining: Vec<String> =
                        ops[idx..].iter().map(|o| o.file.path.clone()).collect();
                    let msg = format!(
                        "{direction} failed at '{}': {}",
                        op.file.path,
                        err.to_json()["message"].as_str().unwrap_or("io error")
                    );
                    index.sets[pos].state = ChangeState::Partial;
                    index.sets[pos].updated_at_ms = now_ms;
                    index.sets[pos].last_error = Some(msg.clone());
                    let _ = self.save_index(&index);
                    let _ = self.write_journal(&PendingJournal {
                        task_id: task_id.to_owned(),
                        direction: direction.to_owned(),
                        total,
                        completed: completed.clone(),
                        remaining: remaining.clone(),
                    });
                    return Err(ChangeError::PartialCrash {
                        completed,
                        remaining,
                        state: ChangeState::Partial,
                        message: msg,
                    });
                }
            }

            completed.push(op.file.path.clone());
            let remaining: Vec<String> =
                ops[idx + 1..].iter().map(|o| o.file.path.clone()).collect();
            let _ = self.write_journal(&PendingJournal {
                task_id: task_id.to_owned(),
                direction: direction.to_owned(),
                total,
                completed: completed.clone(),
                remaining,
            });
        }

        index.sets[pos].state = target_state;
        index.sets[pos].updated_at_ms = now_ms;
        index.sets[pos].last_error = None;
        self.save_index(&index)?;
        self.clear_journal();

        let mut out = format_describe(&index.sets[pos], false);
        out["restored"] = json!(completed);
        out["skipped"] = Value::Array(skipped);
        Ok(out)
    }

    /// Garbage-collects orphan blobs not referenced by any change set or cached snapshot,
    /// then evicts oldest change sets until total bytes on disk under `blobs/` <= `history_max_bytes`.
    fn gc_and_evict_locked(&self, index: &mut ChangesIndex) {
        let mut ref_counts: BTreeMap<String, usize> = BTreeMap::new();
        for set in &index.sets {
            for f in &set.files {
                for snap in [f.before.as_ref(), f.after.as_ref()].into_iter().flatten() {
                    if snap.stored && !snap.sha256.is_empty() {
                        *ref_counts.entry(snap.sha256.clone()).or_insert(0) += 1;
                    }
                }
            }
        }
        let (snap_refs, in_flight_refs): (BTreeSet<String>, BTreeSet<String>) = {
            let st = self.cached.lock().unwrap_or_else(|e| e.into_inner());
            let snaps = st
                .snapshots
                .values()
                .flat_map(|m| m.values())
                .filter_map(|e| e.stored.then(|| e.sha256.clone()).flatten())
                .collect();
            let inflight = st.in_flight_blobs.keys().cloned().collect();
            (snaps, inflight)
        };

        // Count EVERY file on disk inside blobs/ and delete unreferenced orphans.
        let mut disk_blobs: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
        collect_blob_files(&self.blobs_dir(), &mut disk_blobs);

        let mut total_bytes: u64 = 0;
        for (sha, (path, sz)) in disk_blobs {
            let referenced = ref_counts.contains_key(&sha)
                || snap_refs.contains(&sha)
                || in_flight_refs.contains(&sha);
            if !referenced {
                let _ = fs::remove_file(path);
            } else {
                total_bytes = total_bytes.saturating_add(sz);
            }
        }

        if total_bytes <= self.history_max_bytes {
            return;
        }
        for set in &mut index.sets {
            if total_bytes <= self.history_max_bytes {
                break;
            }
            for f in &mut set.files {
                for snap in [f.before.as_mut(), f.after.as_mut()].into_iter().flatten() {
                    if !snap.stored || snap.sha256.is_empty() {
                        continue;
                    }
                    let count = ref_counts.entry(snap.sha256.clone()).or_insert(0);
                    if *count <= 1 {
                        if !snap_refs.contains(&snap.sha256) {
                            let p = self.blob_path(&snap.sha256);
                            let sz = fs::metadata(&p).map_or(0, |m| m.len());
                            let _ = fs::remove_file(p);
                            total_bytes = total_bytes.saturating_sub(sz);
                        }
                        ref_counts.remove(&snap.sha256);
                    } else {
                        *count -= 1;
                    }
                    snap.stored = false;
                }
                let oversized_created =
                    f.kind == ChangeKind::Created && f.before.is_none() && f.after.is_some();
                if !oversized_created {
                    f.restorable = false;
                    f.reason = Some("evicted by history size limit".to_owned());
                }
            }
        }
    }
}

fn build_file_change(
    root: String,
    rel_path: &str,
    from_path: Option<&str>,
    kind: ChangeKind,
    before: Option<FileSnapshot>,
    after: Option<FileSnapshot>,
) -> FileChange {
    let oversized_created = kind == ChangeKind::Created && before.is_none() && after.is_some();
    let restorable = if oversized_created {
        true
    } else {
        match (&before, &after) {
            (Some(b), _) if !b.stored => false,
            (_, Some(a)) if !a.stored => false,
            _ => true,
        }
    };
    let reason = if !restorable {
        Some("file exceeds restore size limit".to_owned())
    } else {
        None
    };
    FileChange {
        root,
        path: normalize_rel(rel_path),
        from_path: from_path.map(normalize_rel),
        kind,
        before,
        after,
        restorable,
        reason,
    }
}

fn format_describe(set: &TaskChangeSet, running: bool) -> Value {
    let files: Vec<Value> = set
        .files
        .iter()
        .map(|f| {
            let mut obj = json!({
                "root": f.root,
                "path": f.path,
                "kind": f.kind,
                "restorable": f.restorable,
            });
            if let Some(from) = &f.from_path {
                obj["from_path"] = Value::String(from.clone());
            }
            if let Some(reason) = &f.reason {
                obj["reason"] = Value::String(reason.clone());
            }
            obj
        })
        .collect();
    let summary = format!("{} file(s) changed", files.len());
    json!({
        "task_id": set.task_id,
        "summary": summary,
        "files": files,
        "restored": set.state == ChangeState::Restored,
        "running": running,
        "state": set.state,
        "last_error": set.last_error,
    })
}

fn merge_file_change(
    index: &mut ChangesIndex,
    task_id: &str,
    actor_key: &str,
    entry: FileChange,
    now_ms: u64,
) {
    let set = if let Some(s) = index.sets.iter_mut().find(|s| s.task_id == task_id) {
        s
    } else {
        index.sets.push(TaskChangeSet {
            task_id: task_id.to_owned(),
            actor_key: actor_key.to_owned(),
            files: Vec::new(),
            state: ChangeState::Applied,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            last_error: None,
        });
        index.sets.last_mut().expect("pushed")
    };
    if let Some(existing) = set
        .files
        .iter_mut()
        .find(|f| f.root == entry.root && f.path == entry.path)
    {
        existing.after = entry.after;
        existing.kind = match (&existing.before, &existing.after) {
            (None, Some(_)) => ChangeKind::Created,
            (Some(_), None) => ChangeKind::Deleted,
            _ => entry.kind,
        };
        if entry.from_path.is_some() {
            existing.from_path = entry.from_path;
        }
        existing.restorable = existing.restorable && entry.restorable;
        if existing.reason.is_none() {
            existing.reason = entry.reason;
        }
    } else {
        set.files.push(entry);
    }
    set.state = ChangeState::Applied;
    set.updated_at_ms = now_ms;
    set.last_error = None;
}

/// Advisory per-folder writer lock preventing concurrent mutations by two assistants
/// sharing the same folder. Reads never acquire this lock.
pub struct FolderWriteGuard {
    _file: File,
}

/// Acquires an exclusive advisory write lock for `folder` using a lockfile under `lock_root`.
pub fn acquire_folder_write_lock(
    lock_root: &Path,
    folder: &Path,
) -> Result<FolderWriteGuard, String> {
    let canonical = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    let key = sha256_hex(canonical.to_string_lossy().as_bytes());
    let dir = lock_root.join(".folder-locks");
    ensure_dir_0700(&dir)
        .map_err(|e| format!("failed to create folder lock dir: {:?}", e.to_json()))?;
    let lock_path = dir.join(format!("{key}.lock"));
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("failed to open folder lock: {e}"))?;
    let deadline = Instant::now() + DEFAULT_LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(FolderWriteGuard { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(
                        "this folder is currently being modified by another assistant; try again shortly"
                            .to_owned(),
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("folder write lock failed: {e}"));
            }
        }
    }
}

/// Normalizes relative paths to forward slashes with no leading `./`.
fn normalize_rel(raw: &str) -> String {
    raw.replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_owned()
}

/// Rejects absolute paths, `..`, and any symlink component along `root/rel`.
pub fn safe_join_no_symlink(root: &Path, rel: &str) -> Result<PathBuf, ChangeError> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| ChangeError::PathRejected(format!("invalid root: {e}")))?;
    let mut cur = canonical_root.clone();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                if let Ok(meta) = fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                {
                    return Err(ChangeError::PathRejected(format!(
                        "symlink refused: '{rel}'"
                    )));
                }
            }
            Component::CurDir => {}
            _ => {
                return Err(ChangeError::PathRejected(format!(
                    "path outside folder refused: '{rel}'"
                )));
            }
        }
    }
    if !cur.starts_with(&canonical_root) {
        return Err(ChangeError::PathRejected(format!(
            "path outside folder refused: '{rel}'"
        )));
    }
    Ok(cur)
}

fn matches_size_mtime(path: &Path, expected: Option<&FileSnapshot>) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return expected.is_none(),
        Err(_) => return false,
    };
    let Some(exp) = expected else {
        return false;
    };
    if meta.file_type().is_symlink() || meta.is_dir() {
        return false;
    }
    meta.len() == exp.size && metadata_mtime_ms(&meta) == exp.mtime_ms
}

fn matches_snapshot_or_meta(path: &Path, expected: Option<&FileSnapshot>) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return expected.is_none(),
        Err(_) => return false,
    };
    let Some(exp) = expected else {
        return false;
    };
    if meta.file_type().is_symlink() || meta.is_dir() {
        return false;
    }
    if meta.len() != exp.size {
        return false;
    }
    if exp.sha256.is_empty() {
        return metadata_mtime_ms(&meta) == exp.mtime_ms;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    sha256_hex(&bytes) == exp.sha256
}

fn ensure_dir_0700(dir: &Path) -> Result<(), ChangeError> {
    fs::create_dir_all(dir).map_err(|e| ChangeError::Io(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_atomic_raw(
    target: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    fsync: bool,
) -> Result<(), ChangeError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| ChangeError::Io(e.to_string()))?;
    }
    let file_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(
        ".{file_name}.mono-tmp.{}.{seq}",
        std::process::id()
    ));
    let mut f = File::create(&tmp).map_err(|e| ChangeError::Io(e.to_string()))?;
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(fs::Permissions::from_mode(m));
    }
    f.write_all(bytes).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        ChangeError::Io(e.to_string())
    })?;
    if fsync {
        f.sync_all().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            ChangeError::Io(e.to_string())
        })?;
    }
    drop(f);
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        ChangeError::Io(e.to_string())
    })
}

fn collect_blob_files(dir: &Path, out: &mut BTreeMap<String, (PathBuf, u64)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect_blob_files(&path, out);
        } else if meta.is_file()
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.contains(".mono-tmp.")
        {
            out.insert(name.to_owned(), (path, meta.len()));
        }
    }
}

fn metadata_mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(unix)]
fn metadata_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(unix))]
fn metadata_mode(_meta: &fs::Metadata) -> u32 {
    0
}

#[cfg(unix)]
fn metadata_ino(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino()
}

#[cfg(not(unix))]
fn metadata_ino(_meta: &fs::Metadata) -> u64 {
    0
}

#[allow(clippy::too_many_arguments)]
fn walk_dir_incremental(
    root: &Path,
    dir: &Path,
    parent_rules: &[(String, Vec<IgnoreRule>)],
    use_default_ignores: bool,
    prev_entries: &BTreeMap<String, DirEntryMeta>,
    store: &ChangesStore,
    snap_budget: u64,
    snap_used: &mut u64,
    files_read: &mut u64,
    out: &mut BTreeMap<String, DirEntryMeta>,
) -> Result<(), ChangeError> {
    let dir_rel = dir
        .strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let mut rules_stack = parent_rules.to_vec();
    if !dir_rel.is_empty() {
        load_dir_ignore_rules(dir, &dir_rel, &mut rules_stack);
    }

    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel_path) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if is_ignored_nested(&rel, meta.is_dir(), &rules_stack, use_default_ignores) {
            continue;
        }
        if meta.is_dir() {
            walk_dir_incremental(
                root,
                &path,
                &rules_stack,
                use_default_ignores,
                prev_entries,
                store,
                snap_budget,
                snap_used,
                files_read,
                out,
            )?;
        } else if meta.is_file() {
            let size = meta.len();
            let mtime_ms = metadata_mtime_ms(&meta);
            let mode = metadata_mode(&meta);
            let ino = metadata_ino(&meta);

            // Reuse cached hash without reading disk when metadata+inode match.
            if let Some(prev) = prev_entries.get(&rel)
                && prev.size == size
                && prev.mtime_ms == mtime_ms
                && prev.mode == mode
                && prev.ino == ino
                && (!prev.stored
                    || prev
                        .sha256
                        .as_deref()
                        .is_some_and(|s| store.blob_path(s).is_file()))
            {
                if prev.stored {
                    *snap_used = snap_used.saturating_add(size);
                }
                out.insert(rel, prev.clone());
                continue;
            }

            let over_caps = out.len() >= MAX_SNAPSHOT_FILES
                || size > store.max_file_bytes
                || snap_used.saturating_add(size) > snap_budget;
            if over_caps {
                out.insert(
                    rel,
                    DirEntryMeta {
                        size,
                        mtime_ms,
                        mode,
                        ino,
                        sha256: None,
                        stored: false,
                    },
                );
                continue;
            }

            *files_read = files_read.saturating_add(1);
            let snap = store.capture_file(&path)?;
            if let Some(s) = snap {
                if s.stored {
                    *snap_used = snap_used.saturating_add(s.size);
                }
                out.insert(
                    rel,
                    DirEntryMeta {
                        size: s.size,
                        mtime_ms: s.mtime_ms,
                        mode: s.mode,
                        ino: s.ino,
                        sha256: (!s.sha256.is_empty()).then_some(s.sha256),
                        stored: s.stored,
                    },
                );
            }
        }
    }
    Ok(())
}

fn walk_dir_meta(
    root: &Path,
    dir: &Path,
    parent_rules: &[(String, Vec<IgnoreRule>)],
    use_default_ignores: bool,
    out: &mut BTreeMap<String, DirEntryMeta>,
) -> Result<(), ChangeError> {
    let dir_rel = dir
        .strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let mut rules_stack = parent_rules.to_vec();
    if !dir_rel.is_empty() {
        load_dir_ignore_rules(dir, &dir_rel, &mut rules_stack);
    }

    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel_path) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if is_ignored_nested(&rel, meta.is_dir(), &rules_stack, use_default_ignores) {
            continue;
        }
        if meta.is_dir() {
            walk_dir_meta(root, &path, &rules_stack, use_default_ignores, out)?;
        } else if meta.is_file() {
            out.insert(
                rel,
                DirEntryMeta {
                    size: meta.len(),
                    mtime_ms: metadata_mtime_ms(&meta),
                    mode: metadata_mode(&meta),
                    ino: metadata_ino(&meta),
                    sha256: None,
                    stored: false,
                },
            );
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct IgnoreRule {
    regex: Regex,
    negated: bool,
    dir_only: bool,
}

fn load_dir_ignore_rules(dir: &Path, base_rel: &str, stack: &mut Vec<(String, Vec<IgnoreRule>)>) {
    let mut rules = Vec::new();
    for name in [".gitignore", ".ignore"] {
        let Ok(text) = fs::read_to_string(dir.join(name)) else {
            continue;
        };
        for line in text.lines() {
            if let Some(rule) = compile_ignore_line(line) {
                rules.push(rule);
            }
        }
    }
    if !rules.is_empty() {
        stack.push((base_rel.to_owned(), rules));
    }
}

fn is_ignored_nested(
    rel: &str,
    is_dir: bool,
    rules_stack: &[(String, Vec<IgnoreRule>)],
    use_default_ignores: bool,
) -> bool {
    let top = rel.split('/').next().unwrap_or("");
    if PROGRAM_DIRS.contains(&top) {
        return true;
    }
    if use_default_ignores && rel.split('/').any(|seg| DEFAULT_IGNORE_DIRS.contains(&seg)) {
        return true;
    }
    let mut ignored = false;
    for (base, rules) in rules_stack {
        let local_rel = if base.is_empty() {
            rel
        } else if let Some(rest) = rel.strip_prefix(&format!("{base}/")) {
            rest
        } else {
            continue;
        };
        for rule in rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            if rule.regex.is_match(local_rel) {
                ignored = !rule.negated;
            }
        }
    }
    ignored
}

fn compile_ignore_line(raw: &str) -> Option<IgnoreRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (negated, pat) = match trimmed.strip_prefix('!') {
        Some(rest) => (true, rest.trim()),
        None => (false, trimmed),
    };
    let (dir_only, pat) = match pat.strip_suffix('/') {
        Some(rest) => (true, rest),
        None => (false, pat),
    };
    let anchored = pat.starts_with('/');
    let pat = pat.trim_start_matches('/');
    if pat.is_empty() {
        return None;
    }
    let mut rx = String::from(if anchored || pat.contains('/') {
        "^"
    } else {
        "(?:^|/)"
    });
    let bytes = pat.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'*' if bytes.get(i + 1) == Some(&b'*') => {
                rx.push_str(".*");
                i += 2;
                if bytes.get(i) == Some(&b'/') {
                    i += 1;
                }
            }
            b'*' => {
                rx.push_str("[^/]*");
                i += 1;
            }
            b'?' => {
                rx.push_str("[^/]");
                i += 1;
            }
            ch => {
                let c = ch as char;
                if ".+()|[]{}^$\\".contains(c) {
                    rx.push('\\');
                }
                rx.push(c);
                i += 1;
            }
        }
    }
    rx.push_str("(?:$|/)");
    let regex = Regex::new(&rx).ok()?;
    Some(IgnoreRule {
        regex,
        negated,
        dir_only,
    })
}

/// Convenience Unix epoch timestamp in milliseconds.
#[must_use]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
