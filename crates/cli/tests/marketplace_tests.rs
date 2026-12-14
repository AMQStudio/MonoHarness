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

#[cfg(unix)]
mod online_marketplace_mock_tests {
    use super::*;
    use monoharness_gateway::{current_release_target, sha256_hex};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    struct MockHttpServer {
        base_url: String,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockHttpServer {
        fn start(routes: HashMap<String, (u16, String, Vec<u8>)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http port");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let port = listener.local_addr().unwrap().port();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop);

            let handle = thread::spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/");
                            if let Some((status, content_type, body)) = routes.get(path) {
                                let reason = if *status == 200 { "OK" } else { "Not Found" };
                                let header = format!(
                                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                );
                                let _ = stream.write_all(header.as_bytes());
                                let _ = stream.write_all(body);
                            } else {
                                let header = "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found";
                                let _ = stream.write_all(header.as_bytes());
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                base_url: format!("http://127.0.0.1:{port}"),
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for MockHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn build_tar_gz_fixture(
        dir: &Path,
        archive_name: &str,
        bin_name: &str,
        marker: &str,
    ) -> Vec<u8> {
        let src_dir = dir.join("archive_src");
        fs::create_dir_all(&src_dir).expect("mkdir archive_src");
        let bin_path = src_dir.join(bin_name);
        fs::write(&bin_path, format!("#!/bin/sh\necho {marker}\n")).expect("write bin");
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).expect("chmod");
        let archive_path = dir.join(archive_name);
        let status = Command::new("tar")
            .args([
                "-czf",
                archive_path.to_str().unwrap(),
                "-C",
                src_dir.to_str().unwrap(),
                bin_name,
            ])
            .status()
            .expect("run tar");
        assert!(status.success(), "tar failed");
        fs::read(&archive_path).expect("read archive bytes")
    }

    fn run_bin_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(monoharness_bin());
        cmd.args(args);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.output().expect("run monoharness binary with env")
    }

    #[test]
    fn cli_plugin_install_official_downloads_verifies_sha256_and_records_provenance() {
        let target = current_release_target().expect("supported test target");
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = write_config(tmp.path());
        let cfg_arg = cfg_path.to_str().unwrap().to_owned();
        let bin_root = tmp.path().join("plugin_bins");
        let bin_root_arg = bin_root.to_str().unwrap().to_owned();

        let asset_name = format!("body-telegram-v0.1.0-{target}.tar.gz");
        let archive_bytes =
            build_tar_gz_fixture(tmp.path(), &asset_name, "body-telegram", "MOCK-TG-OK");
        let digest = sha256_hex(&archive_bytes);
        let sums_text = format!("{digest}  {asset_name}\n");

        let mut routes: HashMap<String, (u16, String, Vec<u8>)> = HashMap::new();
        routes.insert(
            format!("/downloads/{asset_name}"),
            (200, "application/gzip".to_owned(), archive_bytes),
        );
        routes.insert(
            "/downloads/SHA256SUMS.txt".to_owned(),
            (200, "text/plain".to_owned(), sums_text.into_bytes()),
        );

        let server = MockHttpServer::start(routes);
        let release_json = serde_json::json!({
            "tag_name": "v0.1.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("{}/downloads/{}", server.base_url, asset_name)
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": format!("{}/downloads/SHA256SUMS.txt", server.base_url)
                }
            ]
        })
        .to_string();

        let mut api_routes = HashMap::new();
        api_routes.insert(
            "/repos/AMQStudio/mono-telegram/releases/tags/v0.1.0".to_owned(),
            (
                200,
                "application/json".to_owned(),
                release_json.into_bytes(),
            ),
        );
        let api_server = MockHttpServer::start(api_routes);

        let out = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "--json",
                "plugin",
                "install",
                "telegram",
                "--version",
                "v0.1.0",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_server.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &server.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert_success(&out, "official online plugin install");
        let parsed: Value = serde_json::from_slice(&out.stdout).expect("install json");
        let installed = parsed["installed"][0].clone();
        assert_eq!(installed["id"], "telegram");
        assert_eq!(installed["source"], "official");
        assert_eq!(installed["integrity"], "sha256-verified");
        assert_eq!(installed["repo"], "AMQStudio/mono-telegram");
        assert_eq!(installed["version"], "v0.1.0");

        let expected_bin = bin_root.join("telegram").join("body-telegram");
        assert!(
            expected_bin.is_file(),
            "binary not installed at {}",
            expected_bin.display()
        );
        let mode = fs::metadata(&expected_bin).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert_eq!(installed["command"], expected_bin.display().to_string());

        let cfg_raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(cfg_raw.contains("[plugins.telegram]"));
        assert!(cfg_raw.contains(&expected_bin.display().to_string()));
    }

    #[test]
    fn cli_plugin_install_official_fails_closed_on_missing_or_mismatched_sha256sums() {
        let target = current_release_target().expect("supported test target");
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = write_config(tmp.path());
        let cfg_arg = cfg_path.to_str().unwrap().to_owned();
        let before_cfg = fs::read_to_string(&cfg_path).unwrap();
        let bin_root = tmp.path().join("plugin_bins");
        let bin_root_arg = bin_root.to_str().unwrap().to_owned();

        let asset_name = format!("body-telegram-v0.1.0-{target}.tar.gz");
        let archive_bytes =
            build_tar_gz_fixture(tmp.path(), &asset_name, "body-telegram", "MOCK-TG-TAMPER");
        let wrong_digest = "0".repeat(64);
        let bad_sums = format!("{wrong_digest}  {asset_name}\n");

        // Case 1: SHA256SUMS.txt missing (404)
        let mut dl_routes_missing = HashMap::new();
        dl_routes_missing.insert(
            format!("/downloads/{asset_name}"),
            (200, "application/gzip".to_owned(), archive_bytes.clone()),
        );
        let dl_missing = MockHttpServer::start(dl_routes_missing);
        let release_missing = serde_json::json!({
            "tag_name": "v0.1.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("{}/downloads/{}", dl_missing.base_url, asset_name)
                }
            ]
        })
        .to_string();
        let mut api_routes_missing = HashMap::new();
        api_routes_missing.insert(
            "/repos/AMQStudio/mono-telegram/releases/tags/v0.1.0".to_owned(),
            (
                200,
                "application/json".to_owned(),
                release_missing.into_bytes(),
            ),
        );
        let api_missing = MockHttpServer::start(api_routes_missing);

        let res_missing = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "telegram",
                "--version",
                "v0.1.0",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_missing.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_missing.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert!(
            !res_missing.status.success(),
            "missing SHA256SUMS.txt must fail closed"
        );
        assert!(!bin_root.join("telegram").exists());
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), before_cfg);

        // Case 2: SHA-256 mismatch
        let mut dl_routes_bad = HashMap::new();
        dl_routes_bad.insert(
            format!("/downloads/{asset_name}"),
            (200, "application/gzip".to_owned(), archive_bytes),
        );
        dl_routes_bad.insert(
            "/downloads/SHA256SUMS.txt".to_owned(),
            (200, "text/plain".to_owned(), bad_sums.into_bytes()),
        );
        let dl_bad = MockHttpServer::start(dl_routes_bad);
        let release_bad = serde_json::json!({
            "tag_name": "v0.1.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("{}/downloads/{}", dl_bad.base_url, asset_name)
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": format!("{}/downloads/SHA256SUMS.txt", dl_bad.base_url)
                }
            ]
        })
        .to_string();
        let mut api_routes_bad = HashMap::new();
        api_routes_bad.insert(
            "/repos/AMQStudio/mono-telegram/releases/tags/v0.1.0".to_owned(),
            (200, "application/json".to_owned(), release_bad.into_bytes()),
        );
        let api_bad = MockHttpServer::start(api_routes_bad);

        let res_mismatch = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "telegram",
                "--version",
                "v0.1.0",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_bad.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_bad.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert!(
            !res_mismatch.status.success(),
            "checksum mismatch must fail closed"
        );
        assert!(!bin_root.join("telegram").exists());
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), before_cfg);

        // Case 3: Official plugins cannot bypass checksums with --allow-unverified.
        let res_override_official = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "telegram",
                "--version",
                "v0.1.0",
                "--allow-unverified",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_missing.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_missing.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert!(!res_override_official.status.success());
    }

    #[test]
    fn cli_plugin_install_third_party_repo_provenance_and_allow_unverified() {
        let target = current_release_target().expect("supported test target");
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = write_config(tmp.path());
        let cfg_arg = cfg_path.to_str().unwrap().to_owned();
        let bin_root = tmp.path().join("plugin_bins");
        let bin_root_arg = bin_root.to_str().unwrap().to_owned();

        let asset_name = format!("my-custom-v0.2.0-{target}.tar.gz");
        let archive_bytes =
            build_tar_gz_fixture(tmp.path(), &asset_name, "my-custom", "MOCK-3P-OK");
        let digest = sha256_hex(&archive_bytes);
        let valid_sums = format!("{digest}  {asset_name}\n");
        let bad_sums = format!("{}  {asset_name}\n", "f".repeat(64));

        // 1. Third-party with valid SHA256SUMS.txt via `--repo acme/mono-custom --id custom --bin my-custom`
        let mut dl_ok_routes = HashMap::new();
        dl_ok_routes.insert(
            format!("/downloads/{asset_name}"),
            (200, "application/gzip".to_owned(), archive_bytes.clone()),
        );
        dl_ok_routes.insert(
            "/downloads/SHA256SUMS.txt".to_owned(),
            (200, "text/plain".to_owned(), valid_sums.into_bytes()),
        );
        let dl_ok = MockHttpServer::start(dl_ok_routes);
        let release_ok = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [
                {"name": asset_name, "browser_download_url": format!("{}/downloads/{}", dl_ok.base_url, asset_name)},
                {"name": "SHA256SUMS.txt", "browser_download_url": format!("{}/downloads/SHA256SUMS.txt", dl_ok.base_url)}
            ]
        })
        .to_string();
        let mut api_ok_routes = HashMap::new();
        api_ok_routes.insert(
            "/repos/acme/mono-custom/releases/latest".to_owned(),
            (200, "application/json".to_owned(), release_ok.into_bytes()),
        );
        let api_ok = MockHttpServer::start(api_ok_routes);

        let res_ok = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "--json",
                "plugin",
                "install",
                "--repo",
                "acme/mono-custom",
                "--id",
                "custom",
                "--bin",
                "my-custom",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_ok.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_ok.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert_success(&res_ok, "third-party verified install");
        let parsed_ok: Value = serde_json::from_slice(&res_ok.stdout).unwrap();
        assert_eq!(parsed_ok["installed"][0]["id"], "custom");
        assert_eq!(parsed_ok["installed"][0]["source"], "github-third-party");
        assert_eq!(parsed_ok["installed"][0]["integrity"], "sha256-verified");
        assert_eq!(parsed_ok["installed"][0]["repo"], "acme/mono-custom");
        assert!(bin_root.join("custom").join("my-custom").is_file());

        // 2. Third-party with missing SHA256SUMS.txt via positional `github:acme/mono-unverified`
        let mut dl_missing_routes = HashMap::new();
        dl_missing_routes.insert(
            format!("/downloads/{asset_name}"),
            (200, "application/gzip".to_owned(), archive_bytes.clone()),
        );
        let dl_missing = MockHttpServer::start(dl_missing_routes);
        let release_missing = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [
                {"name": asset_name, "browser_download_url": format!("{}/downloads/{}", dl_missing.base_url, asset_name)}
            ]
        })
        .to_string();
        let mut api_missing_routes = HashMap::new();
        api_missing_routes.insert(
            "/repos/acme/mono-unverified/releases/latest".to_owned(),
            (
                200,
                "application/json".to_owned(),
                release_missing.into_bytes(),
            ),
        );
        let api_missing = MockHttpServer::start(api_missing_routes);

        // Default fails closed.
        let res_default_fail = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "github:acme/mono-unverified",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_missing.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_missing.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert!(!res_default_fail.status.success());
        assert!(!bin_root.join("unverified").exists());

        // Explicit --allow-unverified succeeds for missing SHA256SUMS.txt.
        let res_allowed = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "--json",
                "plugin",
                "install",
                "github:acme/mono-unverified",
                "--allow-unverified",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_missing.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_missing.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert_success(&res_allowed, "third-party --allow-unverified");
        let parsed_allowed: Value = serde_json::from_slice(&res_allowed.stdout).unwrap();
        assert_eq!(parsed_allowed["installed"][0]["id"], "unverified");
        assert_eq!(
            parsed_allowed["installed"][0]["source"],
            "github-third-party"
        );
        assert_eq!(
            parsed_allowed["installed"][0]["integrity"],
            "unverified-override"
        );
        assert!(bin_root.join("unverified").join("my-custom").is_file());

        // 3. Even with --allow-unverified, a checksum MISMATCH via https://github.com/... STILL fails closed!
        let mut dl_mismatch_routes = HashMap::new();
        dl_mismatch_routes.insert(
            format!("/downloads/{asset_name}"),
            (200, "application/gzip".to_owned(), archive_bytes),
        );
        dl_mismatch_routes.insert(
            "/downloads/SHA256SUMS.txt".to_owned(),
            (200, "text/plain".to_owned(), bad_sums.into_bytes()),
        );
        let dl_mismatch = MockHttpServer::start(dl_mismatch_routes);
        let release_mismatch = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [
                {"name": asset_name, "browser_download_url": format!("{}/downloads/{}", dl_mismatch.base_url, asset_name)},
                {"name": "SHA256SUMS.txt", "browser_download_url": format!("{}/downloads/SHA256SUMS.txt", dl_mismatch.base_url)}
            ]
        })
        .to_string();
        let mut api_mismatch_routes = HashMap::new();
        api_mismatch_routes.insert(
            "/repos/acme/mono-tampered/releases/latest".to_owned(),
            (
                200,
                "application/json".to_owned(),
                release_mismatch.into_bytes(),
            ),
        );
        let api_mismatch = MockHttpServer::start(api_mismatch_routes);

        let res_mismatch = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "https://github.com/acme/mono-tampered",
                "--allow-unverified",
            ],
            &[
                ("MONO_PLUGIN_GITHUB_API_BASE", &api_mismatch.base_url),
                ("MONO_PLUGIN_GITHUB_DOWNLOAD_BASE", &dl_mismatch.base_url),
                ("MONO_PLUGIN_BIN_DIR", &bin_root_arg),
            ],
        );
        assert!(
            !res_mismatch.status.success(),
            "checksum mismatch must still fail closed even with --allow-unverified"
        );
        assert!(!bin_root.join("tampered").exists());
    }

    #[test]
    fn cli_plugin_install_experimental_preset_has_no_online_release() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = write_config(tmp.path());
        let cfg_arg = cfg_path.to_str().unwrap().to_owned();
        let bin_root = tmp.path().join("plugin_bins");
        let bin_root_arg = bin_root.to_str().unwrap().to_owned();

        let online_attempt = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "voice",
                "--version",
                "v0.1.0",
            ],
            &[("MONO_PLUGIN_BIN_DIR", &bin_root_arg)],
        );
        assert!(!online_attempt.status.success());
        let stderr = String::from_utf8_lossy(&online_attempt.stderr);
        assert!(
            stderr.contains("no public online release"),
            "stderr: {stderr}"
        );

        let from_source_attempt = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "plugin",
                "install",
                "a2a-bridge",
                "--from-source",
            ],
            &[("MONO_PLUGIN_BIN_DIR", &bin_root_arg)],
        );
        assert!(!from_source_attempt.status.success());
        let stderr_src = String::from_utf8_lossy(&from_source_attempt.stderr);
        assert!(
            stderr_src.contains("no public online release"),
            "stderr: {stderr_src}"
        );

        let no_dl = run_bin_env(
            &[
                "--config",
                &cfg_arg,
                "--json",
                "plugin",
                "install",
                "voice",
                "--no-download",
            ],
            &[("MONO_PLUGIN_BIN_DIR", &bin_root_arg)],
        );
        assert_success(&no_dl, "voice --no-download");
        let parsed: Value = serde_json::from_slice(&no_dl.stdout).unwrap();
        assert_eq!(parsed["installed"][0]["source"], "local");
    }
}
