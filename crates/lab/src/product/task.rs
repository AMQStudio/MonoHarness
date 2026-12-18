use super::{Result, guard};
use serde::Deserialize;
use std::{fs, path::Path, process::Command};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    prompt: String,
    timeout_s: u64,
    max_cost_usd: f64,
    max_model_calls: u32,
}

pub fn load(path: &Path) -> Result<Task> {
    guard(path)?;
    let task: Task = toml::from_str(&fs::read_to_string(path)?)?;
    if task.prompt.trim().is_empty()
        || task.timeout_s == 0
        || task.max_model_calls == 0
        || !task.max_cost_usd.is_finite()
        || task.max_cost_usd <= 0.0
    {
        return Err("invalid task prompt or budget".into());
    }
    Ok(task)
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    guard(src)?;
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        guard(&from)?;
        let to = dst.join(entry.file_name());
        if entry.file_name() == ".gitkeep" {
            continue;
        }
        if entry.file_name() == ".git" {
            return Err("nested git directory".into());
        }
        if entry.file_type()?.is_dir() {
            copy_tree(&from, &to)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(&from, to)?;
        } else {
            return Err("unsupported fixture entry".into());
        }
    }
    Ok(())
}

fn workspace(dir: &Path) -> Result<tempfile::TempDir> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("work");
    copy_tree(&dir.join("fixture"), &root)?;
    for args in [
        &["init", "-q"][..],
        &["add", "-f", "."],
        &[
            "-c",
            "user.name=Lab",
            "-c",
            "user.email=lab@localhost",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ],
    ] {
        if !Command::new("git")
            .current_dir(&root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or("missing PATH")?)
            .args(args)
            .status()?
            .success()
        {
            return Err("fixture git setup failed".into());
        }
    }
    Ok(temp)
}

#[derive(Deserialize)]
struct Grade {
    passed: bool,
    checks: Vec<Check>,
}
#[derive(Deserialize)]
struct Check {
    name: String,
    passed: bool,
    detail: String,
}

pub fn check(dir: &Path, reference: bool) -> Result<()> {
    let temp = workspace(dir)?;
    let root = temp.path().join("work");
    if reference {
        copy_tree(&dir.join("solution"), &root)?;
    }
    let grader = dir.join("grader/check.py");
    guard(&grader)?;
    let output = Command::new("python3")
        .arg("-I")
        .arg("-B")
        .arg(grader.canonicalize()?)
        .current_dir(&root)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "grader infrastructure error: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let grade: Grade = serde_json::from_slice(&output.stdout)?;
    if grade.checks.is_empty()
        || grade.passed != grade.checks.iter().all(|c| c.passed)
        || grade.passed != reference
    {
        let failed: Vec<_> = grade
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| format!("{}: {}", c.name, c.detail))
            .collect();
        return Err(
            format!("unexpected grade reference={reference}, failed checks {failed:?}").into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn product_task_toml_parses() {
        assert!(load(Path::new("sealed/task.toml")).is_err());
        assert_eq!(
            load(&super::super::lab().join("product-tasks/t1-calculator/task.toml"))
                .unwrap()
                .id,
            "T1"
        );
    }
    #[test]
    fn product_workspace_is_fresh_and_isolated() {
        let dir = super::super::lab().join("product-tasks/t2-stats-fib");
        let first = workspace(&dir).unwrap();
        fs::write(first.path().join("work/fib.py"), "changed").unwrap();
        let next = workspace(&dir).unwrap();
        assert!(next.path().join("work/.git").is_dir());
        assert!(!next.path().join("work/grader").exists());
        assert_ne!(
            fs::read_to_string(next.path().join("work/fib.py")).unwrap(),
            "changed"
        );
    }
}
