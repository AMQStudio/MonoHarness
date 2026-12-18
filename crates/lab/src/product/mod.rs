//! Offline product validation. Never dispatches agents or opens a profile.
mod registry;
pub mod stats;
mod task;

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn lab() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lab")
}

fn guard(path: &Path) -> Result<()> {
    crate::ensure_not_sealed_path(path)?;
    for parent in path.ancestors() {
        if parent.is_symlink() {
            return Err("symlink in product inputs".into());
        }
    }
    Ok(())
}

fn entries(path: &Path) -> Result<Vec<PathBuf>> {
    guard(path)?;
    let mut paths = fs::read_dir(path)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    for path in &paths {
        guard(path)?;
    }
    Ok(paths)
}

/// Check both controls so a grader that always passes cannot qualify.
pub fn check(args: &[String]) -> Result<()> {
    let mut tasks = std::collections::BTreeMap::new();
    for path in entries(&lab().join("product-tasks"))? {
        if path.is_dir() && path.file_name().is_some_and(|s| s != "__pycache__") {
            let id = task::load(&path.join("task.toml"))?.id;
            if id.is_empty() || tasks.insert(id, path).is_some() {
                return Err("invalid or duplicate task id".into());
            }
        }
    }
    let ids: BTreeSet<_> = tasks.keys().map(String::as_str).collect();
    if !["T1", "T2", "T3"].iter().all(|id| ids.contains(id)) {
        return Err("missing required task".into());
    }
    let selected = match args {
        [cmd] if cmd == "check" => ids.clone(),
        [cmd, opt, list] if cmd == "check" && opt == "--tasks" => list.split(',').collect(),
        _ => return Err("expected product check [--tasks T1,T2,T3]".into()),
    };
    if !selected.is_subset(&ids) {
        return Err("unknown product task".into());
    }
    registry::validate(&ids)?;
    for id in selected {
        for reference in [false, true] {
            task::check(&tasks[id], reference).map_err(|err| format!("{id}: {err}"))?;
        }
        println!("{id}: untouched fixture failed and reference passed");
    }
    Ok(())
}
