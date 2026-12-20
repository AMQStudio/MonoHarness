//! Golden tests for the main HTTP API responses and the turn SSE stream (R0 behaviour lock).
//!
//! Boots the real router against a scripted model provider and records status, souls, sessions,
//! models, a full chat turn stream (every `event:` name and `data:` frame, including `part.*`
//! and metrics frames), the resulting message history and the turn-metrics export. Values that
//! change on every run (clock readings, temp paths, random ids) are replaced by placeholders;
//! everything else, including field order, is compared byte-for-byte with the file next to
//! this test.
//!
//! Regenerate only when a behaviour change is intended: `MONO_GOLDEN_UPDATE=1 cargo test -p
//! monoharness-web --test golden_api`.

use crate::common;

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use monoharness_reason::{ScriptedModelProvider, ScriptedReply};
use serde_json::{Value, json};

use common::{Env, boot_from_toml, call_with_headers, json_req, ollama_config};

/// Keys whose values are clock readings, durations or per-run identifiers. Their value is
/// replaced by `<key:type>`, so the golden still locks the key, its position and its JSON type.
const VOLATILE_KEYS: &[&str] = &[
    "at",
    "at_ms",
    "created_at",
    "created_at_ms",
    "duration_ms",
    "elapsed_ms",
    "finished_at",
    "finished_at_ms",
    "last_active_ms",
    "last_activity_ms",
    "last_event_ms",
    "last_message_ms",
    "latency_ms",
    "model_ms",
    "now_ms",
    "pid",
    "server_time_ms",
    "since_ms",
    "started_at",
    "started_at_ms",
    "t0",
    "t1",
    "timestamp_ms",
    "ts",
    "ts_ms",
    "turn_id",
    "updated_at",
    "updated_at_ms",
    "uptime_ms",
    "uptime_s",
    "uptime_secs",
    "waiting_background_ms",
    "waiting_user_ms",
    "wall_ms",
];

struct Masks {
    replacements: Vec<(String, &'static str)>,
}

impl Masks {
    fn new(env: &Env) -> Self {
        let dir = env.dir.path().display().to_string();
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).display().to_string();
        let mut replacements = vec![(dir, "<DATA_DIR>"), (tmp, "<TARGET_TMPDIR>")];
        replacements.push((env.csrf.clone(), "<CSRF>"));
        Self { replacements }
    }

    fn text(&self, raw: &str) -> String {
        let mut out = raw.to_owned();
        for (from, to) in &self.replacements {
            if !from.is_empty() {
                out = out.replace(from.as_str(), to);
            }
        }
        out
    }

    fn value(&self, v: &mut Value, key: Option<&str>) {
        if key.is_some_and(|k| VOLATILE_KEYS.contains(&k)) && !v.is_null() {
            let kind = match v {
                Value::Number(_) => "number",
                Value::String(_) => "string",
                _ => "value",
            };
            *v = json!(format!("<{}:{kind}>", key.unwrap_or_default()));
            return;
        }
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(items) => {
                for item in items {
                    self.value(item, None);
                }
            }
            Value::Object(map) => {
                for (k, item) in map.iter_mut() {
                    self.value(item, Some(k.as_str()));
                }
            }
            _ => {}
        }
    }

    fn body(&self, body: &str) -> String {
        match serde_json::from_str::<Value>(body) {
            Ok(mut v) => {
                self.value(&mut v, None);
                serde_json::to_string_pretty(&v).expect("json")
            }
            Err(_) => self.text(body),
        }
    }

    /// One line per SSE line: `event:` names verbatim, `data:` frames as masked compact JSON.
    fn sse(&self, body: &str) -> String {
        let mut out = String::new();
        for line in body.lines() {
            if let Some(data) = line.strip_prefix("data: ") {
                let rendered = match serde_json::from_str::<Value>(data) {
                    Ok(mut v) => {
                        self.value(&mut v, None);
                        v.to_string()
                    }
                    Err(_) => self.text(data),
                };
                writeln!(out, "data: {rendered}").expect("write");
            } else {
                writeln!(out, "{}", self.text(line)).expect("write");
            }
        }
        out
    }
}

fn speak_reply(place: &str, text: &str) -> ScriptedReply {
    ScriptedReply::text(
        json!({
            "acts": [
                {"act": "think", "thought": "The owner said hello.", "motivation": 3, "confidence_0_20": 10, "used_ids": []},
                {"act": "act", "capability_id": "chat.speak", "places": [place], "people": [], "payload": text, "motivation": 4, "confidence_0_20": 12, "used_ids": []}
            ]
        })
        .to_string(),
    )
}

fn assert_golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(name);
    if std::env::var_os("MONO_GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, actual).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read golden {}: {e}", path.display()));
    assert!(
        expected == actual,
        "golden {name} differs from the current output; behaviour changed.\n--- expected\n{expected}\n--- actual\n{actual}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn api_responses_and_turn_stream_are_golden() {
    let provider = Arc::new(ScriptedModelProvider::new());
    provider.push(speak_reply("web:soul", "Hello! How can I help today?"));
    let env = boot_from_toml(
        ollama_config("http://127.0.0.1:9", ""),
        "web-golden-",
        Some(provider),
    )
    .await;
    let masks = Masks::new(&env);
    let mut out = String::new();

    let gets = [
        "/api/status",
        "/api/setup/status",
        "/api/souls",
        "/api/souls/soul/sessions",
        "/api/models",
    ];
    for uri in gets {
        let (status, headers, body) =
            call_with_headers(&env.app, json_req("GET", uri, &json!({}), &env, false)).await;
        let ctype = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        writeln!(
            out,
            "===== GET {uri} -> {status} ({ctype})\n{}\n",
            masks.body(&body)
        )
        .expect("write");
    }

    let (status, headers, body) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            "/api/sessions/web:soul/chat",
            &json!({ "text": "Hello there" }),
            &env,
            true,
        ),
    )
    .await;
    let ctype = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    writeln!(
        out,
        "===== POST /api/sessions/web:soul/chat -> {status} ({ctype})\n{}",
        masks.sse(&body)
    )
    .expect("write");

    let after = [
        "/api/sessions/web:soul/messages",
        "/api/souls/soul/sessions",
    ];
    for uri in after {
        let (status, headers, body) =
            call_with_headers(&env.app, json_req("GET", uri, &json!({}), &env, false)).await;
        let ctype = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        writeln!(
            out,
            "===== GET {uri} -> {status} ({ctype})\n{}\n",
            masks.body(&body)
        )
        .expect("write");
    }

    let uri = "/api/turns/metrics?since=0";
    let (status, headers, body) =
        call_with_headers(&env.app, json_req("GET", uri, &json!({}), &env, false)).await;
    let ctype = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    writeln!(out, "===== GET {uri} -> {status} ({ctype})").expect("write");
    for line in body.lines() {
        writeln!(out, "{}", masks.body(line)).expect("write");
    }

    assert_golden("golden_api.txt", &out);
    drop(env.rt);
}
