use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn monoharness_bin() -> &'static str {
    env!("CARGO_BIN_EXE_monoharness")
}

fn run_bin(args: &[&str]) -> Output {
    Command::new(monoharness_bin())
        .args(args)
        .output()
        .expect("run monoharness binary")
}

fn write_config(dir: &Path) -> PathBuf {
    let cfg_path = dir.join("monoharness.toml");
    let data_dir = dir.join("data");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    let content = format!(
        "version = 1\ndata_dir = \"{}\"\n\n[soul]\nname = \"Mono\"\nseed = 1\n\n[model]\nprovider = \"scripted\"\nmodel = \"mock\"\n\n[[person]]\nactor_id = \"per_alice\"\nname = \"Alice\"\n",
        data_dir.display()
    );
    fs::write(&cfg_path, content).expect("write monoharness.toml");
    cfg_path
}

fn parse_json(out: &Output, label: &str) -> Value {
    assert!(
        out.status.success(),
        "{label} failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{label} non-json stdout ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

#[test]
fn cli_souls_delegations_and_user_memory_lifecycle_with_json() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let cfg = write_config(dir.path());
    let cfg_s = cfg.to_str().expect("cfg path");

    // 1. Create soul
    let created = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "souls",
            "create",
            "--soul-id",
            "bot-cli",
            "--display-name",
            "CLI Bot",
            "--model",
            "cli-model-1",
            "--language",
            "id",
            "--timezone",
            "Asia/Jakarta",
        ]),
        "souls create",
    );
    assert_eq!(created["soul_id"], "bot-cli");
    assert_eq!(created["epoch"], 1);

    // 2. List & Get
    let listed = parse_json(
        &run_bin(&["--config", cfg_s, "--json", "souls", "list"]),
        "souls list",
    );
    let souls = listed["souls"].as_array().expect("souls array");
    assert!(souls.iter().any(|s| s["soul_id"] == "bot-cli"));

    let fetched = parse_json(
        &run_bin(&["--config", cfg_s, "--json", "souls", "get", "bot-cli"]),
        "souls get",
    );
    assert_eq!(fetched["display_name"], "CLI Bot");

    // 3. Update (auto-resolving epoch when --expected-epoch omitted)
    let updated = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "souls",
            "update",
            "bot-cli",
            "--display-name",
            "CLI Bot v2",
            "--model",
            "cli-model-2",
        ]),
        "souls update",
    );
    assert_eq!(updated["epoch"], 2);
    assert_eq!(updated["display_name"], "CLI Bot v2");

    // 4. Grant & Revoke
    let grant = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "souls",
            "grant",
            "--bot-soul-id",
            "bot-cli",
            "--ops",
            "souls.create,delegations.submit",
        ]),
        "souls grant",
    );
    let gid = grant["grant_id"]
        .as_str()
        .expect("grant_id")
        .to_owned();
    let revoked = parse_json(
        &run_bin(&["--config", cfg_s, "--json", "souls", "revoke", &gid]),
        "souls revoke",
    );
    assert_eq!(revoked["revoked"], true);

    // 5. Delegations submit -> list -> get -> cancel
    let del = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "delegations",
            "submit",
            "--sender",
            "soul",
            "--target",
            "bot-cli",
            "--text",
            "check status",
        ]),
        "delegations submit",
    );
    let tid = del["task_id"].as_str().expect("task_id").to_owned();
    let del_list = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "delegations",
            "list",
            "--soul-id",
            "bot-cli",
        ]),
        "delegations list",
    );
    assert!(
        del_list["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .any(|t| t["task_id"] == tid)
    );
    let del_get = parse_json(
        &run_bin(&["--config", cfg_s, "--json", "delegations", "get", &tid]),
        "delegations get",
    );
    assert_eq!(del_get["task_id"], tid);
    let del_cancel = parse_json(
        &run_bin(&["--config", cfg_s, "--json", "delegations", "cancel", &tid]),
        "delegations cancel",
    );
    assert_eq!(del_cancel["state"], "cancelled");

    // 6. User memory record -> list -> forget
    let rec = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "user-memory",
            "record",
            "--person-id",
            "per_alice",
            "--category",
            "fact",
            "--text",
            "Alice works in Rust",
            "--origin-soul-id",
            "bot-cli",
        ]),
        "user-memory record",
    );
    assert_eq!(rec["ok"], true);
    let mem_list = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "user-memory",
            "list",
            "--person-id",
            "per_alice",
        ]),
        "user-memory list",
    );
    assert_eq!(mem_list["facts"].as_array().map(Vec::len), Some(1));
    let forgotten = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "user-memory",
            "forget",
            "per_alice",
        ]),
        "user-memory forget",
    );
    assert_eq!(forgotten["ok"], true);
    assert_eq!(forgotten["byte_scan_clean"], true);
    let after = parse_json(
        &run_bin(&[
            "--config",
            cfg_s,
            "--json",
            "user-memory",
            "list",
            "--person-id",
            "per_alice",
        ]),
        "user-memory list after forget",
    );
    assert_eq!(after["facts"].as_array().map(Vec::len), Some(0));

    // 7. Delete soul
    let deleted = parse_json(
        &run_bin(&["--config", cfg_s, "--json", "souls", "delete", "bot-cli"]),
        "souls delete",
    );
    assert_eq!(deleted["state"], "tombstoned");
}
