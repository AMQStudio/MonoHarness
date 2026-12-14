//! `monoharness-lab adapter-check` preflight validator (fair-competitor-adapters spec).
//!
//! Spawns the adapter's Python entrypoint over the stdio NDJSON protocol
//! (`lab/adapters/common.py`), runs the `init` + `health` handshake, and
//! verifies the real upstream runtime binding: non-stub upstream version,
//! official-configuration SHA-256 digest (recomputed from the redacted
//! normalized config), model/tool-surface parity metadata, and the declared
//! `supported_pillars` list. Fails closed (report `ok == false` with explicit
//! reasons) on a missing binary/SDK, stub responses, or misconfiguration —
//! never a fabricated pass.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::LabError;
use crate::baseline::BaselineKind;

/// Result of one `adapter-check` preflight run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterCheckReport {
    /// Canonical adapter slug under `lab/adapters/`.
    pub adapter: String,
    /// True only when every handshake check passed.
    pub ok: bool,
    /// Real upstream binary/SDK version reported by the adapter.
    pub upstream_version: Option<String>,
    /// Upstream release pinned by the adapter, when it declares one.
    pub pinned_version: Option<String>,
    /// SHA-256 of the canonical secret-redacted official configuration.
    pub config_digest: Option<String>,
    /// Model identifier the adapter reports for parity comparison.
    pub model: Option<String>,
    /// Declared upstream tool surface.
    pub tool_surface: Vec<String>,
    /// Declared evaluation pillars this adapter natively supports.
    pub supported_pillars: Vec<String>,
    /// Whether the adapter constructed its real upstream runtime.
    pub sdk_verified: bool,
    /// Adapter-reported unavailability reason, when any.
    pub unavailable_reason: Option<String>,
    /// Explicit failure reasons; empty iff `ok`.
    pub reasons: Vec<String>,
}

impl AdapterCheckReport {
    fn failed(adapter: &str, reasons: Vec<String>) -> Self {
        Self {
            adapter: adapter.to_owned(),
            ok: false,
            upstream_version: None,
            pinned_version: None,
            config_digest: None,
            model: None,
            tool_surface: Vec::new(),
            supported_pillars: Vec::new(),
            sdk_verified: false,
            unavailable_reason: None,
            reasons,
        }
    }
}

/// Adapter slugs whose handshake `adapter` field legitimately differs from
/// the directory slug (historical naming in `langgraph_langmem/adapter.py`).
fn adapter_name_aliases(slug: &str) -> &'static [&'static str] {
    match slug {
        "langgraph_langmem" => &["langmem"],
        _ => &[],
    }
}

fn is_stub_version(version: &str) -> bool {
    let lowered = version.trim().to_lowercase();
    if lowered.is_empty() || lowered == "none" || lowered == "null" {
        return true;
    }
    [
        "stub",
        "unknown",
        "unavailable",
        "not installed",
        "not found",
        "mock",
        "fake",
    ]
    .iter()
    .any(|marker| lowered.contains(marker))
}

fn is_snake_case(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Canonical JSON serialization matching `common.py` `canonical_config_json`:
/// sorted object keys, compact separators, UTF-8 string escaping via serde.
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()))
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned()));
                out.push(':');
                if let Some(item) = map.get(*key) {
                    canonical_json(item, out);
                }
            }
            out.push('}');
        }
    }
}

/// SHA-256 (hex) of the canonical form of a JSON value.
#[must_use]
pub fn canonical_digest(value: &Value) -> String {
    let mut rendered = String::new();
    canonical_json(value, &mut rendered);
    let digest = Sha256::digest(rendered.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn string_field(metadata: &Value, key: &str) -> Option<String> {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn string_list_field(metadata: &Value, key: &str) -> Option<Vec<String>> {
    let items = metadata.get(key)?.as_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(item.as_str()?.to_owned());
    }
    Some(out)
}

/// Validates one adapter handshake metadata payload (pure; no subprocess).
///
/// `expected_model`, when non-empty, must match the reported model exactly
/// (fair-comparison parity). The configuration digest is recomputed from
/// the reported redacted `config` and must match `config_digest`.
#[must_use]
pub fn validate_adapter_metadata(
    slug: &str,
    metadata: &Value,
    expected_model: Option<&str>,
) -> AdapterCheckReport {
    let mut reasons: Vec<String> = Vec::new();

    if let Some(reported) = string_field(metadata, "adapter") {
        let accepted = reported == slug || adapter_name_aliases(slug).contains(&reported.as_str());
        if !accepted {
            reasons.push(format!(
                "adapter name mismatch: expected '{slug}', got '{reported}'"
            ));
        }
    } else {
        reasons.push("metadata missing 'adapter' name".to_owned());
    }

    if let Some(protocol) = string_field(metadata, "protocol")
        && protocol != "stdio_ndjson"
    {
        reasons.push(format!("unsupported protocol '{protocol}'"));
    }

    let sdk_verified = metadata
        .get("sdk_verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let unavailable_reason = string_field(metadata, "unavailable_reason");
    if !sdk_verified {
        match &unavailable_reason {
            Some(reason) => reasons.push(format!("upstream runtime unavailable: {reason}")),
            None => reasons
                .push("sdk_verified is not true: upstream runtime did not construct".to_owned()),
        }
    }

    let upstream_version = string_field(metadata, "upstream_version");
    match &upstream_version {
        Some(version) if !is_stub_version(version) => {}
        Some(version) => reasons.push(format!(
            "upstream version is empty or stub-like: '{version}'"
        )),
        None => reasons.push("metadata missing upstream_version".to_owned()),
    }
    let pinned_version = string_field(metadata, "pinned_version");

    let config_digest = string_field(metadata, "config_digest");
    match (&config_digest, metadata.get("config")) {
        (Some(digest), Some(config)) => {
            if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                reasons.push(format!(
                    "config_digest is not a SHA-256 hex digest: '{digest}'"
                ));
            } else if canonical_digest(config) != *digest {
                reasons.push(
                    "config_digest does not match recomputed digest of reported config".to_owned(),
                );
            }
        }
        (Some(_), None) => {
            reasons.push("metadata missing config for digest verification".to_owned())
        }
        _ => reasons.push("metadata missing config_digest".to_owned()),
    }

    let model = string_field(metadata, "model");
    match (&model, expected_model) {
        (_, Some(expected)) if !expected.is_empty() => {
            if model.as_deref() != Some(expected) {
                reasons.push(format!(
                    "model parity mismatch: expected '{expected}', got '{}'",
                    model.as_deref().unwrap_or("<missing>")
                ));
            }
        }
        (Some(_), _) => {}
        _ => reasons.push("metadata missing model parity field".to_owned()),
    }

    let tool_surface = string_list_field(metadata, "tool_surface");
    match &tool_surface {
        Some(items) if !items.is_empty() && items.iter().all(|i| !i.trim().is_empty()) => {}
        Some(_) => reasons.push("tool_surface is empty".to_owned()),
        None => reasons.push("metadata missing tool_surface (or contains non-strings)".to_owned()),
    }

    let supported_pillars = string_list_field(metadata, "supported_pillars");
    match &supported_pillars {
        Some(items) if !items.is_empty() => {
            if let Some(bad) = items.iter().find(|i| !is_snake_case(i)) {
                reasons.push(format!("supported_pillars entry not snake_case: '{bad}'"));
            }
            let mut seen = std::collections::BTreeSet::new();
            if let Some(dup) = items.iter().find(|i| !seen.insert((*i).clone())) {
                reasons.push(format!("supported_pillars contains duplicate: '{dup}'"));
            }
        }
        Some(_) => reasons.push("supported_pillars is empty".to_owned()),
        None => {
            reasons.push("metadata missing supported_pillars (or contains non-strings)".to_owned())
        }
    }

    AdapterCheckReport {
        adapter: slug.to_owned(),
        ok: reasons.is_empty(),
        upstream_version,
        pinned_version,
        config_digest,
        model,
        tool_surface: tool_surface.unwrap_or_default(),
        supported_pillars: supported_pillars.unwrap_or_default(),
        sdk_verified,
        unavailable_reason,
        reasons,
    }
}

struct NdjsonClient {
    stdin: std::process::ChildStdin,
    rx: mpsc::Receiver<Result<String, String>>,
}

impl NdjsonClient {
    fn send(&mut self, payload: &Value, timeout: Duration) -> Result<Value, String> {
        let line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        writeln!(self.stdin, "{line}").map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;
        let raw = self
            .rx
            .recv_timeout(timeout)
            .map_err(|_| "timeout waiting for adapter response".to_owned())?
            .map_err(|e| format!("adapter stdout closed: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("invalid NDJSON from adapter: {e}"))
    }
}

fn kill_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs the live `init` + `health` handshake against the adapter at
/// `lab/adapters/<slug>/adapter.py` under `workspace_root`.
///
/// The adapter process runs with a fresh temp state dir; generation parity
/// values (`model`) and the proxy endpoint are passed in the init payload
/// exactly as a benchmark run would pass them.
pub fn check_adapter(
    kind: BaselineKind,
    workspace_root: &Path,
    model: Option<&str>,
    proxy_url: &str,
    timeout: Duration,
) -> Result<AdapterCheckReport, LabError> {
    let slug = kind.slug();
    let script = kind.adapter_script_path(workspace_root);
    if !script.is_file() {
        return Ok(AdapterCheckReport::failed(
            slug,
            vec![format!("adapter script not found: '{}'", script.display())],
        ));
    }
    let state_tmp = TempDir::new()?;
    let state_dir = state_tmp.path().join("adapter_check_state");
    fs::create_dir_all(&state_dir)?;

    let mut cmd = Command::new("python3");
    cmd.arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONDONTWRITEBYTECODE", "1");
    if workspace_root.as_os_str().is_empty() {
        // Keep the caller's cwd (workspace root by convention).
    } else {
        cmd.current_dir(workspace_root);
    }
    if let Ok(key) = std::env::var("LAB_PROXY_API_KEY") {
        cmd.env("LAB_PROXY_API_KEY", key);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return Ok(AdapterCheckReport::failed(
                slug,
                vec![format!("failed to launch adapter process: {err}")],
            ));
        }
    };
    let Some(stdin) = child.stdin.take() else {
        kill_and_wait(&mut child);
        return Err(LabError::Protocol("missing adapter stdin".to_owned()));
    };
    let Some(stdout) = child.stdout.take() else {
        kill_and_wait(&mut child);
        return Err(LabError::Protocol("missing adapter stdout".to_owned()));
    };
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let quit = line.is_err();
            let item = line.map_err(|e| e.to_string());
            if tx.send(item).is_err() || quit {
                break;
            }
        }
    });
    let mut client = NdjsonClient { stdin, rx };

    let init_req = serde_json::json!({
        "op": "init",
        "scenario_id": "adapter-check",
        "run_seed": 1,
        "sim_time_rfc3339": "2026-01-01T00:00:00Z",
        "restart_epoch": 0,
        "sealed_mode": false,
        "state_dir": state_dir.to_string_lossy(),
        "proxy_url": proxy_url,
        "model": model.unwrap_or(""),
        "embedder_url": "",
    });
    let init_resp = match client.send(&init_req, timeout) {
        Ok(resp) => resp,
        Err(err) => {
            kill_and_wait(&mut child);
            return Ok(AdapterCheckReport::failed(
                slug,
                vec![format!("init handshake failed: {err}")],
            ));
        }
    };

    let metadata = match client.send(&serde_json::json!({"op": "health"}), timeout) {
        Ok(health) if health.get("config_digest").is_some() => health,
        Ok(health) => health
            .get("adapter_metadata")
            .cloned()
            .unwrap_or_else(|| init_resp.get("adapter_metadata").cloned().unwrap_or(health)),
        Err(_) => init_resp
            .get("adapter_metadata")
            .cloned()
            .unwrap_or_else(|| init_resp.clone()),
    };

    let report = validate_adapter_metadata(slug, &metadata, model);
    let _ = client.send(
        &serde_json::json!({"op": "shutdown"}),
        Duration::from_secs(5),
    );
    kill_and_wait(&mut child);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata_with(version: &str) -> Value {
        let config = json!({"model": "m1", "provider": "custom", "nested": {"b": 1, "a": "x"}});
        let digest = canonical_digest(&config);
        json!({
            "adapter": "openclaw",
            "protocol": "stdio_ndjson",
            "protocol_version": 1,
            "upstream_version": version,
            "pinned_version": null,
            "config": config,
            "config_digest": digest,
            "model": "m1",
            "tool_surface": ["openclaw.agent"],
            "supported_pillars": ["memory", "execution"],
            "sdk_verified": true,
            "unavailable_reason": null,
        })
    }

    #[test]
    fn canonical_json_sorts_keys() {
        let value = json!({"b": 1, "a": "x"});
        let mut rendered = String::new();
        canonical_json(&value, &mut rendered);
        assert_eq!(rendered, "{\"a\":\"x\",\"b\":1}");
    }

    #[test]
    fn valid_metadata_passes() {
        let report =
            validate_adapter_metadata("openclaw", &metadata_with("2026.12.11"), Some("m1"));
        assert!(report.ok, "reasons: {:?}", report.reasons);
        assert!(report.sdk_verified);
    }

    #[test]
    fn stub_version_fails_closed() {
        let report = validate_adapter_metadata("openclaw", &metadata_with("stub-1.0"), None);
        assert!(!report.ok);
        assert!(report.reasons.iter().any(|r| r.contains("stub-like")));
    }

    #[test]
    fn unavailable_runtime_fails_closed() {
        let mut meta = metadata_with("2026.12.11");
        meta["sdk_verified"] = json!(false);
        meta["unavailable_reason"] = json!("openclaw binary not found on PATH");
        let report = validate_adapter_metadata("openclaw", &meta, None);
        assert!(!report.ok);
        assert!(
            report
                .reasons
                .iter()
                .any(|r| r.contains("not found on PATH"))
        );
    }

    #[test]
    fn digest_mismatch_fails() {
        let mut meta = metadata_with("2026.12.11");
        meta["config"] = json!({"model": "tampered"});
        let report = validate_adapter_metadata("openclaw", &meta, None);
        assert!(!report.ok);
        assert!(report.reasons.iter().any(|r| r.contains("config_digest")));
    }

    #[test]
    fn empty_pillars_and_model_mismatch_fail() {
        let mut meta = metadata_with("2026.12.11");
        meta["supported_pillars"] = json!([]);
        let report = validate_adapter_metadata("openclaw", &meta, Some("other-model"));
        assert!(!report.ok);
        assert!(
            report
                .reasons
                .iter()
                .any(|r| r.contains("supported_pillars is empty"))
        );
        assert!(
            report
                .reasons
                .iter()
                .any(|r| r.contains("model parity mismatch"))
        );
    }

    #[test]
    fn missing_script_fails_closed() {
        let root = TempDir::new().expect("tempdir");
        let report = check_adapter(
            BaselineKind::OpenClaw,
            root.path(),
            Some("m1"),
            "",
            Duration::from_secs(5),
        )
        .expect("report");
        assert!(!report.ok);
        assert!(report.reasons.iter().any(|r| r.contains("not found")));
    }

    #[test]
    fn live_handshake_with_fake_adapter() {
        let root = TempDir::new().expect("tempdir");
        let dir = root.path().join("lab/adapters/openclaw");
        fs::create_dir_all(&dir).expect("mkdir");
        let script = concat!(
            "import sys,json,hashlib\n",
            "cfg={'model':'m1','provider':'custom'}\n",
            "digest=hashlib.sha256(json.dumps(cfg,sort_keys=True,separators=(',',':')).encode()).hexdigest()\n",
            "meta={'adapter':'openclaw','protocol':'stdio_ndjson','upstream_version':'2026.12.11',",
            "'config':cfg,'config_digest':digest,'model':'m1','tool_surface':['openclaw.agent'],",
            "'supported_pillars':['memory'],'sdk_verified':True,'unavailable_reason':None}\n",
            "for line in sys.stdin:\n",
            " req=json.loads(line)\n",
            " if req.get('op')=='init': resp=dict(meta); resp['ok']=True\n",
            " elif req.get('op')=='health': resp=dict(meta); resp['ok']=True\n",
            " elif req.get('op')=='shutdown': resp={'ok':True}\n",
            " else: resp={'ok':False}\n",
            " sys.stdout.write(json.dumps(resp)+'\\n'); sys.stdout.flush()\n",
            " if req.get('op')=='shutdown': break\n",
        );
        fs::write(dir.join("adapter.py"), script).expect("write fake adapter");
        let report = check_adapter(
            BaselineKind::OpenClaw,
            root.path(),
            Some("m1"),
            "",
            Duration::from_secs(10),
        )
        .expect("report");
        assert!(report.ok, "reasons: {:?}", report.reasons);
        assert_eq!(report.upstream_version.as_deref(), Some("2026.12.11"));
    }
}
