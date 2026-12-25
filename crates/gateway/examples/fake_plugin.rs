//! Fake stdio plugin speaking Waist-2 NDJSON, for supervision tests and the TUI smoke script.
//!
//! It answers `body/discover`, `body/heartbeat` and `body/shutdown`, and everything else with
//! a JSON-RPC "method not found". Behaviour is set by environment variables (a `--flag value`
//! argument of the same meaning overrides the variable, so tests need no process-wide env):
//!
//! | env                      | arg                | meaning                                        |
//! |--------------------------|--------------------|------------------------------------------------|
//! | `FAKE_STARTUP_MS`        | `--startup-ms`     | sleep before doing anything                    |
//! | `FAKE_STDERR_LINES`      | `--stderr-lines`   | lines written to stderr at startup, `\|`-split |
//! | `FAKE_CRASH_AFTER_MS`    | `--crash-after-ms` | exit this long after startup (default: never)  |
//! | `FAKE_EXIT_CODE`         | `--exit-code`      | exit code used for the crash (default 1)       |
//! | `FAKE_BODY_ID`           | `--body-id`        | body id answered in discover (default `fake`)  |
//! | `FAKE_NEEDS`             | `--needs`          | `status --json` reports these missing items    |
//! | `FAKE_NEEDS_FILE`        | `--needs-file`     | `status --json` is ready once this file exists |
//! | `FAKE_CHAT_PLACE`        | `--chat-place`     | also declare `chat.speak` on this place        |
//! | `FAKE_EMIT_PERCEPTS`     | `--emit-percepts`  | `actor\|text` pairs split by `;;`, emitted    |
//! |                          |                    | right after `body/discover` (needs chat place) |
//! | `FAKE_RECORD_FILE`       | `--record-file`    | `action/execute` payloads are appended here    |
//! | `FAKE_HOOK_ANSWER`       | `--hook-answer`    | `allow`, `deny`, or `silent` to never answer   |
//! | `FAKE_HOOK_MEET`         | `--hook-meet`      | `mine,theirs`: create file `mine` when asked,  |
//! |                          |                    | answer only once file `theirs` exists          |
//! | `FAKE_WORK_MS`           | `--work-ms`        | declare `files.read` and `files.write`, which  |
//! |                          |                    | take this long; start and end are recorded     |
//! | `FAKE_CONCURRENT`        | `--concurrent`     | work on several calls at once; `true` also     |
//! |                          |                    | declares it                                    |

use std::io::{BufRead, Write};
use std::time::Duration;

use monoharness_protocol::{
    ActorId, Audience, BodyDiscoverResult, BodyId, BodyShutdownResult, CURRENT_PROTOCOL_VERSION,
    CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilitySchemaHash, OpaquePayload,
    Percept, PerceptEmitParams, PlaceId, Time, Waist2Headers, Waist2Method, Waist2Request,
};
use serde_json::{Value, json};

fn setting(name: &str, arg: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == arg)
        && let Some(v) = args.get(pos + 1)
    {
        return Some(v.clone());
    }
    std::env::var(name).ok()
}

fn setting_u64(name: &str, arg: &str) -> Option<u64> {
    setting(name, arg).and_then(|v| v.trim().parse().ok())
}

/// `status --json`: readiness report. `FAKE_NEEDS` (or `--needs`) is a `,`-separated list of
/// missing items (`pairing`, `secret:NAME`); a file named by `FAKE_NEEDS_FILE` (or `--needs-file`)
/// that exists means "set up", so tests can flip readiness while the gateway runs.
fn status_report() {
    let needs: Vec<String> = setting("FAKE_NEEDS", "--needs")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let satisfied = setting("FAKE_NEEDS_FILE", "--needs-file")
        .is_some_and(|p| std::path::Path::new(&p).exists());
    let needs = if satisfied { Vec::new() } else { needs };
    println!(
        "{}",
        json!({ "ready": needs.is_empty(), "needs": needs, "detail": "fake" })
    );
}

/// The configured answer to `hook/decide`; `None` when the plugin should stay silent.
fn hook_answer() -> Option<Value> {
    if let Some(files) = setting("FAKE_HOOK_MEET", "--hook-meet")
        && let Some((mine, theirs)) = files.split_once(',')
    {
        let _ = std::fs::write(mine, "asked");
        while !std::path::Path::new(theirs).exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    match setting("FAKE_HOOK_ANSWER", "--hook-answer").as_deref() {
        Some("silent") => None,
        Some("deny") => Some(json!({ "decision": "deny", "reason": "outside working hours" })),
        _ => Some(json!({ "decision": "allow" })),
    }
}

fn capability(id: &str, place: String, communicative: bool) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: format!("Fake {id}"),
        places: vec![PlaceId::new(place)],
        flags: CapabilityFlags {
            communicative,
            pin_static_core: true,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 0,
        capability_schema_hash: CapabilitySchemaHash::new(format!("fake-{id}")),
        sensed_effect: None,
        parameters: None,
    }
}

fn record(path: Option<&str>, line: &str) {
    if let Some(path) = path
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        // One write per line, so that lines of several threads never mix.
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

fn respond(id: &Value, result: Option<Value>) {
    let resp = match result {
        Some(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        None => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "method not found" }
        }),
    };
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{resp}");
    let _ = stdout.flush();
}

/// Works for `work_ms` on a call and answers it. The record gets `start` and `end` lines with
/// the time in milliseconds, the capability and the payload.
fn work(id: &Value, params: &Value, work_ms: u64, record_file: Option<&str>) {
    let bytes: Vec<u8> = serde_json::from_value(params["payload"].clone()).unwrap_or_default();
    let call = format!(
        "{} {}",
        params["capability_id"].as_str().unwrap_or_default(),
        String::from_utf8_lossy(&bytes)
    );
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    };
    record(record_file, &format!("start {} {call}", now()));
    std::thread::sleep(Duration::from_millis(work_ms));
    record(record_file, &format!("end {} {call}", now()));
    let receipt = json!({
        "action_id": params["action_id"],
        "capability_id": params["capability_id"],
        "outcome": "done",
        "detail": format!("did {call}"),
        "timestamp_ms": 0,
    });
    respond(id, Some(json!({ "accepted": true, "receipt": receipt })));
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("status") {
        status_report();
        return;
    }
    if let Some(ms) = setting_u64("FAKE_STARTUP_MS", "--startup-ms") {
        std::thread::sleep(Duration::from_millis(ms));
    }
    if let Some(lines) = setting("FAKE_STDERR_LINES", "--stderr-lines") {
        let mut err = std::io::stderr().lock();
        for l in lines.split('|') {
            let _ = writeln!(err, "{l}");
        }
        let _ = err.flush();
    }
    if let Some(ms) = setting_u64("FAKE_CRASH_AFTER_MS", "--crash-after-ms") {
        let code =
            i32::try_from(setting_u64("FAKE_EXIT_CODE", "--exit-code").unwrap_or(1)).unwrap_or(1);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(code);
        });
    }
    let body_id = setting("FAKE_BODY_ID", "--body-id").unwrap_or_else(|| "fake".to_owned());

    let chat_place = setting("FAKE_CHAT_PLACE", "--chat-place");
    let record_file = setting("FAKE_RECORD_FILE", "--record-file");
    let emits: Vec<(String, String)> = setting("FAKE_EMIT_PERCEPTS", "--emit-percepts")
        .map(|v| {
            v.split(";;")
                .filter_map(|p| p.split_once('|'))
                .map(|(a, t)| (a.to_owned(), t.to_owned()))
                .collect()
        })
        .unwrap_or_default();

    let work_ms = setting_u64("FAKE_WORK_MS", "--work-ms");
    let concurrent = setting("FAKE_CONCURRENT", "--concurrent");
    let declares_concurrent = concurrent.as_deref() == Some("true");

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            continue; // a response to something we never asked
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let (result, stop) = match method {
            "body/discover" => {
                let mut places = vec![PlaceId::new(format!("fake:{body_id}"))];
                let mut capabilities = Vec::new();
                if let Some(place) = &chat_place {
                    places.push(PlaceId::new(place.clone()));
                    capabilities.push(capability("chat.speak", place.clone(), true));
                }
                if let Some(id) = setting("FAKE_CAPABILITY", "--capability") {
                    capabilities.push(capability(&id, format!("fake:{body_id}"), false));
                }
                if work_ms.is_some() {
                    for id in ["files.read", "files.write"] {
                        capabilities.push(capability(id, format!("fake:{body_id}"), false));
                    }
                }
                let mut found = json!(BodyDiscoverResult {
                    body_id: BodyId::new(body_id.clone()),
                    protocol_version: CURRENT_PROTOCOL_VERSION,
                    capabilities,
                    places,
                });
                let mut meta = serde_json::Map::new();
                if declares_concurrent {
                    meta.insert("concurrent".to_owned(), json!(true));
                }
                if let Some(scope) = setting("FAKE_ASSISTANT_SCOPE", "--assistant-scope") {
                    meta.insert("assistant_scope".to_owned(), json!(scope));
                }
                if !meta.is_empty() {
                    found["_meta"] = Value::Object(meta);
                }
                (Some(found), false)
            }
            "action/execute" if work_ms.is_some() => {
                let (params, record_file) = (req["params"].clone(), record_file.clone());
                let work_ms = work_ms.unwrap_or_default();
                let run = move || work(&id, &params, work_ms, record_file.as_deref());
                if concurrent.is_some() {
                    std::thread::spawn(run);
                } else {
                    run();
                }
                continue;
            }
            "action/execute" => {
                let text = req
                    .get("params")
                    .and_then(|p| p.get("payload"))
                    .map(Value::to_string)
                    .unwrap_or_default();
                record(record_file.as_deref(), &text);
                (Some(json!({ "accepted": true, "receipt": null })), false)
            }
            "hook/decide" => match hook_answer() {
                Some(answer) => (Some(answer), false),
                None => continue,
            },
            "body/heartbeat" => (Some(json!({ "ok": true })), false),
            "body/shutdown" => (Some(json!(BodyShutdownResult { accepted: true })), true),
            _ => (None, false),
        };
        respond(&id, result);
        if method == "body/discover"
            && let Some(place) = &chat_place
        {
            // Let the gateway finish registering this body before the first message.
            std::thread::sleep(Duration::from_millis(800));
            let mut stdout = std::io::stdout().lock();
            for (n, (actor, text)) in emits.iter().enumerate() {
                let mut p = Percept::minimal(
                    ActorId::new(actor.clone()),
                    PlaceId::new(place.clone()),
                    Audience::new([ActorId::new(actor.clone()), ActorId::new("soul")]),
                    Time::from_millis(1),
                    OpaquePayload::from_bytes(text.as_bytes()),
                );
                p.addressees = vec![ActorId::new("soul")];
                let req = Waist2Request::new(
                    Some(monoharness_protocol::RpcId::Int(1000 + n as i64)),
                    Waist2Method::PerceptEmit,
                    PerceptEmitParams::from_percept(Waist2Headers::new(format!("fake-{n}")), p),
                );
                if let Ok(line) = serde_json::to_string(&req) {
                    let _ = writeln!(stdout, "{line}");
                }
            }
            let _ = stdout.flush();
        }
        if stop {
            std::process::exit(0);
        }
    }
}
