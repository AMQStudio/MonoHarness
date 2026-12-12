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

fn assert_success(output: &Output, context: &str) {
    assert!(
        output.status.success(),
        "{context} failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_config(dir: &Path) -> PathBuf {
    let cfg_path = dir.join("monoharness.toml");
    let data_dir = dir.join("data");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    let content = format!(
        "# Top-level operator comment\nversion = 1\ndata_dir = \"{}\"\n\n# Soul configuration\n[soul]\nname = \"MarketplaceTest\"\nseed = 7\n\n[model]\nprovider = \"scripted\"\nmodel = \"scripted-test\"\ndaily_token_budget = 10000\n\n[valve]\nmode = \"enforcing\"\nmax_chain_wakes = 8\n",
        data_dir.display()
    );
    fs::write(&cfg_path, content).expect("write monoharness.toml");
    cfg_path
}

fn write_fixture(dir: &Path, name: &str, marker: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n# {marker}\nexit 0\n")).expect("write fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).expect("fixture metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod fixture");
    }
    path
}

#[test]
fn cli_plugin_catalog_lists_official_entries_readonly() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_path = write_config(tmp.path());
    let cfg_arg = cfg_path.to_str().unwrap().to_owned();
    let before = fs::read_to_string(&cfg_path).expect("read config before");

    let list = run_bin(&["--config", &cfg_arg, "--json", "plugin", "catalog"]);
    assert_success(&list, "plugin catalog --json");
    let value: Value = serde_json::from_slice(&list.stdout).expect("catalog json");
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["publisher"], "MonoHarness");
    let entries = value["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 2);

    let telegram = entries
        .iter()
        .find(|e| e["id"] == "telegram")
        .expect("telegram entry");
    assert_eq!(telegram["publisher"], "MonoHarness");
    assert_eq!(telegram["version"], "0.1.0");
    assert_eq!(telegram["platform"], "any");
    assert_eq!(telegram["kind"], "adapter");
    assert_eq!(telegram["tier"], "production");
    assert_eq!(telegram["binary"], "body-telegram");
    assert_eq!(
        telegram["requested_access"]["secrets"],
        serde_json::json!(["TELEGRAM_BOT_TOKEN"])
    );
    assert_eq!(telegram["requested_access"]["pairing_required"], false);
    assert_eq!(telegram["requested_access"]["network_access"], true);
    assert_eq!(telegram["artifact"]["kind"], "local_build");
    assert_eq!(telegram["artifact"]["verification_status"], "unverified");
    assert_eq!(telegram["artifact"]["download_url"], Value::Null);
    assert_eq!(telegram["artifact"]["sha256"], Value::Null);
    assert_eq!(telegram["artifact"]["signature"], Value::Null);
    assert_eq!(telegram["approved_for_online_install"], false);

    let whatsapp = entries
        .iter()
        .find(|e| e["id"] == "whatsapp")
        .expect("whatsapp entry");
    assert_eq!(whatsapp["binary"], "body-whatsapp");
    assert_eq!(
        whatsapp["localized_copy"]["id"]["summary"],
        "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."
    );
    assert_eq!(whatsapp["localized_copy"]["id"]["display_name"], "WhatsApp");
    assert_eq!(
        whatsapp["localized_copy"]["id"]["labels"]["chat.speak"],
        "Kirim Pesan"
    );
    assert!(
        whatsapp["capabilities"]
            .as_array()
            .expect("capabilities array")
            .iter()
            .any(|capability| capability == "chat.speak"),
        "whatsapp capabilities must come from its manifest: {whatsapp}"
    );
    assert_eq!(
        telegram["localized_copy"]["id"]["summary"],
        "Ngobrol dengan agen Anda di chat pribadi dan grup Telegram."
    );
    assert_eq!(whatsapp["requested_access"]["pairing_required"], true);
    assert_eq!(whatsapp["approved_for_online_install"], false);

    let single = run_bin(&[
        "--config", &cfg_arg, "--json", "plugin", "catalog", "whatsapp",
    ]);
    assert_success(&single, "plugin catalog whatsapp --json");
    let single_value: Value = serde_json::from_slice(&single.stdout).expect("single json");
    assert_eq!(single_value["entry"]["id"], "whatsapp");
    assert_eq!(single_value["entry"]["approved_for_online_install"], false);

    let text = run_bin(&["--config", &cfg_arg, "plugin", "catalog", "whatsapp"]);
    assert_success(&text, "plugin catalog whatsapp (text)");
    let text_out = String::from_utf8_lossy(&text.stdout);
    assert!(text_out.contains("whatsapp"), "text output: {text_out}");
    assert!(text_out.contains("pairing=true"), "text output: {text_out}");
    assert!(
        text_out.contains("approved_for_online_install=false"),
        "text output: {text_out}"
    );
    assert!(
        text_out.contains("Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."),
        "default locale (id) summary must lead the text output: {text_out}"
    );
    assert!(
        text_out.contains("Detail teknis:"),
        "text output: {text_out}"
    );

    let text_en = run_bin(&[
        "--config", &cfg_arg, "plugin", "catalog", "whatsapp", "--locale", "en",
    ]);
    assert_success(&text_en, "plugin catalog whatsapp --locale en");
    let text_en_out = String::from_utf8_lossy(&text_en.stdout);
    assert!(
        text_en_out.contains("Talk with your agent from WhatsApp on the phone you already carry."),
        "en summary expected: {text_en_out}"
    );
    assert!(
        !text_en_out.contains("Ngobrol dengan agen Anda dari WhatsApp"),
        "en output must not fall back to id copy: {text_en_out}"
    );

    let json_en = run_bin(&[
        "--config", &cfg_arg, "--json", "plugin", "catalog", "whatsapp", "--locale", "en",
    ]);
    assert_success(&json_en, "plugin catalog whatsapp --locale en --json");
    let json_en_value: Value = serde_json::from_slice(&json_en.stdout).expect("en json");
    assert_eq!(json_en_value["resolved_copy"]["display_name"], "WhatsApp");
    assert_eq!(
        json_en_value["resolved_copy"]["summary"],
        "Talk with your agent from WhatsApp on the phone you already carry."
    );
    assert_eq!(
        json_en_value["resolved_copy"]["labels"]["chat.speak"],
        "Send Messages"
    );

    // Explicit unsupported locale falls back to en (absent would use id default).
    let text_fr = run_bin(&[
        "--config", &cfg_arg, "plugin", "catalog", "whatsapp", "--locale", "fr",
    ]);
    assert_success(&text_fr, "plugin catalog whatsapp --locale fr");
    let text_fr_out = String::from_utf8_lossy(&text_fr.stdout);
    assert!(
        text_fr_out.contains("Talk with your agent from WhatsApp on the phone you already carry."),
        "fr must fall back to en copy: {text_fr_out}"
    );

    let unknown = run_bin(&["--config", &cfg_arg, "plugin", "catalog", "does-not-exist"]);
    assert!(
        !unknown.status.success(),
        "unknown catalog id must fail: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );

    let after = fs::read_to_string(&cfg_path).expect("read config after");
    assert_eq!(
        after, before,
        "catalog query must not modify monoharness.toml"
    );
}

#[test]
fn cli_plugin_fixture_install_upgrade_rollback_remove_offline() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_path = write_config(tmp.path());
    let cfg_arg = cfg_path.to_str().unwrap().to_owned();
    let bak_path = tmp.path().join("monoharness.toml.bak");

    let fixture_v1 = write_fixture(tmp.path(), "body-telegram-fixture-v1", "fixture v1");
    let fixture_v2 = write_fixture(tmp.path(), "body-telegram-fixture-v2", "fixture v2");
    let v1_arg = fixture_v1.to_str().unwrap().to_owned();
    let v2_arg = fixture_v2.to_str().unwrap().to_owned();

    // Install (fixture v1): local file only, never executed by install.
    let install_v1 = run_bin(&[
        "--config",
        &cfg_arg,
        "plugin",
        "install",
        "telegram",
        "--command",
        &v1_arg,
    ]);
    assert_success(&install_v1, "install telegram fixture v1");
    assert!(
        bak_path.is_file(),
        "expected backup at {}",
        bak_path.display()
    );
    let raw = fs::read_to_string(&cfg_path).expect("config after install v1");
    assert!(raw.contains("[plugins.telegram]"), "config: {raw}");
    assert!(raw.contains(&v1_arg), "config: {raw}");

    // Upgrade (fixture v2 replaces v1 in config).
    let install_v2 = run_bin(&[
        "--config",
        &cfg_arg,
        "plugin",
        "install",
        "telegram",
        "--command",
        &v2_arg,
    ]);
    assert_success(&install_v2, "upgrade telegram fixture v2");
    let raw = fs::read_to_string(&cfg_path).expect("config after upgrade v2");
    assert!(raw.contains(&v2_arg), "config: {raw}");
    assert!(!raw.contains(&v1_arg), "config: {raw}");

    // Rollback (fixture v1 again) and confirm via plugin list JSON.
    let rollback = run_bin(&[
        "--config",
        &cfg_arg,
        "plugin",
        "install",
        "telegram",
        "--command",
        &v1_arg,
    ]);
    assert_success(&rollback, "rollback telegram fixture v1");
    let list = run_bin(&["--config", &cfg_arg, "--json", "plugin", "list"]);
    assert_success(&list, "plugin list after rollback");
    let list_value: Value = serde_json::from_slice(&list.stdout).expect("list json");
    let configured = list_value["configured"]
        .as_array()
        .expect("configured array");
    let telegram = configured
        .iter()
        .find(|p| p["id"] == "telegram")
        .expect("configured telegram");
    assert_eq!(telegram["command"], v1_arg);

    // Remove restores the pre-install state.
    let remove = run_bin(&["--config", &cfg_arg, "plugin", "remove", "telegram"]);
    assert_success(&remove, "remove telegram");
    let raw = fs::read_to_string(&cfg_path).expect("config after remove");
    assert!(!raw.contains("[plugins.telegram]"), "config: {raw}");
    assert!(
        raw.contains("# Top-level operator comment"),
        "config: {raw}"
    );
}
