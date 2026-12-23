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

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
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
                    capabilities.push(CapabilityDescriptor {
                        id: CapabilityId::new("chat.speak"),
                        description: "Speak in the fake chat".to_owned(),
                        places: vec![PlaceId::new(place.clone())],
                        flags: CapabilityFlags {
                            communicative: true,
                            identity_changing: false,
                            irreversible: false,
                            pin_static_core: true,
                            gateway_internal: false,
                            ..CapabilityFlags::default()
                        },
                        typical_latency_ms: 0,
                        capability_schema_hash: CapabilitySchemaHash::new("fake-chat-speak"),
                        sensed_effect: None,
                    });
                }
                if let Some(id) = setting("FAKE_CAPABILITY", "--capability") {
                    capabilities.push(CapabilityDescriptor {
                        id: CapabilityId::new(id.clone()),
                        description: format!("Looks something up with {id}"),
                        places: vec![PlaceId::new(format!("fake:{body_id}"))],
                        flags: CapabilityFlags {
                            pin_static_core: true,
                            ..CapabilityFlags::default()
                        },
                        typical_latency_ms: 0,
                        capability_schema_hash: CapabilitySchemaHash::new(id),
                        sensed_effect: None,
                    });
                }
                let mut discovered = json!(BodyDiscoverResult {
                    body_id: BodyId::new(body_id.clone()),
                    protocol_version: CURRENT_PROTOCOL_VERSION,
                    capabilities,
                    places,
                });
                if let Some(scope) = setting("FAKE_ASSISTANT_SCOPE", "--assistant-scope") {
                    discovered["_meta"] = json!({ "assistant_scope": scope });
                }
                (Some(discovered), false)
            }
            "action/execute" => {
                if let Some(path) = &record_file {
                    let text = req
                        .get("params")
                        .and_then(|p| p.get("payload"))
                        .map(Value::to_string)
                        .unwrap_or_default();
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                    {
                        let _ = writeln!(f, "{text}");
                    }
                }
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
        let resp = match result {
            Some(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            None => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "method not found" }
            }),
        };
        let _ = writeln!(stdout, "{resp}");
        let _ = stdout.flush();
        if method == "body/discover"
            && let Some(place) = &chat_place
        {
            // Let the gateway finish registering this body before the first message.
            std::thread::sleep(Duration::from_millis(800));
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
