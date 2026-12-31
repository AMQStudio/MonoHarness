//! HTTP-boundary tests for the Extension API shared contract:
//! - Contract 3: `GET /api/plugins/{id}/blob/{handle}` via Waist-2 `blob/get` with `Range`
//! - Contract 4: non-blocking `event/notify` delivery for `session.deleted`
//! - Contract 5: `PartBody::PluginPart` serialization for plugin receipt `ui_parts`
//! - Contract 6: disabling a plugin stops it, never restarts it, and returns `503 plugin_unavailable`

use crate::common;

use std::os::unix::fs::PermissionsExt;

use axum::body::Body;
use axum::http::StatusCode;
use monoharness_gateway::PluginState;
use monoharness_web::turn_fold::PartBody;
use serde_json::{Value, json};

use common::{boot_from_toml, call_with_headers as call, json_req, ollama_config, serve_fake};

const FAKE_PLUGIN_PY: &str = r#"#!/usr/bin/env python3
import hashlib, json, os, sys

EVENT_LOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "events.jsonl")
BLOB_DATA = b"0123456789abcdef"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {}
    if method == "body/discover":
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "body_id": "extdemo",
                "protocol_version": {"major": 1, "minor": 0},
                "places": [],
                "capabilities": [{
                    "id": "extdemo.ping",
                    "description": "ping",
                    "places": [],
                    "flags": {
                        "communicative": False,
                        "identity_changing": False,
                        "irreversible": False,
                        "pin_static_core": False,
                        "gateway_internal": False
                    },
                    "typical_latency_ms": 5,
                    "capability_schema_hash": "0" * 64
                }]
            }
        })
    elif method == "body/heartbeat":
        send({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}})
    elif method == "body/shutdown":
        send({"jsonrpc": "2.0", "id": rid, "result": {"accepted": True}})
        break
    elif method == "blob/get":
        ref = params.get("blob_ref", "")
        if ref == "ws/alice/hello.txt":
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "blob_ref": ref,
                    "sha256": hashlib.sha256(BLOB_DATA).hexdigest(),
                    "byte_len": len(BLOB_DATA),
                    "bytes": list(BLOB_DATA),
                    "mime": "text/plain",
                    "content_type": "text/plain"
                }
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "error": {"code": -32001, "message": "blob_not_found"}
            })
    elif method == "event/notify":
        with open(EVENT_LOG, "a", encoding="utf-8") as fh:
            fh.write(json.dumps(params) + "\n")
        send({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}})
    else:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "not found"}})
"#;

fn get_req_with_headers(
    uri: &str,
    env: &common::Env,
    range: Option<&str>,
) -> axum::http::Request<Body> {
    let mut builder = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie);
    if let Some(r) = range {
        builder = builder.header("range", r);
    }
    builder.body(Body::empty()).expect("request")
}

async fn wait_for_session_deleted(
    event_log: &std::path::Path,
    line_idx: usize,
    expected_place: &str,
    expected_delete_files: bool,
) {
    let ev_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < ev_deadline {
        if let Ok(text) = std::fs::read_to_string(event_log)
            && let Some(line) = text.lines().nth(line_idx)
        {
            let ev: Value = serde_json::from_str(line).expect("json");
            assert_eq!(ev["event"], "session.deleted");
            assert_eq!(ev["payload"]["place"], expected_place);
            assert_eq!(ev["payload"]["delete_files"], expected_delete_files);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    panic!("expected event/notify line {line_idx} for session.deleted ({expected_place}, delete_files={expected_delete_files})");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn extension_api_contracts_3_4_5_6_end_to_end() {
    let base = serve_fake("{}");
    let tmp = tempfile::tempdir().expect("tempdir");
    let plugin_dir = tmp.path().join("plugins").join("extdemo");
    std::fs::create_dir_all(&plugin_dir).expect("mkdir plugin");

    let script = plugin_dir.join("fake_plugin.py");
    std::fs::write(&script, FAKE_PLUGIN_PY).expect("write script");
    let mut perms = std::fs::metadata(&script).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).expect("chmod");

    let event_log = plugin_dir.join("events.jsonl");
    std::fs::write(
        plugin_dir.join("mono.plugin.toml"),
        r#"
id = "extdemo"
name = "Ext Demo"

[contributes.events]
observe = ["session.deleted", "soul.deleted", "turn.completed"]
"#,
    )
    .expect("write manifest");

    let extra = format!(
        r#"
[plugins.extdemo]
enabled = true
kind = "capability"
transport = "stdio"
command = "{}"
args = []
sandbox = false
"#,
        script.display()
    );

    let env = boot_from_toml(ollama_config(&base, &extra), "ext-api-e2e-", None).await;
    {
        let mut roots = env
            .state
            .plugin_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        roots.push(tmp.path().join("plugins"));
    }

    // Start the plugin through the real supervisor and wait for Running.
    let _ = env.state.owner.supervisor().start("extdemo").await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let info = env.state.owner.supervisor().info("extdemo");
        if let Some(ref info) = info
            && info.state == PluginState::Running
            && info.body_id.is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fake plugin never reached Running: {info:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // --- Contract 3: blob/get + Range ---
    let (status, headers, body) = call(
        &env.app,
        get_req_with_headers(
            "/api/plugins/extdemo/blob/ws%2Falice%2Fhello.txt",
            &env,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "0123456789abcdef");
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/plain")
    );
    assert_eq!(
        headers.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );

    // Valid Range -> 206 Partial Content.
    let (status, headers, body) = call(
        &env.app,
        get_req_with_headers(
            "/api/plugins/extdemo/blob/ws%2Falice%2Fhello.txt",
            &env,
            Some("bytes=0-3"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{body}");
    assert_eq!(body, "0123");
    assert_eq!(
        headers.get("content-range").and_then(|v| v.to_str().ok()),
        Some("bytes 0-3/16")
    );

    // Unsatisfiable Range -> 416.
    let (status, _, _) = call(
        &env.app,
        get_req_with_headers(
            "/api/plugins/extdemo/blob/ws%2Falice%2Fhello.txt",
            &env,
            Some("bytes=99-120"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);

    // Unknown handle -> 404 blob_not_found.
    let (status, _, body) = call(
        &env.app,
        get_req_with_headers(
            "/api/plugins/extdemo/blob/ws%2Falice%2Fmissing.txt",
            &env,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("blob_not_found"), "{body}");

    // Invalid handles -> 400 invalid_blob_handle.
    for bad in [
        "ws%2F..%2Fsecret.txt",
        "ws%5Calice%5Ca.txt",
        &"a".repeat(513),
    ] {
        let (status, _, body) = call(
            &env.app,
            get_req_with_headers(&format!("/api/plugins/extdemo/blob/{bad}"), &env, None),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "handle={bad}: {body}");
        assert!(body.contains("invalid_blob_handle"), "handle={bad}: {body}");
    }

    // --- Contract 4a: session.deleted without delete_files emits delete_files: false ---
    let (status, _, body) = call(
        &env.app,
        json_req(
            "DELETE",
            "/api/sessions/web%3Asoul%3Akeep-art",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_session_deleted(&event_log, 0, "web:soul:keep-art", false).await;

    // --- Contract 4b: session.deleted?delete_files=true -> event/notify ---
    let (status, _, body) = call(
        &env.app,
        json_req(
            "DELETE",
            "/api/sessions/web%3Asoul%3A77b3ea04?delete_files=true",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_session_deleted(&event_log, 1, "web:soul:77b3ea04", true).await;

    // --- Contract 4c/4d: channel DELETE forwards delete_files choice over session.deleted ---
    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/channels",
            &json!({ "title": "Keep Docs", "members": ["soul"], "main": "soul" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ch_keep_place = serde_json::from_str::<Value>(&body).expect("json")["place"]
        .as_str()
        .expect("place")
        .to_owned();
    let ch_keep_id = ch_keep_place
        .strip_prefix("web:ch-")
        .expect("channel place prefix");

    let (status, _, body) = call(
        &env.app,
        json_req(
            "DELETE",
            &format!("/api/channels/{ch_keep_id}"),
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).expect("json")["delete_files"],
        false
    );
    wait_for_session_deleted(&event_log, 2, &ch_keep_place, false).await;

    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/channels",
            &json!({ "title": "Delete Docs", "members": ["soul"], "main": "soul" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ch_del_place = serde_json::from_str::<Value>(&body).expect("json")["place"]
        .as_str()
        .expect("place")
        .to_owned();
    let ch_del_id = ch_del_place
        .strip_prefix("web:ch-")
        .expect("channel place prefix");

    let (status, _, body) = call(
        &env.app,
        json_req(
            "DELETE",
            &format!("/api/channels/{ch_del_id}?delete_files=1"),
            &json!({ "delete_files": true }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).expect("json")["delete_files"],
        true
    );
    wait_for_session_deleted(&event_log, 3, &ch_del_place, true).await;

    // --- Contract 5: PartBody::PluginPart wire shape ---
    let part = PartBody::PluginPart {
        part_type: "plugin:extdemo/card".to_owned(),
        plugin_id: "extdemo".to_owned(),
        part_kind: "card".to_owned(),
        data: json!({ "title": "Report", "blob_handle": "ws/alice/hello.txt" }),
    };
    let encoded = serde_json::to_value(&part).expect("serialize");
    assert_eq!(encoded["kind"], "plugin_part");
    assert_eq!(encoded["part_type"], "plugin:extdemo/card");
    assert_eq!(encoded["plugin_id"], "extdemo");
    assert_eq!(encoded["part_kind"], "card");
    assert_eq!(encoded["data"]["title"], "Report");

    // --- Contract 6: disable stops plugin, no restart, 503 plugin_unavailable ---
    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/plugins/extdemo/disable",
            &json!({}),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let info = env
        .state
        .owner
        .supervisor()
        .info("extdemo")
        .expect("extdemo still known in supervisor");
    assert!(!info.enabled, "expected enabled=false after disable");
    assert_eq!(
        info.state,
        PluginState::Stopped,
        "disabled plugin must stay stopped"
    );

    // blob/{handle} -> 503 plugin_unavailable
    let (status, _, body) = call(
        &env.app,
        get_req_with_headers(
            "/api/plugins/extdemo/blob/ws%2Falice%2Fhello.txt",
            &env,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("plugin_unavailable"), "{body}");

    // ui/invoke -> 503 plugin_unavailable
    let (status, _, body) = call(
        &env.app,
        json_req(
            "POST",
            "/api/plugins/extdemo/ui/invoke",
            &json!({ "capability": "extdemo.ping", "payload": {} }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("plugin_unavailable"), "{body}");

    // Uninstalled plugin -> 404 plugin_not_found
    let (status, _, body) = call(
        &env.app,
        get_req_with_headers("/api/plugins/never-installed/blob/abc", &env, None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("plugin_not_found"), "{body}");
}
