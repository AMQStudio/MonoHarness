//! Sign-in with a code (OAuth device flow, RFC 8628): the person opens the page of the service on
//! any device and allows it there. The plugin gets a mark for the token, never a password.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use monoharness_workspace::waist2_io::load_state_dir_from_env;
use serde_json::{Value, json};

use crate::engine::{self, client, now_secs};
use crate::look::{key_env, text};

const TIMEOUT: Duration = Duration::from_secs(20);

fn file(state: &Path) -> PathBuf {
    state.join("login.json")
}

/// What every request to the service carries: who asks.
fn asking(looked: &Value) -> Vec<(&'static str, String)> {
    let login = &looked["login"];
    let mut form = vec![("client_id", text(login, "client_id").to_owned())];
    let secret = text(login, "client_secret");
    if !secret.is_empty() {
        let value = std::env::var(key_env(text(looked, "id"), secret));
        form.push(("client_secret", value.unwrap_or_default().trim().to_owned()));
    }
    form
}

fn allowed_hosts(looked: &Value) -> Vec<String> {
    looked["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn checked_url(raw: &str, hosts: &[String]) -> Result<reqwest::Url, String> {
    let url = engine::parse_safe_url(raw)?;
    let host = url.host_str().unwrap_or_default();
    if !engine::host_allowed(host, hosts) {
        return Err(format!("{host} is not in `hosts` of this plugin"));
    }
    Ok(url)
}

fn post(url: &str, hosts: &[String], form: &[(&str, String)]) -> Result<(u16, Value), String> {
    let url = checked_url(url, hosts)?;
    let mut body = reqwest::Url::parse("form:").map_err(|e| e.to_string())?;
    body.query_pairs_mut().extend_pairs(form);
    let request = client(TIMEOUT)?
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(body.query().unwrap_or_default().to_owned());
    let answer = request.send();
    let answer = answer.map_err(|_| "the service cannot be reached".to_owned())?;
    let status = answer.status().as_u16();
    let told = answer.text().unwrap_or_default();
    Ok((status, serde_json::from_str(&told).unwrap_or(Value::Null)))
}

/// Keeps a token for this account alone; one without a new way to renew it keeps the old way.
fn keep(state: &Path, mut token: Value, old: &Value) -> std::io::Result<Value> {
    token["until"] = json!(now_secs() + token["expires_in"].as_u64().unwrap_or(3600));
    if !token["refresh_token"].is_string() {
        token["refresh_token"] = old["refresh_token"].clone();
    }
    let new = state.join("login.new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(&new)?, token.to_string().as_bytes())?;
    std::fs::rename(new, file(state))?;
    Ok(token)
}

/// A token that still holds, renewed when it is about to end. `None` when the person has to sign
/// in (again).
pub fn token(looked: &Value, state: &Path) -> Option<String> {
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(file(state)).ok()?).ok()?;
    let of = |token: &Value| token["access_token"].as_str().map(str::to_owned);
    if kept["until"].as_u64().unwrap_or(0) > now_secs() + 30 {
        return of(&kept);
    }
    let mut form = asking(looked);
    form.push(("refresh_token", kept["refresh_token"].as_str()?.to_owned()));
    form.push(("grant_type", "refresh_token".to_owned()));
    let hosts = allowed_hosts(looked);
    let (status, new) = post(text(&looked["login"], "token_url"), &hosts, &form).ok()?;
    if status != 200 || of(&new).is_none() {
        return None;
    }
    of(&keep(state, new, &kept).ok()?)
}

/// Shows the code as a setup step and waits until the person allowed it.
pub fn run(looked: &Value) -> u8 {
    let state = load_state_dir_from_env().unwrap_or_else(|| PathBuf::from("."));
    let (event, code) = match sign_in(looked, &state) {
        Ok(()) => (json!({ "event": "completed", "summary": "Connected" }), 0),
        Err(why) => (json!({ "event": "failed", "error": why }), 1),
    };
    println!("{event}");
    code
}

fn sign_in(looked: &Value, state: &Path) -> Result<(), String> {
    let login = &looked["login"];
    let hosts = allowed_hosts(looked);
    let device_url = text(login, "device_url");
    let token_url = text(login, "token_url");
    checked_url(device_url, &hosts)?;
    checked_url(token_url, &hosts)?;
    let mut form = asking(looked);
    // Only the exchange for the token needs the secret.
    let secret = form.split_off(1);
    form.push(("scope", text(login, "scope").to_owned()));
    let (status, code) = post(device_url, &hosts, &form)?;
    let url = code["verification_uri"].as_str();
    let url = url.or(code["verification_url"].as_str());
    let redact_form = |msg: &str| {
        let vals: Vec<&str> = form
            .iter()
            .filter(|(k, _)| matches!(*k, "client_secret" | "refresh_token" | "device_code"))
            .map(|(_, v)| v.as_str())
            .collect();
        monoharness_workspace::waist2_io::redact::redact_encoded(msg, &vals, "***")
    };
    let (Some(url), Some(device)) = (url, code["device_code"].as_str()) else {
        return Err(format!(
            "the service gave no code ({status}): {}",
            redact_form(why(&code))
        ));
    };
    println!(
        "{}",
        json!({ "event": "oauth_link", "url": url, "code": code["user_code"] })
    );

    form.truncate(1);
    form.extend(secret);
    form.push(("device_code", device.to_owned()));
    let grant = "urn:ietf:params:oauth:grant-type:device_code";
    form.push(("grant_type", grant.to_owned()));
    let mut wait = Duration::from_secs(code["interval"].as_u64().unwrap_or(5));
    let end = Instant::now() + Duration::from_secs(code["expires_in"].as_u64().unwrap_or(900));
    while Instant::now() < end {
        std::thread::sleep(wait);
        // A line that broke for a moment is asked again.
        let Ok((status, told)) = post(token_url, &hosts, &form) else {
            continue;
        };
        match told["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => wait += Duration::from_secs(5),
            None if status == 200 && told["access_token"].is_string() => {
                return keep(state, told, &Value::Null)
                    .map(|_| ())
                    .map_err(|e| format!("the sign-in was not kept: {e}"));
            }
            _ => {
                let mut vals: Vec<&str> = form
                    .iter()
                    .filter(|(k, _)| {
                        matches!(*k, "client_secret" | "refresh_token" | "device_code")
                    })
                    .map(|(_, v)| v.as_str())
                    .collect();
                if let Some(tok) = told["access_token"].as_str() {
                    vals.push(tok);
                }
                if let Some(tok) = told["refresh_token"].as_str() {
                    vals.push(tok);
                }
                let cleaned = monoharness_workspace::waist2_io::redact::redact_encoded(
                    why(&told),
                    &vals,
                    "***",
                );
                return Err(format!("the sign-in ended ({status}): {cleaned}"));
            }
        }
    }
    Err("nobody used the code in time".to_owned())
}

fn why(told: &Value) -> &str {
    let said = told["error_description"].as_str();
    said.or(told["error"].as_str()).unwrap_or("no reason given")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renewed_token_keeps_the_way_to_renew_it_again() {
        let dir = tempfile::tempdir().expect("a folder");
        let old = json!({ "refresh_token": "again" });
        let new = json!({ "access_token": "a", "expires_in": 100 });
        keep(dir.path(), new, &old).expect("kept");
        let looked = json!({ "id": "x", "login": {} });
        assert_eq!(token(&looked, dir.path()).as_deref(), Some("a"));
        let kept = std::fs::read_to_string(file(dir.path())).expect("the file");
        assert!(kept.contains("\"refresh_token\":\"again\""));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file(dir.path()))
                .expect("the file")
                .permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn who_never_signed_in_has_no_token() {
        let dir = tempfile::tempdir().expect("a folder");
        assert_eq!(token(&json!({}), dir.path()), None);
    }

    #[test]
    fn post_rejects_userinfo_malformed_and_disallowed_hosts() {
        let approved = vec!["accounts.google.com".to_owned(), "evil.com".to_owned()];
        let why = post(
            "https://accounts.google.com:443@evil.com/token",
            &approved,
            &[],
        )
        .expect_err("userinfo");
        assert!(why.contains("userinfo"), "{why}");
        let why = post("not-a-url", &approved, &[]).expect_err("malformed");
        assert!(why.contains("invalid address"), "{why}");
        let why = post("http://evil.com/token", &approved, &[]).expect_err("http");
        assert!(why.contains("https"), "{why}");
        let why = post(
            "https://other.example/token",
            &["accounts.google.com".to_owned()],
            &[],
        )
        .expect_err("disallowed host");
        assert!(why.contains("is not in `hosts`"), "{why}");
    }

    #[test]
    fn token_refresh_never_contacts_disallowed_or_userinfo_urls() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let dir = tempfile::tempdir().expect("a folder");
        let expired = json!({ "access_token": "old", "refresh_token": "secret", "until": 1 });
        std::fs::write(file(dir.path()), expired.to_string()).expect("kept");

        for (hosts, url) in [
            (
                json!(["allowed.example"]),
                format!("http://127.0.0.1:{port}/token"),
            ),
            (
                json!(["allowed.example", "127.0.0.1"]),
                format!("http://allowed.example:80@127.0.0.1:{port}/token"),
            ),
        ] {
            let looked = json!({
                "id": "x",
                "hosts": hosts,
                "login": { "token_url": url, "client_id": "c" },
            });
            assert_eq!(token(&looked, dir.path()), None);
        }
        assert!(matches!(
            listener.accept(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
        ));
    }
}
