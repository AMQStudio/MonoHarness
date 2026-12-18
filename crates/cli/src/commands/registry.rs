//! `monoharness registry check`: the `registry-lock-check` gate for `models.toml`.

use std::io::Write;
use std::path::Path;

use monoharness_reason::model::registry::{Registry, RegistryLock};
use serde_json::json;

use crate::common::write_json_pretty;
use crate::{RegistryArgs, RegistrySubcommand};

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

pub(crate) fn cmd_registry(
    json_mode: bool,
    args: RegistryArgs,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let RegistrySubcommand::Check { path, write_lock } = args.action;
    let registry = Registry::parse(&read(&path)?).map_err(|e| e.to_string())?;
    let lock_path = path.with_file_name("models.lock");
    let mut lock = if lock_path.exists() {
        RegistryLock::parse(&read(&lock_path)?).map_err(|e| e.to_string())?
    } else {
        RegistryLock::default()
    };
    registry.check_lock(&lock).map_err(|e| e.to_string())?;

    let mut missing = Vec::new();
    for (alias, fingerprint) in RegistryLock::from_registry(&registry).aliases {
        if !lock.aliases.contains_key(&alias) {
            lock.aliases.insert(alias.clone(), fingerprint);
            missing.push(alias);
        }
    }
    if write_lock && !missing.is_empty() {
        std::fs::write(&lock_path, lock.to_toml())
            .map_err(|e| format!("cannot write {}: {e}", lock_path.display()))?;
    } else if !missing.is_empty() {
        return Err(format!(
            "models.lock is missing aliases {missing:?}; run `monoharness registry check {} --write-lock` and commit it",
            path.display()
        ));
    }
    if json_mode {
        write_json_pretty(out, &json!({ "ok": true, "added_to_lock": missing }))?;
    } else {
        writeln!(out, "registry ok ({} aliases locked)", lock.aliases.len())
            .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"
        [providers.p]
        dialect = "openai_chat"
        base_url = "https://p.example/v1"
        keyless = true
        nested_reasoning = false
        response_format = true
        named_tool_choice = false
        parallel_tool_calls = false
        retry = { max_retries = 1, backoff_base_ms = 1, honor_x_should_retry = true, honor_retry_after = true }
        [models.m-1]
        family = "m"
        routes = [{ provider = "p", model = "up" }]
    "#;

    fn run(path: &Path, write_lock: bool) -> Result<u8, String> {
        let args = RegistryArgs {
            action: RegistrySubcommand::Check {
                path: path.to_owned(),
                write_lock,
            },
        };
        cmd_registry(true, args, &mut Vec::new())
    }

    #[test]
    fn lock_check_requires_lock_and_fails_on_identity_change() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("models.toml");
        std::fs::write(&path, DOC).expect("write registry");
        assert!(
            run(&path, false)
                .expect_err("no lock yet")
                .contains("--write-lock")
        );
        assert_eq!(run(&path, true), Ok(0));
        assert_eq!(run(&path, false), Ok(0));
        std::fs::write(&path, DOC.replace("family = \"m\"", "family = \"other\"")).expect("edit");
        assert!(
            run(&path, false)
                .expect_err("identity changed")
                .contains("renamed_or_redefined_alias")
        );
        assert!(
            run(&path, true).is_err(),
            "--write-lock never rewrites an existing alias"
        );
    }
}
