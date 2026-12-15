//! `mono update` / `monoharness update` / `monoharness update` self-updater.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::UpdateArgs;

/// Canonical GitHub repository for releases and installer scripts.
pub const DEFAULT_GITHUB_REPO: &str = "AMQStudio/MonoHarness";

/// Current compiled package version (`CARGO_PKG_VERSION`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Latest release metadata fetched from GitHub Releases API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub has_assets: bool,
}

/// Parses GitHub `/releases/latest` JSON into [`ReleaseInfo`].
pub fn parse_latest_release_json(raw: &str) -> Result<ReleaseInfo, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid release metadata JSON: {e}"))?;
    let tag_name = val
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "release metadata missing 'tag_name'".to_owned())?
        .to_owned();
    let html_url = val
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let has_assets = val
        .get("assets")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    Ok(ReleaseInfo {
        tag_name,
        html_url,
        has_assets,
    })
}

/// Compares a tag like `"v0.2.0"` against `current` (`"0.1.0"`).
#[must_use]
pub fn is_newer_version(latest_tag: &str, current: &str) -> bool {
    let parse = |s: &str| -> Option<(u64, u64, u64)> {
        let clean = s.trim().trim_start_matches('v');
        let clean = clean.split('-').next().unwrap_or(clean);
        let mut parts = clean.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor, patch))
    };
    match (parse(latest_tag), parse(current)) {
        (Some(lat), Some(cur)) => lat > cur,
        _ => latest_tag.trim().trim_start_matches('v') != current.trim().trim_start_matches('v'),
    }
}

/// Single-quotes `value` for a POSIX shell pipeline (`bash -c "... | bash"`).
#[cfg(test)]
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// PowerShell single-quoted string literal (embedded quotes are doubled).
#[cfg(any(windows, test))]
fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Error text for a non-zero installer exit, distinguishing an explicit
/// source build from the default prebuilt path, where the installer fails
/// closed on integrity failures instead of falling back to source.
fn installer_failure_message(from_source: bool, code: i32) -> String {
    if from_source {
        format!("source-build updater exited with status {code}")
    } else {
        format!(
            "updater exited with status {code}: prebuilt update failed (see installer output above); \
             no implicit source fallback is performed on integrity failure -- \
             re-run with --from-source to build from source"
        )
    }
}

fn build_update_http_client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()
        .map_err(|e| format!("failed to build HTTP client for updates: {e}"))
}

fn fetch_latest_release_from_url(url: &str) -> Result<Option<ReleaseInfo>, String> {
    let client = build_update_http_client(Duration::from_secs(15))?;
    let resp = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "MonoHarness-CLI")
        .send()
        .map_err(|e| format!("update check failed: {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("update check failed: HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .map_err(|e| format!("failed to read update check response: {e}"))?;
    parse_latest_release_json(&body).map(Some)
}

fn fetch_latest_release(repo: &str) -> Result<Option<ReleaseInfo>, String> {
    let url = std::env::var("MONO_UPDATE_CHECK_URL")
        .unwrap_or_else(|_| format!("https://api.github.com/repos/{repo}/releases/latest"));
    fetch_latest_release_from_url(&url)
}

#[cfg(not(windows))]
fn download_installer_script(url: &str) -> Result<Vec<u8>, String> {
    let client = build_update_http_client(Duration::from_secs(30))?;
    let resp = client
        .get(url)
        .header("User-Agent", "MonoHarness-CLI")
        .send()
        .map_err(|e| format!("failed to download installer '{url}': {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "failed to download installer '{url}': HTTP {}",
            resp.status()
        ));
    }
    resp.bytes()
        .map(|b| b.to_vec())
        .map_err(|e| format!("failed to read installer script '{url}': {e}"))
}

/// Executes `monoharness update` (`mono update` / `monoharness update`).
pub fn cmd_update(
    json_mode: bool,
    args: UpdateArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, String> {
    let repo = std::env::var("MONO_GITHUB_REPO").unwrap_or_else(|_| DEFAULT_GITHUB_REPO.to_owned());

    if args.check {
        let latest = fetch_latest_release(&repo)?;
        match latest {
            Some(info) => {
                let available = is_newer_version(&info.tag_name, CURRENT_VERSION);
                if json_mode {
                    let _ = writeln!(
                        out,
                        "{}",
                        json!({
                            "current_version": CURRENT_VERSION,
                            "latest_tag": info.tag_name,
                            "update_available": available,
                            "has_assets": info.has_assets,
                            "release_url": info.html_url,
                        })
                    );
                } else if available {
                    let _ = writeln!(
                        out,
                        "Update available: v{CURRENT_VERSION} -> {} ({})",
                        info.tag_name, info.html_url
                    );
                    let _ = writeln!(out, "Run `mono update` to install.");
                } else {
                    let _ = writeln!(
                        out,
                        "MonoHarness is up to date (v{CURRENT_VERSION}, latest {}).",
                        info.tag_name
                    );
                }
            }
            None => {
                if json_mode {
                    let _ = writeln!(
                        out,
                        "{}",
                        json!({
                            "current_version": CURRENT_VERSION,
                            "latest_tag": Value::Null,
                            "update_available": false,
                            "note": "no tagged GitHub release published yet; use --from-source to update from main",
                        })
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "Current version: v{CURRENT_VERSION}. No tagged GitHub release published yet."
                    );
                    let _ = writeln!(
                        out,
                        "Run `mono update --from-source` to update from `main`."
                    );
                }
            }
        }
        return Ok(0);
    }

    let installer_url = std::env::var("MONO_INSTALLER_URL").unwrap_or_else(|_| {
        if cfg!(windows) {
            format!("https://raw.githubusercontent.com/{repo}/main/scripts/install.ps1")
        } else {
            format!("https://raw.githubusercontent.com/{repo}/main/scripts/install.sh")
        }
    });

    if !json_mode {
        let _ = writeln!(
            err,
            "Updating MonoHarness (current v{CURRENT_VERSION}) via {installer_url}..."
        );
    }

    #[cfg(windows)]
    let status = {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!("irm {} | iex", ps_quote(&installer_url)),
        ]);
        if let Some(ver) = &args.version {
            cmd.env("MONO_VERSION", ver);
        }
        if args.from_source {
            cmd.env("MONO_FROM_SOURCE", "1");
        }
        cmd.status()
            .map_err(|e| format!("failed to launch PowerShell updater: {e}"))?
    };

    #[cfg(not(windows))]
    let status = {
        let script_bytes = download_installer_script(&installer_url)?;
        let mut cmd = Command::new("bash");
        cmd.args(["-s", "--"]);
        if args.from_source {
            cmd.arg("--from-source");
        }
        if let Some(ver) = &args.version {
            cmd.args(["--version", ver]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to run installer update: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(&script_bytes)
                .map_err(|e| format!("failed to feed installer script to bash: {e}"))?;
        }
        child
            .wait()
            .map_err(|e| format!("failed to wait for installer update: {e}"))?
    };

    if !status.success() {
        return Err(installer_failure_message(
            args.from_source,
            status.code().unwrap_or(1),
        ));
    }

    if json_mode {
        let _ = writeln!(
            out,
            "{}",
            json!({
                "status": "updated",
                "previous_version": CURRENT_VERSION,
                "target_version": args.version.as_deref().unwrap_or("latest"),
                "from_source": args.from_source,
            })
        );
    } else {
        let _ = writeln!(out, "MonoHarness updated successfully.");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("v1.0.0", "0.9.9"));
        assert!(!is_newer_version("v0.1.0", "0.1.0"));
        assert!(!is_newer_version("v0.0.9", "0.1.0"));
    }

    #[test]
    fn shell_and_ps_quoting_escape_embedded_quotes() {
        assert_eq!(shell_quote("v1.2.3"), "'v1.2.3'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(
            ps_quote("https://example.invalid/i.ps1"),
            "'https://example.invalid/i.ps1'"
        );
        assert_eq!(ps_quote("a'b"), "'a''b'");
    }

    #[test]
    fn installer_failure_message_distinguishes_source_from_prebuilt() {
        let source = installer_failure_message(true, 3);
        assert!(source.contains("source-build"), "{source}");
        assert!(source.contains("status 3"), "{source}");
        let prebuilt = installer_failure_message(false, 2);
        assert!(prebuilt.contains("status 2"), "{prebuilt}");
        assert!(prebuilt.contains("--from-source"), "{prebuilt}");
        assert!(!prebuilt.contains("source-build"), "{prebuilt}");
    }

    #[test]
    fn parses_github_latest_release_payload() {
        let raw = r#"{
            "tag_name": "v0.1.0",
            "html_url": "https://github.com/AMQStudio/MonoHarness/releases/tag/v0.1.0",
            "assets": [{"name": "monoharness-v0.1.0-x86_64-unknown-linux-gnu.tar.gz"}]
        }"#;
        let info = parse_latest_release_json(raw).expect("parse");
        assert_eq!(info.tag_name, "v0.1.0");
        assert!(info.has_assets);
    }

    #[test]
    fn fetch_latest_release_uses_native_http_without_curl() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = std::thread::spawn(move || {
            for idx in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    if idx == 0 {
                        let body = br#"{"tag_name":"v0.2.0","html_url":"https://example.invalid/r","assets":[{"name":"monoharness.tar.gz"}]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(body);
                    } else {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    let _ = stream.flush();
                }
            }
        });

        let ok = fetch_latest_release_from_url(&format!("http://{addr}/latest"))
            .expect("native http release check")
            .expect("Some(ReleaseInfo)");
        assert_eq!(ok.tag_name, "v0.2.0");
        assert!(ok.has_assets);

        let missing = fetch_latest_release_from_url(&format!("http://{addr}/missing"))
            .expect("404 maps to None");
        assert!(missing.is_none());

        let _ = srv.join();
    }
}
